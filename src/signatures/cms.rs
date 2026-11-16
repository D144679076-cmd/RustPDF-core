//! PKCS#7 / CMS SignedData builder for PDF digital signatures (RFC 5652).
//!
//! Constructs a DER-encoded CMS `ContentInfo` wrapping `SignedData` using
//! RSA-PKCS#1v15-SHA256 as the signature algorithm.

use crate::error::{PdfError, Result};

// ── Well-known OID encodings ──────────────────────────────────────────────────

/// SHA-256 digest algorithm OID: 2.16.840.1.101.3.4.2.1
pub(crate) const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
/// RSA encryption OID: 1.2.840.113549.1.1.1
pub(crate) const OID_RSA_ENCRYPTION: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// id-data OID: 1.2.840.113549.1.7.1
pub(crate) const OID_ID_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
/// id-signedData OID: 1.2.840.113549.1.7.2
pub(crate) const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
/// id-contentType attribute OID: 1.2.840.113549.1.9.3
pub(crate) const OID_CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
/// id-messageDigest attribute OID: 1.2.840.113549.1.9.4
pub(crate) const OID_MESSAGE_DIGEST: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
/// id-signingTime attribute OID: 1.2.840.113549.1.9.5
pub(crate) const OID_SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x05];
/// SHA-384 digest algorithm OID: 2.16.840.1.101.3.4.2.2
pub(crate) const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
/// SHA-512 digest algorithm OID: 2.16.840.1.101.3.4.2.3
pub(crate) const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
/// SHA-1 digest algorithm OID (deprecated — rejected in verification):
/// 1.3.14.3.2.26
pub(crate) const OID_SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
/// id-aa-timeStampToken unsignedAttr OID: 1.2.840.113549.1.9.16.2.14 (RFC 3161)
pub(crate) const OID_AA_TIMESTAMP_TOKEN: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x0e,
];
/// id-aa-contentTimeStamp signedAttr OID: 1.2.840.113549.1.9.16.2.9 (RFC 3161;
/// PAdES §6.3.1 content timestamp — lifts a signature to B-T level)
pub(crate) const OID_AA_CONTENT_TIMESTAMP: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x09,
];
/// id-ct-TSTInfo content-type OID: 1.2.840.113549.1.9.16.1.4 (RFC 3161)
pub(crate) const OID_CT_TST_INFO: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04,
];
/// sha256WithRSAEncryption signature-algorithm OID: 1.2.840.113549.1.1.11
pub(crate) const OID_SHA256WITH_RSA: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
/// sha384WithRSAEncryption: 1.2.840.113549.1.1.12
pub(crate) const OID_SHA384WITH_RSA: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
/// sha512WithRSAEncryption: 1.2.840.113549.1.1.13
pub(crate) const OID_SHA512WITH_RSA: &[u8] =
    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
/// sha1WithRSAEncryption (deprecated — rejected for chain validation):
/// 1.2.840.113549.1.1.5
pub(crate) const OID_SHA1WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05];

// ── DER primitive encoding ────────────────────────────────────────────────────

/// Encode a DER length field (short or long form).
pub(crate) fn der_len(len: usize) -> Vec<u8> {
    if len < 128 {
        vec![len as u8]
    } else if len < 256 {
        vec![0x81, len as u8]
    } else if len < 65536 {
        vec![0x82, (len >> 8) as u8, (len & 0xff) as u8]
    } else {
        let b = (len as u32).to_be_bytes();
        let start = b.iter().position(|&x| x != 0).unwrap_or(3);
        let n = 4 - start;
        let mut v = vec![0x80 | n as u8];
        v.extend_from_slice(&b[start..]);
        v
    }
}

/// Encode a DER TLV (tag, length, value).
pub(crate) fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend(der_len(content.len()));
    v.extend_from_slice(content);
    v
}

pub(crate) fn der_seq(c: &[u8]) -> Vec<u8> {
    der_tlv(0x30, c)
}
pub(crate) fn der_set(c: &[u8]) -> Vec<u8> {
    der_tlv(0x31, c)
}
pub(crate) fn der_oid(bytes: &[u8]) -> Vec<u8> {
    der_tlv(0x06, bytes)
}
pub(crate) fn der_octet(data: &[u8]) -> Vec<u8> {
    der_tlv(0x04, data)
}
pub(crate) fn der_null() -> Vec<u8> {
    vec![0x05, 0x00]
}

/// Encode a positive integer from its big-endian magnitude bytes.
pub(crate) fn der_int_pos(bytes: &[u8]) -> Vec<u8> {
    let start = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len().saturating_sub(1));
    let bytes = &bytes[start..];
    let mut c = Vec::new();
    if bytes.first().copied().unwrap_or(0) >= 0x80 {
        c.push(0x00);
    }
    c.extend_from_slice(bytes);
    der_tlv(0x02, &c)
}

/// Encode a small non-negative integer.
pub(crate) fn der_int_u32(val: u32) -> Vec<u8> {
    der_int_pos(&val.to_be_bytes())
}

/// Encode with context tag [0] constructed (0xa0).
///
/// Used for both `[0] IMPLICIT` (pass the untagged content bytes) and
/// `[0] EXPLICIT` (pass the complete inner TLV). At the byte level the
/// encoding is identical; the semantic distinction is purely in what you supply.
pub(crate) fn der_ctx0(content: &[u8]) -> Vec<u8> {
    der_tlv(0xa0, content)
}

/// Encode a UTCTime DER value from a Unix timestamp.
pub(crate) fn der_utctime(unix_ts: u64) -> Vec<u8> {
    let mut s = unix_ts;
    let sec = s % 60;
    s /= 60;
    let min = s % 60;
    s /= 60;
    let hour = s % 24;
    s /= 24;
    let (yr, mo, day) = days_since_epoch(s as u32);
    let t = format!(
        "{:02}{:02}{:02}{:02}{:02}{:02}Z",
        yr % 100,
        mo,
        day,
        hour,
        min,
        sec
    );
    der_tlv(0x17, t.as_bytes())
}

fn days_since_epoch(mut d: u32) -> (u32, u32, u32) {
    let mut y = 1970u32;
    loop {
        let leap = is_leap(y);
        let yd = if leap { 366 } else { 365 };
        if d < yd {
            break;
        }
        d -= yd;
        y += 1;
    }
    let md: [u32; 12] = [
        31,
        if is_leap(y) { 29 } else { 28 },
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
    let mut mo = 1u32;
    for &m in &md {
        if d < m {
            break;
        }
        d -= m;
        mo += 1;
    }
    (y, mo, d + 1)
}

fn is_leap(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

// ── DER parsing primitives ────────────────────────────────────────────────────

/// Parse a DER TLV, returning `(tag, value, remaining)`.
pub(crate) fn der_parse(data: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    if data.len() < 2 {
        return Err(PdfError::write_error("DER: truncated TLV"));
    }
    let tag = data[0];
    let (len, skip) = der_parse_len(&data[1..])?;
    let start = 1 + skip;
    if data.len() < start + len {
        return Err(PdfError::write_error("DER: value exceeds buffer"));
    }
    Ok((tag, &data[start..start + len], &data[start + len..]))
}

pub(crate) fn der_parse_len(data: &[u8]) -> Result<(usize, usize)> {
    if data.is_empty() {
        return Err(PdfError::write_error("DER: empty length"));
    }
    if data[0] < 0x80 {
        return Ok((data[0] as usize, 1));
    }
    let n = (data[0] & 0x7f) as usize;
    if n == 0 || n > 4 || data.len() < 1 + n {
        return Err(PdfError::write_error("DER: invalid long-form length"));
    }
    let mut len = 0usize;
    for i in 0..n {
        len = (len << 8) | data[1 + i] as usize;
    }
    Ok((len, 1 + n))
}

// ── Public signing API ────────────────────────────────────────────────────────

/// Build a detached PKCS#7 CMS `SignedData` DER for embedding in a PDF.
///
/// Single-cert, no-unsigned-attrs convenience wrapper over
/// [`build_cms_signed_data_with_chain`].
///
/// - `content_hash` — SHA-256 of the signed byte ranges (excluding `/Contents`).
/// - `private_key_der` — PKCS#8 RSA private key in DER.
/// - `cert_der` — Signer X.509 certificate in DER.
/// - `signing_time` — Optional Unix timestamp; pass `None` on WASM (no clock).
///
/// Returns a DER-encoded CMS `ContentInfo` wrapping `SignedData`.
///
/// Kept as the documented builder surface for callers embedding a timestamp
/// token manually (see `.doc/signatures-2026-06-12.md`); `sign_document` uses
/// the content-timestamp-aware variant below.
#[allow(dead_code)]
pub fn build_cms_signed_data(
    content_hash: &[u8; 32],
    private_key_der: &[u8],
    cert_der: &[u8],
    signing_time: Option<u64>,
) -> Result<Vec<u8>> {
    build_cms_signed_data_with_chain(
        content_hash,
        private_key_der,
        cert_der,
        signing_time,
        &[],
        None,
    )
}

/// Build a detached CMS `SignedData` with the full certificate chain and an
/// optional RFC 3161 timestamp token embedded as an unsigned attribute.
///
/// - `chain_certs` — Additional CA/intermediate certificates (DER) beyond the
///   signer's own; enables the verifier to build a trust path offline.
/// - `timestamp_token` — Optional RFC 3161 `TimeStampToken` (a complete DER
///   `ContentInfo`), embedded as the `id-aa-timeStampToken` unsigned attribute
///   (RFC 3161 §2.4.1). RSA PKCS#1v15 signing is deterministic, so callers can
///   sign once, request a token over `hash(signatureValue)`, and re-sign with
///   the token — `signatureValue` stays byte-identical.
///
/// All other parameters as in [`build_cms_signed_data`].
#[allow(dead_code)]
pub fn build_cms_signed_data_with_chain(
    content_hash: &[u8; 32],
    private_key_der: &[u8],
    cert_der: &[u8],
    signing_time: Option<u64>,
    chain_certs: &[Vec<u8>],
    timestamp_token: Option<&[u8]>,
) -> Result<Vec<u8>> {
    build_cms_signed_data_with_content_ts(
        content_hash,
        private_key_der,
        cert_der,
        signing_time,
        chain_certs,
        timestamp_token,
        None,
    )
}

/// Build a detached CMS `SignedData` with chain certificates, an optional
/// `id-aa-timeStampToken` *unsigned* attribute, and an optional RFC 3161
/// **content timestamp** embedded as the `id-aa-contentTimeStamp` *signed*
/// attribute (PAdES §6.3.1 — B-T level).
///
/// - `content_timestamp` — Optional `TimeStampToken` `ContentInfo` DER whose
///   messageImprint covers `content_hash`. Because it is a *signed*
///   attribute, it must be obtained **before** the signer signs; the signer
///   (see [`super::tsp::request_content_timestamp`]) fetches it over the
///   document digest first.
pub fn build_cms_signed_data_with_content_ts(
    content_hash: &[u8; 32],
    private_key_der: &[u8],
    cert_der: &[u8],
    signing_time: Option<u64>,
    chain_certs: &[Vec<u8>],
    timestamp_token: Option<&[u8]>,
    content_timestamp: Option<&[u8]>,
) -> Result<Vec<u8>> {
    // 1. Parse the PKCS#8 RSA private key.
    use rsa::pkcs8::DecodePrivateKey;
    let private_key = rsa::RsaPrivateKey::from_pkcs8_der(private_key_der)
        .map_err(|e| PdfError::write_error(format!("invalid private key: {e}")))?;

    // 2. Parse the certificate to extract issuer Name DER and serial number.
    use x509_cert::der::{Decode, Encode};
    let cert = x509_cert::Certificate::from_der(cert_der)
        .map_err(|e| PdfError::write_error(format!("invalid certificate: {e}")))?;
    let issuer_der = cert
        .tbs_certificate
        .issuer
        .to_der()
        .map_err(|e| PdfError::write_error(format!("encode issuer: {e}")))?;
    let serial_int_der = der_int_pos(cert.tbs_certificate.serial_number.as_bytes());

    // 3. Build the SignedAttributes content (what goes inside [0]/SET).
    let sha256_alg_id = {
        let mut v = der_oid(OID_SHA256);
        v.extend(der_null());
        der_seq(&v)
    };
    // contentType attribute
    let ct_attr = {
        let val = der_set(&der_oid(OID_ID_DATA));
        let mut a = der_oid(OID_CONTENT_TYPE);
        a.extend(val);
        der_seq(&a)
    };
    // messageDigest attribute
    let md_attr = {
        let val = der_set(&der_octet(content_hash));
        let mut a = der_oid(OID_MESSAGE_DIGEST);
        a.extend(val);
        der_seq(&a)
    };

    let mut attrs = Vec::new();
    attrs.extend(ct_attr);
    if let Some(ts) = signing_time {
        let time_attr = {
            let val = der_set(&der_utctime(ts));
            let mut a = der_oid(OID_SIGNING_TIME);
            a.extend(val);
            der_seq(&a)
        };
        attrs.extend(time_attr);
    }
    attrs.extend(md_attr);
    if let Some(ts_token) = content_timestamp {
        // id-aa-contentTimeStamp: SET OF TimeStampToken (ContentInfo).
        let ts_attr = {
            let mut a = der_oid(OID_AA_CONTENT_TIMESTAMP);
            a.extend(der_set(ts_token));
            der_seq(&a)
        };
        attrs.extend(ts_attr);
    }

    // 4. DER-encode as a SET for signing (RFC 5652 §5.4 — replace [0] with SET).
    let signed_attrs_set = der_set(&attrs);

    // 5. Sign with RSA PKCS#1v15-SHA256 (deterministic).
    use rsa::pkcs1v15::SigningKey;
    use rsa::signature::Signer;
    use sha2::Sha256;
    let signing_key = SigningKey::<Sha256>::new(private_key);
    let sig_obj = signing_key.sign(&signed_attrs_set);
    use rsa::signature::SignatureEncoding;
    let sig_bytes = sig_obj.to_bytes().to_vec();

    // 6. Build IssuerAndSerialNumber.
    let iss_and_serial = {
        let mut c = issuer_der;
        c.extend(serial_int_der);
        der_seq(&c)
    };

    let rsa_alg_id = {
        let mut v = der_oid(OID_RSA_ENCRYPTION);
        v.extend(der_null());
        der_seq(&v)
    };

    // 7. Build SignerInfo (version 1, issuerAndSerialNumber sid).
    let signer_info = {
        let mut c = der_int_u32(1);
        c.extend(iss_and_serial);
        c.extend(sha256_alg_id.clone());
        c.extend(der_ctx0(&attrs)); // [0] IMPLICIT signedAttrs
        c.extend(rsa_alg_id.clone());
        c.extend(der_octet(&sig_bytes));
        if let Some(token) = timestamp_token {
            // [1] IMPLICIT unsignedAttrs — SET OF Attribute.
            let ts_attr = {
                let mut a = der_oid(OID_AA_TIMESTAMP_TOKEN);
                a.extend(der_set(token)); // SET OF TimeStampToken (ContentInfo)
                der_seq(&a)
            };
            c.extend(der_tlv(0xa1, &ts_attr));
        }
        der_seq(&c)
    };

    // 8. Build SignedData.
    let encap_ci = der_seq(&der_oid(OID_ID_DATA)); // no eContent — detached
    let certs_block = if chain_certs.is_empty() {
        // Legacy shape: single cert DER directly inside [0] IMPLICIT.
        der_ctx0(cert_der)
    } else {
        // RFC 5652 §9.1: [0] IMPLICIT CertificateSet — SET OF Certificate.
        let mut set_c = cert_der.to_vec();
        for extra in chain_certs {
            set_c.extend_from_slice(extra);
        }
        der_ctx0(&der_set(&set_c))
    };
    let signed_data = {
        let mut c = der_int_u32(1); // version 1
        c.extend(der_set(&sha256_alg_id)); // digestAlgorithms
        c.extend(encap_ci); // encapContentInfo
        c.extend(certs_block); // [0] IMPLICIT certificates
        c.extend(der_set(&signer_info)); // signerInfos
        der_seq(&c)
    };

    // 9. Wrap in ContentInfo.
    let content_info = {
        let mut ci = der_oid(OID_SIGNED_DATA);
        ci.extend(der_ctx0(&signed_data)); // [0] EXPLICIT content
        der_seq(&ci)
    };

    Ok(content_info)
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_wrappers_round_trip_parse() {
        // Exercise the public convenience wrappers (kept as the documented
        // builder API for callers embedding tokens manually) with the real
        // test key/cert, and parse the result back with the structured parser.
        use crate::signatures::cms_parse::parse_cms_signed_data;

        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let key = std::fs::read(base.join("test_key.der")).expect("test key fixture");
        let cert = std::fs::read(base.join("test_cert.der")).expect("test cert fixture");
        let hash = [0x11u8; 32];

        let plain = build_cms_signed_data(&hash, &key, &cert, None).expect("plain build");
        let parsed = parse_cms_signed_data(&plain).expect("parse");
        assert_eq!(parsed.signer.message_digest, Some(&hash[..]));
        assert!(parsed.signer.content_timestamp.is_none());

        let chained =
            build_cms_signed_data_with_chain(&hash, &key, &cert, None, &[cert.clone()], None)
                .expect("chain build");
        let parsed = parse_cms_signed_data(&chained).expect("parse chain shape");
        assert_eq!(parsed.certificates.len(), 2, "signer + chain cert");
    }

    #[test]
    fn der_len_short() {
        assert_eq!(der_len(0), vec![0x00]);
        assert_eq!(der_len(127), vec![0x7f]);
    }

    #[test]
    fn der_len_long() {
        assert_eq!(der_len(128), vec![0x81, 0x80]);
        assert_eq!(der_len(256), vec![0x82, 0x01, 0x00]);
    }

    #[test]
    fn der_int_pos_positive() {
        // 0x80 needs a 0x00 prefix to stay positive
        assert_eq!(der_int_pos(&[0x80]), vec![0x02, 0x02, 0x00, 0x80]);
        // 0x01 does not
        assert_eq!(der_int_pos(&[0x01]), vec![0x02, 0x01, 0x01]);
    }

    #[test]
    fn der_parse_roundtrip() {
        let encoded = der_seq(b"hello");
        let (tag, val, rest) = der_parse(&encoded).unwrap();
        assert_eq!(tag, 0x30);
        assert_eq!(val, b"hello");
        assert!(rest.is_empty());
    }

    #[test]
    fn utctime_smoke() {
        // Unix timestamp 0 → 700101000000Z
        let t = der_utctime(0);
        assert_eq!(t[0], 0x17); // UTCTime tag
        let s = std::str::from_utf8(&t[2..]).unwrap();
        assert!(s.ends_with('Z'));
    }
}
