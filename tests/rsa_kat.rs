//! Behaviour-pinning known-answer tests for the RSA PKCS#1 v1.5 primitives.
//!
//! The expected signatures in `tests/fixtures/rsa_kat/` were produced by
//! `openssl dgst -shaN -sign` (see `ATTRIBUTION.md` there). PKCS#1 v1.5 is
//! deterministic, so every `rsa` crate version must reproduce them exactly and
//! must verify them. These tests guard the `rsa` dependency upgrade.
//!
//! Requires: `--features signatures`

#[cfg(feature = "signatures")]
mod tests {
    use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
    use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
    use rsa::signature::{SignatureEncoding, Signer, Verifier};
    use rsa::{RsaPrivateKey, RsaPublicKey};
    use sha2::{Sha256, Sha384, Sha512};
    use std::path::PathBuf;

    fn fixture(rel: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(rel);
        std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read fixture {rel}: {e}"))
    }

    fn private_key() -> RsaPrivateKey {
        RsaPrivateKey::from_pkcs8_der(&fixture("test_key.der")).expect("test key parses")
    }

    fn public_key(spki: &str) -> RsaPublicKey {
        RsaPublicKey::from_public_key_der(&fixture(spki)).expect("spki parses")
    }

    /// Verify with the digest selected by `bits` (256/384/512).
    fn verify(pk: &RsaPublicKey, bits: u32, msg: &[u8], sig: &[u8]) -> bool {
        let Ok(sig) = Signature::try_from(sig) else {
            return false;
        };
        match bits {
            256 => VerifyingKey::<Sha256>::new(pk.clone())
                .verify(msg, &sig)
                .is_ok(),
            384 => VerifyingKey::<Sha384>::new(pk.clone())
                .verify(msg, &sig)
                .is_ok(),
            512 => VerifyingKey::<Sha512>::new(pk.clone())
                .verify(msg, &sig)
                .is_ok(),
            _ => false,
        }
    }

    #[test]
    fn kat_sign_sha256_matches_openssl_bytes() {
        let msg = fixture("rsa_kat/msg.bin");
        let expected = fixture("rsa_kat/sig_sha256.bin");
        let sig = SigningKey::<Sha256>::new(private_key()).sign(&msg).to_vec();
        assert_eq!(sig, expected, "PKCS#1 v1.5 SHA-256 signature bytes changed");
    }

    #[test]
    fn kat_verify_openssl_signatures_all_hashes() {
        let msg = fixture("rsa_kat/msg.bin");
        let pk = public_key("rsa_kat/spki.der");
        for bits in [256u32, 384, 512] {
            let sig = fixture(&format!("rsa_kat/sig_sha{bits}.bin"));
            assert!(
                verify(&pk, bits, &msg, &sig),
                "SHA-{bits} signature must verify"
            );
        }
    }

    #[test]
    fn verify_rejects_tampered_signature() {
        let msg = fixture("rsa_kat/msg.bin");
        let pk = public_key("rsa_kat/spki.der");
        let mut sig = fixture("rsa_kat/sig_sha256.bin");
        sig[100] ^= 0x01;
        assert!(!verify(&pk, 256, &msg, &sig));
    }

    #[test]
    fn verify_rejects_tampered_message() {
        let mut msg = fixture("rsa_kat/msg.bin");
        let pk = public_key("rsa_kat/spki.der");
        let sig = fixture("rsa_kat/sig_sha256.bin");
        msg[0] ^= 0x01;
        assert!(!verify(&pk, 256, &msg, &sig));
    }

    #[test]
    fn verify_rejects_wrong_hash_algorithm() {
        let msg = fixture("rsa_kat/msg.bin");
        let pk = public_key("rsa_kat/spki.der");
        let sig = fixture("rsa_kat/sig_sha256.bin");
        assert!(!verify(&pk, 384, &msg, &sig));
        assert!(!verify(&pk, 512, &msg, &sig));
    }

    #[test]
    fn verify_rejects_different_key() {
        let msg = fixture("rsa_kat/msg.bin");
        let other = public_key("rsa_kat/spki_other.der");
        let sig = fixture("rsa_kat/sig_sha256.bin");
        assert!(!verify(&other, 256, &msg, &sig));
    }

    #[test]
    fn verify_rejects_truncated_signature() {
        let msg = fixture("rsa_kat/msg.bin");
        let pk = public_key("rsa_kat/spki.der");
        let sig = fixture("rsa_kat/sig_sha256.bin");
        assert!(!verify(&pk, 256, &msg, &sig[..255]));
    }
}
