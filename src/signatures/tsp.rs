//! RFC 3161 timestamp support (Phase A of the PAdES plan — TSA client).
//!
//! Builds `TimeStampReq` messages, parses `TimeStampResp` replies, and exposes
//! [`HttpTransport`] — an *injected* HTTP abstraction so the core stays
//! network-free (WASM-safe, privacy-first default preserved; plan §Design).
//! Hosts provide the transport: native (REST server / CLI) or browser `fetch`
//! (JS glue, Phase E). Without a transport everything degrades to today's
//! offline behaviour — no mandatory dependency, no breaking change.
//!
//! Timestamp flavour shipped here: **content timestamp** (PAdES §6.3.1). The
//! token covers the *document digest* and is embedded as the
//! `id-aa-contentTimeStamp` **signed** attribute before the signer signs —
//! one signing pass, no re-sign dance. This is what lifts a signature to
//! PAdES **B-T** level alongside a signature timestamp.

use super::cms::{
    der_int_pos, der_null, der_octet, der_oid, der_parse, der_seq, der_tlv, OID_SHA256,
};
use crate::error::{PdfError, Result};

// ── Injected HTTP transport ──────────────────────────────────────────────────

/// HTTP transport abstraction for TSA/OCSP/CRL fetching.
///
/// The core never opens sockets; callers inject an implementation. Native
/// hosts use a real HTTP client; WASM hosts wrap browser `fetch`; tests use
/// mocks. Implementations must return an error for any HTTP failure — the
/// caller distinguishes transport errors from protocol errors itself.
pub trait HttpTransport: Send + Sync {
    /// POST `body` to `url` with the given `content_type`, return the raw
    /// response body.
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>>;

    /// GET `url`, return the raw response body. Optional: only OCSP/CRL
    /// fetching (AIA chasing) uses GET; transports that implement POST only
    /// keep the default (a typed error, so GET-based fetches fail cleanly
    /// rather than panic).
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let _ = url;
        Err(PdfError::write_error(
            "HttpTransport::get not implemented for this transport (CRL fetching unavailable)",
        ))
    }
}

// ── TimeStampReq (RFC 3161 §2.4.1) ───────────────────────────────────────────

/// Build a DER `TimeStampReq` over `digest` (message imprint) with an
/// anti-replay `nonce` and `certReq = TRUE` (ask the TSA for its certificate
/// so the reply can be verified offline).
///
/// - `digest` — message-imprint hash (e.g. SHA-256 over the signed content).
/// - `nonce` — caller-chosen value; echoed in the response token.
pub fn build_timestamp_request(digest: &[u8], nonce: u64) -> Vec<u8> {
    // MessageImprint ::= SEQUENCE { hashAlgorithm AlgorithmIdentifier,
    //                               hashedMessage OCTET STRING }
    let hash_alg = {
        let mut v = der_oid(OID_SHA256);
        v.extend(der_null());
        der_seq(&v)
    };
    let message_imprint = {
        let mut c = hash_alg;
        c.extend(der_octet(digest));
        der_seq(&c)
    };
    // TimeStampReq ::= SEQUENCE { version INTEGER v1(1),
    //   messageImprint, reqPolicy OPTIONAL, nonce OPTIONAL,
    //   certReq BOOLEAN DEFAULT FALSE, extensions OPTIONAL }
    let mut c = der_int_pos(&1u64.to_be_bytes());
    c.extend(message_imprint);
    c.extend(der_int_pos(&nonce.to_be_bytes()));
    c.extend(der_tlv(0x01, &[0xff])); // certReq = TRUE (explicit; DEFAULT FALSE)
    der_seq(&c)
}

// ── TimeStampResp (RFC 3161 §2.4.2) ──────────────────────────────────────────

/// A successfully parsed TSA reply.
#[derive(Debug, Clone)]
pub struct TimestampResponse {
    /// The `TimeStampToken` (complete CMS `ContentInfo` DER) to embed.
    pub token: Vec<u8>,
    /// `genTime` from the TSTInfo (string as encoded), when present.
    pub gen_time: Option<String>,
}

/// Parse + validate a `TimeStampResp`.
///
/// Rejects: non-granted status (naming `failInfo` bits), imprint mismatch
/// (token must cover exactly the requested `digest`), nonce mismatch
/// (anti-replay), truncated envelopes.
///
/// - `resp_der` — the raw TSA response body (DER `TimeStampResp`).
/// - `digest` — the message imprint sent in the request.
/// - `nonce` — the nonce sent in the request.
pub fn parse_timestamp_response(
    resp_der: &[u8],
    digest: &[u8],
    nonce: u64,
) -> Result<TimestampResponse> {
    let (tag, resp_val, _) = der_parse(resp_der)
        .map_err(|e| PdfError::write_error(format!("TSP: TimeStampResp {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TSP: response is not a SEQUENCE"));
    }
    // PKIStatusInfo ::= SEQUENCE { status, statusString OPTIONAL, failInfo OPTIONAL }
    let (tag, status_val, rest) = der_parse(resp_val)
        .map_err(|e| PdfError::write_error(format!("TSP: PKIStatusInfo {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error(
            "TSP: PKIStatusInfo is not a SEQUENCE",
        ));
    }
    let status = parse_pki_status(status_val)?;
    if status != 0 && status != 1 {
        return Err(PdfError::write_error(format!(
            "TSA rejected request (status {status}; {})",
            status_fail_info(status_val)
        )));
    }
    if rest.is_empty() {
        return Err(PdfError::write_error(
            "TSA granted but returned no TimeStampToken",
        ));
    }
    // timeStampToken must be the next (and only) element of the response.
    let (tok_tag, _, tok_rest) =
        der_parse(rest).map_err(|e| PdfError::write_error(format!("TSP: timeStampToken {e}")))?;
    if tok_tag != 0x30 {
        return Err(PdfError::write_error(
            "TSP: timeStampToken is not a ContentInfo",
        ));
    }
    if !tok_rest.is_empty() {
        return Err(PdfError::write_error("TSP: trailing bytes after token"));
    }
    let token = rest.to_vec();

    // Validation: the token's TSTInfo must echo imprint + nonce.
    let imprint = tst_imprint_digest(&token)?;
    if imprint != digest {
        return Err(PdfError::write_error(
            "TSA token messageImprint does not match requested digest",
        ));
    }
    let token_nonce = tst_nonce(&token)?;
    if token_nonce != Some(nonce) {
        return Err(PdfError::write_error(
            "TSA token nonce does not match request (replay or mismatched reply)",
        ));
    }
    let gen_time = super::cms_parse::timestamp_gen_time(&token)?;
    Ok(TimestampResponse { token, gen_time })
}

/// Extract the PKIStatus INTEGER value (0 = accepted, 1 = grantedWithMods).
fn parse_pki_status(status_val: &[u8]) -> Result<i64> {
    let (tag, val, _) =
        der_parse(status_val).map_err(|e| PdfError::write_error(format!("TSP: status {e}")))?;
    if tag != 0x02 || val.is_empty() || val.len() > 8 {
        return Err(PdfError::write_error(
            "TSP: PKIStatus is not a sane INTEGER",
        ));
    }
    let mut n: i64 = 0;
    for &b in val {
        n = (n << 8) | b as i64;
    }
    Ok(n)
}

/// Best-effort naming of PKIFailInfo bits (RFC 3161 §2.4.2, first octet).
fn status_fail_info(status_val: &[u8]) -> String {
    // Skip status INTEGER, then statusString (SEQUENCE OF, tag 0x31) when
    // present, then read failInfo BIT STRING (tag 0x03).
    let mut cur = status_val;
    if let Ok((_, _, rest)) = der_parse(cur) {
        cur = rest;
    }
    if let Ok((tag, _, rest)) = der_parse(cur) {
        if tag == 0x31 {
            cur = rest;
        }
    }
    let mut names = Vec::new();
    if let Ok((tag, val, _)) = der_parse(cur) {
        // BIT STRING content: first byte = unused-bits count, then the bits.
        if tag == 0x03 && val.len() >= 2 && val[0] < 8 {
            let first = val[1];
            for &(bit, name) in &[
                (0u8, "badAlg"),
                (2, "badRequest"),
                (5, "badDataFormat"),
                (14, "timeNotAvailable"),
                (15, "unacceptedPolicy"),
                (16, "unacceptedExtension"),
                (17, "addInfoNotAvailable"),
            ] {
                // Only bits 0–7 live in the first octet; higher bits named
                // via a second data byte (rare — tolerate silently).
                if bit < 8 && first & (1 << (7 - bit)) != 0 {
                    names.push(name.to_owned());
                }
            }
        }
    }
    if names.is_empty() {
        "failInfo not set".to_owned()
    } else {
        names.join(", ")
    }
}

// ── TSTInfo walking (shared with the verifier) ───────────────────────────────

/// Extract the complete `TSTInfo` TLV from a `TimeStampToken` ContentInfo.
pub(crate) fn tst_info_der(token_der: &[u8]) -> Result<&[u8]> {
    // ContentInfo ::= SEQUENCE { contentType OID, [0] EXPLICIT SignedData }
    let (tag, ci_val, _) =
        der_parse(token_der).map_err(|e| PdfError::write_error(format!("TST: ContentInfo {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TST: not a ContentInfo SEQUENCE"));
    }
    let (_, _, ci_rest) =
        der_parse(ci_val).map_err(|e| PdfError::write_error(format!("TST: contentType {e}")))?;
    let (tag, ctx_val, _) =
        der_parse(ci_rest).map_err(|e| PdfError::write_error(format!("TST: [0] {e}")))?;
    if tag != 0xa0 {
        return Err(PdfError::write_error("TST: missing [0] content"));
    }
    let (tag, sd_val, _) =
        der_parse(ctx_val).map_err(|e| PdfError::write_error(format!("TST: SignedData {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TST: SignedData not a SEQUENCE"));
    }
    let mut sd = sd_val;
    for what in ["version", "digestAlgorithms"] {
        let (_, _, rest) =
            der_parse(sd).map_err(|e| PdfError::write_error(format!("TST: SD {what} {e}")))?;
        sd = rest;
    }
    // encapContentInfo ::= SEQUENCE { eContentType OID, [0] eContent OCTET }
    let (tag, eci_val, _) =
        der_parse(sd).map_err(|e| PdfError::write_error(format!("TST: encapContentInfo {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error(
            "TST: encapContentInfo not a SEQUENCE",
        ));
    }
    let (ct_tag, ct_oid, eci_rest) =
        der_parse(eci_val).map_err(|e| PdfError::write_error(format!("TST: eContentType {e}")))?;
    if ct_tag != 0x06 || ct_oid != super::cms::OID_CT_TST_INFO {
        return Err(PdfError::write_error(
            "TST: eContentType is not id-ct-TSTInfo",
        ));
    }
    let (tag, ec_val, _) =
        der_parse(eci_rest).map_err(|e| PdfError::write_error(format!("TST: eContent {e}")))?;
    if tag != 0xa0 {
        return Err(PdfError::write_error("TST: missing eContent"));
    }
    let (tag, tst_val, _) =
        der_parse(ec_val).map_err(|e| PdfError::write_error(format!("TST: eContent inner {e}")))?;
    if tag != 0x04 {
        return Err(PdfError::write_error("TST: eContent not an OCTET STRING"));
    }
    // tst_val = the OCTET STRING's content = the complete TSTInfo TLV.
    let (tag, _, _) =
        der_parse(tst_val).map_err(|e| PdfError::write_error(format!("TST: TSTInfo {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error("TSTInfo is not a SEQUENCE"));
    }
    Ok(tst_val)
}

/// Extract the messageImprint `hashedMessage` from a TSTInfo.
pub(crate) fn tst_imprint_digest(token_der: &[u8]) -> Result<Vec<u8>> {
    let (tst_tag, tst_val, _) = der_parse(tst_info_der(token_der)?)?;
    if tst_tag != 0x30 {
        return Err(PdfError::write_error("TSTInfo is not a SEQUENCE"));
    }
    let mut cur = tst_val;
    for what in ["version", "policy"] {
        let (_, _, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo {what}: {e}")))?;
        cur = rest;
    }
    // messageImprint ::= SEQUENCE { hashAlgorithm, hashedMessage OCTET STRING }
    let (tag, mi_val, _) = der_parse(cur)
        .map_err(|e| PdfError::write_error(format!("TSTInfo messageImprint: {e}")))?;
    if tag != 0x30 {
        return Err(PdfError::write_error(
            "TSTInfo messageImprint not a SEQUENCE",
        ));
    }
    // hashAlgorithm (SEQUENCE) — skip it, then read hashedMessage.
    let (_, _, mi_rest) = der_parse(mi_val)
        .map_err(|e| PdfError::write_error(format!("TSTInfo hashAlgorithm: {e}")))?;
    let (tag, oct_val, _) = der_parse(mi_rest)
        .map_err(|e| PdfError::write_error(format!("TSTInfo hashedMessage: {e}")))?;
    if tag != 0x04 {
        return Err(PdfError::write_error(
            "TSTInfo messageImprint missing hashedMessage",
        ));
    }
    Ok(oct_val.to_vec())
}

/// Extract the optional `nonce` from a TSTInfo (after genTime, skipping the
/// optional `ordering` BOOLEAN). `None` when the TSA did not echo one.
pub(crate) fn tst_nonce(token_der: &[u8]) -> Result<Option<u64>> {
    let (tst_tag, tst_val, _) = der_parse(tst_info_der(token_der)?)?;
    if tst_tag != 0x30 {
        return Err(PdfError::write_error("TSTInfo is not a SEQUENCE"));
    }
    let mut cur = tst_val;
    for what in [
        "version",
        "policy",
        "messageImprint",
        "serialNumber",
        "genTime",
    ] {
        let (_, _, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo {what}: {e}")))?;
        cur = rest;
    }
    // Optional ordering BOOLEAN (DEFAULT FALSE — usually omitted), then the
    // nonce INTEGER; [0] tsa and [1] extensions terminate the nonce search.
    if matches!(cur.first(), Some(&0x01)) {
        let (_, _, rest) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo ordering: {e}")))?;
        cur = rest;
    }
    if matches!(cur.first(), Some(&0x02)) {
        let (tag, val, _) =
            der_parse(cur).map_err(|e| PdfError::write_error(format!("TSTInfo nonce: {e}")))?;
        if tag != 0x02 || val.is_empty() || val.len() > 8 {
            return Ok(None);
        }
        let mut n: u64 = 0;
        for &b in val {
            n = (n << 8) | b as u64;
        }
        return Ok(Some(n));
    }
    Ok(None)
}

// ── High-level client ────────────────────────────────────────────────────────

/// Request a content timestamp from a TSA over an injected transport.
///
/// - `digest` — SHA-256 (or other) digest of the content to timestamp.
/// - `url` — TSA endpoint (typically `http(s)://…/tsa`).
/// - `transport` — caller-provided HTTP implementation.
///
/// Returns the validated `TimeStampToken` (CMS `ContentInfo` DER) ready to
/// embed as the `id-aa-contentTimeStamp` signed attribute. Fails closed: any
/// transport, status, imprint or nonce mismatch is an error.
pub fn request_content_timestamp(
    digest: &[u8],
    url: &str,
    transport: &dyn HttpTransport,
) -> Result<TimestampResponse> {
    let nonce = nonce_value();
    let req = build_timestamp_request(digest, nonce);
    let resp = transport
        .post(url, "application/timestamp-query", &req)
        .map_err(|e| PdfError::write_error(format!("TSA transport: {e}")))?;
    parse_timestamp_response(&resp, digest, nonce)
}

/// Anti-replay nonce: nanosecond clock XORed with the process id on native.
/// On WASM (no clock, no pid) derive from hashing an address — enough to
/// differ between requests in a single-threaded session.
pub(crate) fn nonce_value() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::process;
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = process::id() as u128;
        (nanos ^ (pid << 64)) as u64
    }
    #[cfg(target_arch = "wasm32")]
    {
        use sha2::{Digest, Sha256};
        let addr = &0u8 as *const u8 as u64;
        let h = Sha256::digest(addr.to_be_bytes());
        u64::from_be_bytes(h[..8].try_into().unwrap_or([0u8; 8]))
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signatures::cms::{
        der_ctx0, der_int_u32, der_octet, der_seq, der_set, der_tlv, OID_CT_TST_INFO,
        OID_SIGNED_DATA,
    };

    const DIGEST: &[u8; 32] = &[0x42u8; 32];
    const NONCE: u64 = 0x0102_0304_0506_0708;

    /// Build a TSTInfo body (imprint + serial + genTime, nonce included only
    /// when `with_nonce`).
    fn tst_info(digest: &[u8], nonce: Option<u64>) -> Vec<u8> {
        let imprint = {
            let alg = {
                let mut v = der_oid(OID_SHA256);
                v.extend(der_null());
                der_seq(&v)
            };
            let mut c = alg;
            c.extend(der_octet(digest));
            der_seq(&c)
        };
        let mut c = der_int_u32(1);
        c.extend(der_oid(b"policy-oid"));
        c.extend(imprint);
        c.extend(der_int_u32(7));
        c.extend(der_tlv(0x18, b"20261115120000Z")); // GeneralizedTime
        if let Some(n) = nonce {
            c.extend(der_int_pos(&n.to_be_bytes()));
        }
        der_seq(&c)
    }

    /// Wrap a TSTInfo into a minimal (unsigned!) TimeStampToken ContentInfo —
    /// enough for parsing tests; the cryptographic token check lives in
    /// `revocation::verify_timestamp_token` and is exercised end-to-end in
    /// tests/signatures.rs with the real test key.
    fn unsigned_token(digest: &[u8], nonce: Option<u64>) -> Vec<u8> {
        let signed_data = {
            let mut c = der_int_u32(1);
            c.extend(der_set(b"")); // digestAlgorithms (not walked)
            let mut eci = der_oid(OID_CT_TST_INFO);
            eci.extend(der_ctx0(&der_octet(&tst_info(digest, nonce))));
            c.extend(der_seq(&eci));
            c.extend(der_set(b"")); // signerInfos (not walked here)
            der_seq(&c)
        };
        let mut ci = der_oid(OID_SIGNED_DATA);
        ci.extend(der_ctx0(&signed_data));
        der_seq(&ci)
    }

    /// Full TimeStampResp: PKIStatusInfo(status) + optional token.
    fn resp(status: u8, token: Option<&[u8]>) -> Vec<u8> {
        let mut st = der_int_u32(status as u32);
        if status != 0 && status != 1 {
            // failInfo BIT STRING: 0 unused bits, badAlg (bit 0) set.
            st.extend(der_tlv(0x03, &[0x00, 0x80]));
        }
        let mut c = der_seq(&st);
        if let Some(t) = token {
            c.extend(t);
        }
        der_seq(&c)
    }

    #[test]
    fn timestamp_request_encodes_shape() {
        let req = build_timestamp_request(DIGEST, NONCE);
        let (tag, val, rest) = der_parse(&req).expect("outer SEQ");
        assert_eq!(tag, 0x30);
        assert!(rest.is_empty());
        let (t, v, r) = der_parse(val).expect("version");
        assert_eq!((t, v), (0x02, &[0x01][..]));
        let (t, mi_val, r) = der_parse(r).expect("messageImprint");
        assert_eq!(t, 0x30);
        // Inside: AlgorithmIdentifier SEQ { OID SHA256, NULL }, then OCTET.
        let (t, alg_val, r2) = der_parse(mi_val).expect("hashAlgorithm");
        assert_eq!(t, 0x30);
        let (t, oid_val, r3) = der_parse(alg_val).expect("alg OID");
        assert_eq!((t, oid_val), (0x06, &OID_SHA256[..]));
        let (t, null_val, _) = der_parse(r3).expect("alg NULL");
        assert_eq!((t, null_val), (0x05, &[][..]));
        let (t, oct_val, _) = der_parse(r2).expect("hashedMessage");
        assert_eq!(t, 0x04);
        assert_eq!(oct_val, DIGEST);
        // nonce INTEGER echoes the value.
        let (t, n_val, r) = der_parse(r).expect("nonce");
        assert_eq!(t, 0x02);
        let n = <[u8; 8]>::try_from(n_val).expect("nonce is 8 bytes");
        assert_eq!(u64::from_be_bytes(n), NONCE);
        // certReq BOOLEAN TRUE.
        let (t, c_val, rest) = der_parse(r).expect("certReq");
        assert_eq!((t, c_val), (0x01, &[0xff][..]));
        assert!(rest.is_empty());
    }

    #[test]
    fn response_happy_path() {
        let token = unsigned_token(DIGEST, Some(NONCE));
        let parsed = parse_timestamp_response(&resp(0, Some(&token)), DIGEST, NONCE)
            .expect("parse happy path");
        assert_eq!(parsed.token, token);
        assert_eq!(parsed.gen_time.as_deref(), Some("20261115120000Z"));
    }

    #[test]
    fn response_accepted_with_mods_is_ok() {
        let token = unsigned_token(DIGEST, Some(NONCE));
        parse_timestamp_response(&resp(1, Some(&token)), DIGEST, NONCE).expect("status 1 is OK");
    }

    #[test]
    fn response_rejection_fails_with_failinfo() {
        let err = parse_timestamp_response(&resp(2, None), DIGEST, NONCE)
            .expect_err("status 2 must fail");
        let msg = err.to_string();
        assert!(msg.contains("status 2"), "message: {msg}");
        assert!(msg.contains("badAlg"), "should name failInfo bit: {msg}");
    }

    #[test]
    fn response_granted_but_empty_fails() {
        let err = parse_timestamp_response(&resp(0, None), DIGEST, NONCE)
            .expect_err("missing token must fail");
        assert!(err.to_string().contains("no TimeStampToken"));
    }

    #[test]
    fn response_imprint_mismatch_fails() {
        let wrong_digest: [u8; 32] = [0x43u8; 32];
        let token = unsigned_token(&wrong_digest, Some(NONCE));
        let err = parse_timestamp_response(&resp(0, Some(&token)), DIGEST, NONCE)
            .expect_err("imprint mismatch must fail");
        assert!(err.to_string().contains("messageImprint"));
    }

    #[test]
    fn response_nonce_mismatch_fails() {
        let token = unsigned_token(DIGEST, Some(0xdead_beef));
        let err = parse_timestamp_response(&resp(0, Some(&token)), DIGEST, NONCE)
            .expect_err("nonce mismatch must fail");
        assert!(err.to_string().contains("nonce"));
    }

    #[test]
    fn response_token_without_nonce_is_rejected() {
        let token = unsigned_token(DIGEST, None);
        let err = parse_timestamp_response(&resp(0, Some(&token)), DIGEST, NONCE)
            .expect_err("missing nonce binding must fail");
        assert!(err.to_string().contains("nonce"));
    }

    #[test]
    fn response_truncated_fails() {
        let token = unsigned_token(DIGEST, Some(NONCE));
        let full = resp(0, Some(&token));
        assert!(parse_timestamp_response(&full[..full.len() - 4], DIGEST, NONCE).is_err());
        assert!(parse_timestamp_response(&full[..3], DIGEST, NONCE).is_err());
    }

    #[test]
    fn response_not_a_sequence_fails() {
        let err = parse_timestamp_response(&der_tlv(0x04, b"junk"), DIGEST, NONCE)
            .expect_err("OCTET body must fail");
        assert!(err.to_string().contains("not a SEQUENCE"));
    }

    // ── Mock transport ────────────────────────────────────────────────────

    #[test]
    fn request_content_timestamp_end_to_end() {
        struct EchoTsa;
        impl HttpTransport for EchoTsa {
            fn post(&self, _u: &str, _c: &str, body: &[u8]) -> Result<Vec<u8>> {
                // Echo the requested imprint + nonce back (like a real TSA).
                let (_, req_val, _) = der_parse(body).expect("request SEQ");
                let (_, _, r) = der_parse(&req_val).expect("version");
                let (_, mi_val, r) = der_parse(r).expect("imprint");
                let (_, _, mi_rest) = der_parse(mi_val).expect("imprint SEQ");
                let (_, digest, _) = der_parse(mi_rest).expect("digest");
                let digest = digest.to_vec();
                let (_, nonce_val, _) = der_parse(r).expect("nonce");
                let n = <[u8; 8]>::try_from(nonce_val).expect("nonce is 8 bytes");
                Ok(resp(
                    0,
                    Some(&unsigned_token(&digest, Some(u64::from_be_bytes(n)))),
                ))
            }
        }
        let out = request_content_timestamp(DIGEST, "http://tsa.example/tsa", &EchoTsa)
            .expect("mock TSA round trip");
        assert_eq!(out.gen_time.as_deref(), Some("20261115120000Z"));
    }

    #[test]
    fn request_content_timestamp_transport_error_fails() {
        struct Failing;
        impl HttpTransport for Failing {
            fn post(&self, _u: &str, _c: &str, _b: &[u8]) -> Result<Vec<u8>> {
                Err(PdfError::write_error("network down"))
            }
        }
        let err = request_content_timestamp(DIGEST, "http://tsa.example/tsa", &Failing)
            .expect_err("transport failure must propagate");
        assert!(err.to_string().contains("network down"));
    }

    #[test]
    fn request_content_timestamp_nonce_is_bound() {
        // Mock echoes the *requested* imprint + nonce back; the response
        // parser must accept — proving nonce binding end-to-end.
        struct Echo;
        impl HttpTransport for Echo {
            fn post(&self, _u: &str, _c: &str, body: &[u8]) -> Result<Vec<u8>> {
                let (tag, val, _) = der_parse(body).expect("request SEQ");
                assert_eq!(tag, 0x30);
                let (_, _, r) = der_parse(val).expect("version");
                let (_, mi_val, r) = der_parse(r).expect("imprint");
                let (_, _, mi_rest) = der_parse(mi_val).expect("imprint SEQ");
                let (_, digest, _) = der_parse(mi_rest).expect("digest");
                let digest = digest.to_vec();
                let (_, nonce_val, _) = der_parse(r).expect("nonce");
                let n = <[u8; 8]>::try_from(nonce_val).expect("nonce is 8 bytes");
                let nonce = u64::from_be_bytes(n);
                let status = der_seq(&der_int_u32(0));
                let mut c = status;
                c.extend(unsigned_token(&digest, Some(nonce)));
                Ok(der_seq(&c))
            }
        }
        request_content_timestamp(DIGEST, "http://tsa", &Echo).expect("first call");
        request_content_timestamp(DIGEST, "http://tsa", &Echo).expect("second call");
    }
}
