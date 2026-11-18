//! PDF digital signature verifier (ISO 32000-1 §12.8, RFC 5652).
//!
//! Reads every `/Sig` field in the document's AcroForm, reconstructs the
//! signed byte ranges from `/ByteRange`, hashes them with SHA-256, and
//! verifies the embedded PKCS#7 CMS `SignedData` structure.

use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};
use x509_cert::der::{Decode, Encode};

/// Result of verifying a single signature field.
#[derive(Debug, Clone)]
pub struct SignatureVerification {
    /// PDF field name (`/T`) of the signature field.
    pub field_name: String,
    /// Whether the mathematical signature is valid.
    pub signature_valid: bool,
    /// Whether the signed byte ranges cover the entire file (except `/Contents`).
    /// `false` after an LTV DSS append — expected per §12.8.4.
    pub covers_whole_file: bool,
    /// Subject common-name extracted from the signer certificate, if parseable.
    pub signer_name: Option<String>,
    /// RFC 3161 timestamp `genTime` (string as encoded, e.g. GeneralizedTime),
    /// when the CMS carries an `id-aa-timeStampToken` unsigned attribute.
    pub timestamp: Option<String>,
    /// Whether the timestamp token's *inner* CMS signature cryptographically
    /// verifies with the TSA certificate embedded in the token (offline
    /// integrity check; nonce/nonce-binding deferred). `None` = no token or
    /// unparsable.
    pub timestamp_trusted: Option<bool>,
    /// Certificate chain outcome (embedded pool only). `None` when the
    /// signature itself failed before chain work was meaningful.
    pub chain: Option<super::chain::ChainOutcome>,
    /// Revocation status from embedded CRL/OCSP material (CMS `[1]` +
    /// `Catalog /DSS` pools and the signature's `/VRI` entry). Defaults to
    /// `Unknown` when no usable material exists — *not* a positive assertion.
    pub revocation: super::revocation::RevocationStatus,
    /// Effective PAdES baseline profile level (ETSI EN 319 142-1), *derived*
    /// from what the signature actually carries — a missing/unverifiable
    /// timestamp or revocation material downgrades the reported level.
    pub pades_level: super::pades::PadesLevel,
    /// `true` when this entry is a DocTimeStamp (`/SubFilter /ETSI.RFC3161`)
    /// rather than a signer signature: `signature_valid` = the token's
    /// messageImprint covers the `/ByteRange` bytes, `timestamp_trusted` =
    /// the TSA token's own CMS verifies offline.
    pub doc_timestamp: bool,
    /// Human-readable error, present when `signature_valid` is false.
    pub error: Option<String>,
}

/// Verify all digital signatures present in `doc_bytes`.
///
/// Returns one [`SignatureVerification`] per `/Sig` field found. Returns an
/// empty `Vec` when the document contains no AcroForm or no signature fields.
pub fn verify_signatures(doc_bytes: &[u8]) -> Result<Vec<SignatureVerification>> {
    verify_signatures_impl(doc_bytes, None, None)
}

/// Verify all signatures, *fetching* missing revocation material over the
/// injected `transport` (AIA chasing, Phase B).
///
/// Embedded material (CMS `[1]`, DSS, VRI) is consulted first — the fetched
/// material is only used when the offline verdict is
/// [`super::revocation::RevocationStatus::Unknown`]. Fetched responses are
/// held to the same bar: OCSP signature verification + certID binding
/// (fail-closed), CRL issuer match + signature verification. Without a
/// usable issuer cert in the pool, no fetch is attempted (certID binding is
/// impossible → stays `Unknown`).
pub fn verify_signatures_with_transport(
    doc_bytes: &[u8],
    transport: &dyn super::tsp::HttpTransport,
) -> Result<Vec<SignatureVerification>> {
    verify_signatures_impl(doc_bytes, None, Some(transport))
}

/// Verify all signatures against an explicit trust-anchor [`super::trust::TrustStore`]
/// (enterprise-bundled roots) instead of the default store.
///
/// `transport` is optional: `None` = fully offline (embedded DSS/CMS material
/// only), `Some(t)` = fetch missing revocation material on `Unknown` verdicts
/// (AIA chasing, Phase B). Without the `trust-roots` feature the default
/// store is empty (legacy anchor-free behaviour) — this entry point is how a
/// host anchors verification to *its own* bundled roots on any feature set.
pub fn verify_signatures_with_store(
    doc_bytes: &[u8],
    store: &super::trust::TrustStore,
    transport: Option<&dyn super::tsp::HttpTransport>,
) -> Result<Vec<SignatureVerification>> {
    verify_signatures_impl(doc_bytes, Some(store), transport)
}

fn verify_signatures_impl(
    doc_bytes: &[u8],
    store: Option<&super::trust::TrustStore>,
    transport: Option<&dyn super::tsp::HttpTransport>,
) -> Result<Vec<SignatureVerification>> {
    let doc = PdfDocument::parse(doc_bytes.to_vec())?;

    let acroform = match get_acroform(&doc)? {
        Some(d) => d,
        None => return Ok(vec![]),
    };

    let fields = match acroform.get("Fields") {
        Some(PdfObject::Array(arr)) => arr.clone(),
        _ => return Ok(vec![]),
    };

    let mut results = Vec::new();
    for field_ref in &fields {
        if let Some(v) = verify_field(&doc, field_ref, doc_bytes, store, transport)? {
            results.push(v);
        }
    }

    // B-LTA: an archive DocTimeStamp after a signature upgrades that
    // signature's derived level — only from B-LT (archive timestamps do not
    // manufacture revocation material; see pades::upgrade_with_archive_timestamp).
    let mut last_signature: Option<usize> = None;
    for idx in 0..results.len() {
        if results[idx].doc_timestamp {
            if let Some(i) = last_signature {
                results[i].pades_level =
                    super::pades::upgrade_with_archive_timestamp(results[i].pades_level);
            }
        } else {
            last_signature = Some(idx);
        }
    }

    Ok(results)
}

// ── Internal helpers ──────────────────────────────────────────────────────────

fn get_acroform(doc: &PdfDocument) -> Result<Option<PdfDict>> {
    let root_ref = match doc.trailer.get("Root") {
        Some(r) => r.clone(),
        None => return Ok(None),
    };
    let catalog = doc.resolve(&root_ref)?;
    let cat_dict = match catalog.as_dict() {
        Some(d) => d.clone(),
        None => return Ok(None),
    };
    match cat_dict.get("AcroForm") {
        Some(PdfObject::Reference(id, _)) => {
            let id = *id;
            let obj = doc.get_object(id)?;
            Ok(obj.as_dict().cloned())
        }
        Some(PdfObject::Dictionary(d)) => Ok(Some(d.clone())),
        _ => Ok(None),
    }
}

fn verify_field(
    doc: &PdfDocument,
    field_ref: &PdfObject,
    doc_bytes: &[u8],
    store: Option<&super::trust::TrustStore>,
    transport: Option<&dyn super::tsp::HttpTransport>,
) -> Result<Option<SignatureVerification>> {
    let field_obj = doc.resolve(field_ref)?;
    let field_dict = match field_obj.as_dict() {
        Some(d) => d.clone(),
        None => return Ok(None),
    };

    // Only process /Sig fields.
    let ft = match field_dict.get("FT") {
        Some(PdfObject::Name(n)) => n.clone(),
        _ => return Ok(None),
    };
    if ft != "Sig" {
        return Ok(None);
    }

    let field_name = match field_dict.get("T") {
        Some(PdfObject::String(b)) => String::from_utf8_lossy(b).to_string(),
        _ => "<unnamed>".to_owned(),
    };

    // Resolve /V (the signature value dictionary).
    let sig_value_obj = match field_dict.get("V") {
        Some(PdfObject::Reference(id, _)) => {
            let id = *id;
            doc.get_object(id)?
        }
        Some(obj) => obj.clone(),
        None => {
            return Ok(Some(err_result(field_name, "missing /V in sig field")));
        }
    };
    let sig_dict = match sig_value_obj.as_dict() {
        Some(d) => d.clone(),
        None => return Ok(Some(err_result(field_name, "/V is not a dictionary"))),
    };

    // /ByteRange: [r1_start r1_len r2_start r2_len]
    let byte_range = match sig_dict.get("ByteRange") {
        Some(PdfObject::Array(arr)) if arr.len() == 4 => arr.clone(),
        _ => {
            return Ok(Some(err_result(
                field_name,
                "missing or invalid /ByteRange",
            )))
        }
    };
    let r1s = extract_u64(&byte_range[0]);
    let r1l = extract_u64(&byte_range[1]);
    let r2s = extract_u64(&byte_range[2]);
    let r2l = extract_u64(&byte_range[3]);
    let file_len = doc_bytes.len() as u64;
    let covers_whole_file = r1s == 0 && (r2s + r2l) == file_len;

    if r1s + r1l > file_len || r2s + r2l > file_len {
        return Ok(Some(SignatureVerification {
            field_name,
            signature_valid: false,
            covers_whole_file,
            signer_name: None,
            timestamp: None,
            timestamp_trusted: None,
            chain: None,
            revocation: super::revocation::RevocationStatus::Unknown,
            pades_level: super::pades::PadesLevel::Bb,
            doc_timestamp: false,
            error: Some("/ByteRange extends beyond file".to_owned()),
        }));
    }

    // /Contents: the raw DER bytes of the CMS SignedData (stored as a PDF string).
    let contents_bytes = match sig_dict.get("Contents") {
        Some(PdfObject::String(b)) => b.clone(),
        _ => return Ok(Some(err_result(field_name, "missing /Contents"))),
    };
    // Strip trailing zero-padding from the reserved slot.
    let cms_end = contents_bytes
        .iter()
        .rposition(|&b| b != 0)
        .map(|p| p + 1)
        .unwrap_or(0);
    let cms_der = &contents_bytes[..cms_end];

    // DocTimeStamp (ETSI.RFC3161): the token *is* the signature — validate
    // imprint over the ByteRange + token CMS offline, no signer-key CMS path.
    let subfilter = match sig_dict.get("SubFilter") {
        Some(PdfObject::Name(n)) => n.clone(),
        _ => String::new(),
    };
    if subfilter == super::pades::SUBFILTER_ETSI_RFC3161 {
        return verify_doc_timestamp_field(
            field_name,
            cms_der,
            &doc_bytes[r1s as usize..(r1s + r1l) as usize],
            &doc_bytes[r2s as usize..(r2s + r2l) as usize],
            covers_whole_file,
        );
    }

    // Hash the two signed byte ranges (digest chosen from the signer's
    // `digestAlgorithm` inside `verify_cms_signed_data`).
    let outcome = verify_cms_signed_data(
        cms_der,
        &doc_bytes[r1s as usize..(r1s + r1l) as usize],
        &doc_bytes[r2s as usize..(r2s + r2l) as usize],
    );
    match outcome {
        Ok((signer_name, timestamp, timestamp_trusted)) => {
            // Post-signature cryptographic checks: chain + revocation over the
            // embedded material (CMS pool ∪ DSS pools ∪ this VRI entry).
            let chain = Some(chain_check(doc, cms_der, store));
            let revocation = match transport {
                Some(t) => revocation_check_net(doc, cms_der, t),
                None => revocation_check(doc, cms_der),
            };
            let has_revocation_material =
                revocation != super::revocation::RevocationStatus::Unknown;
            let pades_level = super::pades::detect_level(
                timestamp_trusted == Some(true),
                has_revocation_material,
            );
            Ok(Some(SignatureVerification {
                field_name,
                signature_valid: true,
                covers_whole_file,
                signer_name,
                timestamp,
                timestamp_trusted,
                chain,
                revocation,
                pades_level,
                doc_timestamp: false,
                error: None,
            }))
        }
        Err(e) => Ok(Some(SignatureVerification {
            field_name,
            signature_valid: false,
            covers_whole_file,
            signer_name: None,
            timestamp: None,
            timestamp_trusted: None,
            chain: None,
            revocation: super::revocation::RevocationStatus::Unknown,
            pades_level: super::pades::PadesLevel::Bb,
            doc_timestamp: false,
            error: Some(e.to_string()),
        })),
    }
}

/// Current time as Unix seconds on native targets; `None` on WASM (no clock).
fn now_unix() -> Option<u64> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

/// Chain validation over CMS certificates ∪ DSS /Certs ∪ VRI /Cert material.
///
/// `store` overrides the default anchor set: `Some` validates against the
/// caller's anchors (enterprise-bundled roots), `None` falls back to the
/// bundled Mozilla root store with the `trust-roots` feature (loaded once,
/// lazily) or legacy anchor-free validation without it. The outcome carries
/// a [`super::chain::TrustLevel`].
fn chain_check(
    doc: &PdfDocument,
    cms_der: &[u8],
    store: Option<&super::trust::TrustStore>,
) -> super::chain::ChainOutcome {
    let Ok(parsed) = super::cms_parse::parse_cms_signed_data(cms_der) else {
        return super::chain::ChainOutcome::default();
    };
    let mut pool: Vec<Vec<u8>> = parsed.certificates.iter().map(|c| c.to_vec()).collect();
    let signer_der = pool.first().cloned().unwrap_or_default();
    extend_pool_from_dss(doc, &mut pool, DssKind::Certs, cms_der);
    let pool_refs: Vec<&[u8]> = pool.iter().map(|c| c.as_slice()).collect();
    if let Some(store) = store {
        return super::chain::validate_chain_anchored(&signer_der, &pool_refs, store, now_unix());
    }
    #[cfg(feature = "trust-roots")]
    {
        use std::sync::OnceLock;
        static STORE: OnceLock<super::trust::TrustStore> = OnceLock::new();
        let store = STORE.get_or_init(|| {
            super::trust::TrustStore::mozilla()
                .unwrap_or_else(|_| super::trust::TrustStore::empty())
        });
        super::chain::validate_chain_anchored(&signer_der, &pool_refs, store, now_unix())
    }
    #[cfg(not(feature = "trust-roots"))]
    {
        super::chain::validate_chain(&signer_der, &pool_refs, now_unix())
    }
}

/// Revocation check over CMS CRLs ∪ DSS /CRLs /OCSPs ∪ VRI /CRL /OCSP material.
fn revocation_check(doc: &PdfDocument, cms_der: &[u8]) -> super::revocation::RevocationStatus {
    use super::revocation::{self, RevocationStatus};

    let Ok(parsed) = super::cms_parse::parse_cms_signed_data(cms_der) else {
        return RevocationStatus::Unknown;
    };
    let Some(signer_der) = parsed.certificates.first() else {
        return RevocationStatus::Unknown;
    };
    let Ok(signer) = x509_cert::certificate::Certificate::from_der(signer_der) else {
        return RevocationStatus::Unknown;
    };

    // Material: CMS CRLs first, then DSS pools + the matching VRI entry.
    let mut crl_material: Vec<Vec<u8>> = parsed.crls.iter().map(|c| c.to_vec()).collect();
    let mut ocsp_material: Vec<Vec<u8>> = Vec::new();
    extend_pool_from_dss(doc, &mut crl_material, DssKind::Crls, cms_der);
    extend_pool_from_dss(doc, &mut ocsp_material, DssKind::Ocsps, cms_der);

    let pool: Vec<Vec<u8>> = parsed
        .certificates
        .iter()
        .map(|c| c.to_vec())
        .collect::<Vec<_>>();
    let pool_refs: Vec<&[u8]> = pool.iter().map(|c| c.as_slice()).collect();
    let now = now_unix();

    // CRLs: prefer a verified Revoked verdict over anything else.
    let mut status = RevocationStatus::Unknown;
    for crl in &crl_material {
        match revocation::check_crl_for(&signer, crl, &pool_refs, now) {
            Ok(Some(RevocationStatus::Revoked)) => return RevocationStatus::Revoked,
            Ok(Some(RevocationStatus::Good)) => status = RevocationStatus::Good,
            _ => {}
        }
    }

    // OCSPs: only count responses whose own signature verifies offline.
    // certID hashes must be over the *issuer's* key (RFC 6960 §4.1.1) —
    // locate the issuer cert in the pool (self-signed ⇒ the signer itself);
    // without it, an OCSP match is impossible (fail closed → Unknown).
    let signer_issuer_der = match x509_cert::der::Encode::to_der(&signer.tbs_certificate.issuer) {
        Ok(d) => d,
        Err(_) => return status,
    };
    let issuer_cert = pool.iter().find_map(|der| {
        let c = x509_cert::certificate::Certificate::from_der(der).ok()?;
        let subject = x509_cert::der::Encode::to_der(&c.tbs_certificate.subject).ok()?;
        (subject == signer_issuer_der).then_some(c)
    });
    let Some(issuer_cert) = issuer_cert else {
        return status;
    };
    let Ok((sha1_name, sha1_key)) = revocation::sha1_certid_hashes(&signer, &issuer_cert) else {
        return status;
    };
    let Ok((sha256_name, sha256_key)) = revocation::sha256_certid_hashes(&signer, &issuer_cert)
    else {
        return status;
    };
    for ocsp in &ocsp_material {
        let Ok(Some(basic)) = revocation::extract_basic_response(ocsp) else {
            continue;
        };
        let Ok(verified) = revocation::verify_ocsp_signature(&basic, &pool_refs) else {
            continue;
        };
        if !verified {
            continue;
        }
        let Ok(responses) = revocation::parse_ocsp_response(&basic) else {
            continue;
        };
        match revocation::check_ocsp_for(
            &responses,
            signer.tbs_certificate.serial_number.as_bytes(),
            &sha1_name,
            &sha1_key,
            &sha256_name,
            &sha256_key,
        ) {
            RevocationStatus::Revoked => return RevocationStatus::Revoked,
            RevocationStatus::Good => status = RevocationStatus::Good,
            RevocationStatus::Unknown => {}
        }
    }
    status
}

/// Revocation check with network fallback: embedded material first (offline
/// verdict reused as-is), then AIA/CRLDP fetches over the injected transport
/// when the offline verdict is `Unknown`.
fn revocation_check_net(
    doc: &PdfDocument,
    cms_der: &[u8],
    transport: &dyn super::tsp::HttpTransport,
) -> super::revocation::RevocationStatus {
    use super::revocation::RevocationStatus;

    let offline = revocation_check(doc, cms_der);
    if offline != RevocationStatus::Unknown {
        return offline; // embedded material already decided — never fetch
    }

    // Fetch fallback: needs the signer + its issuer cert from the pool
    // (OCSP certIDs hash the issuer's key; without it, binding is impossible
    // → stay Unknown, fail closed).
    let Ok(parsed) = super::cms_parse::parse_cms_signed_data(cms_der) else {
        return RevocationStatus::Unknown;
    };
    let pool: Vec<Vec<u8>> = parsed.certificates.iter().map(|c| c.to_vec()).collect();
    let Some((signer, issuer)) = super::signer::signer_and_issuer(&pool) else {
        return RevocationStatus::Unknown;
    };
    let pool_refs: Vec<&[u8]> = pool.iter().map(|c| c.as_slice()).collect();
    let issuer_der = match issuer.tbs_certificate.subject.to_der() {
        Ok(d) => d,
        Err(_) => return RevocationStatus::Unknown,
    };

    let mut status = RevocationStatus::Unknown;
    let nonce = super::tsp::nonce_value();
    if let Ok(urls) = super::fetch::aia_ocsp_urls(&signer) {
        for url in urls {
            match super::fetch::fetch_ocsp(
                &signer,
                &issuer,
                &url,
                transport,
                Some(nonce),
                &pool_refs,
            ) {
                Ok(f) => match f.status {
                    RevocationStatus::Revoked => return RevocationStatus::Revoked,
                    RevocationStatus::Good => status = RevocationStatus::Good,
                    RevocationStatus::Unknown => {}
                },
                Err(e) => log::debug!("OCSP fetch from {url} unavailable: {e}"),
            }
        }
    }
    if let Ok(urls) = super::fetch::crl_distribution_urls(&signer) {
        for url in urls {
            match super::fetch::fetch_crl(&signer, &issuer, &url, transport, now_unix()) {
                Ok((_, s)) => match s {
                    RevocationStatus::Revoked => return RevocationStatus::Revoked,
                    RevocationStatus::Good => status = RevocationStatus::Good,
                    RevocationStatus::Unknown => {}
                },
                Err(e) => log::debug!("CRL fetch from {url} unavailable: {e}"),
            }
        }
    }
    let _ = issuer_der; // (kept for future delegated-responder checks)
    status
}

/// Append DER payloads from `Catalog /DSS` pools and the VRI entry matching
/// this signature's `/Contents` SHA-1 into `pool`.
fn extend_pool_from_dss(doc: &PdfDocument, pool: &mut Vec<Vec<u8>>, kind: DssKind, cms_der: &[u8]) {
    use sha1::{Digest, Sha1};

    let Some(root_ref) = doc.trailer.get("Root").cloned() else {
        return;
    };
    let Ok(catalog) = doc.resolve(&root_ref) else {
        return;
    };
    let Some(cat_dict) = catalog.as_dict() else {
        return;
    };
    let Ok(Some(dss)) = super::dss::parse_dss(doc, cat_dict) else {
        return;
    };

    // VRI key: uppercase hex SHA-1 of the signature /Contents DER.
    let vri_key: String = Sha1::digest(cms_der)
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect();
    let vri = dss
        .vri
        .iter()
        .find(|v| v.signature_hash_hex.eq_ignore_ascii_case(&vri_key));

    for item in kind.pick(&dss, vri) {
        if let Ok(der) = item.der(doc) {
            pool.push(der);
        }
    }
}

/// Which DSS pool to pull from.
#[derive(Clone, Copy)]
enum DssKind {
    Certs,
    Crls,
    Ocsps,
}

impl DssKind {
    fn pick<'a>(
        self,
        dss: &'a super::dss::DocumentSecurityStore,
        vri: Option<&'a super::dss::VriInfo>,
    ) -> Vec<&'a super::dss::DssItem> {
        match (self, vri) {
            (DssKind::Certs, Some(v)) => dss.certs.iter().chain(v.cert_refs.iter()).collect(),
            (DssKind::Certs, None) => dss.certs.iter().collect(),
            (DssKind::Crls, Some(v)) => dss.crls.iter().chain(v.crl_refs.iter()).collect(),
            (DssKind::Crls, None) => dss.crls.iter().collect(),
            (DssKind::Ocsps, Some(v)) => dss.ocsps.iter().chain(v.ocsp_refs.iter()).collect(),
            (DssKind::Ocsps, None) => dss.ocsps.iter().collect(),
        }
    }
}

fn err_result(field_name: String, msg: &str) -> SignatureVerification {
    SignatureVerification {
        field_name,
        signature_valid: false,
        covers_whole_file: false,
        signer_name: None,
        timestamp: None,
        timestamp_trusted: None,
        chain: None,
        revocation: super::revocation::RevocationStatus::Unknown,
        pades_level: super::pades::PadesLevel::Bb,
        doc_timestamp: false,
        error: Some(msg.to_owned()),
    }
}

fn extract_u64(obj: &PdfObject) -> u64 {
    match obj {
        PdfObject::Integer(n) => *n as u64,
        PdfObject::Real(f) => *f as u64,
        _ => 0,
    }
}

// ── CMS verification ──────────────────────────────────────────────────────────

/// Verify the CMS `SignedData` `cms_der` over the two signed byte ranges
/// `range1`/`range2`.
///
/// Uses the structured CMS parser (`cms_parse`) instead of hand-walking DER.
/// The digest is selected from the signer's `digestAlgorithm` (SHA-256/384/512;
/// SHA-1 is rejected as deprecated). Returns the signer's common name, the
/// RFC 3161 timestamp `genTime` (when a token is present), and whether that
/// token's own CMS signature verifies against its embedded TSA certificate
/// (offline integrity; nonce binding deferred).
fn verify_doc_timestamp_field(
    field_name: String,
    token_der: &[u8],
    range1: &[u8],
    range2: &[u8],
    covers_whole_file: bool,
) -> Result<Option<SignatureVerification>> {
    use super::tsp::tst_imprint_digest;

    let imprint = match tst_imprint_digest(token_der) {
        Ok(d) => d,
        Err(e) => {
            return Ok(Some(err_result(
                field_name,
                &format!("DocTimeStamp token unparsable: {e}"),
            )))
        }
    };

    // The imprint's hash algorithm is inside the token; match by trying the
    // supported digest algorithms (SHA-256 is what our builder requests).
    use sha2::{Digest, Sha256, Sha384, Sha512};
    let mut h256 = Sha256::new();
    h256.update(range1);
    h256.update(range2);
    let mut h384 = Sha384::new();
    h384.update(range1);
    h384.update(range2);
    let mut h512 = Sha512::new();
    h512.update(range1);
    h512.update(range2);
    let imprint_ok = imprint == h256.finalize().to_vec()
        || imprint == h384.finalize().to_vec()
        || imprint == h512.finalize().to_vec();

    // Offline token integrity + genTime.
    let (timestamp, timestamp_trusted) = match super::revocation::verify_timestamp_token(token_der)
    {
        Ok(Some((gen_time, verified))) => (Some(gen_time), Some(verified)),
        Ok(None) => (None, None),
        Err(e) => {
            return Ok(Some(err_result(
                field_name,
                &format!("DocTimeStamp token invalid: {e}"),
            )))
        }
    };

    // TSA cert common name (token's embedded cert pool, first entry).
    let signer_name = super::cms_parse::parse_cms_signed_data(token_der)
        .ok()
        .and_then(|parsed| parsed.certificates.first().copied())
        .and_then(extract_common_name);
    Ok(Some(SignatureVerification {
        field_name,
        signature_valid: imprint_ok,
        covers_whole_file,
        signer_name,
        timestamp,
        timestamp_trusted,
        chain: None,
        revocation: super::revocation::RevocationStatus::Unknown,
        pades_level: super::pades::PadesLevel::Bb,
        doc_timestamp: true,
        error: None,
    }))
}

fn verify_cms_signed_data(
    cms_der: &[u8],
    range1: &[u8],
    range2: &[u8],
) -> Result<(Option<String>, Option<String>, Option<bool>)> {
    use super::cms::{
        der_set, OID_RSA_ENCRYPTION, OID_SHA1WITH_RSA, OID_SHA256WITH_RSA, OID_SHA384WITH_RSA,
        OID_SHA512WITH_RSA,
    };
    use super::cms_parse::{parse_cms_signed_data, timestamp_gen_time};

    let parsed = parse_cms_signed_data(cms_der)?;

    // Digest from the signer's digestAlgorithm.
    use sha2::{Digest, Sha256, Sha384, Sha512};
    let embedded_hash: Vec<u8> = match parsed.signer.digest_algorithm {
        super::cms::OID_SHA256 => Sha256::digest([range1, range2].concat()).to_vec(),
        super::cms::OID_SHA384 => Sha384::digest([range1, range2].concat()).to_vec(),
        super::cms::OID_SHA512 => Sha512::digest([range1, range2].concat()).to_vec(),
        super::cms::OID_SHA1 => {
            return Err(PdfError::write_error(
                "signature uses deprecated SHA-1 digest — rejected",
            ))
        }
        _ => {
            return Err(PdfError::write_error(
                "unsupported digest algorithm in signerInfo",
            ))
        }
    };

    let signed_attrs_val = parsed
        .signer
        .signed_attrs
        .ok_or_else(|| PdfError::write_error("expected [0] signedAttrs tag in SignerInfo"))?;
    // RFC 5652 §5.4: replace [0] IMPLICIT with SET tag for hashing.
    let signed_attrs_set = der_set(signed_attrs_val);

    // Verify the embedded messageDigest matches our computed hash.
    let md = parsed
        .signer
        .message_digest
        .ok_or_else(|| PdfError::write_error("messageDigest attribute not found"))?;
    if md != embedded_hash {
        return Err(PdfError::write_error(
            "messageDigest does not match signed byte ranges hash",
        ));
    }

    // Signature-algorithm OID: our builder emits rsaEncryption; real-world
    // signers typically emit sha*WithRSAEncryption. Reject sha1WithRSA.
    let sig_alg = parsed.signer.signature_algorithm;
    if sig_alg == OID_SHA1WITH_RSA {
        return Err(PdfError::write_error(
            "signature uses deprecated sha1WithRSAEncryption — rejected",
        ));
    }
    if sig_alg != OID_RSA_ENCRYPTION
        && sig_alg != OID_SHA256WITH_RSA
        && sig_alg != OID_SHA384WITH_RSA
        && sig_alg != OID_SHA512WITH_RSA
    {
        return Err(PdfError::write_error(
            "unsupported signature algorithm (expected RSA PKCS#1v15)",
        ));
    }

    // Signer certificate: first entry of the parsed certificate pool (the
    // builder emits the signer's own cert first). Limitation logged: sid
    // (issuer/serial) matching against the pool is chain-validation work.
    let cert_der = parsed
        .certificates
        .first()
        .copied()
        .ok_or_else(|| PdfError::write_error("no certificate in SignedData [0] block"))?;
    let signer_name = extract_common_name(cert_der);

    // Extract the RSA public key from the certificate and verify.
    use x509_cert::der::{Decode, Encode};
    let cert = x509_cert::Certificate::from_der(cert_der)
        .map_err(|e| PdfError::write_error(format!("cert parse: {e}")))?;
    let spki_der = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| PdfError::write_error(format!("SPKI encode: {e}")))?;

    use rsa::pkcs8::DecodePublicKey;
    let pub_key = rsa::RsaPublicKey::from_public_key_der(&spki_der)
        .map_err(|e| PdfError::write_error(format!("RSA public key: {e}")))?;

    use rsa::pkcs1v15::VerifyingKey;
    use rsa::signature::Verifier;
    let sig = rsa::pkcs1v15::Signature::try_from(parsed.signer.signature)
        .map_err(|e| PdfError::write_error(format!("RSA signature parse: {e}")))?;
    let sig_alg = sig_alg.to_vec();
    let digest_alg = parsed.signer.digest_algorithm.to_vec();
    match (sig_alg.as_slice(), digest_alg.as_slice()) {
        (OID_SHA384WITH_RSA, _) | (_, super::cms::OID_SHA384) => {
            VerifyingKey::<sha2::Sha384>::new(pub_key)
                .verify(&signed_attrs_set, &sig)
                .map_err(|e| PdfError::write_error(format!("RSA verify failed: {e}")))
        }
        (OID_SHA512WITH_RSA, _) | (_, super::cms::OID_SHA512) => {
            VerifyingKey::<sha2::Sha512>::new(pub_key)
                .verify(&signed_attrs_set, &sig)
                .map_err(|e| PdfError::write_error(format!("RSA verify failed: {e}")))
        }
        // rsaEncryption or sha256WithRSA → SHA-256 (the default digest here).
        _ => VerifyingKey::<sha2::Sha256>::new(pub_key)
            .verify(&signed_attrs_set, &sig)
            .map_err(|e| PdfError::write_error(format!("RSA verify failed: {e}"))),
    }?;

    // RFC 3161 timestamp token: surface genTime, plus an offline integrity
    // check of the token's own CMS signature (TSA cert embedded in the token).
    let mut timestamp = None;
    let mut timestamp_trusted = None;

    // PAdES B-T content timestamp (signed attribute): its messageImprint must
    // equal the document digest — this binds the TSA time to *this* content.
    if let Some(ct) = parsed.signer.content_timestamp {
        match super::tsp::tst_imprint_digest(ct) {
            Ok(imprint) if imprint == embedded_hash.as_slice() => {
                match super::revocation::verify_timestamp_token(ct) {
                    Ok(Some((gen_time, verified))) => {
                        timestamp = Some(gen_time);
                        timestamp_trusted = Some(verified);
                    }
                    _ => {
                        log::debug!(
                            "content timestamp present but not cryptographically checkable"
                        );
                        timestamp_trusted = Some(false);
                    }
                }
            }
            Ok(_) => {
                log::warn!(
                    "content timestamp imprint does not match document digest — token not trusted"
                );
                timestamp_trusted = Some(false);
            }
            Err(e) => {
                log::debug!("content timestamp walk failed: {e}");
                timestamp_trusted = Some(false);
            }
        }
    }

    // Signature timestamp (unsigned attribute) takes precedence when present —
    // it covers the signature value itself, not just the content.
    if let Some(token) = parsed.signer.timestamp_token {
        match super::revocation::verify_timestamp_token(token) {
            Ok(Some((gen_time, verified))) => {
                timestamp = Some(gen_time);
                timestamp_trusted = Some(verified);
            }
            Ok(None) => {
                // Token present but not cryptographically checkable (e.g. no
                // embedded TSA cert) — degrade to unverified genTime.
                timestamp = timestamp_gen_time(token).unwrap_or_else(|e| {
                    log::debug!("timestamp token present but unparsable: {e}");
                    None
                });
                timestamp_trusted = Some(false);
            }
            Err(e) => {
                log::debug!("timestamp token walk failed: {e}");
                timestamp = timestamp_gen_time(token).unwrap_or_else(|e2| {
                    log::debug!("timestamp genTime fallback failed: {e2}");
                    None
                });
                timestamp_trusted = Some(false);
            }
        }
    }

    Ok((signer_name, timestamp, timestamp_trusted))
}

/// Best-effort extraction of the Subject CN from a certificate DER.
fn extract_common_name(cert_der: &[u8]) -> Option<String> {
    use x509_cert::der::Decode;
    let cert = x509_cert::Certificate::from_der(cert_der).ok()?;
    for rdn in cert.tbs_certificate.subject.0.iter() {
        for atv in rdn.0.iter() {
            // CN OID is 2.5.4.3
            if atv.oid.to_string() == "2.5.4.3" {
                // Try UTF-8 string first, then PrintableString.
                use x509_cert::der::asn1::{PrintableStringRef, Utf8StringRef};
                if let Ok(s) = atv.value.decode_as::<Utf8StringRef<'_>>() {
                    return Some(s.as_str().to_owned());
                }
                if let Ok(s) = atv.value.decode_as::<PrintableStringRef<'_>>() {
                    return Some(s.as_str().to_owned());
                }
            }
        }
    }
    None
}
