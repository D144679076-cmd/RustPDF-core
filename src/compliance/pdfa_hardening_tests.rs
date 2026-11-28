//! Tests for validator tightening (L2), walker extension (L6), directory
//! resolver wiring (L4) and transactional conversion (L7).

use super::pdfa_fonts_tests::{convert, dict_at, font_violations, one_page_pdf, stream};
use crate::compliance::pdfa::{convert_to_pdfa_1b, validate_pdfa_1b};
use crate::editor::PdfEditor;
use crate::parser::objects::{PdfDocument, PdfObject};

const HELV: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

fn violations_of(pdf: Vec<u8>) -> usize {
    font_violations(&PdfDocument::parse(pdf).unwrap()).len()
}

// ── L2: validator ────────────────────────────────────────────────────────────

#[test]
fn unembedded_standard14_is_reported() {
    let pdf = one_page_pdf("<< /Font << /F1 5 0 R >> >>", &[HELV]);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn direct_descriptor_with_font_file_is_clean() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &[
            "<< /Type /Font /Subtype /TrueType /BaseFont /X /FontDescriptor << /FontFile2 6 0 R >> >>",
            "<< /Length 0 >>\nstream\n\nendstream",
        ],
    );
    assert_eq!(violations_of(pdf), 0);
}

#[test]
fn font_without_descriptor_is_reported() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /TrueType /BaseFont /X >>"],
    );
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn type0_checks_descendant_descriptor() {
    let t0 = |desc: &str| {
        one_page_pdf(
            "<< /Font << /F1 5 0 R >> >>",
            &[
                "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H /DescendantFonts [6 0 R] >>",
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X /FontDescriptor 7 0 R >>",
                desc,
            ],
        )
    };
    assert_eq!(
        violations_of(t0(
            "<< /Type /FontDescriptor /FontName /X /FontFile2 8 0 R >>"
        )),
        0
    );
    assert_eq!(
        violations_of(t0("<< /Type /FontDescriptor /FontName /X >>")),
        1
    );
}

#[test]
fn inherited_page_resources_are_checked() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 4 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
        HELV,
    ];
    let pdf = super::pdfa_fonts_tests::build_pdf(&objs);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn font_in_form_xobject_is_reported() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F9 6 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let pdf = one_page_pdf("<< /XObject << /X1 5 0 R >> >>", &[&form, HELV]);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn font_in_tiling_pattern_is_reported() {
    let pat = stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
         /Resources << /Font << /F9 6 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let pdf = one_page_pdf("<< /Pattern << /P1 5 0 R >> >>", &[&pat, HELV]);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn font_in_extgstate_is_reported() {
    let pdf = one_page_pdf(
        "<< /ExtGState << /G1 << /Type /ExtGState /Font [5 0 R 12] >> >> >>",
        &[HELV],
    );
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn font_in_type3_glyph_resources_is_reported() {
    let t3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] \
              /CharProcs << >> /Encoding << /Type /Encoding /Differences [] >> \
              /FirstChar 0 /LastChar 0 /Widths [0] /Resources << /Font << /F2 6 0 R >> >> >>";
    let pdf = one_page_pdf("<< /Font << /F1 5 0 R >> >>", &[t3, HELV]);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn font_in_annotation_appearance_is_reported() {
    let ap = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F9 7 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let annot = "<< /Type /Annot /Subtype /FreeText /Rect [0 0 10 10] /AP << /N 6 0 R >> >>";
    let pdf = one_page_pdf("<< >> /Annots [5 0 R]", &[annot, &ap, HELV]);
    assert_eq!(violations_of(pdf), 1);
}

#[test]
fn xobject_cycle_terminates_in_validator() {
    let f5 = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] \
         /Resources << /XObject << /A 5 0 R /B 6 0 R >> /Font << /F9 7 0 R >> >>",
        "q Q",
    );
    let f6 = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /A 5 0 R >> >>",
        "q Q",
    );
    let pdf = one_page_pdf("<< /XObject << /X1 5 0 R >> >>", &[&f5, &f6, HELV]);
    assert_eq!(violations_of(pdf), 1);
}

// ── L6: converter walker ─────────────────────────────────────────────────────

fn has_file(doc: &PdfDocument, font_id: u32) -> bool {
    let font = dict_at(doc, font_id);
    match font.get("FontDescriptor").and_then(|d| doc.resolve(d).ok()) {
        Some(PdfObject::Dictionary(d)) => d.contains_key("FontFile2"),
        _ => false,
    }
}

/// Convert a PDF whose only unembedded font is object `font_id`, then check it
/// is embedded and the validator is clean.
fn assert_embedded_by_conversion(pdf: Vec<u8>, font_id: u32) {
    assert!(violations_of(pdf.clone()) > 0, "fixture must be reported");
    let after = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    assert!(has_file(&after, font_id), "font {font_id} not embedded");
    assert!(font_violations(&after).is_empty());
}

#[test]
fn form_xobject_font_is_embedded() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F9 6 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let pdf = one_page_pdf("<< /XObject << /X1 5 0 R >> >>", &[&form, HELV]);
    assert_embedded_by_conversion(pdf, 6);
}

#[test]
fn tiling_pattern_font_is_embedded() {
    let pat = stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
         /Resources << /Font << /F9 6 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let pdf = one_page_pdf("<< /Pattern << /P1 5 0 R >> >>", &[&pat, HELV]);
    assert_embedded_by_conversion(pdf, 6);
}

#[test]
fn extgstate_font_is_embedded() {
    let pdf = one_page_pdf(
        "<< /ExtGState << /G1 << /Type /ExtGState /Font [5 0 R 12] >> >> >>",
        &[HELV],
    );
    assert_embedded_by_conversion(pdf, 5);
}

#[test]
fn type3_glyph_resource_font_is_embedded() {
    let t3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] \
              /CharProcs << >> /Encoding << /Type /Encoding /Differences [] >> \
              /FirstChar 0 /LastChar 0 /Widths [0] /Resources << /Font << /F2 6 0 R >> >> >>";
    let pdf = one_page_pdf("<< /Font << /F1 5 0 R >> >>", &[t3, HELV]);
    assert_embedded_by_conversion(pdf, 6);
}

#[test]
fn annotation_appearance_font_is_embedded() {
    let ap = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F9 7 0 R >> >>",
        "BT /F9 8 Tf (x) Tj ET",
    );
    let annot = "<< /Type /Annot /Subtype /FreeText /Rect [0 0 10 10] /AP << /N 6 0 R >> >>";
    let pdf = one_page_pdf("<< >> /Annots [5 0 R]", &[annot, &ap, HELV]);
    assert_embedded_by_conversion(pdf, 7);
}

#[test]
fn xobject_cycle_terminates_in_converter() {
    let f5 = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] \
         /Resources << /XObject << /A 5 0 R /B 6 0 R >> /Font << /F9 7 0 R >> >>",
        "q Q",
    );
    let f6 = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /A 5 0 R >> >>",
        "q Q",
    );
    let pdf = one_page_pdf("<< /XObject << /X1 5 0 R >> >>", &[&f5, &f6, HELV]);
    assert_embedded_by_conversion(pdf, 7);
}

// ── L4: directory resolver ───────────────────────────────────────────────────

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn directory_resolver_supplies_unregistered_font() {
    use crate::fonts::font_resolver::set_font_directory;

    let dir = std::env::temp_dir().join(format!("recto-pdfa-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = format!(
        "{}/assets/fonts/liberation/LiberationSans-Regular.ttf",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::copy(src, dir.join("RectoDirFace-Regular.ttf")).unwrap();

    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /RectoDirFace >>"],
    );

    // Not configured: no registered font, no bundled substitute -> error.
    assert!(convert(pdf.clone()).is_err());

    set_font_directory(Some(&dir));
    let result = convert(pdf.clone());
    set_font_directory(None);
    let _ = std::fs::remove_dir_all(&dir);

    let doc = PdfDocument::parse(result.unwrap()).unwrap();
    assert!(has_file(&doc, 5));
    // Cleared again: back to failing.
    assert!(convert(pdf).is_err());
}

// ── L7: transactional conversion ─────────────────────────────────────────────

#[test]
fn failed_conversion_leaves_editor_untouched() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R /F2 6 0 R >> >>",
        &[
            HELV,
            "<< /Type /Font /Subtype /Type1 /BaseFont /NoSuchFontAnywhere >>",
        ],
    );
    let mut editor = PdfEditor::open(pdf).unwrap();
    let before = editor.save_new().unwrap();

    // Output intent, XMP and (here) the Helvetica embed run before the failure.
    assert!(
        convert_to_pdfa_1b(&mut editor).is_err(),
        "unresolvable font must fail conversion"
    );
    let after = editor.save_new().unwrap();
    assert_eq!(before, after, "editor changed by failed conversion");

    let doc = PdfDocument::parse(after).unwrap();
    assert!(!validate_pdfa_1b(&doc).unwrap().is_empty());
}
