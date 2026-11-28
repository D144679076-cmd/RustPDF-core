//! Markup annotations: add/list/update/delete with undo, and drawn by the page renderer.
#![cfg(all(feature = "writer", feature = "render"))]

use rectopdf::editor::{
    add_markup, list_markup, remove_markup, update_markup, MarkKind, MarkPatch, MarkSpec, PdfEditor,
};
use rectopdf::parser::objects::PdfDocument;

fn pro() {
    #[cfg(feature = "crypto")]
    {
        use rectopdf::license::test_key::encode_license_key;
        use rectopdf::license::{activate, validate_license_key, Tier};
        let key = encode_license_key(Tier::Pro, 0, "integration-test");
        let _ = activate(validate_license_key(&key).expect("test key"));
    }
}

fn open() -> PdfEditor {
    let data = std::fs::read(format!(
        "{}/tests/fixtures/multipage.pdf",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    PdfEditor::open(data).unwrap()
}

fn spec(kind: MarkKind, coords: Vec<f64>, color: [f64; 3]) -> MarkSpec {
    MarkSpec {
        kind,
        coords,
        color,
        opacity: 1.0,
        width: 3.0,
        contents: String::new(),
    }
}

/// RGBA of the page pixel under PDF point (x, y) at scale 1 (page height 792).
fn pixel(bytes: Vec<u8>, x: usize, y: f64) -> [u8; 4] {
    let doc = PdfDocument::parse(bytes).unwrap();
    let (w, _h, rgba) = rectopdf::render::render_page_rgba(&doc, 0, 1.0).unwrap();
    let row = (792.0 - y) as usize;
    let i = (row * w as usize + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[test]
fn rectangle_is_listed_drawn_moved_and_deleted_with_undo() {
    pro();
    let mut ed = open();
    let id = add_markup(
        &mut ed,
        0,
        &spec(
            MarkKind::Square,
            vec![200.0, 300.0, 300.0, 360.0],
            [1.0, 0.0, 0.0],
        ),
    )
    .unwrap();
    let list = list_markup(&ed, 0).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].subtype, "Square");
    // The left edge (x = 200..203) is red in the rendered page.
    let bytes = ed.save_new().unwrap();
    let p = pixel(bytes, 201, 330.0);
    assert!(p[0] > 200 && p[1] < 60 && p[2] < 60, "{p:?}");

    update_markup(
        &mut ed,
        id,
        &MarkPatch {
            translate: Some([100.0, 0.0]),
            color: Some([0.0, 0.0, 1.0]),
            ..Default::default()
        },
    )
    .unwrap();
    let bytes = ed.save_new().unwrap();
    assert!(
        pixel(bytes.clone(), 201, 330.0)[0] > 200,
        "old position is white again"
    );
    let moved = pixel(bytes, 301, 330.0);
    assert!(moved[2] > 200 && moved[0] < 60, "{moved:?}");
    assert_eq!(list_markup(&ed, 0).unwrap()[0].rect[0], 300.0);

    remove_markup(&mut ed, 0, id).unwrap();
    assert!(list_markup(&ed, 0).unwrap().is_empty());
    assert!(ed.undo());
    assert_eq!(
        list_markup(&ed, 0).unwrap().len(),
        1,
        "undo restores the deleted annotation"
    );
}

#[test]
fn highlight_keeps_text_visible_and_note_contents_round_trip() {
    pro();
    let mut ed = open();
    // Over "Page 1" at (100, 700): quad order is top-left, top-right, bottom-left, bottom-right.
    let q = vec![100.0, 712.0, 140.0, 712.0, 100.0, 698.0, 140.0, 698.0];
    let mut s = spec(MarkKind::Highlight, q, [1.0, 1.0, 0.0]);
    s.opacity = 0.5;
    add_markup(&mut ed, 0, &s).unwrap();
    let mut n = spec(MarkKind::Note, vec![50.0, 500.0], [1.0, 0.9, 0.2]);
    n.contents = "Ghi chú đường Việt".to_owned();
    add_markup(&mut ed, 0, &n).unwrap();
    let bytes = ed.save_new().unwrap();
    let reopened = PdfEditor::open(bytes.clone()).unwrap();
    let list = list_markup(&reopened, 0).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].opacity, 0.5);
    assert_eq!(list[1].contents, "Ghi chú đường Việt");
    // Inside the highlight but away from glyphs the page is yellow-tinted, not white.
    let p = pixel(bytes, 138, 710.0);
    assert!(p[2] < 200 && p[0] > 200, "{p:?}");
}

#[test]
fn invalid_input_is_rejected_without_an_undo_step() {
    pro();
    let mut ed = open();
    assert!(add_markup(&mut ed, 0, &spec(MarkKind::Ink, vec![1.0], [0.0; 3])).is_err());
    assert!(add_markup(
        &mut ed,
        9,
        &spec(MarkKind::Square, vec![0.0, 0.0, 5.0, 5.0], [0.0; 3])
    )
    .is_err());
    assert!(!ed.can_undo());
    assert!(remove_markup(&mut ed, 0, 4242).is_err());
    assert!(!ed.can_undo());
}
