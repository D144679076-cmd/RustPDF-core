//! Tests for [`super::pdfa_fonts`] and its use by the PDF/A converters.
//!
//! PDFs are crafted byte-by-byte (with a correct xref) so each test controls
//! exactly which fonts are reachable and from where.

use crate::compliance::pdfa::{convert_to_pdfa_1b, convert_to_pdfa_2b, validate_pdfa_1b};
use crate::editor::PdfEditor;
use crate::error::PdfError;
use crate::fonts::font_resolver::register_font;
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

/// Assemble a PDF from object bodies; object `n` is `objs[n - 1]`, Root is 1.
pub(super) fn build_pdf(objs: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, body).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{:010} 00000 n \n", o).as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objs.len() + 1,
            xref
        )
        .as_bytes(),
    );
    out
}

pub(super) fn stream(dict_extra: &str, data: &str) -> String {
    format!(
        "<< {} /Length {} >>\nstream\n{}\nendstream",
        dict_extra,
        data.len(),
        data
    )
}

/// Page (obj 4) with `/Resources` `res`; objects 1–3 are catalog/pages/(unused).
pub(super) fn one_page_pdf(res: &str, extra: &[&str]) -> Vec<u8> {
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources {res} /Contents 3 0 R >>"
    );
    let content = stream("", "BT /F1 12 Tf 10 100 Td (Hello) Tj ET");
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".into(),
        content,
        page,
    ];
    objs.extend(extra.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = objs.iter().map(String::as_str).collect();
    build_pdf(&refs)
}

pub(super) fn dict_at(doc: &PdfDocument, id: u32) -> PdfDict {
    doc.get_object(id)
        .ok()
        .and_then(|o| o.as_dict().cloned())
        .unwrap_or_default()
}

/// Resolve the `/F1` font of the first page in a saved document.
fn first_page_font(doc: &PdfDocument) -> PdfDict {
    let page = dict_at(doc, 4);
    let res = doc.resolve(page.get("Resources").unwrap()).unwrap();
    let fonts = doc
        .resolve(res.as_dict().unwrap().get("Font").unwrap())
        .unwrap();
    let f1 = fonts.as_dict().unwrap().get("F1").unwrap().clone();
    doc.resolve(&f1).unwrap().as_dict().unwrap().clone()
}

fn assert_embedded(doc: &PdfDocument, font: &PdfDict) {
    let desc = doc.resolve(font.get("FontDescriptor").unwrap()).unwrap();
    let desc = desc.as_dict().unwrap();
    for k in [
        "FontName",
        "Flags",
        "FontBBox",
        "ItalicAngle",
        "Ascent",
        "Descent",
        "CapHeight",
        "StemV",
    ] {
        assert!(desc.contains_key(k), "descriptor missing /{k}");
    }
    let ff = doc.resolve(desc.get("FontFile2").unwrap()).unwrap();
    match ff {
        PdfObject::Stream(s) => {
            assert!(s.dict.contains_key("Length1"));
            let raw = s.decode().unwrap();
            assert_eq!(
                raw.len() as i64,
                s.dict.get("Length1").unwrap().as_integer().unwrap()
            );
            assert!(raw.len() > 10_000, "font program looks too small");
        }
        other => panic!("FontFile2 is not a stream: {other:?}"),
    }
    let first = font.get("FirstChar").unwrap().as_integer().unwrap();
    let last = font.get("LastChar").unwrap().as_integer().unwrap();
    match doc.resolve(font.get("Widths").unwrap()).unwrap() {
        PdfObject::Array(w) => assert_eq!(w.len() as i64, last - first + 1),
        other => panic!("Widths not an array: {other:?}"),
    }
}

pub(super) fn font_violations(doc: &PdfDocument) -> Vec<String> {
    validate_pdfa_1b(doc)
        .unwrap()
        .into_iter()
        .filter(|v| v.rule == "6.2.2")
        .map(|v| v.description)
        .collect()
}

pub(super) fn convert(bytes: Vec<u8>) -> crate::error::Result<Vec<u8>> {
    let mut editor = PdfEditor::open(bytes)?;
    convert_to_pdfa_1b(&mut editor)?;
    editor.save_new()
}

#[test]
fn std14_helvetica_is_embedded_with_descriptor_widths() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"],
    );
    let saved = convert(pdf).unwrap();
    let doc = PdfDocument::parse(saved).unwrap();
    let font = first_page_font(&doc);
    assert_eq!(
        font.get("Subtype").and_then(|o| o.as_name()),
        Some("TrueType")
    );
    assert_eq!(
        font.get("Encoding").and_then(|o| o.as_name()),
        Some("WinAnsiEncoding")
    );
    assert_embedded(&doc, &font);
    // 'A' (code 65) in Helvetica/Liberation Sans is 667 units wide.
    if let PdfObject::Array(w) = doc.resolve(font.get("Widths").unwrap()).unwrap() {
        let first = font.get("FirstChar").unwrap().as_integer().unwrap();
        assert_eq!(w[(65 - first) as usize].as_integer(), Some(667));
    }
    assert!(
        font_violations(&doc).is_empty(),
        "{:?}",
        font_violations(&doc)
    );
}

#[test]
fn pdfa_2b_conversion_also_embeds() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>"],
    );
    let mut editor = PdfEditor::open(pdf).unwrap();
    convert_to_pdfa_2b(&mut editor).unwrap();
    let doc = PdfDocument::parse(editor.save_new().unwrap()).unwrap();
    assert_embedded(&doc, &first_page_font(&doc));
}

#[test]
fn existing_descriptor_without_file_gets_fontfile2_and_keeps_widths() {
    let widths: Vec<String> = (65..=67).map(|_| "500".to_owned()).collect();
    let font = format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /Arial /FirstChar 65 /LastChar 67 \
         /Widths [{}] /FontDescriptor 6 0 R /Encoding /WinAnsiEncoding >>",
        widths.join(" ")
    );
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &[
            &font,
            "<< /Type /FontDescriptor /FontName /Arial /Flags 32 /FontBBox [0 0 1 1] \
             /ItalicAngle 0 /Ascent 900 /Descent -200 /CapHeight 700 /StemV 80 >>",
        ],
    );
    let before = PdfDocument::parse(pdf.clone()).unwrap();
    assert!(
        !font_violations(&before).is_empty(),
        "fixture must start non-conformant"
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    let f = first_page_font(&doc);
    assert_eq!(f.get("FirstChar").and_then(|o| o.as_integer()), Some(65));
    assert_embedded(&doc, &f);
    // Original (consistent) widths preserved, descriptor entries untouched.
    if let PdfObject::Array(w) = doc.resolve(f.get("Widths").unwrap()).unwrap() {
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].as_integer(), Some(500));
    }
    let desc = dict_at(&doc, 6);
    assert_eq!(desc.get("Ascent").and_then(|o| o.as_integer()), Some(900));
    assert!(desc.contains_key("FontFile2"));
    assert!(font_violations(&doc).is_empty());
}

#[test]
fn inconsistent_widths_are_rebuilt() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /Courier /FirstChar 32 /LastChar 40 /Widths [600 600] >>"],
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    assert_embedded(&doc, &first_page_font(&doc));
}

#[test]
fn font_in_nested_form_xobject_is_embedded() {
    // Page -> Form (6) -> Form (7) -> font (8); page itself has no fonts.
    let pdf = one_page_pdf(
        "<< /XObject << /Fm1 6 0 R >> >>",
        &[
            "<< >>",
            &stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] \
                 /Resources << /XObject << /Fm2 7 0 R >> >>",
                "q Q",
            ),
            &stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] \
                 /Resources << /Font << /F9 8 0 R >> /XObject << /Fm1 6 0 R >> >>",
                "BT /F9 8 Tf (x) Tj ET",
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        ],
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    let font = dict_at(&doc, 8);
    assert_embedded(&doc, &font);
    // Bold face selected from the name: ForceBold flag set on the descriptor.
    let desc = doc.resolve(font.get("FontDescriptor").unwrap()).unwrap();
    let flags = desc
        .as_dict()
        .unwrap()
        .get("Flags")
        .unwrap()
        .as_integer()
        .unwrap();
    assert_ne!(flags & (1 << 18), 0);
}

#[test]
fn direct_font_dict_and_annotation_appearance_are_embedded() {
    // Annot (6) with /AP /N stream (7) whose resources hold a direct font dict.
    let pdf = {
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
                    /Resources << >> /Annots [6 0 R] >>";
        let ap = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] \
             /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Courier >> >> >>",
            "BT /F1 8 Tf (a) Tj ET",
        );
        build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            page,
            "<< >>",
            "<< >>",
            "<< /Type /Annot /Subtype /FreeText /Rect [0 0 10 10] /AP << /N 7 0 R >> >>",
            &ap,
        ])
    };
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    let ap = doc.get_object(7).unwrap();
    let PdfObject::Stream(s) = ap else {
        panic!("AP not a stream")
    };
    let res = doc.resolve(s.dict.get("Resources").unwrap()).unwrap();
    let fonts = res.as_dict().unwrap().get("Font").unwrap().clone();
    let fonts = doc.resolve(&fonts).unwrap();
    let f1 = fonts
        .as_dict()
        .unwrap()
        .get("F1")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    assert_embedded(&doc, &f1);
}

#[test]
fn shared_font_program_is_embedded_once() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R /F2 6 0 R >> >>",
        &[
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        ],
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    let ff = |id: u32| {
        let f = dict_at(&doc, id);
        let d = doc.resolve(f.get("FontDescriptor").unwrap()).unwrap();
        d.as_dict().unwrap().get("FontFile2").unwrap().clone()
    };
    assert_eq!(ff(5), ff(6));
}

#[test]
fn already_embedded_font_is_untouched() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &[
            "<< /Type /Font /Subtype /TrueType /BaseFont /Foo /FontDescriptor 6 0 R >>",
            "<< /Type /FontDescriptor /FontName /Foo /FontFile2 7 0 R >>",
            &stream("/Length1 3", "abc"),
        ],
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    let f = dict_at(&doc, 5);
    assert!(!f.contains_key("Widths"));
    assert_eq!(
        dict_at(&doc, 6).get("FontFile2"),
        Some(&PdfObject::Reference(7, 0))
    );
}

#[test]
fn unresolvable_font_returns_error_naming_font() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /TrueType /BaseFont /ZzNoSuchFace-Regular >>"],
    );
    let err = convert(pdf).unwrap_err();
    match err {
        PdfError::InvalidToken { offset, detail } => {
            assert!(detail.contains("ZzNoSuchFace-Regular"), "{detail}");
            assert!(offset > 0, "offset should point at the font object");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn symbol_without_registered_program_returns_error() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>"],
    );
    assert!(convert(pdf).is_err());
}

#[test]
fn host_registered_font_resolves_unknown_name() {
    let bytes = crate::fonts::font_resolver::resolve_strict("Times-Roman").unwrap();
    register_font("PdfaHostFace".to_owned(), bytes);
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &["<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+PdfaHostFace >>"],
    );
    let doc = PdfDocument::parse(convert(pdf).unwrap()).unwrap();
    assert_embedded(&doc, &first_page_font(&doc));
}

#[test]
fn unembedded_type0_font_returns_error() {
    let pdf = one_page_pdf(
        "<< /Font << /F1 5 0 R >> >>",
        &[
            "<< /Type /Font /Subtype /Type0 /BaseFont /SomeCJK /Encoding /Identity-H \
             /DescendantFonts [6 0 R] >>",
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /SomeCJK >>",
        ],
    );
    let err = convert(pdf).unwrap_err();
    assert!(err.to_string().contains("SomeCJK"), "{err}");
}

#[test]
fn font_cycle_between_forms_terminates() {
    let pdf = one_page_pdf(
        "<< /XObject << /Fm1 5 0 R >> >>",
        &[
            &stream(
                "/Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Fm2 6 0 R >> >>",
                "q Q",
            ),
            &stream(
                "/Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Fm1 5 0 R >> >>",
                "q Q",
            ),
        ],
    );
    assert!(convert(pdf).is_ok());
}
