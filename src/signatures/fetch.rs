//! AIA chasing: network fetch of OCSP responses (RFC 6960 POST) and CRLs
//! (RFC 5280 §4.2.1.13 distribution-point GET) keyed off the certificate's
//! Authority Information Access (§4.2.2.1) / CRL distribution point
//! extensions.
//!
//! Same design rule as [`super::tsp`]: all network I/O goes through the
//! injected [`HttpTransport`] — the core never opens sockets, so this stays
//! WASM-safe and the offline default is untouched.
//!
//! Fetched material is only trusted after the **same offline checks** as
//! embedded material — OCSP: the response's own RSA signature verifies (via
//! [`super::revocation::verify_ocsp_signature`]) *and* the response carries a
//! `SingleResponse` whose certID binds to (issuer, serial) — fails closed;
//! CRL: issuer match + signature verify via
//! [`super::revocation::check_crl_for`]. Nonce (RFC 8954) requested and its
//! echo enforced when set.
//!
//! Known limitation (documented, pre-existing in the offline path too):
//! responder *authorization* (RFC 6960 §4.2.2.2 — issuer-issued delegated
//! responder certs / `id-kp-OCSPSigning`) is not enforced; only signature
//! verification against the embedded responder cert or the issuer cert.

use super::tsp::HttpTransport;
use crate::error::{PdfError, Result};
use x509_cert::certificate::Certificate;
use x509_cert::der::Encode;

/// id-ad-ocsp 1.3.6.1.5.5.7.48.1.
const OID_AD_OCSP: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];
/// id-ad-caIssuers 1.3.6.1.5.5.7.48.2.
const OID_AD_CA_ISSUERS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];
/// id-pkix-ocsp-nonce 1.3.6.1.5.5.7.48.1.2 (RFC 8954).
const OID_OCSP_NONCE: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x02];
/// SHA-1 AlgorithmIdentifier content (OID 1.3.14.3.2.26 + NULL) for certIDs.
const SHA1_ALG_ID: &[u8] = &[
    0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00,
];

/// A fetched, verified OCSP response.
#[derive(Debug, Clone)]
pub struct FetchedOcsp {
    /// Full `OCSPResponse` envelope DER as received (DSS-cacheable).
    pub response_der: Vec<u8>,
    /// Status of the covering `SingleResponse` (signature-verified + bound).
    pub status: super::revocation::RevocationStatus,
}

// ── Extension extraction ─────────────────────────────────────────────────────

/// OCSP responder URLs from the cert's AIA extension (`id-ad-ocsp` URIs).
pub fn aia_ocsp_urls(cert: &Certificate) -> Result<Vec<String>> {
    aia_urls(cert, OID_AD_OCSP)
}

/// CA-issuer cert URLs from the cert's AIA extension (`id-ad-caIssuers`).
pub fn aia_ca_issuers_urls(cert: &Certificate) -> Result<Vec<String>> {
    aia_urls(cert, OID_AD_CA_ISSUERS)
}

fn aia_urls(cert: &Certificate, method: &[u8]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if let Some(extensions) = &cert.tbs_certificate.extensions {
        for ext in extensions {
            if ext.extn_id.to_string() != "1.3.6.1.5.5.7.1.1" {
                continue;
            }
            // AIA ::= SEQUENCE OF AccessDescription
            let (tag, body, _) = der_parse_ext(ext)?;
            if tag != 0x30 {
                continue;
            }
            let mut cur = body;
            while !cur.is_empty() {
                let (t, ad_val, rest) = match der_parse_ext_bytes(cur) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                cur = rest;
                if t != 0x30 {
                    continue;
                }
                // AccessDescription ::= SEQUENCE { accessMethod OID,
                //                                   accessLocation GeneralName }
                let (mt, m_oid, rest) = match der_parse_ext_bytes(ad_val) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                if mt != 0x06 || m_oid != method {
                    continue;
                }
                // GeneralName URI = [6] IMPLICIT IA5String (tag 0x86).
                let (gt, uri, _) = match der_parse_ext_bytes(rest) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                if gt == 0x86 {
                    if let Ok(s) = std::str::from_utf8(uri) {
                        out.push(s.to_owned());
                    }
                }
            }
        }
    }
    Ok(out)
}

/// CRL distribution point URLs from the cert's CRLDP extension.
pub fn crl_distribution_urls(cert: &Certificate) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if let Some(extensions) = &cert.tbs_certificate.extensions {
        for ext in extensions {
            if ext.extn_id.to_string() != "2.5.29.31" {
                continue;
            }
            // CRLDistributionPoints ::= SEQUENCE OF DistributionPoint
            let (tag, body, _) = der_parse_ext(ext)?;
            if tag != 0x30 {
                continue;
            }
            let mut cur = body;
            while !cur.is_empty() {
                let (t, dp_val, rest) = match der_parse_ext_bytes(cur) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                cur = rest;
                if t != 0x30 {
                    continue;
                }
                // DistributionPoint ::= SEQUENCE {
                //   distributionPoint [0] EXPLICIT (GeneralNames) OPTIONAL, … }
                let (dt, dp_name, _) = match der_parse_ext_bytes(dp_val) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                if dt != 0xa0 {
                    continue;
                }
                // [0] EXPLICIT wraps the DistributionPointName CHOICE:
                // fullName [0] IMPLICIT GeneralNames (tag lost, content =
                // GeneralName elements directly) — or a plain SEQ of them.
                let (st, names, _) = match der_parse_ext_bytes(dp_name) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let mut names_cur = if st == 0x30 {
                    names
                } else {
                    // IMPLICIT-tagged GeneralNames: content is the element list.
                    names
                };
                while !names_cur.is_empty() {
                    let (gt, uri, r) = match der_parse_ext_bytes(names_cur) {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    names_cur = r;
                    if gt == 0x86 {
                        if let Ok(s) = std::str::from_utf8(uri) {
                            out.push(s.to_owned());
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn der_parse_ext(ext: &x509_cert::ext::Extension) -> Result<(u8, &[u8], &[u8])> {
    crate::signatures::cms::der_parse(ext.extn_value.as_bytes())
        .map_err(|e| PdfError::write_error(format!("extension decode: {e}")))
}

fn der_parse_ext_bytes(data: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    crate::signatures::cms::der_parse(data)
        .map_err(|e| PdfError::write_error(format!("extension decode: {e}")))
}

/// Only `http://` / `https://` URLs are fetchable over [`HttpTransport`];
/// anything else (ldap://, file://, …) is a typed error before any I/O.
fn validate_http_url(url: &str) -> Result<()> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(PdfError::write_error(format!(
            "unsupported AIA/CRLDP URL scheme (only http/https fetchable): {url}"
        )));
    }
    Ok(())
}

// ── OCSP request building (RFC 6960 §4.1.1) ──────────────────────────────────

/// Build a DER `OCSPRequest` for `cert` with SHA-1 certIDs over its `issuer`.
///
/// `nonce` (RFC 8954) is embedded as a request extension when `Some`; the
/// response must then echo it (checked by [`fetch_ocsp`]).
pub fn build_ocsp_request(
    cert: &Certificate,
    issuer: &Certificate,
    nonce: Option<u64>,
) -> Result<Vec<u8>> {
    use crate::signatures::cms::{der_int_pos, der_octet, der_oid, der_seq, der_set, der_tlv};

    let (name_hash, key_hash) = super::revocation::sha1_certid_hashes(cert, issuer)?;
    let serial = cert.tbs_certificate.serial_number.as_bytes();

    // CertID ::= SEQUENCE { hashAlgorithm, issuerNameHash, issuerKeyHash,
    //                       serialNumber }
    let mut cert_id = SHA1_ALG_ID.to_vec();
    cert_id.extend(der_octet(&name_hash));
    cert_id.extend(der_octet(&key_hash));
    cert_id.extend(der_int_pos(serial));
    let cert_id = der_seq(&cert_id);

    let request = der_seq(&cert_id);
    let requests = der_seq(&request); // SEQUENCE OF Request
    let mut tbs_req = requests;
    if let Some(n) = nonce {
        // [2] EXPLICIT requestExtensions: Extensions SEQ OF Extension {
        //   OID nonce, OCTET { [1] EXPLICIT INTEGER } } (RFC 8954).
        let nonce_val = {
            let int = crate::signatures::cms::der_int_pos(&n.to_be_bytes());
            der_tlv(0xa1, &int) // [1] EXPLICIT INTEGER
        };
        let extension = {
            let mut c = der_oid(OID_OCSP_NONCE);
            c.extend(der_octet(&nonce_val));
            der_seq(&c)
        };
        let extensions = der_seq(&extension);
        let exts = der_set(&extensions);
        tbs_req.extend(der_tlv(0xa2, &exts));
    }
    let tbs_request = der_seq(&tbs_req);

    // OCSPRequest ::= SEQUENCE { tbsRequest, [0] optionalSignature? }
    Ok(der_seq(&tbs_request))
}

/// Nonce echo from a `BasicOCSPResponse`'s `responseExtensions`, if present.
fn response_nonce(basic_der: &[u8]) -> Result<Option<u64>> {
    use crate::signatures::cms::der_parse;

    let (tag, body, _) = der_parse(basic_der)
        .map_err(|e| PdfError::write_error(format!("BasicOCSPResponse: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("BasicOCSPResponse: not a SEQUENCE"));
    }
    // basic content = [tbsResponseData TLV, sigAlg, signature, [0] certs?]
    let (rd_tag, rd_val, _) =
        der_parse(body).map_err(|e| PdfError::write_error(format!("tbsResponseData: {e}")))?;
    if rd_tag != 0x30 {
        return Err(PdfError::write_error("tbsResponseData: not a SEQUENCE"));
    }
    // ResponseData content: [0] version?, responderID, producedAt,
    // responses, [1] responseExtensions?
    let mut fields = rd_val;
    // optional [0] version
    if matches!(fields.first(), Some(&0xa0)) {
        let (_, _, r) =
            der_parse(fields).map_err(|e| PdfError::write_error(format!("RD version: {e}")))?;
        fields = r;
    }
    // responderID
    let (_, _, r) =
        der_parse(fields).map_err(|e| PdfError::write_error(format!("responderID: {e}")))?;
    fields = r;
    // producedAt
    let (_, _, r) =
        der_parse(fields).map_err(|e| PdfError::write_error(format!("producedAt: {e}")))?;
    fields = r;
    // responses SET
    let (_, _, r) =
        der_parse(fields).map_err(|e| PdfError::write_error(format!("responses: {e}")))?;
    fields = r;
    // optional [1] responseExtensions
    if fields.first() != Some(&0xa1) {
        return Ok(None);
    }
    let (_, exts_val, _) =
        der_parse(fields).map_err(|e| PdfError::write_error(format!("responseExtensions: {e}")))?;
    // Extensions ::= SEQUENCE OF Extension
    let (_, exts_body, _) =
        der_parse(exts_val).map_err(|e| PdfError::write_error(format!("Extensions: {e}")))?;
    let mut c = exts_body;
    while !c.is_empty() {
        let (t, ext_val, rest) =
            der_parse(c).map_err(|e| PdfError::write_error(format!("Extension: {e}")))?;
        c = rest;
        if t != 0x30 {
            continue;
        }
        let (ot, oid, ext_rest) =
            der_parse(ext_val).map_err(|e| PdfError::write_error(format!("extnID: {e}")))?;
        if ot != 0x06 || oid != OID_OCSP_NONCE {
            continue;
        }
        // extnValue OCTET STRING → content is [1] EXPLICIT INTEGER (or bare INTEGER).
        let (ot, oct_content, _) =
            der_parse(ext_rest).map_err(|e| PdfError::write_error(format!("extnValue: {e}")))?;
        if ot != 0x04 {
            return Err(PdfError::write_error(
                "OCSP nonce: extnValue not OCTET STRING",
            ));
        }
        let (it0, int_val0, _) =
            der_parse(oct_content).map_err(|e| PdfError::write_error(format!("nonce: {e}")))?;
        // [1] EXPLICIT INTEGER or a bare INTEGER.
        let (it, int_val) = if it0 == 0xa1 {
            let (t2, v2, _) =
                der_parse(int_val0).map_err(|e| PdfError::write_error(format!("nonce: {e}")))?;
            (t2, v2)
        } else {
            (it0, int_val0)
        };
        if it != 0x02 {
            return Err(PdfError::write_error("OCSP nonce: not an INTEGER"));
        }
        return Ok(decode_be_integer(int_val));
    }
    Ok(None)
}

/// Big-endian INTEGER content bytes (leading zeros stripped) → u64.
fn decode_be_integer(bytes: &[u8]) -> Option<u64> {
    let mut s = bytes;
    while s.len() > 8 && s.first() == Some(&0) {
        s = &s[1..];
    }
    if s.len() > 8 {
        return None;
    }
    let mut v = 0u64;
    for &b in s {
        v = (v << 8) | b as u64;
    }
    Some(v)
}

// ── Fetch clients ────────────────────────────────────────────────────────────

/// Fetch + validate an OCSP response for `cert` from `url`.
///
/// Fails closed on: non-http(s) URL, transport error, non-success
/// `responseStatus`, no basic response, responder signature that does not
/// verify (against the response's embedded certs ∪ `pool`), a response that
/// does not cover (issuer, serial), or a missing/mismatched nonce echo when
/// `nonce` was requested.
pub fn fetch_ocsp(
    cert: &Certificate,
    issuer: &Certificate,
    url: &str,
    transport: &dyn HttpTransport,
    nonce: Option<u64>,
    pool: &[&[u8]],
) -> Result<FetchedOcsp> {
    validate_http_url(url)?;
    let request = build_ocsp_request(cert, issuer, nonce)?;
    let body = transport
        .post(url, "application/ocsp-request", &request)
        .map_err(|e| PdfError::write_error(format!("OCSP fetch: {e}")))?;

    let Some(basic) = super::revocation::extract_basic_response(&body)? else {
        return Err(PdfError::write_error(
            "OCSP: no basic response (non-success status or unsupported type)",
        ));
    };
    if !super::revocation::verify_ocsp_signature(&basic, pool)? {
        return Err(PdfError::write_error(
            "OCSP: response signature did not verify — rejected",
        ));
    }
    // Nonce echo (RFC 8954): when requested, must be present and equal.
    if let Some(sent) = nonce {
        match response_nonce(&basic)? {
            Some(echo) if echo == sent => {}
            Some(_) => {
                return Err(PdfError::write_error(
                    "OCSP: nonce mismatch (replay or mismatched reply) — rejected",
                ))
            }
            None => {
                return Err(PdfError::write_error(
                    "OCSP: requested nonce not echoed — rejected",
                ))
            }
        }
    }
    let responses = super::revocation::parse_ocsp_response(&basic)?;
    let (sha1_name, sha1_key) = super::revocation::sha1_certid_hashes(cert, issuer)?;
    let (sha256_name, sha256_key) = super::revocation::sha256_certid_hashes(cert, issuer)?;
    let status = super::revocation::check_ocsp_for(
        &responses,
        cert.tbs_certificate.serial_number.as_bytes(),
        &sha1_name,
        &sha1_key,
        &sha256_name,
        &sha256_key,
    );
    if status == super::revocation::RevocationStatus::Unknown
        && !responses_cover(
            &responses,
            &sha1_name,
            &sha1_key,
            &sha256_name,
            &sha256_key,
            cert,
        )
    {
        return Err(PdfError::write_error(
            "OCSP: response does not cover this certificate (certID mismatch) — rejected",
        ));
    }
    Ok(FetchedOcsp {
        response_der: body,
        status,
    })
}

fn responses_cover(
    responses: &[super::revocation::SingleOcspResponse],
    sha1_name: &[u8],
    sha1_key: &[u8],
    sha256_name: &[u8],
    sha256_key: &[u8],
    cert: &Certificate,
) -> bool {
    responses.iter().any(|r| {
        r.serial == cert.tbs_certificate.serial_number.as_bytes()
            && ((r.issuer_name_hash == sha1_name && r.issuer_key_hash == sha1_key)
                || (r.issuer_name_hash == sha256_name && r.issuer_key_hash == sha256_key))
    })
}

/// Fetch a CRL for `cert`'s issuer from a distribution-point `url` (GET).
///
/// Returns the CRL DER and its status only when the CRL is parseable, issued
/// by the signer's issuer, and its signature verifies against `issuer` —
/// anything else is a typed error (fail closed).
pub fn fetch_crl(
    cert: &Certificate,
    issuer: &Certificate,
    url: &str,
    transport: &dyn HttpTransport,
    now_unix: Option<u64>,
) -> Result<(Vec<u8>, super::revocation::RevocationStatus)> {
    validate_http_url(url)?;
    let body = transport
        .get(url)
        .map_err(|e| PdfError::write_error(format!("CRL fetch: {e}")))?;
    let issuer_cert_der = issuer
        .to_der()
        .map_err(|e| PdfError::write_error(format!("issuer cert encode: {e}")))?;
    let status = super::revocation::check_crl_for(cert, &body, &[&issuer_cert_der], now_unix)?;
    match status {
        Some(s) => Ok((body, s)),
        None => Err(PdfError::write_error(
            "CRL: unusable (unparseable, unrelated issuer, or bad signature) — rejected",
        )),
    }
}

/// Fetched revocation material: `(crl_ders, ocsp_ders)`.
pub type FetchedMaterial = (Vec<Vec<u8>>, Vec<Vec<u8>>);

/// Best-effort pool population: fetch every OCSP response and CRL reachable
/// from `signer`'s AIA / CRLDP URLs over `transport`.
///
/// OCSP requests carry an anti-replay nonce (enforced on echo); fetched
/// responses are the fully-verified ones only — individual failures are
/// logged and skipped, so the result is what a DSS can safely cache. Returns
/// `(crl_ders, ocsp_ders)`.
pub fn refresh_material(
    signer: &Certificate,
    issuer: &Certificate,
    transport: &dyn HttpTransport,
) -> Result<FetchedMaterial> {
    let mut crls = Vec::new();
    let mut ocsps = Vec::new();
    let nonce = super::tsp::nonce_value();
    for url in aia_ocsp_urls(signer)? {
        match fetch_ocsp(signer, issuer, &url, transport, Some(nonce), &[]) {
            Ok(f) => ocsps.push(f.response_der),
            Err(e) => log::debug!("OCSP fetch from {url} skipped: {e}"),
        }
    }
    for url in crl_distribution_urls(signer)? {
        match fetch_crl(signer, issuer, &url, transport, None) {
            Ok((der, _)) => crls.push(der),
            Err(e) => log::debug!("CRL fetch from {url} skipped: {e}"),
        }
    }
    Ok((crls, ocsps))
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signatures::revocation;
    use x509_cert::der::Decode;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{}",
            env!("CARGO_MANIFEST_DIR"),
            name
        ))
        .expect("fixture")
    }

    fn aia_leaf() -> Certificate {
        Certificate::from_der(&fixture("chain_aia_leaf.der")).expect("aia leaf parses")
    }

    fn root() -> Certificate {
        Certificate::from_der(&fixture("chain_root.der")).expect("root parses")
    }

    #[test]
    fn aia_ocsp_urls_extracted() {
        let urls = aia_ocsp_urls(&aia_leaf()).expect("aia");
        assert_eq!(urls, vec!["http://ocsp.example.test/ocsp".to_owned()]);
    }

    #[test]
    fn aia_ca_issuers_urls_extracted() {
        let urls = aia_ca_issuers_urls(&aia_leaf()).expect("aia");
        assert_eq!(urls, vec!["http://ca.example.test/ca.crt".to_owned()]);
    }

    #[test]
    fn crl_dp_urls_extracted() {
        let urls = crl_distribution_urls(&aia_leaf()).expect("crldp");
        assert_eq!(
            urls,
            vec!["http://crl.example.test/aia_leaf.crl".to_owned()]
        );
    }

    #[test]
    fn certs_without_aia_yield_no_urls() {
        let cert = Certificate::from_der(&fixture("test_cert.der")).expect("cert");
        assert!(aia_ocsp_urls(&cert).expect("aia").is_empty());
        assert!(crl_distribution_urls(&cert).expect("crldp").is_empty());
    }

    #[test]
    fn non_http_url_rejected_before_transport() {
        struct PanicTransport;
        impl HttpTransport for PanicTransport {
            fn post(&self, _: &str, _: &str, _: &[u8]) -> Result<Vec<u8>> {
                panic!("transport must not be called for non-http URLs");
            }
        }
        let err = fetch_ocsp(
            &aia_leaf(),
            &root(),
            "ldap://evil/x",
            &PanicTransport,
            None,
            &[],
        )
        .expect_err("ldap must be rejected");
        assert!(err.to_string().contains("unsupported"), "{err}");
        let err = fetch_crl(
            &aia_leaf(),
            &root(),
            "file:///etc/crl",
            &PanicTransport,
            None,
        )
        .expect_err("file must be rejected");
        assert!(err.to_string().contains("unsupported"), "{err}");
    }

    #[test]
    fn ocsp_request_shape_round_trips() {
        use crate::signatures::cms::der_parse;

        let leaf = aia_leaf();
        let issuer = root();
        let req =
            build_ocsp_request(&leaf, &issuer, Some(0x0102030405060708)).expect("request builds");

        // OCSPRequest ::= SEQ { tbsRequest SEQ { requests SEQ OF Request,
        //                                        [2] requestExtensions? } }
        let (t, body, _) = der_parse(&req).expect("request SEQ");
        assert_eq!(t, 0x30);
        let (t, tbs_val, _) = der_parse(body).expect("tbsRequest");
        assert_eq!(t, 0x30);
        let (t, requests_body, rest) = der_parse(tbs_val).expect("requests");
        assert_eq!(t, 0x30, "requestList is a SEQUENCE OF Request");
        assert!(!rest.is_empty(), "nonce extension present");
        // Request = SEQ { CertID SEQ { AlgId, OCTET, OCTET, INTEGER } }
        let (t, request_val, _) = der_parse(requests_body).expect("request");
        assert_eq!(t, 0x30);
        let (t, cid_val, _) = der_parse(request_val).expect("certID");
        assert_eq!(t, 0x30);
        let (t, alg_val, c) = der_parse(cid_val).expect("algId");
        assert_eq!(t, 0x30);
        let (t, alg_oid, _) = der_parse(alg_val).expect("alg OID");
        assert_eq!(t, 0x06);
        assert_eq!(alg_oid, &SHA1_ALG_ID[4..9], "OID content 1.3.14.3.2.26");
        let _ = alg_oid;
        let (t, name_hash, c) = der_parse(c).expect("nameHash");
        assert_eq!(t, 0x04);
        let expected = revocation::sha1_certid_hashes(&leaf, &issuer)
            .expect("hashes")
            .0;
        assert_eq!(
            name_hash,
            expected.as_slice(),
            "issuerNameHash binds issuer"
        );
        let (t, key_hash, c) = der_parse(c).expect("keyHash");
        assert_eq!(t, 0x04);
        let expected_key = revocation::sha1_certid_hashes(&leaf, &issuer)
            .expect("hashes")
            .1;
        assert_eq!(key_hash, expected_key.as_slice());
        let (t, serial, _) = der_parse(c).expect("serial");
        assert_eq!(t, 0x02);
        assert_eq!(
            serial,
            leaf.tbs_certificate.serial_number.as_bytes(),
            "serial magnitude"
        );
    }

    #[test]
    fn ocsp_request_without_nonce_has_no_extensions() {
        use crate::signatures::cms::der_parse;
        let req = build_ocsp_request(&aia_leaf(), &root(), None).expect("request");
        let (t, body, _) = der_parse(&req).expect("SEQ");
        assert_eq!(t, 0x30);
        let (t, tbs_val, _) = der_parse(body).expect("tbs");
        assert_eq!(t, 0x30);
        let (_, _, rest) = der_parse(tbs_val).expect("requests");
        assert!(rest.is_empty(), "no extensions without nonce");
    }

    #[test]
    fn nonce_response_parser_accepts_wrapped_integer() {
        use crate::signatures::cms::{der_int_pos, der_octet, der_oid, der_seq, der_set, der_tlv};

        // ResponseData with responseExtensions: [1] EXPLICIT { Extension {
        // OID nonce, OCTET { [1] INTEGER } } }; single response after it.
        let nonce_ext = {
            let int = der_tlv(0x02, &0x1122334455667788u64.to_be_bytes());
            let val = der_tlv(0xa1, &int);
            let mut c = der_oid(OID_OCSP_NONCE);
            c.extend(der_octet(&val));
            der_seq(&c)
        };
        let exts = der_seq(&nonce_ext); // Extensions ::= SEQUENCE OF Extension
        let mut rd = der_tlv(0xa1, &der_seq(&name_der_min("Resp"))); // responderID byName
        rd.extend(der_tlv(0x18, b"20261116000000Z")); // producedAt
        rd.extend(der_set(&der_seq(&[]))); // responses (empty SET, shape only)
        rd.extend(der_tlv(0xa1, &exts)); // responseExtensions
        let basic = der_seq(&der_seq(&rd));

        assert_eq!(
            response_nonce(&basic).expect("parse"),
            Some(0x1122334455667788)
        );
    }

    #[test]
    fn nonce_response_parser_absent_when_no_extensions() {
        use crate::signatures::cms::{der_seq, der_set, der_tlv};
        let mut rd = der_tlv(0xa1, &der_seq(&name_der_min("Resp")));
        rd.extend(der_tlv(0x18, b"20261116000000Z"));
        rd.extend(der_set(&der_seq(&[])));
        let basic = der_seq(&der_seq(&rd));
        assert_eq!(response_nonce(&basic).expect("parse"), None);
    }

    /// Minimal Name DER: SEQ { SET { SEQ { OID 2.5.4.3, PrintableString } } }.
    fn name_der_min(cn: &str) -> Vec<u8> {
        use crate::signatures::cms::{der_oid, der_seq, der_tlv};
        let cn_oid = der_oid(&[0x55, 0x04, 0x03]);
        let value = der_tlv(0x13, cn.as_bytes());
        let atv = der_seq(&[cn_oid, value].concat());
        der_seq(&der_tlv(0x31, &atv))
    }
}
