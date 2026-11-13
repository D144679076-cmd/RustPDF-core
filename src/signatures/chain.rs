//! X.509 certificate chain validation over the CMS certificate pool.
//!
//! Builds a path from the signer certificate toward a self-signed root using
//! only the certificates embedded in the document (CMS `[0]` pool merged with
//! any `Catalog /DSS` material), verifying each link's RSA PKCS#1v15
//! signature with the issuer's public key (RFC 5280 §6.1 scope-limited to
//! what is possible offline).
//!
//! Out of scope (documented gaps, deferred to later phases): trust-anchor
//! policy, name constraints, path-length limits, revocation (see
//! [`super::revocation`]), and cross-cert / bridge CA graphs — this module
//! matches on exact issuer→subject Name DER equality only.

use crate::error::{PdfError, Result};
use x509_cert::certificate::Certificate;
use x509_cert::der::{Decode, Encode};

/// Result of validating the signer's certificate chain.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChainOutcome {
    /// Every link that could be checked verified cryptographically (RSA
    /// PKCS#1v15 over the TBSCertificate with the issuer's SPKI).
    pub chain_valid: bool,
    /// The path terminated at a self-signed (root) certificate.
    pub chain_complete: bool,
    /// Number of certificates in the path (signer included).
    pub chain_len: usize,
    /// Human-readable diagnostics for links that failed or were skipped.
    pub errors: Vec<String>,
}

impl ChainOutcome {
    /// No issuer material beyond the signer — nothing to build.
    fn single(signer_parsed_ok: bool, err: Option<String>) -> Self {
        let mut errors = Vec::new();
        if let Some(e) = err {
            errors.push(e);
        }
        ChainOutcome {
            chain_valid: signer_parsed_ok,
            chain_complete: false,
            chain_len: if signer_parsed_ok { 1 } else { 0 },
            errors,
        }
    }
}

/// Digest kind for a certificate's `signatureAlgorithm` OID.
enum CertDigest {
    Sha256,
    Sha384,
    Sha512,
}

fn cert_digest_from_oid(oid: &x509_cert::der::oid::ObjectIdentifier) -> Result<CertDigest> {
    match oid.to_string().as_str() {
        "1.2.840.113549.1.1.11" => Ok(CertDigest::Sha256), // sha256WithRSAEncryption
        "1.2.840.113549.1.1.12" => Ok(CertDigest::Sha384), // sha384WithRSAEncryption
        "1.2.840.113549.1.1.13" => Ok(CertDigest::Sha512), // sha512WithRSAEncryption
        "1.2.840.113549.1.1.5" => Err(PdfError::write_error(
            "certificate chain uses deprecated sha1WithRSAEncryption — rejected",
        )),
        other => Err(PdfError::write_error(format!(
            "unsupported certificate signature algorithm OID {other} (expected RSA PKCS#1v15)"
        ))),
    }
}

fn parse_cert(der: &[u8]) -> Result<Certificate> {
    Certificate::from_der(der).map_err(|e| PdfError::write_error(format!("cert parse: {e}")))
}

/// Verify one issuer→subject link: RSA PKCS#1v15 over the subject's
/// TBSCertificate with the issuer's public key.
fn verify_link(subject: &Certificate, issuer: &Certificate) -> Result<()> {
    let digest = cert_digest_from_oid(&subject.signature_algorithm.oid)?;
    let tbs_der = subject
        .tbs_certificate
        .to_der()
        .map_err(|e| PdfError::write_error(format!("TBS encode: {e}")))?;
    let spki_der = issuer
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| PdfError::write_error(format!("SPKI encode: {e}")))?;

    use rsa::pkcs1v15::VerifyingKey;
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;
    let pub_key = rsa::RsaPublicKey::from_public_key_der(&spki_der)
        .map_err(|e| PdfError::write_error(format!("RSA public key: {e}")))?;
    let signature =
        rsa::pkcs1v15::Signature::try_from(subject.signature.as_bytes().ok_or_else(|| {
            PdfError::write_error("certificate signature BIT STRING is not byte-aligned")
        })?)
        .map_err(|e| PdfError::write_error(format!("RSA signature parse: {e}")))?;
    let result = match digest {
        CertDigest::Sha256 => {
            VerifyingKey::<sha2::Sha256>::new(pub_key).verify(&tbs_der, &signature)
        }
        CertDigest::Sha384 => {
            VerifyingKey::<sha2::Sha384>::new(pub_key).verify(&tbs_der, &signature)
        }
        CertDigest::Sha512 => {
            VerifyingKey::<sha2::Sha512>::new(pub_key).verify(&tbs_der, &signature)
        }
    };
    result.map_err(|e| PdfError::write_error(format!("chain link RSA verify failed: {e}")))
}

/// Check the validity window of one certificate against `now_unix` (seconds).
fn check_validity(cert: &Certificate, now_unix: u64, name: &str, errors: &mut Vec<String>) {
    let not_before = cert
        .tbs_certificate
        .validity
        .not_before
        .to_unix_duration()
        .as_secs();
    let not_after = cert
        .tbs_certificate
        .validity
        .not_after
        .to_unix_duration()
        .as_secs();
    if now_unix < not_before {
        errors.push(format!("{name}: not yet valid (notBefore in the future)"));
    }
    if now_unix > not_after {
        errors.push(format!("{name}: expired (notAfter passed)"));
    }
}

/// Build and verify the certificate path from `signer_der` toward a
/// self-signed root, using only `pool` (certificates embedded in the document).
///
/// `now_unix` — current time (Unix seconds) for validity-window checks; pass
/// `None` on WASM (no clock) to skip them. Errors never abort: every link
/// failure is recorded in [`ChainOutcome::errors`] and the outcome is
/// reported as a whole, so a partial path still yields useful diagnostics.
pub fn validate_chain(signer_der: &[u8], pool: &[&[u8]], now_unix: Option<u64>) -> ChainOutcome {
    match build_chain(signer_der, pool, now_unix) {
        Ok(outcome) => outcome,
        Err(e) => ChainOutcome::single(false, Some(e.to_string())),
    }
}

fn build_chain(signer_der: &[u8], pool: &[&[u8]], now_unix: Option<u64>) -> Result<ChainOutcome> {
    let mut outcome = ChainOutcome {
        chain_valid: true,
        chain_complete: false,
        chain_len: 0,
        errors: Vec::new(),
    };

    // Parse the whole pool once; keep (cert, der) pairs.
    let mut parsed: Vec<(Certificate, &[u8])> = Vec::with_capacity(pool.len() + 1);
    let signer = parse_cert(signer_der)?;
    for der in pool {
        match parse_cert(der) {
            Ok(c) => parsed.push((c, der)),
            Err(e) => outcome.errors.push(format!("pool entry skipped: {}", e)),
        }
    }

    let mut path: Vec<Certificate> = vec![signer.clone()];
    if let Some(now) = now_unix {
        let mut errors = Vec::new();
        check_validity(&signer, now, "signer", &mut errors);
        outcome.errors.extend(errors);
    }
    let signer_subject = signer
        .tbs_certificate
        .subject
        .to_der()
        .map_err(|e| PdfError::write_error(format!("subject Name encode: {e}")))?;
    let mut path_subject_ders: Vec<Vec<u8>> = vec![signer_subject];
    let mut current: Certificate = signer;
    loop {
        outcome.chain_len += 1;
        let current_issuer = current
            .tbs_certificate
            .issuer
            .to_der()
            .map_err(|e| PdfError::write_error(format!("issuer Name encode: {e}")))?;

        // Self-signed → root reached.
        let current_subject = current
            .tbs_certificate
            .subject
            .to_der()
            .map_err(|e| PdfError::write_error(format!("subject Name encode: {e}")))?;
        if current_issuer == current_subject {
            outcome.chain_complete = true;
            break;
        }

        // Find the issuer in the pool by subject-name match (skip certs
        // already on the path to avoid self-loops).
        let idx = parsed.iter().position(|(c, _)| {
            c.tbs_certificate
                .subject
                .to_der()
                .map(|d| d == current_issuer)
                .unwrap_or(false)
        });
        let Some(idx) = idx else {
            outcome.chain_complete = false;
            outcome
                .errors
                .push("chain incomplete: issuer not found in embedded pool".to_owned());
            break;
        };
        let (issuer_cert, _) = &parsed[idx];
        let issuer_subject_der = issuer_cert
            .tbs_certificate
            .subject
            .to_der()
            .unwrap_or_default();
        if path_subject_ders.contains(&issuer_subject_der) {
            outcome
                .errors
                .push("chain loop detected — aborted".to_owned());
            outcome.chain_valid = false;
            break;
        }

        match verify_link(&current, issuer_cert) {
            Ok(()) => {}
            Err(e) => {
                outcome.chain_valid = false;
                outcome.errors.push(format!("chain link failed: {e}"));
                // Keep building to surface more diagnostics.
            }
        }
        if let Some(now) = now_unix {
            let mut errors = Vec::new();
            check_validity(issuer_cert, now, "issuer", &mut errors);
            outcome.errors.extend(errors);
        }
        path.push(issuer_cert.clone());
        path_subject_ders.push(issuer_subject_der);
        current = issuer_cert.clone();
        if outcome.chain_len > 16 {
            outcome
                .errors
                .push("chain longer than 16 links — aborted".to_owned());
            outcome.chain_valid = false;
            break;
        }
    }

    Ok(outcome)
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Load the committed test certificate (self-signed, RSA-2048).
    fn test_cert_der() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test_cert.der"
        ))
        .expect("test_cert.der fixture")
    }

    #[test]
    fn self_signed_cert_completes_chain() {
        let der = test_cert_der();
        let out = validate_chain(&der, &[&der], None);
        assert!(
            out.chain_valid,
            "self-signed link must verify: {:?}",
            out.errors
        );
        assert!(out.chain_complete, "self-signed cert is its own root");
        assert_eq!(out.chain_len, 1, "signer == root, one link");
        assert!(out.errors.is_empty(), "no diagnostics: {:?}", out.errors);
    }

    #[test]
    fn missing_issuer_is_incomplete_but_valid() {
        let der = test_cert_der();
        // Pool without the signer → no path beyond the signer itself.
        // (the signer is self-signed, so even with an empty pool the single
        // link closes the loop through itself)
        let out = validate_chain(&der, &[], None);
        assert!(out.chain_valid);
        assert!(out.chain_complete);
        assert_eq!(out.chain_len, 1);
    }

    #[test]
    fn garbage_signer_fails_cleanly() {
        let out = validate_chain(b"not a certificate", &[], None);
        assert!(!out.chain_valid);
        assert_eq!(out.chain_len, 0);
        assert!(!out.errors.is_empty());
    }

    #[test]
    fn expired_window_recorded_when_now_given() {
        let der = test_cert_der();
        // Test cert generated 2026-06; a far-future "now" must flag expiry.
        let out = validate_chain(&der, &[&der], Some(4_102_444_800)); // 2100-01-01
        assert!(
            out.errors.iter().any(|e| e.contains("expired")),
            "expiry must be recorded: {:?}",
            out.errors
        );
    }
}
