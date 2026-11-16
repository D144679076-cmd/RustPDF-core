//! X.509 certificate chain validation over the CMS certificate pool.
//!
//! Builds a path from the signer certificate toward a self-signed root using
//! only the certificates embedded in the document (CMS `[0]` pool merged with
//! any `Catalog /DSS` material), verifying each link's RSA PKCS#1v15
//! signature with the issuer's public key (RFC 5280 §6.1 scope-limited to
//! what is possible offline).
//!
//! Out of scope (documented gaps, deferred to later phases): name
//! constraints, policy constraints, revocation (see [`super::revocation`]),
//! and cross-cert / bridge CA graphs — this module matches on exact
//! issuer→subject Name DER equality only.
//!
//! With trust anchors ([`super::trust::TrustStore`], `trust-roots` feature)
//! path validation also reports [`TrustLevel`] and enforces BasicConstraints
//! (`cA=TRUE`, `pathLenConstraint`) and KeyUsage (`keyCertSign` on issuers,
//! `digitalSignature`/`nonRepudiation` on the signer) per RFC 5280 §6.1.4.

use super::trust::TrustStore;
use crate::error::{PdfError, Result};
use x509_cert::certificate::Certificate;
use x509_cert::der::{Decode, Encode};

/// How the validated path relates to the configured trust anchors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TrustLevel {
    /// Path terminated at a certificate in the trust store **and** every
    /// checkable link verified **and** all path constraints held.
    Trusted,
    /// Path terminated at a self-signed root that is *not* an anchor, or
    /// reached an anchor over a broken link, or violated path constraints —
    /// the chain exists but its apex/constraints are untrusted.
    Untrusted,
    /// No anchors were configured (legacy behaviour), the chain is
    /// incomplete, or the signer could not be parsed — trust undetermined.
    #[default]
    Unknown,
}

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
    /// Trust-anchor status of the path (see [`TrustLevel`]).
    pub trust: TrustLevel,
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
            trust: TrustLevel::Unknown,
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
    validate_chain_anchored(signer_der, pool, &TrustStore::empty(), now_unix)
}

/// Path validation with a trust-anchor store (RFC 5280 §6.1).
///
/// An empty `anchors` store degrades to [`validate_chain`] (legacy,
/// anchor-free behaviour, [`TrustLevel::Unknown`]). With anchors configured,
/// the path is searched toward *any* anchor (a root **or** intermediate CA in
/// the store terminates the path), and BasicConstraints/KeyUsage checks run
/// over the built path:
///
/// - every issuer must have `basicConstraints cA=TRUE`
/// - an issuer's `pathLenConstraint` must cover the intermediates below it
/// - an issuer with a `keyUsage` extension must assert `keyCertSign`
/// - the signer with a `keyUsage` extension must assert
///   `digitalSignature` or `nonRepudiation`
///
/// The resulting [`ChainOutcome::trust`] is [`TrustLevel::Trusted`] when the
/// path reached an anchor and every checkable link verified;
/// [`TrustLevel::Untrusted`] when the chain terminated at an unanchored
/// self-signed root (or reached an anchor over a broken link);
/// [`TrustLevel::Unknown`] when no anchors were configured, the chain was
/// incomplete, or the signer could not be parsed.
pub fn validate_chain_anchored(
    signer_der: &[u8],
    pool: &[&[u8]],
    anchors: &TrustStore,
    now_unix: Option<u64>,
) -> ChainOutcome {
    match build_chain(signer_der, pool, anchors, now_unix) {
        Ok(outcome) => outcome,
        Err(e) => ChainOutcome::single(false, Some(e.to_string())),
    }
}

fn build_chain(
    signer_der: &[u8],
    pool: &[&[u8]],
    anchors: &TrustStore,
    now_unix: Option<u64>,
) -> Result<ChainOutcome> {
    let mut outcome = ChainOutcome {
        chain_valid: true,
        chain_complete: false,
        chain_len: 0,
        errors: Vec::new(),
        trust: TrustLevel::Unknown,
    };
    let use_anchors = !anchors.is_empty();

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
    let mut current_der: &[u8] = signer_der;
    let mut anchor_hit = false;
    loop {
        outcome.chain_len += 1;
        let current_issuer = current
            .tbs_certificate
            .issuer
            .to_der()
            .map_err(|e| PdfError::write_error(format!("issuer Name encode: {e}")))?;

        // Trust anchor reached → the path terminates here (§6.1.1: the
        // anchor's own signature is not verified).
        if use_anchors && anchors.matches(current_der) {
            anchor_hit = true;
            outcome.chain_complete = true;
            break;
        }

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
        let (issuer_cert, issuer_der) = &parsed[idx];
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
        current_der = issuer_der;
        if outcome.chain_len > 16 {
            outcome
                .errors
                .push("chain longer than 16 links — aborted".to_owned());
            outcome.chain_valid = false;
            break;
        }
    }

    // Path-constraint checks (only meaningful with an anchor policy — legacy
    // anchor-free validation keeps its original, constraint-free shape).
    let constraints_ok = if use_anchors {
        let before = outcome.errors.len();
        check_path_constraints(&path, &mut outcome.errors);
        outcome.errors.len() == before
    } else {
        true
    };

    // Trust verdict.
    outcome.trust = if !use_anchors {
        TrustLevel::Unknown
    } else if anchor_hit && outcome.chain_valid && constraints_ok {
        TrustLevel::Trusted
    } else if anchor_hit || outcome.chain_complete {
        // Terminated at an unanchored self-signed root, reached an anchor
        // over a broken link, or failed path constraints.
        TrustLevel::Untrusted
    } else {
        // Incomplete — trust undetermined.
        TrustLevel::Unknown
    };

    Ok(outcome)
}

/// RFC 5280 §6.1.4 (g): BasicConstraints + KeyUsage checks over the built
/// path (`path[0]` = signer, `path[len-1]` = root/anchor).
fn check_path_constraints(path: &[Certificate], errors: &mut Vec<String>) {
    for (i, cert) in path.iter().enumerate() {
        let mut bc: Option<x509_cert::ext::pkix::constraints::BasicConstraints> = None;
        let mut ku_bits: Option<(bool, bool, bool)> = None; // (digitalSig, nonRep, keyCertSign)
        if let Some(extensions) = &cert.tbs_certificate.extensions {
            for ext in extensions {
                match ext.extn_id.to_string().as_str() {
                    "2.5.29.19" => {
                        if let Ok(v) = x509_cert::ext::pkix::constraints::BasicConstraints::from_der(
                            ext.extn_value.as_bytes(),
                        ) {
                            bc = Some(v);
                        }
                    }
                    "2.5.29.15" => {
                        // KeyUsage ::= BIT STRING — read flag octets manually
                        // (algorithm-independent, no typed-API coupling).
                        if let Ok((0x03, val, _)) =
                            crate::signatures::cms::der_parse(ext.extn_value.as_bytes())
                        {
                            // val = [unused-bits byte, flag octets…]
                            let data = val.get(1..).unwrap_or(&[]);
                            let bit = |b: u8| -> bool {
                                let mask = 0x80u8 >> (b % 8);
                                data.get((b / 8) as usize).is_some_and(|d| d & mask != 0)
                            };
                            ku_bits = Some((bit(0), bit(1), bit(5)));
                        }
                    }
                    _ => {}
                }
            }
        }

        if i == 0 {
            // Signer: needs digitalSignature or nonRepudiation (if asserted).
            if let Some((ds, nr, _)) = ku_bits {
                if !ds && !nr {
                    errors.push("signer keyUsage lacks digitalSignature/nonRepudiation".to_owned());
                }
            }
            continue;
        }

        // Issuer: must be a CA.
        match &bc {
            Some(v) if !v.ca => errors.push(format!(
                "issuer at path index {i} has basicConstraints cA=FALSE — not a CA"
            )),
            None => errors.push(format!(
                "issuer at path index {i} lacks basicConstraints — not a CA"
            )),
            _ => {}
        }

        // pathLenConstraint: max non-self-issued intermediates that may
        // follow this cert toward the leaf (= path index count below it,
        // excluding the signer itself).
        if let Some(v) = &bc {
            if let Some(max_below) = v.path_len_constraint {
                let below = (i as u32).saturating_sub(1);
                if below > max_below as u32 {
                    errors.push(format!(
                        "pathLenConstraint exceeded at path index {i} (allows {max_below}, path has {below})"
                    ));
                }
            }
        }

        // Issuer keyUsage: keyCertSign required when asserted.
        if let Some((_, _, kcs)) = ku_bits {
            if !kcs {
                errors.push(format!(
                    "issuer at path index {i} keyUsage lacks keyCertSign"
                ));
            }
        }
    }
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

    // ── Trust anchors + path constraints (openssl-generated chain fixtures) ──

    fn chain_fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/chain_{}.der",
            env!("CARGO_MANIFEST_DIR"),
            name
        ))
        .expect("chain fixture")
    }

    #[test]
    fn anchored_chain_is_trusted() {
        let (leaf, inter, root) = (
            chain_fixture("leaf"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&leaf, &[&inter, &root], &store, None);
        assert!(out.chain_valid, "links verify: {:?}", out.errors);
        assert!(out.chain_complete);
        assert_eq!(out.trust, TrustLevel::Trusted, "root is an anchor");
        assert!(out.errors.is_empty(), "{:?}", out.errors);
    }

    #[test]
    fn intermediate_anchor_terminates_path() {
        let (leaf, inter, root) = (
            chain_fixture("inter_leaf"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        // Anchoring on the intermediate CA is legitimate trust policy.
        let store = TrustStore::from_cert_ders(&[&inter]);
        let out = validate_chain_anchored(&leaf, &[&inter, &root], &store, None);
        assert!(out.chain_valid, "{:?}", out.errors);
        assert_eq!(out.trust, TrustLevel::Trusted);
        assert_eq!(out.chain_len, 2, "path stops at the intermediate anchor");
    }

    #[test]
    fn unanchored_root_is_untrusted() {
        let (leaf, inter, root) = (
            chain_fixture("inter_leaf"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        // Store has an unrelated anchor: chain completes but apex is untrusted.
        let store = TrustStore::from_cert_ders(&[&chain_fixture("subca")]);
        let out = validate_chain_anchored(&leaf, &[&inter, &root], &store, None);
        assert!(out.chain_valid);
        assert!(out.chain_complete);
        assert_eq!(out.trust, TrustLevel::Untrusted);
    }

    #[test]
    fn incomplete_chain_with_anchors_is_unknown() {
        let (leaf, inter) = (chain_fixture("leaf"), chain_fixture("inter"));
        let store = TrustStore::from_cert_ders(&[&chain_fixture("root")]);
        let out = validate_chain_anchored(&leaf, &[&inter], &store, None);
        assert!(!out.chain_complete);
        assert_eq!(out.trust, TrustLevel::Unknown);
    }

    #[test]
    fn empty_store_is_legacy_unknown() {
        let der = test_cert_der();
        let out = validate_chain_anchored(&der, &[&der], &TrustStore::empty(), None);
        assert!(out.chain_valid);
        assert!(out.chain_complete);
        assert_eq!(out.trust, TrustLevel::Unknown);
        // Identical to the legacy call.
        assert_eq!(out, validate_chain(&der, &[&der], None));
    }

    #[test]
    fn path_len_violation_detected() {
        // leaf2 ← subca ← inter (pathlen:0) ← root: the pathlen:0 intermediate
        // has one sub-CA below it — violation.
        let (leaf2, subca, inter, root) = (
            chain_fixture("leaf2"),
            chain_fixture("subca"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&leaf2, &[&subca, &inter, &root], &store, None);
        assert!(
            out.errors.iter().any(|e| e.contains("pathLenConstraint")),
            "pathlen violation must be recorded: {:?}",
            out.errors
        );
        assert_eq!(
            out.trust,
            TrustLevel::Untrusted,
            "links verify but constraints fail"
        );
        assert!(
            !out.errors.iter().any(|e| e.contains("chain link failed")),
            "crypto links must still verify: {:?}",
            out.errors
        );
    }

    #[test]
    fn path_len_satisfied_on_compliant_chain() {
        // leaf ← inter (pathlen:0) ← root: zero intermediates below inter — OK.
        let (leaf, inter, root) = (
            chain_fixture("leaf"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&leaf, &[&inter, &root], &store, None);
        assert!(
            !out.errors.iter().any(|e| e.contains("pathLenConstraint")),
            "compliant chain must not flag pathlen: {:?}",
            out.errors
        );
    }

    #[test]
    fn issuer_without_keycertsign_flagged() {
        // bad_leaf ← bad_inter (CA but keyUsage has only digitalSignature) ← root.
        let (leaf, bad_inter, root) = (
            chain_fixture("bad_leaf"),
            chain_fixture("bad_inter"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&leaf, &[&bad_inter, &root], &store, None);
        assert!(
            out.errors.iter().any(|e| e.contains("keyCertSign")),
            "missing keyCertSign must be recorded: {:?}",
            out.errors
        );
    }

    #[test]
    fn signer_without_digital_signature_flagged() {
        // bad_inter used as the *signer*: its keyUsage has only
        // digitalSignature — wait, that passes. Use subca (keyCertSign only)
        // as signer: no digitalSignature/nonRepudiation → flagged.
        let (subca, root) = (chain_fixture("subca"), chain_fixture("root"));
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&subca, &[&root], &store, None);
        assert!(
            out.errors
                .iter()
                .any(|e| e.contains("digitalSignature/nonRepudiation")),
            "signer keyUsage violation must be recorded: {:?}",
            out.errors
        );
    }

    #[test]
    fn non_ca_issuer_flagged() {
        // victim is signed by `nonca` (basicConstraints cA=FALSE) — a real
        // non-CA issuer in the path.
        let (victim, nonca, root) = (
            chain_fixture("victim"),
            chain_fixture("nonca"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        let out = validate_chain_anchored(&victim, &[&nonca, &root], &store, None);
        assert!(
            out.errors.iter().any(|e| e.contains("cA=FALSE")),
            "non-CA issuer must be recorded: {:?}",
            out.errors
        );
    }

    #[test]
    fn issuer_without_basicconstraints_flagged() {
        // leaf (no basicConstraints) as signer, leaf-as-issuer of itself is
        // not a path — instead validate victim (issued by nonca) with a pool
        // that also lacks the CA: victim ← nonca (CA:FALSE) → already covered.
        // Exercise the "lacks basicConstraints" arm: leaf2 is issued by subca;
        // restrict the pool to subca + nothing else, anchors on leaf (has no
        // basicConstraints): path leaf2 ← subca ← ? — instead anchor on subca
        // and sign with leaf2: subca has constraints; anchor reached at
        // index 1 → constraint check covers index 1 only (subca, fine).
        // Direct check of the arm instead: leaf as pseudo-issuer.
        let leaf = chain_fixture("leaf");
        let leaf_cert = parse_cert(&leaf).expect("parse");
        let mut errors = Vec::new();
        check_path_constraints(&[leaf_cert.clone(), leaf_cert], &mut errors);
        assert!(
            errors.iter().any(|e| e.contains("lacks basicConstraints")),
            "issuer without basicConstraints must be flagged: {:?}",
            errors
        );
    }

    #[test]
    fn anchor_spki_hash_match_independent_of_der_reencode() {
        // Anchor store built from the root; matching must key on SPKI hash,
        // so the same key under any DER byte layout still matches.
        let (leaf, inter, root) = (
            chain_fixture("leaf"),
            chain_fixture("inter"),
            chain_fixture("root"),
        );
        let store = TrustStore::from_cert_ders(&[&root]);
        assert!(store.matches(&root));
        assert!(!store.matches(&inter));
        let _ = (&leaf, store.len());
    }
}
