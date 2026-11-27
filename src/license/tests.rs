//! License unit tests: sign/verify round trip, tamper detection, v1 detector,
//! expiry, domain lock and `require()` enforcement logic.

use super::issue::{encode_license_key_with, keypair_from_seed, seed_from_hex, to_hex};
use super::test_key::{test_keypair, test_license_key, TEST_SEED_HEX};
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine as _};

fn test_pk() -> [u8; 32] {
    let mut pk = [0u8; 32];
    pk.copy_from_slice(test_keypair().pk.as_ref());
    pk
}

fn kind_of(r: Result<License>) -> LicenseErrorKind {
    match r {
        Err(PdfError::License { kind, .. }) => kind,
        other => panic!("expected license error, got {other:?}"),
    }
}

/// Verify against the TEST public key, no domain enforcement.
fn check(key: &str, now: u64) -> Result<License> {
    verify_key(&test_pk(), key, now, false, &|| None)
}

/// Verify with domain enforcement and a fixed hostname.
fn check_host(key: &str, host: Option<&str>) -> Result<License> {
    let h = host.map(str::to_string);
    verify_key(&test_pk(), key, 0, true, &move || h.clone())
}

#[test]
fn sign_verify_round_trip() {
    let key = test_license_key(Tier::Pro, 0, "Acme Corp", &[]);
    let lic = check(&key, 0).unwrap();
    assert_eq!(lic.tier, Tier::Pro);
    assert_eq!(lic.expiry, None);
    assert_eq!(lic.licensee, "Acme Corp");
    assert!(lic.domains.is_empty());
}

#[test]
fn all_tiers_round_trip() {
    for (t, name) in [
        (Tier::Free, "Trial"),
        (Tier::Pro, "P"),
        (Tier::Enterprise, "Big Corp"),
    ] {
        let lic = check(&test_license_key(t.clone(), 0, name, &[]), 0).unwrap();
        assert_eq!(lic.tier, t);
        assert_eq!(lic.licensee, name);
    }
}

#[test]
fn unicode_licensee_and_domains_round_trip() {
    let key = test_license_key(
        Tier::Pro,
        0,
        "Công ty Việt",
        &["App.Example.com", "*.b.org"],
    );
    let lic = check(&key, 0).unwrap();
    assert_eq!(lic.licensee, "Công ty Việt");
    assert_eq!(lic.domains, vec!["app.example.com", "*.b.org"]);
}

#[test]
fn flipping_any_single_bit_in_any_byte_is_rejected() {
    let key = test_license_key(Tier::Enterprise, 4_000_000_000, "Acme", &["a.com"]);
    let bytes = B64.decode(&key).unwrap();
    for i in 0..bytes.len() {
        for bit in [0x01u8, 0x80] {
            let mut t = bytes.clone();
            t[i] ^= bit;
            assert!(
                check(&B64.encode(&t), 0).is_err(),
                "byte {i} bit {bit:#x} accepted"
            );
        }
    }
}

#[test]
fn truncated_and_extended_keys_are_rejected() {
    let key = test_license_key(Tier::Pro, 0, "Acme", &[]);
    let bytes = B64.decode(&key).unwrap();
    assert!(check(&B64.encode(&bytes[..bytes.len() - 1]), 0).is_err());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(check(&B64.encode(&longer), 0).is_err());
}

#[test]
fn garbage_inputs_are_rejected_with_malformed() {
    assert_eq!(kind_of(check("", 0)), LicenseErrorKind::Malformed);
    assert_eq!(kind_of(check("abc", 0)), LicenseErrorKind::Malformed);
    assert_eq!(
        kind_of(check("!!!not base64!!!", 0)),
        LicenseErrorKind::Malformed
    );
}

#[test]
fn key_signed_by_another_key_is_bad_signature() {
    let other = keypair_from_seed([7u8; 32]);
    let key = encode_license_key_with(&other, Tier::Enterprise, 0, "Mallory", &[]).unwrap();
    assert_eq!(kind_of(check(&key, 0)), LicenseErrorKind::BadSignature);
}

#[test]
fn v1_key_gets_clear_error_and_is_never_accepted() {
    // 105 bytes: tier | expiry | licensee | 32-byte "HMAC" -- the retired shape.
    let mut v1 = vec![0u8; 105];
    v1[0] = 1;
    let key = B64.encode(&v1);
    let err = check(&key, 0).unwrap_err();
    assert!(matches!(
        err,
        PdfError::License {
            kind: LicenseErrorKind::V1Format,
            ..
        }
    ));
    let msg = err.to_string();
    assert!(
        msg.contains("v1") && msg.contains("request a new key"),
        "{msg}"
    );
    assert!(msg.starts_with("[license:v1_format]"));
}

#[test]
fn expired_key_is_rejected_and_future_key_accepted() {
    let key = test_license_key(Tier::Pro, 1_000_000, "Expiring", &[]);
    assert_eq!(kind_of(check(&key, 2_000_000)), LicenseErrorKind::Expired);
    assert!(
        check(&key, 1_000_000).is_ok(),
        "expiry second itself is valid"
    );
    assert!(check(&key, 999_999).is_ok());
    let future = test_license_key(Tier::Pro, 2_000_000_000, "Future", &[]);
    assert!(check(&future, 1_000_000).is_ok());
}

#[test]
fn now_zero_skips_expiry_check() {
    let key = test_license_key(Tier::Pro, 1_000_000, "Expired", &[]);
    assert!(check(&key, 0).is_ok());
}

#[test]
fn perpetual_key_has_none_expiry() {
    let lic = check(&test_license_key(Tier::Pro, 0, "P", &[]), 5_000_000_000).unwrap();
    assert_eq!(lic.expiry, None);
}

#[test]
fn signed_payload_with_unknown_tier_is_malformed() {
    // Correctly signed by the issuer but structurally invalid: parse_* error path.
    let kp = test_keypair();
    let mut p = format::MAGIC.to_vec();
    p.push(9);
    p.extend_from_slice(&0u64.to_be_bytes());
    p.extend_from_slice(&[0, 0]);
    let sig = kp.sk.sign(&p, None);
    p.extend_from_slice(sig.as_ref());
    assert_eq!(
        kind_of(check(&B64.encode(&p), 0)),
        LicenseErrorKind::Malformed
    );
}

#[test]
fn domain_locked_key_accepts_listed_hosts_only() {
    let key = test_license_key(Tier::Pro, 0, "Acme", &["app.example.com", "*.acme.io"]);
    assert!(check_host(&key, Some("app.example.com")).is_ok());
    assert!(check_host(&key, Some("APP.example.com:8080")).is_ok());
    assert!(check_host(&key, Some("x.acme.io")).is_ok());
    assert_eq!(
        kind_of(check_host(&key, Some("evil.com"))),
        LicenseErrorKind::WrongDomain
    );
    assert_eq!(
        kind_of(check_host(&key, Some("evil-acme.io"))),
        LicenseErrorKind::WrongDomain
    );
    assert_eq!(
        kind_of(check_host(&key, Some("acme.io"))),
        LicenseErrorKind::WrongDomain
    );
}

#[test]
fn domain_locked_key_without_readable_host_is_rejected() {
    let key = test_license_key(Tier::Pro, 0, "Acme", &["a.com"]);
    assert_eq!(
        kind_of(check_host(&key, None)),
        LicenseErrorKind::DomainUnavailable
    );
}

#[test]
fn key_without_domains_is_unrestricted_even_without_host() {
    let key = test_license_key(Tier::Pro, 0, "Acme", &[]);
    assert!(check_host(&key, None).is_ok());
    assert!(check_host(&key, Some("anything.test")).is_ok());
}

#[test]
fn native_mode_ignores_domains() {
    let key = test_license_key(Tier::Pro, 0, "Acme", &["only.example.com"]);
    // enforce_domains = false is what native builds pass.
    assert!(verify_key(&test_pk(), &key, 0, false, &|| Some("other.test".into())).is_ok());
}

#[test]
fn issuer_rejects_bad_inputs() {
    let kp = test_keypair();
    assert!(encode_license_key_with(&kp, Tier::Pro, 0, &"x".repeat(65), &[]).is_err());
    assert!(encode_license_key_with(&kp, Tier::Pro, 0, "a", &["bad domain"]).is_err());
    assert!(encode_license_key_with(&kp, Tier::Pro, 0, "a", &["*"]).is_err());
}

#[test]
fn test_builds_verify_against_the_test_key() {
    // Unit tests (and `license-test-key` builds) select the test key and accept
    // test-signed keys.
    assert!(uses_test_public_key());
    assert_eq!(public_key_bytes(), test_pk());
    let key = test_license_key(Tier::Pro, 0, "Acme", &[]);
    assert!(validate_license_key(&key).is_ok());
    assert!(validate_license_key_with_time(&key, 0).is_ok());
}

#[test]
fn release_key_is_never_the_test_key() {
    assert_ne!(release_pubkey::RELEASE_PUBKEY, test_pk());
}

#[test]
fn placeholder_is_detected_and_fails_closed() {
    assert!(is_placeholder(&[0u8; 32]));
    assert!(!is_placeholder(&test_pk()));
    // The error a non-test build with the placeholder key returns for ANY key,
    // including a validly test-signed one.
    let key = test_license_key(Tier::Enterprise, 0, "Mallory", &[]);
    let err = no_release_key();
    assert!(matches!(
        err,
        PdfError::License {
            kind: LicenseErrorKind::NoReleaseKey,
            ..
        }
    ));
    assert!(err.to_string().starts_with("[license:no_release_key]"));
    // ... and a placeholder (all-zero) key cannot verify anything: verify_key with
    // the zero key rejects the test-signed key as a bad signature, never accepts it.
    assert!(check_with(&[0u8; 32], &key).is_err());
}

fn check_with(pk: &[u8; 32], key: &str) -> Result<License> {
    verify_key(pk, key, 0, false, &|| None)
}

#[test]
fn test_seed_matches_committed_fixture() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/license/test-ed25519.key"
    );
    if let Ok(text) = std::fs::read_to_string(path) {
        assert_eq!(text.trim(), TEST_SEED_HEX);
    }
    let seed = seed_from_hex(TEST_SEED_HEX).unwrap();
    assert_eq!(to_hex(keypair_from_seed(seed).pk.as_ref()).len(), 64);
}

#[test]
fn seed_from_hex_rejects_bad_input() {
    assert!(seed_from_hex("zz").is_err());
    assert!(seed_from_hex(&"g".repeat(64)).is_err());
    assert!(seed_from_hex(&"ab".repeat(31)).is_err());
}

#[test]
fn already_activated_has_distinct_kind() {
    let lic = License {
        tier: Tier::Free,
        expiry: None,
        licensee: "x".into(),
        domains: vec![],
    };
    let first = activate(lic.clone());
    let second = activate(lic);
    // The OnceLock is process-global; whichever call ran first may be another
    // test's, but the second can never succeed.
    let _ = first;
    assert!(matches!(
        second,
        Err(PdfError::License {
            kind: LicenseErrorKind::AlreadyActivated,
            ..
        })
    ));
}

// ── require() enforcement logic (the OnceLock cannot be reset in-process) ──

#[test]
fn require_free_tier_blocks_pro_feature() {
    assert!(Tier::Free < Tier::Pro);
    let r = check_tier(Tier::Free, Tier::Pro, "f");
    assert!(matches!(
        r,
        Err(PdfError::LicenseRequired {
            offset: 0,
            feature: "f",
            required: "Pro"
        })
    ));
}

#[test]
fn license_required_message_names_pro_tier() {
    let e = check_tier(Tier::Free, Tier::Pro, "merge").unwrap_err();
    assert_eq!(e.to_string(), "feature 'merge' requires a Pro license");
}

#[test]
fn license_required_message_names_enterprise_tier() {
    // A Pro key is not enough for an Enterprise feature.
    let e = check_tier(Tier::Pro, Tier::Enterprise, "encryption").unwrap_err();
    assert_eq!(
        e.to_string(),
        "feature 'encryption' requires an Enterprise license"
    );
}

#[test]
fn check_tier_allows_equal_or_higher_tier() {
    assert!(check_tier(Tier::Pro, Tier::Pro, "x").is_ok());
    assert!(check_tier(Tier::Enterprise, Tier::Pro, "x").is_ok());
    assert!(check_tier(Tier::Free, Tier::Free, "x").is_ok());
}

#[test]
fn tier_ordering_is_correct() {
    assert!(Tier::Free < Tier::Pro);
    assert!(Tier::Pro < Tier::Enterprise);
    assert!(Tier::Enterprise >= Tier::Pro);
}
