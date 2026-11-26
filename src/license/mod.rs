//! Subscription / licensing layer.
//!
//! Validates Ed25519-signed license keys entirely offline (no network
//! dependency -- safe for WASM). Three tiers: Free (view-only, trial watermark
//! on save), Pro (all editing features), Enterprise (signatures, PDF/A, REST API).
//!
//! Only the **public** verification key is compiled into the library
//! (committed in `release_pubkey.rs`; the test key only under `license-test-key`); the private key stays with the
//! maintainer and is read by the `keygen` binary from a file or environment
//! variable. Extracting the shipped key therefore cannot be used to mint keys.
//!
//! # Key format v2 (base64url, no padding)
//!
//! See [`format`] for the byte layout: magic `PDL\x02` | tier | expiry |
//! licensee | optional domain list | 64-byte Ed25519 signature over everything
//! before it. The retired v1 (HMAC, 105-byte) format is recognised only to
//! return a clear "request a new key" error; it is never accepted.
//!
//! # Domain lock
//!
//! On WASM, a key carrying domains is accepted only when
//! `location.hostname` (window or worker) matches one of them; native builds
//! ignore domains. See [`domain`] for matching rules. This deters casual key
//! copying; it is a client-side check and not DRM.

mod domain;
mod format;
#[cfg(any(test, feature = "license-signing"))]
pub mod issue;
#[cfg(any(test, feature = "license-test-key"))]
pub mod test_key;
#[cfg(feature = "writer")]
pub mod watermark;

use std::sync::OnceLock;

use ed25519_compact::{PublicKey, Signature};

use crate::error::{LicenseErrorKind, PdfError, Result};

mod release_pubkey;
#[cfg(any(test, feature = "license-test-key"))]
mod test_pubkey;

/// True when this build verifies against the public TEST key (unit tests and the
/// non-default `license-test-key` feature only). Release builds return `false`.
pub fn uses_test_public_key() -> bool {
    cfg!(any(test, feature = "license-test-key"))
}

/// True while the committed release key is still the all-zero placeholder.
/// Activation then fails closed with `no_release_key`.
pub fn release_key_is_placeholder() -> bool {
    is_placeholder(&release_pubkey::RELEASE_PUBKEY)
}

fn is_placeholder(pk: &[u8; 32]) -> bool {
    pk.iter().all(|&b| b == 0)
}

/// The 32-byte Ed25519 public key this build verifies license keys against.
///
/// Selection rule: the TEST key under `cfg(test)` or the `license-test-key`
/// feature, otherwise the committed release key. There is no environment override.
pub fn public_key_bytes() -> [u8; 32] {
    #[cfg(any(test, feature = "license-test-key"))]
    {
        test_pubkey::TEST_PUBKEY
    }
    #[cfg(not(any(test, feature = "license-test-key")))]
    {
        release_pubkey::RELEASE_PUBKEY
    }
}

static ACTIVE_LICENSE: OnceLock<License> = OnceLock::new();

/// License tier determining which features are available.
#[derive(Debug, Clone, PartialEq, PartialOrd, Eq, Ord)]
pub enum Tier {
    /// View-only access; trial watermark applied on every save.
    Free = 0,
    /// Full editing features.
    Pro = 1,
    /// Signatures, PDF/A, REST API, and all Pro features.
    Enterprise = 2,
}

impl Tier {
    /// Display name of the tier as used in error messages.
    pub fn name(&self) -> &'static str {
        match self {
            Tier::Free => "Free",
            Tier::Pro => "Pro",
            Tier::Enterprise => "Enterprise",
        }
    }
}

/// A decoded and validated license.
#[derive(Debug, Clone)]
pub struct License {
    /// The tier this license grants.
    pub tier: Tier,
    /// Expiry as Unix timestamp; `None` means perpetual.
    pub expiry: Option<u64>,
    /// Human-readable licensee name.
    pub licensee: String,
    /// Host patterns the key is locked to (WASM enforces them); empty = unrestricted.
    pub domains: Vec<String>,
}

/// Validate a base64url-encoded license key and return the decoded [`License`].
///
/// Verifies the Ed25519 signature against the embedded public key, checks
/// expiry (non-WASM: current system time) and, on WASM, the domain lock.
/// Returns `Err(PdfError::License { .. })` with a distinct
/// [`LicenseErrorKind`] on any failure. v1 keys are always rejected.
pub fn validate_license_key(key: &str) -> Result<License> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        validate_license_key_with_time(key, now)
    }
    #[cfg(target_arch = "wasm32")]
    {
        validate_license_key_with_time(key, 0)
    }
}

/// Activate a license for this process.
///
/// Can only be called once; subsequent calls return `Err`. Thread-safe via
/// [`OnceLock`].
pub fn activate(license: License) -> Result<()> {
    ACTIVE_LICENSE.set(license).map_err(|_| {
        PdfError::license(
            LicenseErrorKind::AlreadyActivated,
            0,
            "a license is already active in this process",
        )
    })
}

/// Return the currently active [`Tier`].
///
/// Returns [`Tier::Free`] if no license has been activated.
pub fn current_tier() -> Tier {
    ACTIVE_LICENSE
        .get()
        .map(|l| l.tier.clone())
        .unwrap_or(Tier::Free)
}

/// Return the active [`License`], or `None` if none has been activated.
pub fn active_license() -> Option<&'static License> {
    ACTIVE_LICENSE.get()
}

/// Like [`validate_license_key`] but accepts an explicit `now_unix_secs` for
/// expiry checking -- used by WASM which has no `SystemTime`.
/// Pass `now_unix_secs = 0` to skip expiry validation entirely.
pub fn validate_license_key_with_time(key: &str, now_unix_secs: u64) -> Result<License> {
    let pk = public_key_bytes();
    if is_placeholder(&pk) {
        return Err(no_release_key());
    }
    verify_key(
        &pk,
        key,
        now_unix_secs,
        cfg!(target_arch = "wasm32"),
        &domain::current_hostname,
    )
}

fn no_release_key() -> PdfError {
    PdfError::license(
        LicenseErrorKind::NoReleaseKey,
        0,
        "this build has no release license key configured; license activation is disabled \
         (the Free tier still works)",
    )
}

/// Core verification, parameterised for tests: explicit public key, clock,
/// whether domains are enforced, and the hostname source.
fn verify_key(
    pubkey: &[u8; 32],
    key: &str,
    now_unix_secs: u64,
    enforce_domains: bool,
    hostname: &dyn Fn() -> Option<String>,
) -> Result<License> {
    let bytes = base64url_decode(key.trim()).map_err(|_| {
        PdfError::license(
            LicenseErrorKind::Malformed,
            0,
            "license key is not valid base64url",
        )
    })?;
    if format::is_v1_key(&bytes) {
        return Err(PdfError::license(
            LicenseErrorKind::V1Format,
            0,
            "license key format v1 is no longer supported; request a new key",
        ));
    }
    if bytes.len() < format::MIN_KEY_LEN {
        return Err(PdfError::license(
            LicenseErrorKind::Malformed,
            bytes.len(),
            "license key too short",
        ));
    }
    let split = bytes.len() - format::SIG_LEN;
    let (signed, sig_bytes) = bytes.split_at(split);
    let bad_sig = || {
        PdfError::license(
            LicenseErrorKind::BadSignature,
            split,
            "license key signature invalid",
        )
    };
    let pk = PublicKey::from_slice(pubkey).map_err(|_| bad_sig())?;
    let sig = Signature::from_slice(sig_bytes).map_err(|_| bad_sig())?;
    pk.verify(signed, &sig).map_err(|_| bad_sig())?;

    // Signature is good: the payload is trusted to be what the issuer signed.
    let p = format::parse_payload(signed)?;

    if now_unix_secs > 0 {
        if let Some(exp) = p.expiry {
            if now_unix_secs > exp {
                return Err(PdfError::license(
                    LicenseErrorKind::Expired,
                    0,
                    format!("license key expired (expiry {exp}, now {now_unix_secs})"),
                ));
            }
        }
    }

    if enforce_domains && !p.domains.is_empty() {
        match hostname() {
            None => {
                return Err(PdfError::license(
                    LicenseErrorKind::DomainUnavailable,
                    0,
                    "license key is domain-locked but the page hostname cannot be read",
                ))
            }
            Some(host) if !domain::host_matches_any(&p.domains, &host) => {
                return Err(PdfError::license(
                    LicenseErrorKind::WrongDomain,
                    0,
                    format!(
                        "license key is not valid for host '{}' (licensed: {})",
                        domain::normalize_host(&host),
                        p.domains.join(", ")
                    ),
                ))
            }
            Some(_) => {}
        }
    }

    Ok(License {
        tier: p.tier,
        expiry: p.expiry,
        licensee: p.licensee,
        domains: p.domains,
    })
}

/// Return `Ok(())` if the current tier is at least `min_tier`.
///
/// Returns `Err(PdfError::LicenseRequired)` carrying `feature` and the required
/// tier so callers can surface a clear upgrade message.
///
/// In test builds the check is bypassed so existing unit tests do not need to
/// activate a license. License-enforcement behaviour is covered by the
/// `license::tests` module which calls `require()` directly.
pub fn require(min_tier: Tier, feature: &'static str) -> Result<()> {
    // Tests always get unrestricted access; the OnceLock cannot be reset
    // between tests in the same process, making per-test tier control
    // impossible. Enforcement logic is tested via direct calls to `require()`.
    #[cfg(test)]
    {
        let _ = (min_tier, feature);
        return Ok(());
    }
    #[cfg(not(test))]
    check_tier(current_tier(), min_tier, feature)
}

/// Pure tier comparison behind [`require`]: `Ok(())` when `current >= min_tier`,
/// otherwise `LicenseRequired` naming `min_tier` as the tier needed.
fn check_tier(current: Tier, min_tier: Tier, feature: &'static str) -> Result<()> {
    if current >= min_tier {
        Ok(())
    } else {
        Err(PdfError::LicenseRequired {
            feature,
            required: min_tier.name(),
        })
    }
}

fn base64url_decode(s: &str) -> core::result::Result<Vec<u8>, ()> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    URL_SAFE_NO_PAD.decode(s).map_err(|_| ())
}

#[cfg(test)]
mod tests;
