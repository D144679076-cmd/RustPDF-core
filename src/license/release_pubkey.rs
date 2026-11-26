//! Release license verification key (Ed25519 public key, 32 bytes).
//!
//! PLACEHOLDER (all zero) until the maintainer generates the real pair:
//!
//! ```text
//! cargo run --features license-signing --bin keygen -- --generate-keypair --out release.key
//! ```
//!
//! then paste the printed 64-hex-character public key below as bytes and commit.
//! A public key is public: no secret, CI variable or build flag is involved, so
//! every crates.io / source build verifies against the same key.
//! While this is the placeholder, license activation fails closed with
//! `[license:no_release_key]` and the Free tier keeps working. `build.rs` refuses to
//! package/publish while it is the placeholder.

/// The committed release public key (all-zero = placeholder).
pub(super) const RELEASE_PUBKEY: [u8; 32] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
