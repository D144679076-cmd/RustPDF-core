//! Offline revocation checking: X.509 CRLs (RFC 5280) and OCSP responses
//! (RFC 6960) embedded in the document (CMS `[1]` pool and/or `Catalog /DSS`).
//!
//! Scope (plan §7, offline-only milestone): parse + cryptographically verify
//! the revocation object's own signature (RSA PKCS#1v15) with an issuer or
//! responder certificate from the embedded pool, then look the signer up.
//! **No network fetch** (CRL distribution points, OCSP GET/POST) and no
//! freshness policy beyond optional `now_unix` nextUpdate/producedAt checks —
//! deferred work.
//!
//! SHA-1 is accepted for `CertID` hashes (RFC 6960 §4.1.1 mandates SHA-1 for
//! the standard algorithm) but rejected for *signature* algorithms.

use crate::error::{PdfError, Result};
use x509_cert::crl::CertificateList;
use x509_cert::der::Decode;

/// Outcome of consulting the embedded revocation material for one signer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevocationStatus {
    /// A signature-verified CRL or OCSP response covers the signer and says
    /// the certificate is not revoked (CRL: not listed; OCSP: `good`).
    Good,
    /// A signature-verified CRL or OCSP response lists the certificate as
    /// revoked.
    Revoked,
    /// No usable material, or the material did not verify, or nothing covers
    /// the signer. This is the default and is *not* a positive assertion.
    Unknown,
}

/// One parsed OCSP `SingleResponse` (RFC 6960 §4.2.1).
#[derive(Debug, Clone)]
pub struct SingleOcspResponse {
    /// `issuerNameHash` — hash of the issuer's Name DER.
    pub issuer_name_hash: Vec<u8>,
    /// `issuerKeyHash` — hash of the issuer's SPKI subjectPublicKey bits.
    pub issuer_key_hash: Vec<u8>,
    /// Serial number (big-endian magnitude, no leading zero).
    pub serial: Vec<u8>,
    /// Cert status per RFC 6960: `good`, `revoked`, `unknown`.
    pub status: OcspCertStatus,
    /// `producedAt` from the ResponseData (Unix seconds, when parseable).
    pub produced_at: Option<u64>,
}

/// OCSP `CertStatus` choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcspCertStatus {
    /// `[0] IMPLICIT NULL`
    Good,
    /// `[1] IMPLICIT RevokedInfo`
    Revoked,
    /// `[2] IMPLICIT UnknownInfo`
    Unknown,
}

// ── CRL ───────────────────────────────────────────────────────────────────────

/// Parse a CRL and check the signer's serial against it.
///
/// The CRL's own RSA signature is verified with `crl_ders`-adjacent issuer
/// certs from `pool` (issuer Name match). Returns `None` when the CRL is
/// unparseable (e.g. x509-cert requires the v2 version field; v1 CRLs are
/// tolerated as "unknown material" with a warning), or its signature does
/// not verify, or it does not cover the signer's issuer.
pub fn check_crl_for(
    signer: &x509_cert::certificate::Certificate,
    crl_der: &[u8],
    pool: &[&[u8]],
    now_unix: Option<u64>,
) -> Result<Option<RevocationStatus>> {
    let Ok(list) = CertificateList::from_der(crl_der) else {
        log::debug!("CRL unparseable (v1 CRL or malformed) — treated as no material");
        return Ok(None);
    };

    // The CRL must be issued by the signer's issuer (Name DER equality) to
    // say anything about the signer.
    let crl_issuer = x509_cert::der::Encode::to_der(&list.tbs_cert_list.issuer)
        .map_err(|e| PdfError::write_error(format!("CRL issuer encode: {e}")))?;
    let signer_issuer = x509_cert::der::Encode::to_der(&signer.tbs_certificate.issuer)
        .map_err(|e| PdfError::write_error(format!("cert issuer encode: {e}")))?;
    if crl_issuer != signer_issuer {
        return Ok(None); // unrelated CRL — not evidence either way
    }

    // Verify the CRL's signature with an issuer cert from the pool.
    if !verify_crl_signature(&list, pool)? {
        log::debug!("CRL signature did not verify against pool — treated as no material");
        return Ok(None);
    }

    // Freshness (optional — caller-supplied clock).
    if let Some(now) = now_unix {
        if let Some(next) = list.tbs_cert_list.next_update {
            if now > next.to_unix_duration().as_secs() {
                log::debug!("CRL nextUpdate passed — status may be stale");
            }
        }
    }

    // Serial lookup: compare magnitudes (SerialNumber stores magnitude bytes).
    let signer_serial = signer.tbs_certificate.serial_number.as_bytes();
    let listed = list
        .tbs_cert_list
        .revoked_certificates
        .as_ref()
        .map(|revoked| {
            revoked
                .iter()
                .any(|rc| rc.serial_number.as_bytes() == signer_serial)
        })
        .unwrap_or(false);

    Ok(Some(if listed {
        RevocationStatus::Revoked
    } else {
        RevocationStatus::Good
    }))
}

/// Verify the CRL signature: RSA PKCS#1v15 over `TBSCertList` with a pool
/// certificate whose subject Name matches the CRL issuer.
fn verify_crl_signature(list: &CertificateList, pool: &[&[u8]]) -> Result<bool> {
    use x509_cert::der::Encode;
    let crl_issuer = list
        .tbs_cert_list
        .issuer
        .to_der()
        .map_err(|e| PdfError::write_error(format!("CRL issuer encode: {e}")))?;

    let digest_oid = list.signature_algorithm.oid.to_string();
    for der in pool {
        let Ok(cert) = x509_cert::certificate::Certificate::from_der(der) else {
            continue;
        };
        let subject = cert
            .tbs_certificate
            .subject
            .to_der()
            .map_err(|e| PdfError::write_error(format!("cert subject encode: {e}")))?;
        if subject != crl_issuer {
            continue;
        }
        let tbs_der = list
            .tbs_cert_list
            .to_der()
            .map_err(|e| PdfError::write_error(format!("TBSCertList encode: {e}")))?;
        let spki_der = cert
            .tbs_certificate
            .subject_public_key_info
            .to_der()
            .map_err(|e| PdfError::write_error(format!("SPKI encode: {e}")))?;
        use rsa::pkcs8::DecodePublicKey;
        let Ok(pub_key) = rsa::RsaPublicKey::from_public_key_der(&spki_der) else {
            continue;
        };
        let Some(sig_bytes) = list.signature.as_bytes() else {
            return Ok(false);
        };
        let Ok(sig) = rsa::pkcs1v15::Signature::try_from(sig_bytes) else {
            continue;
        };
        use rsa::pkcs1v15::VerifyingKey;
        use rsa::signature::Verifier;
        let verified = match digest_oid.as_str() {
            "1.2.840.113549.1.1.11" => {
                VerifyingKey::<sha2::Sha256>::new(pub_key).verify(&tbs_der, &sig)
            }
            "1.2.840.113549.1.1.12" => {
                VerifyingKey::<sha2::Sha384>::new(pub_key).verify(&tbs_der, &sig)
            }
            "1.2.840.113549.1.1.13" => {
                VerifyingKey::<sha2::Sha512>::new(pub_key).verify(&tbs_der, &sig)
            }
            "1.2.840.113549.1.1.5" => {
                log::debug!("CRL signed with deprecated SHA-1 — rejected");
                continue;
            }
            _ => continue,
        };
        if verified.is_ok() {
            return Ok(true);
        }
    }
    Ok(false)
}

// ── OCSP (RFC 6960) ───────────────────────────────────────────────────────────

/// Extract the `BasicOCSPResponse` DER (the `response` OCTET STRING value)
/// from a complete `OCSPResponse` envelope.
///
/// Returns `Ok(None)` when the envelope is well-formed but carries a non-
/// basic response type (nothing to parse), or a non-success `responseStatus`.
pub fn extract_basic_response(ocsp_der: &[u8]) -> Result<Option<Vec<u8>>> {
    use crate::signatures::cms::der_parse;

    // OCSPResponse ::= SEQUENCE { responseStatus ENUMERATED, [0] responseBytes }
    let (tag, body, _) =
        der_parse(ocsp_der).map_err(|e| PdfError::write_error(format!("OCSP response: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("OCSP: not a SEQUENCE"));
    }
    let (st_tag, st_val, rest) =
        der_parse(body).map_err(|e| PdfError::write_error(format!("OCSP status: {e}")))?;
    if st_tag != 0x0a || st_val.is_empty() {
        return Err(PdfError::write_error("OCSP: missing responseStatus"));
    }
    if st_val[0] != 0 {
        // 1=malformedRequest … 6=unauthorized — no per-cert information.
        log::debug!("OCSP responseStatus={} — no cert info", st_val[0]);
        return Ok(None);
    }
    let (rb_tag, rb_val, _) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("OCSP responseBytes: {e}")))?;
    if rb_tag != 0xa0 {
        return Err(PdfError::write_error("OCSP: missing [0] responseBytes"));
    }
    // responseBytes ::= SEQUENCE { responseType OID, response OCTET STRING }
    let (tag, rb_body, _) = der_parse(rb_val)
        .map_err(|e| PdfError::write_error(format!("OCSP responseBytes seq: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("OCSP: responseBytes not a SEQUENCE"));
    }
    let (tag, rt_oid, rest) =
        der_parse(rb_body).map_err(|e| PdfError::write_error(format!("OCSP responseType: {e}")))?;
    if tag != 0x06 {
        return Err(PdfError::write_error("OCSP: missing responseType OID"));
    }
    // id-pkix-ocsp-basic DER content: 1.3.6.1.5.5.7.48.1.1
    const OID_BASIC: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01];
    if rt_oid != OID_BASIC {
        log::debug!("OCSP responseType not basic — unsupported");
        return Ok(None);
    }
    let (tag, resp_val, _) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("OCSP response: {e}")))?;
    if tag != 0x04 {
        return Err(PdfError::write_error("OCSP: response not OCTET STRING"));
    }
    Ok(Some(resp_val.to_vec()))
}

/// Parse a `BasicOCSPResponse` DER (the value extracted by
/// [`extract_basic_response`]) into its `SingleResponse` entries.
pub fn parse_ocsp_response(basic_der: &[u8]) -> Result<Vec<SingleOcspResponse>> {
    use crate::signatures::cms::der_parse;

    // BasicOCSPResponse ::= SEQUENCE { tbsResponseData, sigAlg, signature,
    //                                [0] EXPLICIT certs OPTIONAL }
    let (tag, basic_body, _) = der_parse(basic_der)
        .map_err(|e| PdfError::write_error(format!("BasicOCSPResponse: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("BasicOCSPResponse: not a SEQUENCE"));
    }
    let (tag, rd_tlv, _rest) = der_parse(basic_body)
        .map_err(|e| PdfError::write_error(format!("tbsResponseData: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("tbsResponseData: not a SEQUENCE"));
    }
    // ResponseData ::= [0] version?, responderID (CHOICE [1]/[2]), producedAt,
    //                  responses SET, [1] responseExtensions?
    let mut cur = rd_tlv;
    // Optional [0] EXPLICIT version.
    if matches!(cur.first(), Some(&0xa0)) {
        let (_, _, r) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("RD version: {e}")))?;
        cur = r;
    }
    // responderID: [1] byName or [2] byKey (EXPLICIT).
    let (rid_tag, _, rest) =
        der_parse(cur).map_err(|e| PdfError::write_error(format!("responderID: {e}")))?;
    if rid_tag != 0xa1 && rid_tag != 0xa2 {
        return Err(PdfError::write_error("OCSP: missing responderID"));
    }
    cur = rest;
    // producedAt GeneralizedTime.
    let (pa_tag, pa_val, rest) =
        der_parse(cur).map_err(|e| PdfError::write_error(format!("producedAt: {e}")))?;
    let produced_at = if pa_tag == 0x18 {
        std::str::from_utf8(pa_val)
            .ok()
            .and_then(parse_generalized_time)
    } else {
        None
    };
    cur = rest;
    // responses SET OF SingleResponse.
    let (tag, responses_body, _) =
        der_parse(cur).map_err(|e| PdfError::write_error(format!("responses: {e}")))?;
    if tag != 0x31 {
        return Err(PdfError::write_error("OCSP: responses not a SET"));
    }

    let mut out = Vec::new();
    let mut s = responses_body;
    while !s.is_empty() {
        let (tag, single_val, r) =
            der_parse(s).map_err(|e| PdfError::write_error(format!("SingleResponse: {e}")))?;
        s = r;
        if tag != 0x30 {
            continue;
        }
        out.push(parse_single_response(single_val, produced_at)?);
    }
    Ok(out)
}

/// Parse one `SingleResponse` value: certID, certStatus, thisUpdate, …
fn parse_single_response(val: &[u8], produced_at: Option<u64>) -> Result<SingleOcspResponse> {
    use crate::signatures::cms::der_parse;

    // certID ::= SEQUENCE { hashAlgorithm, issuerNameHash, issuerKeyHash, serialNumber }
    let (tag, cid_val, rest) =
        der_parse(val).map_err(|e| PdfError::write_error(format!("certID: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("certID: not a SEQUENCE"));
    }
    let mut c = cid_val; // content: AlgId TLV, nameHash, keyHash, serial
                         // hashAlgorithm AlgorithmIdentifier (skipped — hash compared by value).
    let (_, _, r) = der_parse(c).map_err(|e| PdfError::write_error(format!("certID alg: {e}")))?;
    c = r;
    let (t, name_hash, r) =
        der_parse(c).map_err(|e| PdfError::write_error(format!("nameHash: {e}")))?;
    if t != 0x04 {
        return Err(PdfError::write_error("issuerNameHash not OCTET STRING"));
    }
    c = r;
    let (t, key_hash, r) =
        der_parse(c).map_err(|e| PdfError::write_error(format!("keyHash: {e}")))?;
    if t != 0x04 {
        return Err(PdfError::write_error("issuerKeyHash not OCTET STRING"));
    }
    c = r;
    let (t, serial_val, _) =
        der_parse(c).map_err(|e| PdfError::write_error(format!("serial: {e}")))?;
    if t != 0x02 {
        return Err(PdfError::write_error("serialNumber not INTEGER"));
    }
    let serial = strip_leading_zero(serial_val);

    // certStatus CHOICE: [0] good, [1] revoked, [2] unknown (IMPLICIT).
    let (st_tag, _, _rest) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("certStatus: {e}")))?;
    let status = match st_tag {
        0x80 => OcspCertStatus::Good,
        0x81 => OcspCertStatus::Revoked,
        0x82 => OcspCertStatus::Unknown,
        // Real-world responders occasionally emit EXPLICIT-wrapped statuses.
        0xa0 => OcspCertStatus::Good,
        0xa1 => OcspCertStatus::Revoked,
        0xa2 => OcspCertStatus::Unknown,
        _ => return Err(PdfError::write_error("OCSP: unrecognized certStatus")),
    };

    Ok(SingleOcspResponse {
        issuer_name_hash: name_hash.to_vec(),
        issuer_key_hash: key_hash.to_vec(),
        serial,
        status,
        produced_at,
    })
}

/// Verify an OCSP response's own signature over `tbsResponseData`.
///
/// Locates the responder certificate inside the `BasicOCSPResponse` `[0]`
/// certs block (or falls back to `pool`), RSA-verifies, and returns whether
/// at least one candidate verified. Uses raw extents: the `tbsResponseData`
/// TLV that `parse_ocsp_response` walked is passed in via `basic_der`.
pub fn verify_ocsp_signature(basic_der: &[u8], pool: &[&[u8]]) -> Result<bool> {
    use crate::signatures::cms::der_parse;
    use x509_cert::der::Encode;

    let (tag, basic_body, _) = der_parse(basic_der)
        .map_err(|e| PdfError::write_error(format!("BasicOCSPResponse: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("BasicOCSPResponse: not a SEQUENCE"));
    }
    // tbsResponseData full TLV.
    let (tag, _rd_val, rest) = der_parse(basic_body)
        .map_err(|e| PdfError::write_error(format!("tbsResponseData: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("tbsResponseData: not a SEQUENCE"));
    }
    let rd_tlv_len = basic_body.len() - rest.len();
    let rd_tlv = &basic_body[..rd_tlv_len];
    // signatureAlgorithm SEQUENCE.
    let (tag, alg_val, rest) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("sigAlg: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("OCSP sigAlg: not a SEQUENCE"));
    }
    let (tag, oid_val, _) =
        der_parse(alg_val).map_err(|e| PdfError::write_error(format!("sigAlg OID: {e}")))?;
    if tag != 0x06 {
        return Err(PdfError::write_error("OCSP sigAlg: missing OID"));
    }
    let oid_str = der_oid_to_string(oid_val);
    // signature BIT STRING.
    let (tag, sig_val, rest) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("signature: {e}")))?;
    if tag != 0x03 {
        return Err(PdfError::write_error("OCSP signature: not a BIT STRING"));
    }
    let Some(sig_bits) = sig_val
        .first()
        .copied()
        .filter(|&u| u == 0)
        .map(|_| &sig_val[1..])
    else {
        return Ok(false);
    };
    let _ = rest; // optional [0] certs — see below

    // Responder certs: from the BasicOCSPResponse [0] block if present.
    let mut responder_certs: Vec<&[u8]> = Vec::new();
    let mut cur = rest;
    while !cur.is_empty() {
        let (tag, val, r) = match der_parse(cur) {
            Ok(v) => v,
            Err(_) => break,
        };
        cur = r;
        if tag == 0xa0 {
            // [0] EXPLICIT { SET OF Certificate }
            if let Ok((0x31, set_body, _)) = der_parse(val) {
                let mut s = set_body;
                while !s.is_empty() {
                    let (t, _v, rr) = match der_parse(s) {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    // Extent BEFORE advancing — after `s = rr` the slice is empty.
                    let cert_tlv = &s[..s.len() - rr.len()];
                    s = rr;
                    if t == 0x30 {
                        responder_certs.push(cert_tlv);
                    }
                }
            }
        }
    }
    responder_certs.extend_from_slice(pool);

    let mut any_parsed = false;
    for der in &responder_certs {
        let Ok(cert) = x509_cert::certificate::Certificate::from_der(der) else {
            continue;
        };
        any_parsed = true;
        let spki_der = match cert.tbs_certificate.subject_public_key_info.to_der() {
            Ok(d) => d,
            Err(_) => continue,
        };
        use rsa::pkcs8::DecodePublicKey;
        let Ok(pub_key) = rsa::RsaPublicKey::from_public_key_der(&spki_der) else {
            continue;
        };
        let Ok(sig) = rsa::pkcs1v15::Signature::try_from(sig_bits) else {
            continue;
        };
        use rsa::pkcs1v15::VerifyingKey;
        use rsa::signature::Verifier;
        let verified = match oid_str.as_str() {
            "1.2.840.113549.1.1.11" => {
                VerifyingKey::<sha2::Sha256>::new(pub_key).verify(rd_tlv, &sig)
            }
            "1.2.840.113549.1.1.12" => {
                VerifyingKey::<sha2::Sha384>::new(pub_key).verify(rd_tlv, &sig)
            }
            "1.2.840.113549.1.1.13" => {
                VerifyingKey::<sha2::Sha512>::new(pub_key).verify(rd_tlv, &sig)
            }
            "1.2.840.113549.1.1.5" => {
                log::debug!("OCSP response signed with deprecated SHA-1 — rejected");
                continue;
            }
            _ => continue,
        };
        if verified.is_ok() {
            return Ok(true);
        }
    }
    if !any_parsed {
        log::debug!("no parseable responder certificate — OCSP signature unchecked");
    }
    Ok(false)
}

/// Check the signer against parsed OCSP responses.
///
/// `signer_issuer_name_hash` / `signer_issuer_key_hash` — precomputed hashes
/// of the signer's issuer Name DER and SPKI key bits under the certID
/// algorithm the response used (SHA-1 or SHA-256); pass both variants and the
/// match is attempted against whichever the response carries.
pub fn check_ocsp_for(
    ocsp_responses: &[SingleOcspResponse],
    signer_serial: &[u8],
    signer_sha1_name_hash: &[u8],
    signer_sha1_key_hash: &[u8],
    signer_sha256_name_hash: &[u8],
    signer_sha256_key_hash: &[u8],
) -> RevocationStatus {
    for resp in ocsp_responses {
        let serial_match = resp.serial == signer_serial;
        let id_match = (resp.issuer_name_hash == signer_sha1_name_hash
            && resp.issuer_key_hash == signer_sha1_key_hash)
            || (resp.issuer_name_hash == signer_sha256_name_hash
                && resp.issuer_key_hash == signer_sha256_key_hash);
        if !serial_match || !id_match {
            continue; // covers some other certificate
        }
        return match resp.status {
            OcspCertStatus::Good => RevocationStatus::Good,
            OcspCertStatus::Revoked => RevocationStatus::Revoked,
            OcspCertStatus::Unknown => RevocationStatus::Unknown,
        };
    }
    RevocationStatus::Unknown
}

/// Convenience: compute the SHA-1 certID hashes for a certificate.
///
/// Returns `(issuerNameHash, issuerKeyHash)` per SHA-1 — the algorithm
/// real-world responders use. Per RFC 6960 §4.1.1 the `issuerNameHash` is
/// the hash of the issuer's Name DER and the `issuerKeyHash` the hash of the
/// **issuer's** SPKI `subjectPublicKey` BIT STRING *contents* (unused-bits
/// byte excluded) — pass the certificate's actual issuer (for self-signed
/// certs, the certificate itself).
pub fn sha1_certid_hashes(
    cert: &x509_cert::certificate::Certificate,
    issuer: &x509_cert::certificate::Certificate,
) -> Result<(Vec<u8>, Vec<u8>)> {
    use sha1::{Digest, Sha1};
    use x509_cert::der::Encode;
    let name_hash = Sha1::digest(
        cert.tbs_certificate
            .issuer
            .to_der()
            .map_err(|e| PdfError::write_error(format!("issuer Name encode: {e}")))?,
    )
    .to_vec();
    let spki_bits = &issuer
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key;
    let key_hash = Sha1::digest(spki_bits.as_bytes().unwrap_or_default()).to_vec();
    Ok((name_hash, key_hash))
}

/// SHA-256 variant of [`sha1_certid_hashes`] — `(issuerNameHash,
/// issuerKeyHash)` as some modern responders use.
pub fn sha256_certid_hashes(
    cert: &x509_cert::certificate::Certificate,
    issuer: &x509_cert::certificate::Certificate,
) -> Result<(Vec<u8>, Vec<u8>)> {
    use sha2::Digest;
    use x509_cert::der::Encode;
    let name_hash = sha2::Sha256::digest(
        cert.tbs_certificate
            .issuer
            .to_der()
            .map_err(|e| PdfError::write_error(format!("issuer Name encode: {e}")))?,
    )
    .to_vec();
    let spki_bits = &issuer
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key;
    let mut key_hash = [0u8; 32];
    key_hash.copy_from_slice(&sha2::Sha256::digest(
        spki_bits.as_bytes().unwrap_or_default(),
    ));
    Ok((name_hash, key_hash.to_vec()))
}

// ── RFC 3161 timestamp token integrity ────────────────────────────────────────

/// Offline integrity check of an embedded RFC 3161 `TimeStampToken`.
///
/// The token is itself a CMS `SignedData` whose eContent is the `TSTInfo`.
/// Walks the token's SignedData, hashes the TSTInfo bytes with the signer's
/// `digestAlgorithm`, compares against the `messageDigest` signedAttr, and
/// RSA-verifies the signature against a TSA certificate embedded in the
/// token's own `[0]` pool.
///
/// Returns `(genTime, verified)` — `genTime` from the TSTInfo, `verified`
/// true only when the token's inner signature cryptographically checks out.
/// Nonce / messageImprint binding and TSA cert chain validation (the TSA cert
/// must chain to a trusted TSP) remain deferred.
pub fn verify_timestamp_token(token_der: &[u8]) -> Result<Option<(String, bool)>> {
    use crate::signatures::cms::{der_parse, der_set};

    // ContentInfo → [0] SignedData.
    let (tag, ci_val, _) =
        der_parse(token_der).map_err(|e| PdfError::write_error(format!("TST ContentInfo: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TST: not a ContentInfo SEQUENCE"));
    }
    let (_, _oid, ci_rest) =
        der_parse(ci_val).map_err(|e| PdfError::write_error(format!("TST contentType: {e}")))?;
    let (tag, ctx_val, _) =
        der_parse(ci_rest).map_err(|e| PdfError::write_error(format!("TST [0]: {e}")))?;
    if tag != 0xa0 {
        return Err(PdfError::write_error("TST: missing [0] content"));
    }
    let (tag, sd_val, _) =
        der_parse(ctx_val).map_err(|e| PdfError::write_error(format!("TST SignedData: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TST: SignedData not a SEQUENCE"));
    }
    let mut sd = sd_val;
    for what in ["version", "digestAlgorithms"] {
        let (_, _, rest) =
            der_parse(sd).map_err(|e| PdfError::write_error(format!("TST SD {what}: {e}")))?;
        sd = rest;
    }
    // encapContentInfo ::= SEQUENCE { eContentType OID, [0] eContent OCTET }
    let (tag, eci_val, _) =
        der_parse(sd).map_err(|e| PdfError::write_error(format!("TST encapContentInfo: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error(
            "TST: encapContentInfo not a SEQUENCE",
        ));
    }
    let (ct_tag, ct_oid, eci_rest) =
        der_parse(eci_val).map_err(|e| PdfError::write_error(format!("TST eContentType: {e}")))?;
    if ct_tag != 0x06 || ct_oid != super::cms::OID_CT_TST_INFO {
        return Ok(None);
    }
    let (tag, ec_val, _) =
        der_parse(eci_rest).map_err(|e| PdfError::write_error(format!("TST eContent: {e}")))?;
    if tag != 0xa0 {
        return Err(PdfError::write_error("TST: missing eContent"));
    }
    let (tag, tst_der, _) =
        der_parse(ec_val).map_err(|e| PdfError::write_error(format!("TST eContent inner: {e}")))?;
    if tag != 0x04 {
        return Err(PdfError::write_error("TST: eContent not an OCTET STRING"));
    }
    // tst_der = TSTInfo DER (full TLV).

    // signerInfos → first SignerInfo.
    let mut cur = sd;
    let mut signer_info_val: Option<&[u8]> = None;
    let mut cert_pool: Vec<Vec<u8>> = Vec::new();
    while !cur.is_empty() {
        let (tag, val, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TST SD fields: {e}")))?;
        cur = rest;
        match tag {
            0xa0 => collect_token_certs(val, &mut cert_pool)?,
            0x31 => {
                // signerInfos SET value = [SignerInfo TLV, …]. `si_body` after
                // the first parse IS the first SignerInfo's *content* — do not
                // re-parse (the old double-parse ate the version INTEGER and
                // mis-walked everything after it).
                if let Ok((0x30, si_body, _)) = der_parse(val) {
                    signer_info_val = Some(si_body);
                }
            }
            _ => {}
        }
    }
    let Some(si_val) = signer_info_val else {
        return Err(PdfError::write_error("TST: missing signerInfos"));
    };

    // SignerInfo walk: version, sid, digestAlgorithm, [0] signedAttrs, …
    let mut si = si_val;
    for what in ["version", "sid"] {
        let (_, _, rest) =
            der_parse(si).map_err(|e| PdfError::write_error(format!("TST SI {what}: {e}")))?;
        si = rest;
    }
    let (da_tag, da_val, rest) =
        der_parse(si).map_err(|e| PdfError::write_error(format!("TST SI digestAlgorithm: {e}")))?;
    if da_tag != 0x30 {
        return Err(PdfError::write_error(
            "TST SI: digestAlgorithm not SEQUENCE",
        ));
    }
    let (oid_tag, digest_oid, _) =
        der_parse(da_val).map_err(|e| PdfError::write_error(format!("TST SI digest OID: {e}")))?;
    if oid_tag != 0x06 {
        return Err(PdfError::write_error("TST SI: missing digest OID"));
    }
    let mut signed_attrs: Option<&[u8]> = None;
    let mut si_rest = rest;
    if matches!(si_rest.first(), Some(&0xa0)) {
        let (_, val, r) = der_parse(si_rest)
            .map_err(|e| PdfError::write_error(format!("TST SI signedAttrs: {e}")))?;
        signed_attrs = Some(val);
        si_rest = r;
    }
    let (sig_alg_tag, alg_val, rest) =
        der_parse(si_rest).map_err(|e| PdfError::write_error(format!("TST SI sigAlg: {e}")))?;
    if sig_alg_tag != 0x30 {
        return Err(PdfError::write_error("TST SI: sigAlg not SEQUENCE"));
    }
    let (oid_tag, sig_alg_oid, _) =
        der_parse(alg_val).map_err(|e| PdfError::write_error(format!("TST SI sigAlg OID: {e}")))?;
    if oid_tag != 0x06 {
        return Err(PdfError::write_error("TST SI: missing sigAlg OID"));
    }
    let (sig_tag, sig_val, _) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("TST SI signature: {e}")))?;
    if sig_tag != 0x04 {
        return Err(PdfError::write_error("TST SI: signature not OCTET STRING"));
    }
    let Some(attrs) = signed_attrs else {
        return Ok(None); // TSA tokens always carry signedAttrs; nothing to check
    };

    // messageDigest must equal hash(TSTInfo bytes) under digestAlgorithm.
    use sha2::{Digest, Sha256, Sha384, Sha512};
    let computed: Vec<u8> = match digest_oid {
        super::cms::OID_SHA256 => Sha256::digest(tst_der).to_vec(),
        super::cms::OID_SHA384 => Sha384::digest(tst_der).to_vec(),
        super::cms::OID_SHA512 => Sha512::digest(tst_der).to_vec(),
        super::cms::OID_SHA1 => {
            log::debug!("TST signed with deprecated SHA-1 — integrity not asserted");
            return Ok(None);
        }
        _ => return Ok(None),
    };
    let md = crate::signatures::cms_parse::find_message_digest_value(attrs)?;
    match md {
        Some(m) if m == computed => {}
        _ => {
            log::debug!("TST messageDigest mismatch — token integrity FAILED");
            return Ok(Some((String::new(), false)));
        }
    };

    // RSA-verify the signedAttrs SET with a TSA cert from the token pool.
    let signed_attrs_set = der_set(attrs);
    let sig_alg = der_oid_to_string(sig_alg_oid);
    for cert_der in &cert_pool {
        let Ok(cert) = x509_cert::certificate::Certificate::from_der(cert_der) else {
            continue;
        };
        let Ok(spki_der) =
            x509_cert::der::Encode::to_der(&cert.tbs_certificate.subject_public_key_info)
        else {
            continue;
        };
        use rsa::pkcs8::DecodePublicKey;
        let Ok(pub_key) = rsa::RsaPublicKey::from_public_key_der(&spki_der) else {
            continue;
        };
        let Ok(sig) = rsa::pkcs1v15::Signature::try_from(sig_val) else {
            continue;
        };
        use rsa::pkcs1v15::VerifyingKey;
        use rsa::signature::Verifier;
        let verified = match sig_alg.as_str() {
            "1.2.840.113549.1.1.11" => {
                VerifyingKey::<Sha256>::new(pub_key).verify(&signed_attrs_set, &sig)
            }
            "1.2.840.113549.1.1.12" => {
                VerifyingKey::<Sha384>::new(pub_key).verify(&signed_attrs_set, &sig)
            }
            "1.2.840.113549.1.1.13" => {
                VerifyingKey::<Sha512>::new(pub_key).verify(&signed_attrs_set, &sig)
            }
            _ => continue,
        };
        if verified.is_ok() {
            // genTime out of the TSTInfo (reuse the envelope walk via the
            // token ContentInfo we already hold).
            let gen = timestamp_gen_time_for_tst(tst_der)?;
            return Ok(Some((gen, true)));
        }
    }
    log::debug!("TST signature did not verify against token cert pool");
    Ok(Some((String::new(), false)))
}

/// genTime from a bare `TSTInfo` DER (shared walk with the envelope variant).
fn timestamp_gen_time_for_tst(tst_der: &[u8]) -> Result<String> {
    use crate::signatures::cms::der_parse;
    let (tag, tst_val, _) =
        der_parse(tst_der).map_err(|e| PdfError::write_error(format!("TSTInfo: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TSTInfo is not a SEQUENCE"));
    }
    let mut cur = tst_val;
    for what in ["version", "policy", "messageImprint", "serialNumber"] {
        let (_, _, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo {what}: {e}")))?;
        cur = rest;
    }
    let (gt_tag, gt_val, _) =
        der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo genTime: {e}")))?;
    if gt_tag == 0x18 || gt_tag == 0x17 {
        std::str::from_utf8(gt_val)
            .map(|s| s.to_owned())
            .map_err(|_| PdfError::write_error("TSTInfo genTime is not UTF-8"))
    } else {
        Err(PdfError::write_error("TSTInfo: no genTime"))
    }
}

/// Collect certificate DERs from a SignedData `[0]` block (both shapes).
fn collect_token_certs(ctx_val: &[u8], out: &mut Vec<Vec<u8>>) -> Result<()> {
    use crate::signatures::cms::der_parse;
    let mut cur = ctx_val;
    while !cur.is_empty() {
        let (tag, val, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TST certs: {e}")))?;
        cur = rest;
        match tag {
            0x31 => {
                let mut inner = val;
                while !inner.is_empty() {
                    let (it, _iv, ir) = der_parse(inner)
                        .map_err(|e| PdfError::write_error(format!("TST cert set: {e}")))?;
                    let itlv = &inner[..inner.len() - ir.len()];
                    inner = ir;
                    if it == 0x30 {
                        out.push(itlv.to_vec());
                    }
                }
            }
            0x30 => out.push(val.to_vec()),
            0xa0..=0xa3 => collect_token_certs(val, out)?,
            _ => {}
        }
    }
    Ok(())
}

// ── small helpers ─────────────────────────────────────────────────────────────

fn strip_leading_zero(bytes: &[u8]) -> Vec<u8> {
    let mut s = bytes.to_vec();
    while s.len() > 1 && s[0] == 0 {
        s.remove(0);
    }
    s
}

/// Decode "YYMMDDHHMMSSZ" (GeneralizedTime, RFC 6960 uses 4-digit years).
fn parse_generalized_time(s: &str) -> Option<u64> {
    if s.len() < 14 {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let mo: usize = s[4..6].parse().ok()?;
    let d: i64 = s[6..8].parse().ok()?;
    let h: i64 = s[8..10].parse().ok()?;
    let mi: i64 = s[10..12].parse().ok()?;
    let se: i64 = s[12..14].parse().ok()?;
    // Days-from-civil (proleptic Gregorian).
    let years = y - 1;
    let leap = |yy: i64| (yy % 4 == 0 && yy % 100 != 0) || yy % 400 == 0;
    let day_counts = [
        31u64,
        if leap(y) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let days = years * 365 + years / 4 - years / 100
        + years / 400
        + day_counts[..(mo - 1).min(11)]
            .iter()
            .map(|&v| v as i64)
            .sum::<i64>()
        + (d - 1);
    Some((days * 86_400 + h * 3600 + mi * 60 + se) as u64)
}

/// Decode an OID content-value to dotted-string (for signatureAlgorithm).
fn der_oid_to_string(oid_val: &[u8]) -> String {
    if oid_val.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let first = oid_val[0] as u32;
    parts.push(first / 40);
    parts.push(first % 40);
    let mut acc: u64 = 0;
    for &b in &oid_val[1..] {
        acc = (acc << 7) | (b & 0x7f) as u64;
        if b & 0x80 == 0 {
            parts.push(acc as u32);
            acc = 0;
        }
    }
    parts
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(".")
}
