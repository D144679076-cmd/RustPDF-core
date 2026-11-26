//! G3 / E2-2: one glyph-width source for the interpreter, the renderer and the
//! edit engine. Non-embedded Standard-14 fonts without `/Widths` must use the
//! AFM tables (not 1 em per glyph in the interpreter or 0.5 em in the editor).
//!
//! MuPDF reference numbers (`mutool draw -c rgb -r 72`, dark pixel bbox) were
//! measured once and are committed below; mutool is not needed at test time.
#![cfg(all(feature = "render", feature = "writer"))]

use rectopdf::document::catalog::Catalog;
use rectopdf::document::page::Page;
use rectopdf::editor::build_text_model;
use rectopdf::render::render_page_rgba;
use rectopdf::text::TextExtractor;
use rectopdf::PdfDocument;
use std::path::PathBuf;

/// Assemble a one-page PDF (letter size) with the given font dict bodies
/// (`/F1`, `/F2`, ...), extra objects and content stream, with a valid xref.
fn build_pdf(fonts: &[&str], extra_objs: &[&str], content: &str) -> Vec<u8> {
    let mut objs: Vec<String> = Vec::new();
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    objs.push("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into());
    let font_res: String = (0..fonts.len())
        .map(|i| format!("/F{} {} 0 R", i + 1, 5 + i))
        .collect::<Vec<_>>()
        .join(" ");
    objs.push(format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << {font_res} >> >> >>"
    ));
    objs.push(format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    ));
    for f in fonts {
        objs.push((*f).to_string());
    }
    for e in extra_objs {
        objs.push((*e).to_string());
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn first_page(doc: &PdfDocument) -> Page {
    let catalog = Catalog::from_document(doc).expect("catalog");
    let dict = catalog.get_page_dict(doc, 0).expect("page dict");
    Page::from_dict(doc, &dict).expect("page")
}

/// Per-char advances (page space) of the single word whose text equals `text`.
fn advances(doc: &PdfDocument, text: &str) -> Vec<f64> {
    let page = first_page(doc);
    let ex = TextExtractor::extract_from_page(doc, &page).expect("extract");
    let w = ex
        .words()
        .into_iter()
        .find(|w| w.text == text)
        .unwrap_or_else(|| panic!("word {text:?} not extracted"));
    assert_eq!(w.char_advances.len(), text.chars().count(), "{text:?}");
    w.char_advances
}

fn assert_adv(got: &[f64], afm: &[f64], size: f64) {
    assert_eq!(got.len(), afm.len());
    for (g, a) in got.iter().zip(afm) {
        let want = a * size / 1000.0;
        assert!((g - want).abs() < 1e-6, "advance {g} != AFM {want}");
    }
}

#[test]
fn standard14_without_widths_uses_afm_tables() {
    let fonts = [
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /Arial >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+TimesNewRoman >>",
    ];
    let content = "BT /F1 10 Tf 50 700 Td (Ai A) Tj ET\n\
                   BT /F2 10 Tf 50 650 Td (Ai A) Tj ET\n\
                   BT /F3 10 Tf 50 600 Td (Ai A) Tj ET\n\
                   BT /F4 10 Tf 50 550 Td (Ai A) Tj ET\n\
                   BT /F5 10 Tf 50 500 Td (Ai A) Tj ET";
    let doc = PdfDocument::parse(build_pdf(&fonts, &[], content)).unwrap();
    let w = advances(&doc, "Ai A");
    // Helvetica AFM: A=667 i=222 space=278.
    assert_adv(&w, &[667.0, 222.0, 278.0, 667.0], 10.0);
}

#[test]
fn courier_and_aliases_resolve() {
    let fonts = [
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /Arial >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+TimesNewRoman >>",
    ];
    let content = "BT /F1 10 Tf 50 700 Td (AiA) Tj ET\n\
                   BT /F2 10 Tf 50 650 Td (AiB) Tj ET\n\
                   BT /F3 10 Tf 50 600 Td (AiC) Tj ET\n\
                   BT /F4 10 Tf 50 550 Td (AiD) Tj ET";
    let doc = PdfDocument::parse(build_pdf(&fonts, &[], content)).unwrap();
    assert_adv(&advances(&doc, "AiA"), &[600.0, 600.0, 600.0], 10.0);
    // Arial -> Helvetica: A=667 i=222 B=667
    assert_adv(&advances(&doc, "AiB"), &[667.0, 222.0, 667.0], 10.0);
    // Helvetica-Bold: A=722 i=278 C=722
    assert_adv(&advances(&doc, "AiC"), &[722.0, 278.0, 722.0], 10.0);
    // TimesNewRoman (subset tag) -> Times-Roman: A=722 i=278 D=722
    assert_adv(&advances(&doc, "AiD"), &[722.0, 278.0, 722.0], 10.0);
}

#[test]
fn explicit_widths_and_missing_width_win_over_the_table() {
    let fonts = [
        // Only 'A' (65) is explicit; the rest comes from the Helvetica table.
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 65 /LastChar 65 /Widths [500] >>",
        // MissingWidth applies to codes outside /Widths.
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor 7 0 R >>",
    ];
    let extra = ["<< /Type /FontDescriptor /FontName /Helvetica /MissingWidth 400 >>"];
    let content = "BT /F1 10 Tf 50 700 Td (Ai) Tj ET\n\
                   BT /F2 10 Tf 50 650 Td (Ab) Tj ET";
    let doc = PdfDocument::parse(build_pdf(&fonts, &extra, content)).unwrap();
    assert_adv(&advances(&doc, "Ai"), &[500.0, 222.0], 10.0);
    assert_adv(&advances(&doc, "Ab"), &[500.0, 400.0], 10.0);
}

#[test]
fn editor_block_width_equals_sum_of_interpreter_advances() {
    let fonts = ["<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"];
    let content = "BT /F1 12 Tf 100 700 Td (Hello world) Tj ET";
    let doc = PdfDocument::parse(build_pdf(&fonts, &[], content)).unwrap();
    let sum: f64 = advances(&doc, "Hello world").iter().sum();
    let model = build_text_model(&doc, 0).expect("model");
    let b = model
        .blocks
        .iter()
        .find(|b| b.text == "Hello world")
        .expect("block");
    assert!(
        (b.width - sum).abs() < 1e-6,
        "editor width {} != interpreter sum {}",
        b.width,
        sum
    );
    // Helvetica AFM: H722 e556 l222 l222 o556 sp278 w722 o556 r333 l222 d556 = 4945
    assert!((sum - 4.945 * 12.0).abs() < 1e-6, "sum = {sum}");
}

/// Ascent/descent of the extracted word `text` (em fractions).
fn vertical(doc: &PdfDocument, text: &str) -> (f64, f64) {
    let page = first_page(doc);
    let ex = TextExtractor::extract_from_page(doc, &page).expect("extract");
    let w = ex
        .words()
        .into_iter()
        .find(|w| w.text == text)
        .unwrap_or_else(|| panic!("word {text:?} not extracted"));
    (w.ascent, w.descent)
}

#[test]
fn ascent_descent_from_afm_descriptor_or_default() {
    let fonts = [
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        // Descriptor wins over AFM; /Descent is negative in PDF.
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FontDescriptor 9 0 R >>",
        // Unknown non-embedded font without a descriptor: 0.8 / 0.2.
        "<< /Type /Font /Subtype /Type1 /BaseFont /Zzzzz >>",
    ];
    let extra = ["<< /Type /FontDescriptor /FontName /Helvetica /Ascent 905 /Descent -212 >>"];
    let content = "BT /F1 10 Tf 50 700 Td (Aaa) Tj ET\n\
                   BT /F2 10 Tf 50 650 Td (Bbb) Tj ET\n\
                   BT /F3 10 Tf 50 600 Td (Ccc) Tj ET\n\
                   BT /F4 10 Tf 50 550 Td (Ddd) Tj ET";
    let doc = PdfDocument::parse(build_pdf(&fonts, &extra, content)).unwrap();
    assert_eq!(vertical(&doc, "Aaa"), (0.718, 0.207));
    assert_eq!(vertical(&doc, "Bbb"), (0.629, 0.157));
    assert_eq!(vertical(&doc, "Ccc"), (0.905, 0.212));
    assert_eq!(vertical(&doc, "Ddd"), (0.8, 0.2));
    // The edit model carries the same numbers, and tile extents floor them.
    let model = build_text_model(&doc, 0).expect("model");
    let a = model.blocks.iter().find(|b| b.text == "Aaa").unwrap();
    assert_eq!((a.ascent, a.descent), (0.718, 0.207));
    assert_eq!(a.tile_extent_em(), (0.8, 0.25));
    let c = model.blocks.iter().find(|b| b.text == "Ccc").unwrap();
    assert_eq!(c.tile_extent_em(), (0.905, 0.25));
}

// --- Render vs MuPDF -------------------------------------------------------

fn fixture(name: &str) -> PdfDocument {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    PdfDocument::parse(std::fs::read(p).unwrap()).unwrap()
}

/// Dark-pixel bbox (x0, y0, x1, y1), as in `render_rotation.rs`.
fn dark_bbox(doc: &PdfDocument, i: usize) -> (u32, u32, u32, u32) {
    let (w, _h, d) = render_page_rgba(doc, i, 1.0).unwrap();
    let mut r: Option<(u32, u32, u32, u32)> = None;
    for (n, p) in d.chunks_exact(4).enumerate() {
        if p[0] < 80 && p[1] < 80 && p[2] < 80 && p[3] > 0 {
            let (x, y) = (n as u32 % w, n as u32 / w);
            r = Some(match r {
                None => (x, y, x, y),
                Some((a, b, c, e)) => (a.min(x), b.min(y), c.max(x), e.max(y)),
            });
        }
    }
    r.expect("text visible")
}

/// Edge tolerance: 3% of the MuPDF extent, but never tighter than 2 px
/// (anti-aliasing / hinting differ between rasterizers).
fn assert_matches_mupdf(
    name: &str,
    page: usize,
    got: (u32, u32, u32, u32),
    mu: (u32, u32, u32, u32),
) {
    let ext_w = (mu.2 - mu.0 + 1) as f64;
    let ext_h = (mu.3 - mu.1 + 1) as f64;
    let tol = |ext: f64| (ext * 0.03).max(2.0);
    let ok = |a: u32, b: u32, t: f64| (a as f64 - b as f64).abs() <= t;
    assert!(
        ok(got.0, mu.0, tol(ext_w))
            && ok(got.2, mu.2, tol(ext_w))
            && ok(got.1, mu.1, tol(ext_h))
            && ok(got.3, mu.3, tol(ext_h)),
        "{name} page {page}: ink {got:?} vs MuPDF {mu:?}"
    );
}

#[test]
fn multipage_ink_extent_matches_mupdf() {
    let doc = fixture("multipage.pdf");
    // MuPDF 1.27 `mutool draw -c rgb -r 72`, pages 1..3.
    let mu = [(101, 83, 134, 93), (101, 83, 136, 93), (101, 83, 136, 93)];
    for (i, m) in mu.iter().enumerate() {
        assert_matches_mupdf("multipage.pdf", i, dark_bbox(&doc, i), *m);
    }
}

#[test]
fn rotated_pages_ink_extent_matches_mupdf() {
    let doc = fixture("rotated-pages.pdf");
    let mu = [
        (42, 43, 129, 59),
        (140, 42, 156, 143),
        (143, 140, 257, 156),
        (43, 143, 59, 257),
        (42, 42, 131, 59),
        (140, 42, 157, 144),
    ];
    for (i, m) in mu.iter().enumerate() {
        assert_matches_mupdf("rotated-pages.pdf", i, dark_bbox(&doc, i), *m);
    }
}
