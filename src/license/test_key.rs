//! The committed TEST Ed25519 key pair (see `tests/fixtures/license/README.md`).
//!
//! Test-only: compiled for unit tests and the `license-test-key` feature (turned
//! on for `cargo test` via a self dev-dependency). Builds with `license-test-key`
//! (dev/e2e WASM via `make ... LICENSE_TEST=1`) embed the matching public key, so
//! test keys verify there. Release builds embed the committed release public key
//! (`release_pubkey.rs`) and never compile this module.

use ed25519_compact::KeyPair;

use super::issue::{encode_license_key_with, keypair_from_seed, seed_from_hex};
use super::Tier;

/// Seed (hex) of the test key pair; identical to `tests/fixtures/license/test-ed25519.key`.
pub const TEST_SEED_HEX: &str = "4777d52fa3c5605ee761fab7d581f245583c132234a9c5a40a455658fc2eb3b3";

/// The test key pair.
pub fn test_keypair() -> KeyPair {
    // The constant is valid by construction (checked by a unit test).
    let seed = seed_from_hex(TEST_SEED_HEX).unwrap_or([0u8; 32]);
    keypair_from_seed(seed)
}

/// Sign a license key with the TEST private key (never valid against a release build).
///
/// Panics-free: falls back to an empty string if inputs are invalid.
pub fn test_license_key(tier: Tier, expiry: u64, licensee: &str, domains: &[&str]) -> String {
    encode_license_key_with(&test_keypair(), tier, expiry, licensee, domains).unwrap_or_default()
}

/// Perpetual, unrestricted key for `tier`; convenience for tests.
pub fn encode_license_key(tier: Tier, expiry: u64, licensee: &str) -> String {
    test_license_key(tier, expiry, licensee, &[])
}
