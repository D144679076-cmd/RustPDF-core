//! PDF digital signature writer (ISO 32000-1 §12.8).
//!
//! Signs a PDF document by embedding a PKCS#7 / CMS `SignedData` structure in
//! an AcroForm `/Sig` field.  The approach:
//!
//! 1. Parse the document and add the signature field with placeholder values.
//! 2. Serialize the updated document (incremental update).
//! 3. Locate the `/ByteRange` and `/Contents` placeholders in the output bytes.
//! 4. Compute the real byte ranges; patch them in place.
//! 5. Hash the signed ranges with SHA-256.
//! 6. Build the CMS `SignedData`; hex-encode it into the `/Contents` slot.

use super::tsp::HttpTransport;
use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};
use std::sync::Arc;

/// Bytes reserved in `/Contents` for the DER-encoded CMS signature.
///
/// 8 192 bytes covers a 4 096-bit RSA key (512-byte sig) plus the full
/// certificate chain (≈ 2–4 KB), with headroom for additional attributes.
pub(crate) const RESERVED_SIG_SIZE: usize = 8192;

/// Fixed-width ByteRange placeholder written into the serialised output.
///
/// Exactly 53 bytes — enough for four 12-digit decimal numbers, which handles
/// PDF files up to ≈ 2 TB.  The real values are patched in-place, padded with
/// spaces (valid PDF whitespace between array elements).
const BYTERANGE_PLACEHOLDER: &[u8] = b"[999999999999 999999999999 999999999999 999999999999]";
const BYTERANGE_PLACEHOLDER_LEN: usize = BYTERANGE_PLACEHOLDER.len(); // 53

// ── Public types ──────────────────────────────────────────────────────────────

/// Options controlling signature field placement and metadata.
///
/// `Debug` is implemented manually (below) — `Arc<dyn HttpTransport>` carries
/// no `Debug` bound.
#[derive(Clone, Default)]
pub struct SignatureOptions {
    /// Visible signature field rectangle `[x1, y1, x2, y2]` in PDF user space.
    pub rect: [f64; 4],
    /// 0-based page index on which to place the signature widget.
    pub page_index: usize,
    /// PDF field name (`/T`).
    pub field_name: String,
    /// Optional reason for signing (`/Reason`).
    pub reason: Option<String>,
    /// Optional signing location (`/Location`).
    pub location: Option<String>,
    /// Optional contact info (`/ContactInfo`).
    pub contact_info: Option<String>,
    /// Long-Term Validation: after signing, append a `Catalog /DSS`
    /// (ISO 32000-2 §12.8.4) in an incremental update carrying the embedded
    /// certificate pool plus `ltv_crls` / `ltv_ocsps` revocation material.
    /// The DSS update sits *outside* the signed `/ByteRange` — correct per
    /// spec, but note `covers_whole_file` will report `false` afterwards.
    pub ltv: bool,
    /// CRL DERs embedded into the `/DSS /CRLs` pool when `ltv` is set
    /// (caller-supplied — offline signing cannot fetch; use a TSA/CRL feed
    /// out-of-band). Empty → certs-only DSS.
    pub ltv_crls: Vec<Vec<u8>>,
    /// OCSP response DERs embedded into `/DSS /OCSPs` when `ltv` is set.
    pub ltv_ocsps: Vec<Vec<u8>>,
    /// TSA endpoint URL for sign-time timestamping (PAdES B-T). When set,
    /// signing fetches an RFC 3161 **content timestamp** over the document
    /// digest and embeds it as the `id-aa-contentTimeStamp` signed attribute
    /// (PAdES §6.3.1) before signing — one signing pass. Requires `transport`.
    pub tsa_url: Option<String>,
    /// Additional certificate DERs embedded into the CMS `[0]` certificates
    /// block (the signer's chain — intermediates/root). Enables issuer-aware
    /// revocation checks downstream (OCSP certIDs hash the *issuer's* key,
    /// RFC 6960 §4.1.1, which needs the issuer cert in the pool).
    pub chain_certs: Vec<Vec<u8>>,
    /// HTTP transport implementation (injected — the core never opens
    /// sockets). Required when `tsa_url` is set; on WASM hosts this wraps the
    /// browser `fetch` API. When `ltv` is set too, revocation material is
    /// also **fetched** from AIA/CRL distribution points over this transport
    /// (best-effort: fetch failures degrade to the caller-supplied pools,
    /// never fail the signing).
    pub transport: Option<Arc<dyn HttpTransport>>,
    /// Target PAdES baseline profile (ETSI EN 319 142-1). Sequencing of the
    /// already-shipped machinery:
    /// - [`PadesLevel::Bb`] — baseline CMS (no extra requirements).
    /// - [`PadesLevel::Bt`] — requires `tsa_url` + `transport`.
    /// - [`PadesLevel::Blt`] — B-T + requires `ltv` (DSS embed after the
    ///   timestamp, in one document).
    /// - [`PadesLevel::Blta`] — B-LT + one archive DocTimeStamp appended
    ///   after signing (`add_archive_timestamp` is also public for periodic
    ///   re-timestamping by the caller).
    ///
    /// Levels are validated, never guessed: a required input missing is a
    /// typed error. Setting `tsa_url` with level `Bb` still produces a
    /// timestamp (back-compat with the Phase A API).
    pub pades_level: super::pades::PadesLevel,
}

/// Custom [`Debug`] — `Arc<dyn HttpTransport>` has no `Debug`, so skip it.
impl std::fmt::Debug for SignatureOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignatureOptions")
            .field("rect", &self.rect)
            .field("page_index", &self.page_index)
            .field("field_name", &self.field_name)
            .field("reason", &self.reason)
            .field("location", &self.location)
            .field("contact_info", &self.contact_info)
            .field("ltv", &self.ltv)
            .field("ltv_crls_len", &self.ltv_crls.len())
            .field("ltv_ocsps_len", &self.ltv_ocsps.len())
            .field("tsa_url", &self.tsa_url)
            .field("pades_level", &self.pades_level)
            .field("transport", &self.transport.as_ref().map(|_| "<injected>"))
            .finish()
    }
}

// ── Public signing API ────────────────────────────────────────────────────────

/// Sign a PDF document and return the signed bytes.
///
/// - `doc_bytes` — Original PDF to sign (read-only reference).
/// - `private_key_der` — PKCS#8 RSA private key in DER.
/// - `cert_der` — Signer X.509 certificate in DER.
/// - `options` — Signature field placement and metadata.
///
/// Requires an `Enterprise` license.  Returns the fully signed PDF bytes.
pub fn sign_document(
    doc_bytes: &[u8],
    private_key_der: &[u8],
    cert_der: &[u8],
    options: &SignatureOptions,
) -> Result<Vec<u8>> {
    crate::license::require(crate::license::Tier::Enterprise, "digital_signatures")?;

    // PAdES level validation (ETSI EN 319 142-1): a requested level must have
    // its required inputs — levels are never silently downgraded at sign time.
    use super::pades::PadesLevel;
    let level = options.pades_level;
    if matches!(level, PadesLevel::Bt | PadesLevel::Blt | PadesLevel::Blta)
        && options.tsa_url.is_none()
    {
        return Err(PdfError::write_error(format!(
            "pades_level {} requires tsa_url + transport",
            level
        )));
    }
    if matches!(level, PadesLevel::Blt | PadesLevel::Blta) && !options.ltv {
        return Err(PdfError::write_error(format!(
            "pades_level {} requires ltv (B-LT/B-LTA embed revocation material)",
            level
        )));
    }

    // Step 1: Build the unsigned PDF with signature field placeholders.
    let mut editor = crate::editor::PdfEditor::open(doc_bytes.to_vec())?;
    build_signature_field(&mut editor, options)?;
    let mut pdf = editor.save_append(doc_bytes)?;

    // Step 2: Find the placeholder byte positions.
    let contents_offset = find_contents_placeholder(&pdf)
        .ok_or_else(|| PdfError::write_error("cannot locate /Contents placeholder in output"))?;
    let byterange_offset = find_byterange_placeholder(&pdf)
        .ok_or_else(|| PdfError::write_error("cannot locate /ByteRange placeholder in output"))?;

    // Step 3: Compute byte ranges.
    // The signed region covers everything EXCEPT the hex-encoded /Contents value.
    let r1_start: u64 = 0;
    let r1_end: u64 = contents_offset as u64; // up to (not including) '<'
    let hex_field_len = 1 + RESERVED_SIG_SIZE * 2 + 1; // '<' + zeros + '>'
    let r2_start: u64 = (contents_offset + hex_field_len) as u64;
    let r2_len: u64 = pdf.len() as u64 - r2_start;

    // Step 4: Patch /ByteRange in place.
    let byterange_str = format_byterange(r1_start, r1_end, r2_start, r2_len);
    patch_bytes(&mut pdf, byterange_offset, byterange_str.as_bytes());

    // Step 5: Hash the signed byte ranges with SHA-256.
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(&pdf[r1_start as usize..r1_end as usize]);
    hasher.update(&pdf[r2_start as usize..(r2_start + r2_len) as usize]);
    let hash: [u8; 32] = hasher.finalize().into();

    // Step 6: Build CMS SignedData (no signing time — WASM has no system clock).
    // Optional PAdES B-T: fetch an RFC 3161 content timestamp over the
    // document digest first, then embed it as a signed attribute.
    let content_timestamp = match (&options.tsa_url, &options.transport) {
        (Some(url), Some(transport)) => {
            Some(super::tsp::request_content_timestamp(&hash, url, transport.as_ref())?.token)
        }
        (None, None) => None,
        // Transport without tsa_url is valid: it drives LTV revocation fetch
        // (refresh_material below). Only tsa_url without transport is an error.
        (None, Some(_)) => None,
        (Some(_), None) => {
            return Err(PdfError::write_error(
                "tsa_url requires a transport (set both, or neither)",
            ))
        }
    };
    let cms_der = super::cms::build_cms_signed_data_with_content_ts(
        &hash,
        private_key_der,
        cert_der,
        None,
        &options.chain_certs,
        None,
        content_timestamp.as_deref(),
    )?;
    if cms_der.len() > RESERVED_SIG_SIZE {
        return Err(PdfError::write_error(format!(
            "CMS signature ({} B) exceeds reserved space ({} B)",
            cms_der.len(),
            RESERVED_SIG_SIZE,
        )));
    }

    // Step 7: Hex-encode CMS and patch into /Contents placeholder.
    let hex_sig = hex_encode(&cms_der);
    // Pad with zeros to fill the reserved hex slot exactly.
    let padded: String = format!("{:0<width$}", hex_sig, width = RESERVED_SIG_SIZE * 2);
    patch_bytes(&mut pdf, contents_offset + 1, padded.as_bytes()); // +1 skips '<'

    // Step 8 (optional): LTV — append Catalog /DSS in an incremental update
    // after the signed range. Pool = signer cert + whatever chain the CMS
    // carries; revocation material from the caller (offline signing cannot
    // fetch — out-of-band TSA/CRL feed).
    if options.ltv {
        use sha1::{Digest, Sha1};
        let vri_key = {
            let digest = Sha1::digest(&cms_der);
            digest
                .iter()
                .map(|b| format!("{:02X}", b))
                .collect::<String>()
        };
        let chain_certs = match super::cms_parse::parse_cms_signed_data(&cms_der) {
            Ok(parsed) => parsed
                .certificates
                .iter()
                .map(|c| c.to_vec())
                .collect::<Vec<_>>(),
            Err(_) => vec![cert_der.to_vec()],
        };

        // Best-effort AIA/CRLDP fetch over the injected transport: signer
        // OCSP responses + issuer CRLs land in the DSS pools. Fetch failures
        // degrade to the caller-supplied material — signing never fails for
        // network reasons.
        let mut crls = options.ltv_crls.clone();
        let mut ocsps = options.ltv_ocsps.clone();
        if let Some(transport) = &options.transport {
            if let Some((signer_cert, issuer_cert)) = signer_and_issuer(&chain_certs) {
                match super::fetch::refresh_material(&signer_cert, &issuer_cert, transport.as_ref())
                {
                    Ok((fetched_crls, fetched_ocsps)) => {
                        crls.extend(fetched_crls);
                        ocsps.extend(fetched_ocsps);
                    }
                    Err(e) => log::warn!("LTV AIA fetch unavailable, using offline pools: {e}"),
                }
            }
        }

        let mut editor = crate::editor::PdfEditor::open(pdf.clone())?;
        super::dss::write_dss(
            &mut editor,
            &[super::dss::VriEntry {
                signature_hash_hex: vri_key,
                certs: chain_certs,
                ocsps,
                crls,
            }],
            &[],
            &[],
            &[],
        )?;
        pdf = editor.save_append(&pdf)?;
    }

    // Step 9 (B-LTA): append one archive DocTimeStamp after the signature —
    // the same call a periodic re-timestamping job would make.
    if level == PadesLevel::Blta {
        let tsa_url = options
            .tsa_url
            .as_deref()
            .ok_or_else(|| PdfError::write_error("B-LTA requires tsa_url"))?;
        let transport = options
            .transport
            .as_ref()
            .ok_or_else(|| PdfError::write_error("B-LTA requires a transport"))?;
        pdf = add_archive_timestamp(&pdf, tsa_url, transport.as_ref())?;
    }

    Ok(pdf)
}

/// Locate the signer cert and its issuer cert in a cert pool (self-signed
/// signer ⇒ issuer is the signer itself; `None` when no issuer is available).
pub(crate) fn signer_and_issuer(
    pool: &[Vec<u8>],
) -> Option<(
    x509_cert::certificate::Certificate,
    x509_cert::certificate::Certificate,
)> {
    use x509_cert::der::{Decode, Encode};
    let signer = x509_cert::certificate::Certificate::from_der(pool.first()?).ok()?;
    let signer_issuer = signer.tbs_certificate.issuer.to_der().ok()?;
    let issuer = pool.iter().find_map(|der| {
        let c = x509_cert::certificate::Certificate::from_der(der).ok()?;
        let subject = c.tbs_certificate.subject.to_der().ok()?;
        (subject == signer_issuer).then_some(c)
    })?;
    Some((signer, issuer))
}

// ── DocTimeStamp (PAdES archive timestamps, ETSI EN 319 142-1 §B.3) ───────────

/// Append a **DocTimeStamp** (archive timestamp) to `doc_bytes` and return
/// the updated PDF.
///
/// Adds a new signature field whose `/SubFilter` is
/// [`super::pades::SUBFILTER_ETSI_RFC3161`] and whose `/Contents` is the raw
/// RFC 3161 TimeStampToken over the SHA-256 digest of the `/ByteRange`
/// content — no signer key involved; the TSA's token is the signature. The
/// field name is picked automatically (`ArchivalTimestamp`, `-2`, `-3`, …)
/// so repeated calls (periodic re-timestamping by a cron job) never collide.
///
/// PAdES B-LTA: call this after a B-LT signing, and again whenever
/// needed to keep every timestamp chain valid.
///
/// Requires an `Enterprise` license.
pub fn add_archive_timestamp(
    doc_bytes: &[u8],
    tsa_url: &str,
    transport: &dyn HttpTransport,
) -> Result<Vec<u8>> {
    crate::license::require(crate::license::Tier::Enterprise, "digital_signatures")?;

    // Step 1: Build the unsigned PDF with the DocTimeStamp field placeholders.
    let mut editor = crate::editor::PdfEditor::open(doc_bytes.to_vec())?;
    let field_name = unique_archive_field_name(&editor)?;
    build_timestamp_field(&mut editor, &field_name)?;
    let mut pdf = editor.save_append(doc_bytes)?;

    // Steps 2–5: locate placeholders, patch /ByteRange, hash the covered
    // ranges (same mechanics as sign_document).
    let contents_offset = find_contents_placeholder(&pdf)
        .ok_or_else(|| PdfError::write_error("cannot locate /Contents placeholder in output"))?;
    let byterange_offset = find_byterange_placeholder(&pdf)
        .ok_or_else(|| PdfError::write_error("cannot locate /ByteRange placeholder in output"))?;
    let r1_start: u64 = 0;
    let r1_end: u64 = contents_offset as u64;
    let hex_field_len = 1 + RESERVED_SIG_SIZE * 2 + 1;
    let r2_start: u64 = (contents_offset + hex_field_len) as u64;
    let r2_len: u64 = pdf.len() as u64 - r2_start;
    let byterange_str = format_byterange(r1_start, r1_end, r2_start, r2_len);
    patch_bytes(&mut pdf, byterange_offset, byterange_str.as_bytes());

    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(&pdf[r1_start as usize..r1_end as usize]);
    hasher.update(&pdf[r2_start as usize..(r2_start + r2_len) as usize]);
    let hash: [u8; 32] = hasher.finalize().into();

    // Step 6: fetch the RFC 3161 token over the ByteRange digest.
    let ts = super::tsp::request_content_timestamp(&hash, tsa_url, transport)?;
    if ts.token.len() > RESERVED_SIG_SIZE {
        return Err(PdfError::write_error(format!(
            "RFC 3161 token ({} B) exceeds reserved space ({} B)",
            ts.token.len(),
            RESERVED_SIG_SIZE
        )));
    }

    // Step 7: hex-encode the token into the /Contents slot.
    let hex_sig = hex_encode(&ts.token);
    let padded: String = format!("{:0<width$}", hex_sig, width = RESERVED_SIG_SIZE * 2);
    patch_bytes(&mut pdf, contents_offset + 1, padded.as_bytes());

    Ok(pdf)
}

/// First unused archive-timestamp field name: `ArchivalTimestamp`,
/// `ArchivalTimestamp-2`, … (scans existing AcroForm field names).
fn unique_archive_field_name(editor: &crate::editor::PdfEditor) -> Result<String> {
    use crate::parser::objects::PdfObject;

    let mut used: Vec<String> = Vec::new();
    let catalog = editor.get_object(editor.catalog_id)?;
    if let Some(cat_dict) = catalog.as_dict() {
        if let Some(PdfObject::Reference(id, _)) = cat_dict.get("AcroForm") {
            let id = *id;
            if let Ok(obj) = editor.get_object(id) {
                if let Some(acro) = obj.as_dict() {
                    if let Some(PdfObject::Array(fields)) = acro.get("Fields") {
                        for f in fields {
                            let field_obj = match f {
                                PdfObject::Reference(id, _) => editor.get_object(*id),
                                other => Ok(other.clone()),
                            };
                            if let Ok(field) = field_obj {
                                if let Some(d) = field.as_dict() {
                                    if let Some(PdfObject::String(b)) = d.get("T") {
                                        used.push(String::from_utf8_lossy(b).to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let base = "ArchivalTimestamp".to_owned();
    if !used.iter().any(|n| n == &base) {
        return Ok(base);
    }
    for n in 2..=u32::MAX {
        let candidate = format!("{base}-{n}");
        if !used.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(PdfError::write_error(
        "cannot generate an unused archive-timestamp field name",
    ))
}

/// Build a DocTimeStamp signature field: `/SubFilter /ETSI.RFC3161`,
/// `/ByteRange` + zero-filled `/Contents` placeholders, no signer metadata.
fn build_timestamp_field(editor: &mut crate::editor::PdfEditor, field_name: &str) -> Result<()> {
    use crate::parser::objects::{PdfDict, PdfObject};

    let mut sig_value = PdfDict::new();
    sig_value.insert("Type".to_owned(), PdfObject::Name("Sig".to_owned()));
    sig_value.insert(
        "Filter".to_owned(),
        PdfObject::Name("Adobe.PPKLite".to_owned()),
    );
    sig_value.insert(
        "SubFilter".to_owned(),
        PdfObject::Name(super::pades::SUBFILTER_ETSI_RFC3161.to_owned()),
    );
    sig_value.insert(
        "ByteRange".to_owned(),
        PdfObject::Array(vec![PdfObject::Integer(999_999_999_999); 4]),
    );
    sig_value.insert(
        "Contents".to_owned(),
        PdfObject::String(vec![0u8; RESERVED_SIG_SIZE]),
    );
    let sig_value_id = editor.add_object(PdfObject::Dictionary(sig_value));

    // Invisible widget annotation on page 1 (archive timestamps carry no
    // visual appearance).
    let (page_id, _) = editor.get_page_dict(0)?;
    let mut sig_field = PdfDict::new();
    sig_field.insert("Type".to_owned(), PdfObject::Name("Annot".to_owned()));
    sig_field.insert("Subtype".to_owned(), PdfObject::Name("Widget".to_owned()));
    sig_field.insert("FT".to_owned(), PdfObject::Name("Sig".to_owned()));
    sig_field.insert(
        "T".to_owned(),
        PdfObject::String(field_name.as_bytes().to_vec()),
    );
    sig_field.insert("V".to_owned(), PdfObject::Reference(sig_value_id, 0));
    sig_field.insert(
        "Rect".to_owned(),
        PdfObject::Array(vec![
            PdfObject::Real(0.0),
            PdfObject::Real(0.0),
            PdfObject::Real(0.0),
            PdfObject::Real(0.0),
        ]),
    );
    sig_field.insert("P".to_owned(), PdfObject::Reference(page_id, 0));
    sig_field.insert("Flags".to_owned(), PdfObject::Integer(4)); // Print
    let sig_field_id = editor.add_object(PdfObject::Dictionary(sig_field));

    add_to_page_annots(editor, 0, sig_field_id)?;
    add_to_acroform(editor, sig_field_id)?;
    Ok(())
}

// ── Internal: build signature field in the editor ────────────────────────────

fn build_signature_field(
    editor: &mut crate::editor::PdfEditor,
    options: &SignatureOptions,
) -> Result<()> {
    // Build the Sig value dict (/Contents placeholder + /ByteRange placeholder).
    let mut sig_value = PdfDict::new();
    sig_value.insert("Type".to_owned(), PdfObject::Name("Sig".to_owned()));
    sig_value.insert(
        "Filter".to_owned(),
        PdfObject::Name("Adobe.PPKLite".to_owned()),
    );
    sig_value.insert(
        "SubFilter".to_owned(),
        PdfObject::Name("adbe.pkcs7.detached".to_owned()),
    );
    // ByteRange placeholder: four large integers fill exactly BYTERANGE_PLACEHOLDER_LEN bytes.
    sig_value.insert(
        "ByteRange".to_owned(),
        PdfObject::Array(vec![PdfObject::Integer(999_999_999_999); 4]),
    );
    // Contents placeholder: RESERVED_SIG_SIZE zero bytes → serialised as <000…0>.
    sig_value.insert(
        "Contents".to_owned(),
        PdfObject::String(vec![0u8; RESERVED_SIG_SIZE]),
    );
    if let Some(r) = &options.reason {
        sig_value.insert(
            "Reason".to_owned(),
            PdfObject::String(r.as_bytes().to_vec()),
        );
    }
    if let Some(l) = &options.location {
        sig_value.insert(
            "Location".to_owned(),
            PdfObject::String(l.as_bytes().to_vec()),
        );
    }
    if let Some(c) = &options.contact_info {
        sig_value.insert(
            "ContactInfo".to_owned(),
            PdfObject::String(c.as_bytes().to_vec()),
        );
    }
    let sig_value_id = editor.add_object(PdfObject::Dictionary(sig_value));

    // Build the Sig field / Widget annotation dict.
    let (page_id, _) = editor.get_page_dict(options.page_index)?;
    let mut sig_field = PdfDict::new();
    sig_field.insert("Type".to_owned(), PdfObject::Name("Annot".to_owned()));
    sig_field.insert("Subtype".to_owned(), PdfObject::Name("Widget".to_owned()));
    sig_field.insert("FT".to_owned(), PdfObject::Name("Sig".to_owned()));
    sig_field.insert(
        "T".to_owned(),
        PdfObject::String(options.field_name.as_bytes().to_vec()),
    );
    sig_field.insert("V".to_owned(), PdfObject::Reference(sig_value_id, 0));
    sig_field.insert(
        "Rect".to_owned(),
        PdfObject::Array(options.rect.iter().map(|&v| PdfObject::Real(v)).collect()),
    );
    sig_field.insert("P".to_owned(), PdfObject::Reference(page_id, 0));
    sig_field.insert("Flags".to_owned(), PdfObject::Integer(4)); // Print

    // A visible rectangle gets a "Digitally signed" box so the signature can be seen.
    if let Some(ap) = super::appearance::signature_appearance(
        options.rect,
        options.reason.as_deref(),
        options.location.as_deref(),
    ) {
        let ap_id = editor.add_object(PdfObject::Stream(Box::new(ap)));
        let mut ap_dict = PdfDict::new();
        ap_dict.insert("N".to_owned(), PdfObject::Reference(ap_id, 0));
        sig_field.insert("AP".to_owned(), PdfObject::Dictionary(ap_dict));
    }
    let sig_field_id = editor.add_object(PdfObject::Dictionary(sig_field));

    // Add to page /Annots.
    add_to_page_annots(editor, options.page_index, sig_field_id)?;

    // Add to or create /AcroForm in the catalog.
    add_to_acroform(editor, sig_field_id)?;

    Ok(())
}

fn add_to_page_annots(
    editor: &mut crate::editor::PdfEditor,
    page_index: usize,
    annot_id: u32,
) -> Result<()> {
    let (page_id, mut page_dict) = editor.get_page_dict(page_index)?;
    let mut annots: Vec<PdfObject> = match page_dict.get("Annots") {
        Some(PdfObject::Array(arr)) => arr.clone(),
        Some(PdfObject::Reference(id, _)) => match editor.get_object(*id)? {
            PdfObject::Array(arr) => arr,
            _ => vec![],
        },
        _ => vec![],
    };
    annots.push(PdfObject::Reference(annot_id, 0));
    page_dict.insert("Annots".to_owned(), PdfObject::Array(annots));
    editor.replace_object(page_id, PdfObject::Dictionary(page_dict));
    Ok(())
}

fn add_to_acroform(editor: &mut crate::editor::PdfEditor, sig_field_id: u32) -> Result<()> {
    // Resolve or create the /AcroForm dict.
    let catalog_id = editor.catalog_id;
    let catalog = editor.get_object(catalog_id)?;
    let mut cat_dict = catalog
        .as_dict()
        .ok_or_else(|| PdfError::invalid_structure("catalog is not a dict"))?
        .clone();

    let (acroform_id, mut acroform_dict) = match cat_dict.get("AcroForm") {
        Some(PdfObject::Reference(id, _)) => {
            let id = *id;
            let obj = editor.get_object(id)?;
            let d = obj
                .as_dict()
                .ok_or_else(|| PdfError::invalid_structure("AcroForm is not a dict"))?
                .clone();
            (Some(id), d)
        }
        Some(PdfObject::Dictionary(d)) => (None, d.clone()),
        _ => (None, PdfDict::new()),
    };

    // Add the sig field to /Fields.
    let mut fields: Vec<PdfObject> = match acroform_dict.get("Fields") {
        Some(PdfObject::Array(arr)) => arr.clone(),
        _ => vec![],
    };
    fields.push(PdfObject::Reference(sig_field_id, 0));
    acroform_dict.insert("Fields".to_owned(), PdfObject::Array(fields));

    // /SigFlags bit 0 = SignaturesExist, bit 1 = AppendOnly.
    acroform_dict.insert("SigFlags".to_owned(), PdfObject::Integer(3));

    // Write updated AcroForm back.
    let new_acroform_id = match acroform_id {
        Some(id) => {
            editor.replace_object(id, PdfObject::Dictionary(acroform_dict));
            id
        }
        None => editor.add_object(PdfObject::Dictionary(acroform_dict)),
    };

    // Update catalog to reference the AcroForm.
    cat_dict.insert(
        "AcroForm".to_owned(),
        PdfObject::Reference(new_acroform_id, 0),
    );
    editor.replace_object(catalog_id, PdfObject::Dictionary(cat_dict));

    Ok(())
}

// ── Byte-level helpers ────────────────────────────────────────────────────────

/// Find the offset of `<` that starts the `/Contents` hex-string placeholder.
///
/// The placeholder is `<` + `RESERVED_SIG_SIZE * 2` ASCII zeros + `>`, which
/// is unique in any well-formed PDF (no other value is that long and all-zero).
fn find_contents_placeholder(bytes: &[u8]) -> Option<usize> {
    let zeros = RESERVED_SIG_SIZE * 2;
    if bytes.len() < zeros + 2 {
        return None;
    }
    'outer: for i in 0..bytes.len() - zeros - 1 {
        if bytes[i] != b'<' {
            continue;
        }
        if bytes.get(i + 1 + zeros) != Some(&b'>') {
            continue;
        }
        for &b in &bytes[i + 1..i + 1 + zeros] {
            if b != b'0' {
                continue 'outer;
            }
        }
        return Some(i);
    }
    None
}

/// Find the offset of `[` that starts the `/ByteRange` placeholder array.
fn find_byterange_placeholder(bytes: &[u8]) -> Option<usize> {
    let pl = BYTERANGE_PLACEHOLDER;
    bytes.windows(pl.len()).position(|w| w == pl)
}

/// Format the real byte-range as a fixed-width 53-byte string, padding with
/// spaces before the closing `]` so the patch is exactly `BYTERANGE_PLACEHOLDER_LEN`.
fn format_byterange(r1s: u64, r1l: u64, r2s: u64, r2l: u64) -> String {
    let nums = format!("{} {} {} {}", r1s, r1l, r2s, r2l);
    let inner_cap = BYTERANGE_PLACEHOLDER_LEN - 2; // capacity inside '[' and ']'
    assert!(
        nums.len() <= inner_cap,
        "ByteRange values too long for placeholder ({} > {})",
        nums.len(),
        inner_cap
    );
    format!("[{:<width$}]", nums, width = inner_cap)
}

/// Overwrite `dst[at..at+src.len()]` with `src` bytes.
fn patch_bytes(dst: &mut [u8], at: usize, src: &[u8]) {
    dst[at..at + src.len()].copy_from_slice(src);
}

/// Encode bytes as uppercase ASCII hex (no prefix, no spaces).
fn hex_encode(data: &[u8]) -> String {
    data.iter().map(|b| format!("{:02X}", b)).collect()
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_byterange_correct_length() {
        let s = format_byterange(0, 12345678, 12345695, 98765432);
        assert_eq!(
            s.len(),
            BYTERANGE_PLACEHOLDER_LEN,
            "padded byterange must match placeholder length"
        );
        assert!(s.starts_with('['));
        assert!(s.ends_with(']'));
    }

    #[test]
    fn format_byterange_parses_back() {
        let s = format_byterange(0, 100, 16487, 200);
        // Trim and parse back the four numbers.
        let inner = s.trim_matches(|c| c == '[' || c == ']').trim();
        let parts: Vec<u64> = inner
            .split_whitespace()
            .map(|x| x.parse().unwrap())
            .collect();
        assert_eq!(parts, vec![0, 100, 16487, 200]);
    }

    #[test]
    fn find_contents_placeholder_found() {
        let mut bytes: Vec<u8> = b"prefix<".to_vec();
        bytes.extend(vec![b'0'; RESERVED_SIG_SIZE * 2]);
        bytes.extend_from_slice(b">suffix");
        let offset = find_contents_placeholder(&bytes).unwrap();
        assert_eq!(offset, 6); // "prefix<" is 7 bytes; '<' is at index 6
        assert_eq!(bytes[offset], b'<');
    }

    #[test]
    fn find_byterange_placeholder_found() {
        let mut bytes: Vec<u8> = b"abc ".to_vec();
        bytes.extend_from_slice(BYTERANGE_PLACEHOLDER);
        bytes.extend_from_slice(b" xyz");
        let offset = find_byterange_placeholder(&bytes).unwrap();
        assert_eq!(offset, 4);
    }

    #[test]
    fn hex_encode_smoke() {
        assert_eq!(hex_encode(&[0xde, 0xad, 0xbe, 0xef]), "DEADBEEF");
    }
}
