//! License key *issuing* (signing). Compiled only for tests and the
//! `license-signing` feature (the `keygen` binary). Shipped library/WASM
//! builds contain verification code and the public key only; no private key is
//! ever compiled in. Callers supply the secret key explicitly.

use ed25519_compact::{KeyPair, Seed};

use super::domain::is_valid_domain_pattern;
use super::format::{MAGIC, MAX_DOMAINS, MAX_LICENSEE};
use super::Tier;
use crate::error::{LicenseErrorKind, PdfError, Result};

fn bad(msg: impl Into<String>) -> PdfError {
    PdfError::license(LicenseErrorKind::Malformed, 0, msg)
}

/// Build an Ed25519 key pair deterministically from a 32-byte seed.
pub fn keypair_from_seed(seed: [u8; 32]) -> KeyPair {
    KeyPair::from_seed(Seed::new(seed))
}

/// Decode a 64-character hex string (the on-disk private key format) into a seed.
///
/// # Errors
/// Returns `Malformed` when the text is not exactly 32 hex-encoded bytes.
pub fn seed_from_hex(text: &str) -> Result<[u8; 32]> {
    let t = text.trim();
    if t.len() != 64 || !t.is_ascii() {
        return Err(bad("private key must be 64 hex characters"));
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&t[2 * i..2 * i + 2], 16)
            .map_err(|_| bad("private key is not valid hex"))?;
    }
    Ok(out)
}

/// Lowercase hex encoding of `bytes`.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Issue a v2 license key signed with `keypair`.
///
/// * `expiry` -- Unix timestamp, `0` for perpetual.
/// * `licensee` -- at most 64 bytes of UTF-8.
/// * `domains` -- optional host patterns (`app.example.com`, `*.example.com`);
///   lowercased automatically; empty means unrestricted.
///
/// Returns the base64url (no padding) key string, or `Malformed` if the
/// licensee or a domain pattern is invalid.
pub fn encode_license_key_with(
    keypair: &KeyPair,
    tier: Tier,
    expiry: u64,
    licensee: &str,
    domains: &[&str],
) -> Result<String> {
    if licensee.len() > MAX_LICENSEE {
        return Err(bad("licensee longer than 64 bytes"));
    }
    if domains.len() > MAX_DOMAINS {
        return Err(bad("too many domains (max 16)"));
    }
    let mut payload = MAGIC.to_vec();
    payload.push(tier as u8);
    payload.extend_from_slice(&expiry.to_be_bytes());
    payload.push(licensee.len() as u8);
    payload.extend_from_slice(licensee.as_bytes());
    payload.push(domains.len() as u8);
    for d in domains {
        let d = d.to_ascii_lowercase();
        if !is_valid_domain_pattern(&d) {
            return Err(bad(format!("invalid domain pattern '{d}'")));
        }
        payload.push(d.len() as u8);
        payload.extend_from_slice(d.as_bytes());
    }
    let sig = keypair.sk.sign(&payload, None);
    payload.extend_from_slice(sig.as_ref());

    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    Ok(URL_SAFE_NO_PAD.encode(&payload))
}
