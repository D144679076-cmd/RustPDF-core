//! PDF/A validation and conversion (ISO 19005-1/2/3).
//!
//! Validates and converts PDF documents to PDF/A-1b, PDF/A-2b, and PDF/A-3b.
//! Validation is read-only; conversion requires the `writer` feature and an
//! Enterprise license (when the `crypto` feature is enabled).

use super::pdfa_font_check::check_font_embedding;
use super::pdfa_validate::{
    check_encryption, check_no_external_streams, check_no_javascript, check_no_transparency,
    check_output_intents, check_xmp_metadata,
};
#[cfg(feature = "writer")]
use crate::error::PdfError;
use crate::error::Result;
use crate::parser::objects::PdfDocument;
#[cfg(feature = "writer")]
use crate::parser::objects::{PdfDict, PdfObject};

#[cfg(feature = "writer")]
use super::pdfa_font_walk::embed_missing_fonts;
#[cfg(feature = "writer")]
use crate::editor::PdfEditor;

// ─────────────────────────────────────────────────────────────────────────────
// Violation type
// ─────────────────────────────────────────────────────────────────────────────

/// A single PDF/A rule violation found during validation.
#[derive(Debug, Clone)]
pub struct PdfAViolation {
    /// ISO 19005 rule number (e.g. "6.2.2" for font embedding).
    pub rule: String,
    /// Human-readable description of the violation.
    pub description: String,
    /// Object ID of the violating object, if applicable.
    pub obj_id: Option<u32>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Public validation API
// ─────────────────────────────────────────────────────────────────────────────

/// Validate a PDF document against the PDF/A-1b standard (ISO 19005-1).
///
/// Returns a list of violations; an empty list means the document is conformant.
pub fn validate_pdfa_1b(doc: &PdfDocument) -> Result<Vec<PdfAViolation>> {
    let mut v = Vec::new();
    check_encryption(doc, &mut v)?;
    check_font_embedding(doc, &mut v)?;
    check_no_javascript(doc, &mut v)?;
    check_output_intents(doc, &mut v)?;
    check_xmp_metadata(doc, 1, &mut v)?;
    check_no_transparency(doc, &mut v)?;
    check_no_external_streams(doc, &mut v)?;
    Ok(v)
}

/// Validate a PDF document against the PDF/A-2b standard (ISO 19005-2).
///
/// PDF/A-2b relaxes transparency and allows JPEG2000 and optional content.
pub fn validate_pdfa_2b(doc: &PdfDocument) -> Result<Vec<PdfAViolation>> {
    let mut v = Vec::new();
    check_encryption(doc, &mut v)?;
    check_font_embedding(doc, &mut v)?;
    check_no_javascript(doc, &mut v)?;
    check_output_intents(doc, &mut v)?;
    check_xmp_metadata(doc, 2, &mut v)?;
    Ok(v)
}

/// Validate a PDF document against the PDF/A-3b standard (ISO 19005-3).
///
/// PDF/A-3b is identical to 2b but allows embedded files of any type via /AF.
pub fn validate_pdfa_3b(doc: &PdfDocument) -> Result<Vec<PdfAViolation>> {
    validate_pdfa_2b(doc)
}

// ─────────────────────────────────────────────────────────────────────────────
// Public conversion API (requires writer feature)
// ─────────────────────────────────────────────────────────────────────────────

/// Convert a PDF document to PDF/A-1b conformance in place.
///
/// Adds sRGB output intent, XMP metadata, removes JavaScript and embeds a
/// font program for every unembedded font (see [`super::pdfa_fonts`]); fails
/// with an error naming the font if no program can be resolved. Conversion is
/// transactional: on error the editor is left exactly as before the call.
/// Requires an Enterprise license.
#[cfg(feature = "writer")]
pub fn convert_to_pdfa_1b(editor: &mut PdfEditor) -> Result<()> {
    #[cfg(feature = "crypto")]
    crate::license::require(crate::license::Tier::Enterprise, "pdfa")?;
    convert_transactional(editor, 1)
}

/// Convert a PDF document to PDF/A-2b conformance in place.
///
/// Adds sRGB output intent, XMP metadata, removes JavaScript and embeds
/// unembedded fonts, as for [`convert_to_pdfa_1b`].
/// Requires an Enterprise license.
#[cfg(feature = "writer")]
pub fn convert_to_pdfa_2b(editor: &mut PdfEditor) -> Result<()> {
    #[cfg(feature = "crypto")]
    crate::license::require(crate::license::Tier::Enterprise, "pdfa")?;
    convert_transactional(editor, 2)
}

/// Run all conversion steps; on any error restore the editor's pending state.
///
/// The writer pool (every pending new/replaced object and the id cursor) is
/// snapshotted first and restored on failure, so a failed conversion leaves the
/// editor exactly as it was — a later save is byte-identical to one made before
/// the call. Undo/redo history is not touched (conversion records no checkpoint).
#[cfg(feature = "writer")]
fn convert_transactional(editor: &mut PdfEditor, part: u8) -> Result<()> {
    let snapshot = editor.writer.snapshot();
    let result = (|| {
        add_output_intents(editor)?;
        add_xmp_metadata(editor, part, 'B')?;
        remove_javascript(editor)?;
        embed_missing_fonts(editor)
    })();
    if result.is_err() {
        editor.writer.restore(snapshot);
    }
    result
}

/// Convert a PDF document to PDF/A-3b conformance in place.
///
/// PDF/A-3b is identical to 2b for conversion purposes.
/// Requires an Enterprise license.
#[cfg(feature = "writer")]
pub fn convert_to_pdfa_3b(editor: &mut PdfEditor) -> Result<()> {
    convert_to_pdfa_2b(editor)
}

// ─────────────────────────────────────────────────────────────────────────────
// Conversion helpers (require writer feature)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "writer")]
fn get_root_dict(editor: &PdfEditor) -> Result<(u32, PdfDict)> {
    let root_id = editor.catalog_id;
    match editor.get_object(root_id)? {
        PdfObject::Dictionary(d) => Ok((root_id, d)),
        _ => Err(PdfError::invalid_structure(
            "catalog object is not a dictionary",
        )),
    }
}

#[cfg(feature = "writer")]
fn read_info_string(editor: &PdfEditor, field: &str) -> Option<String> {
    let info_id = editor.info_id?;
    let obj = editor.get_object(info_id).ok()?;
    if let PdfObject::Dictionary(d) = obj {
        if let Some(PdfObject::String(bytes)) = d.get(field) {
            return String::from_utf8(bytes.clone()).ok();
        }
    }
    None
}

#[cfg(feature = "writer")]
fn add_output_intents(editor: &mut PdfEditor) -> Result<()> {
    use crate::writer::streams::make_flate_stream;

    let icc_data = crate::compliance::icc::srgb_icc_profile();
    let mut icc_dict = PdfDict::new();
    icc_dict.insert("N".to_owned(), PdfObject::Integer(3)); // 3 components: R, G, B
    let icc_stream = make_flate_stream(icc_data, icc_dict)?;
    let icc_id = editor.add_object(PdfObject::Stream(Box::new(icc_stream)));

    let mut intent_dict = PdfDict::new();
    intent_dict.insert(
        "Type".to_owned(),
        PdfObject::Name("OutputIntent".to_owned()),
    );
    intent_dict.insert("S".to_owned(), PdfObject::Name("GTS_PDFA1".to_owned()));
    intent_dict.insert(
        "OutputConditionIdentifier".to_owned(),
        PdfObject::String(b"sRGB IEC61966-2-1".to_vec()),
    );
    intent_dict.insert(
        "DestOutputProfile".to_owned(),
        PdfObject::Reference(icc_id, 0),
    );
    let intent_id = editor.add_object(PdfObject::Dictionary(intent_dict));

    let (root_id, mut root_dict) = get_root_dict(editor)?;
    root_dict.insert(
        "OutputIntents".to_owned(),
        PdfObject::Array(vec![PdfObject::Reference(intent_id, 0)]),
    );
    editor.replace_object(root_id, PdfObject::Dictionary(root_dict));
    Ok(())
}

#[cfg(feature = "writer")]
fn add_xmp_metadata(editor: &mut PdfEditor, part: u8, conformance: char) -> Result<()> {
    use crate::writer::streams::make_raw_stream;

    let title = read_info_string(editor, "Title");
    let author = read_info_string(editor, "Author");

    let xmp_str = crate::compliance::xmp::build_pdfa_xmp(
        title.as_deref(),
        author.as_deref(),
        part,
        conformance,
    );

    let mut xmp_dict = PdfDict::new();
    xmp_dict.insert("Type".to_owned(), PdfObject::Name("Metadata".to_owned()));
    xmp_dict.insert("Subtype".to_owned(), PdfObject::Name("XML".to_owned()));
    // XMP must NOT be compressed per PDF/A spec (§6.7.3).
    let xmp_stream = make_raw_stream(xmp_str.into_bytes(), xmp_dict);
    let xmp_id = editor.add_object(PdfObject::Stream(Box::new(xmp_stream)));

    let (root_id, mut root_dict) = get_root_dict(editor)?;
    root_dict.insert("Metadata".to_owned(), PdfObject::Reference(xmp_id, 0));
    editor.replace_object(root_id, PdfObject::Dictionary(root_dict));
    Ok(())
}

#[cfg(feature = "writer")]
fn remove_javascript(editor: &mut PdfEditor) -> Result<()> {
    let (root_id, mut root_dict) = get_root_dict(editor)?;

    let names_ref = match root_dict.get("Names").cloned() {
        Some(r) => r,
        None => return Ok(()),
    };

    let (names_id, mut names_dict) = match names_ref {
        PdfObject::Reference(id, _) => {
            let obj = editor.get_object(id)?;
            match obj {
                PdfObject::Dictionary(d) => (Some(id), d),
                _ => return Ok(()),
            }
        }
        PdfObject::Dictionary(d) => (None, d),
        _ => return Ok(()),
    };

    if !names_dict.contains_key("JavaScript") {
        return Ok(());
    }

    names_dict.shift_remove("JavaScript");

    if let Some(id) = names_id {
        editor.replace_object(id, PdfObject::Dictionary(names_dict));
    } else {
        root_dict.insert("Names".to_owned(), PdfObject::Dictionary(names_dict));
        editor.replace_object(root_id, PdfObject::Dictionary(root_dict));
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn load_fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{}",
            env!("CARGO_MANIFEST_DIR"),
            name
        ))
        .unwrap_or_else(|_| panic!("fixture '{}' not found", name))
    }

    #[test]
    fn minimal_pdf_fails_pdfa_1b_no_output_intents() {
        let doc = PdfDocument::parse(load_fixture("minimal.pdf")).unwrap();
        let violations = validate_pdfa_1b(&doc).unwrap();
        assert!(
            violations.iter().any(|v| v.rule == "6.2.3"),
            "expected 6.2.3 violation, got: {:?}",
            violations
        );
    }

    #[test]
    fn minimal_pdf_fails_pdfa_1b_no_xmp() {
        let doc = PdfDocument::parse(load_fixture("minimal.pdf")).unwrap();
        let violations = validate_pdfa_1b(&doc).unwrap();
        assert!(
            violations.iter().any(|v| v.rule == "6.7.2"),
            "expected 6.7.2 violation, got: {:?}",
            violations
        );
    }

    #[cfg(feature = "writer")]
    #[test]
    fn convert_to_pdfa_1b_adds_output_intents_and_metadata() {
        let data = load_fixture("minimal.pdf");
        let mut editor = crate::editor::PdfEditor::open(data).unwrap();
        convert_to_pdfa_1b(&mut editor).unwrap();
        let saved = editor.save_new().unwrap();
        let doc2 = PdfDocument::parse(saved).unwrap();
        let root_ref = doc2.trailer.get("Root").unwrap().clone();
        let root_obj = doc2.resolve(&root_ref).unwrap();
        let root_dict = root_obj.as_dict().unwrap().clone();
        assert!(
            root_dict.contains_key("OutputIntents"),
            "missing /OutputIntents after conversion"
        );
        assert!(
            root_dict.contains_key("Metadata"),
            "missing /Metadata after conversion"
        );
    }

    #[cfg(feature = "writer")]
    #[test]
    fn convert_to_pdfa_2b_adds_output_intents() {
        let data = load_fixture("minimal.pdf");
        let mut editor = crate::editor::PdfEditor::open(data).unwrap();
        convert_to_pdfa_2b(&mut editor).unwrap();
        let saved = editor.save_new().unwrap();
        let doc2 = PdfDocument::parse(saved).unwrap();
        let root_ref = doc2.trailer.get("Root").unwrap().clone();
        let root_obj = doc2.resolve(&root_ref).unwrap();
        let root_dict = root_obj.as_dict().unwrap().clone();
        assert!(root_dict.contains_key("OutputIntents"));
    }

    #[cfg(feature = "writer")]
    #[test]
    fn converted_doc_passes_output_intents_check() {
        let data = load_fixture("minimal.pdf");
        let mut editor = crate::editor::PdfEditor::open(data).unwrap();
        convert_to_pdfa_1b(&mut editor).unwrap();
        let saved = editor.save_new().unwrap();
        let doc2 = PdfDocument::parse(saved).unwrap();
        let violations = validate_pdfa_1b(&doc2).unwrap();
        assert!(
            !violations.iter().any(|v| v.rule == "6.2.3"),
            "6.2.3 still violated after conversion"
        );
        assert!(
            !violations.iter().any(|v| v.rule == "6.7.2"),
            "6.7.2 still violated after conversion"
        );
    }

    #[test]
    fn validate_pdfa_3b_delegates_to_2b() {
        let doc = PdfDocument::parse(load_fixture("minimal.pdf")).unwrap();
        let v2 = validate_pdfa_2b(&doc).unwrap();
        let v3 = validate_pdfa_3b(&doc).unwrap();
        assert_eq!(v2.len(), v3.len());
    }
}
