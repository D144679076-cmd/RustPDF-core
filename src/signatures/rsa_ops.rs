//! Centralised RSA PKCS#1 v1.5 primitives.
//!
//! Every RSA verify/sign in the `signatures` feature goes through this module,
//! so the `rsa` crate API (and its version) is touched in exactly one file.
//! Keys travel as DER bytes (SPKI for public, PKCS#8 for private); no `rsa`
//! or `x509-cert` types leak out of here.

use crate::error::PdfError;
use std::fmt;

/// Digest used inside an RSASSA-PKCS1-v1_5 signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HashAlg {
    /// SHA-256.
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
}

/// Why an RSA verification did not succeed; callers map each stage to their
/// own error text or boolean semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RsaVerifyError {
    /// The SPKI DER did not decode to an RSA public key.
    Key(String),
    /// The signature bytes are not a well-formed PKCS#1 v1.5 signature.
    Signature(String),
    /// The signature is well-formed but does not match the message / key.
    Mismatch(String),
}

impl fmt::Display for RsaVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(e) => write!(f, "RSA public key: {e}"),
            Self::Signature(e) => write!(f, "RSA signature parse: {e}"),
            Self::Mismatch(e) => write!(f, "RSA verify failed: {e}"),
        }
    }
}

/// Verify an RSASSA-PKCS1-v1_5 signature.
///
/// - `spki_der`: DER `SubjectPublicKeyInfo` of the signer's RSA key.
/// - `msg`: the signed message (hashed internally with `hash`).
/// - `hash`: digest algorithm of the signature.
/// - `sig`: raw signature bytes.
///
/// Returns `Ok(())` when valid, otherwise the failing stage as [`RsaVerifyError`].
pub(crate) fn verify_pkcs1v15(
    spki_der: &[u8],
    msg: &[u8],
    hash: HashAlg,
    sig: &[u8],
) -> Result<(), RsaVerifyError> {
    use rsa::pkcs1v15::{Signature, VerifyingKey};
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;
    let pub_key = rsa::PublicKey::from_public_key_der(spki_der)
        .map_err(|e| RsaVerifyError::Key(e.to_string()))?;
    let signature =
        Signature::try_from(sig).map_err(|e| RsaVerifyError::Signature(e.to_string()))?;
    match hash {
        HashAlg::Sha256 => VerifyingKey::<rsa::sha2::Sha256>::new(pub_key).verify(msg, &signature),
        HashAlg::Sha384 => VerifyingKey::<rsa::sha2::Sha384>::new(pub_key).verify(msg, &signature),
        HashAlg::Sha512 => VerifyingKey::<rsa::sha2::Sha512>::new(pub_key).verify(msg, &signature),
    }
    .map_err(|e| RsaVerifyError::Mismatch(e.to_string()))
}

/// OS-backed CSPRNG handed to `rsa` for private-key blinding (Marvin
/// mitigation, RUSTSEC-2023-0071). Uses `getrandom` 0.2, which the `crypto`
/// feature already depends on and which routes to `crypto.getRandomValues` on
/// wasm32 (`js` feature), so no consumer-side configuration is needed.
struct OsBlindingRng;

/// Failure of the OS random source.
#[derive(Debug)]
struct OsRngError;

impl fmt::Display for OsRngError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OS random number generator unavailable")
    }
}

impl core::error::Error for OsRngError {}

impl rsa::rand_core::TryRng for OsBlindingRng {
    type Error = OsRngError;

    fn try_next_u32(&mut self) -> Result<u32, OsRngError> {
        let mut b = [0u8; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn try_next_u64(&mut self) -> Result<u64, OsRngError> {
        let mut b = [0u8; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), OsRngError> {
        getrandom::getrandom(dst).map_err(|_| OsRngError)
    }
}

impl rsa::rand_core::TryCryptoRng for OsBlindingRng {}

/// Sign `msg` with RSASSA-PKCS1-v1_5 / SHA-256, with blinded private-key
/// operations (the output is deterministic regardless of blinding).
///
/// - `pkcs8_der`: DER PKCS#8 `PrivateKeyInfo` holding an RSA key.
/// - `msg`: the message to sign (hashed internally).
///
/// Returns the raw signature bytes, or a [`PdfError`] if the key is invalid
/// or signing fails.
pub(crate) fn sign_pkcs1v15_sha256(pkcs8_der: &[u8], msg: &[u8]) -> Result<Vec<u8>, PdfError> {
    use rsa::pkcs1v15::SigningKey;
    use rsa::pkcs8::DecodePrivateKey;
    use rsa::signature::{RandomizedSigner, SignatureEncoding};
    let key = rsa::PrivateKey::from_pkcs8_der(pkcs8_der)
        .map_err(|e| PdfError::write_error(format!("invalid private key: {e}")))?;
    let sig = SigningKey::<rsa::sha2::Sha256>::new(key)
        .try_sign_with_rng(&mut OsBlindingRng, msg)
        .map_err(|e| PdfError::write_error(format!("RSA sign failed: {e}")))?;
    Ok(sig.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = include_bytes!("../../tests/fixtures/test_key.der");
    const MSG: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/msg.bin");
    const SPKI: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/spki.der");
    const SPKI_OTHER: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/spki_other.der");
    const SIG256: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/sig_sha256.bin");
    const SIG384: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/sig_sha384.bin");
    const SIG512: &[u8] = include_bytes!("../../tests/fixtures/rsa_kat/sig_sha512.bin");

    #[test]
    fn sign_sha256_matches_openssl_known_answer() {
        let sig = sign_pkcs1v15_sha256(KEY, MSG).unwrap();
        assert_eq!(sig, SIG256);
    }

    #[test]
    fn sign_rejects_garbage_key() {
        assert!(sign_pkcs1v15_sha256(&[0x30, 0x03, 0x01, 0x01, 0x00], MSG).is_err());
    }

    #[test]
    fn verify_accepts_openssl_signatures() {
        verify_pkcs1v15(SPKI, MSG, HashAlg::Sha256, SIG256).unwrap();
        verify_pkcs1v15(SPKI, MSG, HashAlg::Sha384, SIG384).unwrap();
        verify_pkcs1v15(SPKI, MSG, HashAlg::Sha512, SIG512).unwrap();
    }

    #[test]
    fn verify_wrong_hash_is_mismatch() {
        let r = verify_pkcs1v15(SPKI, MSG, HashAlg::Sha384, SIG256);
        assert!(matches!(r, Err(RsaVerifyError::Mismatch(_))));
    }

    #[test]
    fn verify_tampered_signature_is_mismatch() {
        let mut sig = SIG256.to_vec();
        sig[100] ^= 1;
        let r = verify_pkcs1v15(SPKI, MSG, HashAlg::Sha256, &sig);
        assert!(matches!(r, Err(RsaVerifyError::Mismatch(_))));
    }

    #[test]
    fn verify_different_key_is_mismatch() {
        let r = verify_pkcs1v15(SPKI_OTHER, MSG, HashAlg::Sha256, SIG256);
        assert!(matches!(r, Err(RsaVerifyError::Mismatch(_))));
    }

    #[test]
    fn verify_bad_spki_is_key_error() {
        let r = verify_pkcs1v15(&[1, 2, 3], MSG, HashAlg::Sha256, SIG256);
        assert!(matches!(r, Err(RsaVerifyError::Key(_))));
    }

    #[test]
    fn verify_truncated_signature_is_error() {
        let r = verify_pkcs1v15(SPKI, MSG, HashAlg::Sha256, &SIG256[..255]);
        assert!(r.is_err());
    }
}
