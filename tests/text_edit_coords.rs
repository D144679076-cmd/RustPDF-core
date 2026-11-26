//! Regression tests for text-edit block coordinates on Chromium/Skia PDFs
//! (nested `cm` preamble, E2-1) and rotated pages.
//!
//! Chromium emits `.24 0 0 -.24 0 842 cm` followed by a second `cm`; the edit
//! session used to concatenate the matrices in the wrong order and put blocks
//! thousands of points outside the page.

#![cfg(feature = "writer")]

use rectopdf::document::catalog::Catalog;
use rectopdf::document::page::Page;
use rectopdf::editor::{
    apply_redactions, build_text_model, commit_block, commit_edit_session, encode_in_font,
    EditBlock, PdfEditor, RedactZone,
};
use rectopdf::PdfDocument;
use std::path::PathBuf;

fn fixture(rel: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn page_of(doc: &PdfDocument, i: usize) -> Page {
    let catalog = Catalog::from_document(doc).expect("catalog");
    let dict = catalog.get_page_dict(doc, i).expect("page dict");
    Page::from_dict(doc, &dict).expect("page")
}

/// Activate a Pro license once (redaction is gated); idempotent.
#[cfg(feature = "crypto")]
fn ensure_pro_license() {
    use rectopdf::license::test_key::encode_license_key;
    use rectopdf::license::{activate, validate_license_key, Tier};
    let key = encode_license_key(Tier::Pro, 0, "text-edit-coords-test");
    let license = validate_license_key(&key).expect("test key must be valid");
    let _ = activate(license);
}

#[cfg(not(feature = "crypto"))]
fn ensure_pro_license() {}

fn assert_inside_mediabox(name: &str, doc: &PdfDocument, check_right_edge: bool) {
    let n = doc.page_count().expect("page count");
    for i in 0..n {
        let mb = page_of(doc, i).media_box;
        let model = build_text_model(doc, i).expect("model");
        for b in &model.blocks {
            let ok = b.x >= mb.x1 - 1.0
                && b.x <= mb.x2 + 1.0
                && b.y >= mb.y1 - 1.0
                && b.y <= mb.y2 + 1.0
                && (!check_right_edge || b.x + b.width <= mb.x2 + 1.0);
            assert!(
                ok,
                "{name} p{} block {} {:?}: ({:.1},{:.1}) w={:.1} outside {:?}",
                i + 1,
                b.id,
                b.text,
                b.x,
                b.y,
                b.width,
                mb
            );
        }
    }
}

#[test]
fn vi_blocks_inside_mediabox() {
    for name in ["vi/tieng-viet.pdf", "vi/truyen-kieu.pdf"] {
        let doc = PdfDocument::parse(fixture(name)).expect("parse");
        assert_inside_mediabox(name, &doc, true);
    }
}

#[test]
fn vi_title_block_position() {
    let doc = PdfDocument::parse(fixture("vi/tieng-viet.pdf")).expect("parse");
    let model = build_text_model(&doc, 0).expect("model");
    let first = model.blocks.first().expect("blocks");
    assert!(
        (first.x - 393.1).abs() < 2.0 && (first.y - 688.2).abs() < 2.0,
        "first block at ({:.2},{:.2})",
        first.x,
        first.y
    );
    assert!((first.scale_x - 0.75).abs() < 0.01, "sx={}", first.scale_x);
    let page_fs = first.font_size * first.scale_x;
    assert!((8.0..40.0).contains(&page_fs), "page font size {page_fs}");
    assert!(
        (first.font_size_page - page_fs).abs() < 0.01,
        "font_size_page={} expected {page_fs}",
        first.font_size_page
    );
}

#[test]
fn vi_blocks_reading_order() {
    // Chromium emits text in DOM order: top to bottom. Allow same-line x jumps.
    let doc = PdfDocument::parse(fixture("vi/tieng-viet.pdf")).expect("parse");
    let model = build_text_model(&doc, 0).expect("model");
    let bs = &model.blocks;
    assert!(bs.len() > 5, "expected several blocks, got {}", bs.len());
    let descending = bs.windows(2).filter(|w| w[1].y <= w[0].y + 1.0).count();
    assert!(
        descending * 10 >= (bs.len() - 1) * 8,
        "only {descending}/{} consecutive blocks descend",
        bs.len() - 1
    );
}

#[test]
fn redact_box_nested_cm() {
    ensure_pro_license();
    let data = fixture("vi/tieng-viet.pdf");
    let doc = PdfDocument::parse(data.clone()).expect("parse");
    let before = build_text_model(&doc, 0).expect("model");
    let count = |m: &rectopdf::editor::TextModel| {
        m.blocks.iter().filter(|b| b.text == "Tiếng Việt").count()
    };
    assert!(count(&before) >= 1);
    // Independently derived page-space box around the title: its origin is
    // (393.1, 688.2) and it is ~14pt tall, ~68pt wide (hand-computed from the
    // `.24 … cm` / `3.125 … cm` preamble, not read back from the model).
    let zone = [392.0, 684.0, 462.0, 701.0];
    let mut editor = PdfEditor::open(data).expect("open");
    let out = apply_redactions(&mut editor, &[RedactZone::new(0, zone)]).expect("redact");
    let after_doc = PdfDocument::parse(out).expect("parse redacted");
    let after = build_text_model(&after_doc, 0).expect("model");
    assert_eq!(
        count(&after) + 1,
        count(&before),
        "title block must be removed by a zone drawn on the page"
    );
    assert!(
        after.blocks.len() + 5 >= before.blocks.len() && !after.blocks.is_empty(),
        "redaction removed far more than the zone: {} -> {}",
        before.blocks.len(),
        after.blocks.len()
    );
}

/// Pick a middle block whose first characters can be re-encoded in its font.
fn pick_editable(doc: &PdfDocument, blocks: &[EditBlock]) -> Option<(usize, Vec<u8>)> {
    let page = page_of(doc, 0);
    let start = blocks.len() / 2;
    blocks[start..]
        .iter()
        .chain(blocks[..start].iter())
        .find_map(|b| {
            let word: String = b
                .text
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .take(3)
                .collect();
            if word.len() < 3 {
                return None;
            }
            let enc = encode_in_font(doc, &page, &b.font_key, b.font_size, &word);
            (enc.is_complete() && !enc.bytes.is_empty()).then_some((b.id, enc.bytes))
        })
}

#[test]
fn roundtrip_edit_preserves_position() {
    let data = fixture("vi/tieng-viet.pdf");
    let mut editor = PdfEditor::open(data).expect("open");
    let mut model = build_text_model(&editor.doc, 0).expect("model");
    let before: Vec<(f64, f64, f64)> = model.blocks.iter().map(|b| (b.x, b.y, b.scale_x)).collect();
    let (id, bytes) = pick_editable(&editor.doc, &model.blocks).expect("an editable block");
    commit_block(&mut editor, &mut model, 0, id, &bytes).expect("commit block");
    commit_edit_session(&mut editor, 0, &model.session).expect("commit session");
    let saved = editor.save_new().expect("save");

    let doc2 = PdfDocument::parse(saved).expect("reparse");
    let after = build_text_model(&doc2, 0).expect("model2");
    let pos = model.blocks.iter().position(|b| b.id == id).expect("block");
    let moved = &after.blocks[pos];
    let (x, y, sx) = before[pos];
    assert!(
        (moved.x - x).abs() < 0.01
            && (moved.y - y).abs() < 0.01
            && (moved.scale_x - sx).abs() < 0.01,
        "block moved: ({x},{y},{sx}) -> ({},{},{})",
        moved.x,
        moved.y,
        moved.scale_x
    );
    // Untouched blocks keep their positions too.
    for (i, b) in after.blocks.iter().enumerate().take(before.len()) {
        if i == pos {
            continue;
        }
        assert!(
            (b.x - before[i].0).abs() < 0.01 && (b.y - before[i].1).abs() < 0.01,
            "block {i} moved"
        );
    }
}

#[test]
fn rotated_pages_blocks_inside_mediabox_and_independent_of_rotate() {
    let doc = PdfDocument::parse(fixture("rotated-pages.pdf")).expect("parse");
    assert_inside_mediabox("rotated-pages.pdf", &doc, false);
    // Blocks are reported in unrotated user space: every page places its text
    // at (40, 140) relative to its MediaBox origin whatever its /Rotate is.
    let n = doc.page_count().expect("count");
    assert_eq!(n, 6);
    for i in 0..n {
        let mb = page_of(&doc, i).media_box;
        let m = build_text_model(&doc, i).expect("model");
        let b = m.blocks.first().expect("block");
        assert!(
            (b.x - mb.x1 - 40.0).abs() < 0.01 && (b.y - mb.y1 - 140.0).abs() < 0.01,
            "page {i}: block at ({},{}) rel ({},{})",
            b.x,
            b.y,
            b.x - mb.x1,
            b.y - mb.y1
        );
    }
}
