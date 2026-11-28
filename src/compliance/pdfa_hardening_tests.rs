//! Tests for validator tightening (L2), walker extension (L6), directory
//! resolver wiring (L4) and transactional conversion (L7).

use super::pdfa_fonts_tests::{font_violations, one_page_pdf, stream};
use crate::parser::objects::PdfDocument;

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
