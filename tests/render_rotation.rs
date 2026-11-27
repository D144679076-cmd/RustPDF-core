//! `/Rotate` and non-zero MediaBox origin must produce correctly oriented,
//! correctly sized page renders. Fixture: `rotated-pages.pdf` (red 30pt square at
//! the unrotated lower-left corner, blue at the upper-right).
#![cfg(feature = "render")]

use rectopdf::render::render_page_rgba;
use rectopdf::PdfDocument;

/// Bounding box (x1, y1, x2, y2) of pixels matching `pred`, if any.
fn bbox(w: u32, data: &[u8], pred: impl Fn(&[u8]) -> bool) -> Option<(u32, u32, u32, u32)> {
    let mut r: Option<(u32, u32, u32, u32)> = None;
    for (i, px) in data.chunks_exact(4).enumerate() {
        if pred(px) {
            let (x, y) = (i as u32 % w, i as u32 / w);
            r = Some(match r {
                None => (x, y, x, y),
                Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x), d.max(y)),
            });
        }
    }
    r
}

type Bbox = (u32, u32, u32, u32);

fn corner(i: usize) -> ((u32, u32), Bbox, Bbox) {
    let doc = PdfDocument::parse(include_bytes!("fixtures/rotated-pages.pdf").to_vec()).unwrap();
    let (w, h, d) = render_page_rgba(&doc, i, 1.0).unwrap();
    let red = bbox(w, &d, |p| p[0] > 200 && p[1] < 60 && p[2] < 60).expect("red square visible");
    let blue = bbox(w, &d, |p| p[2] > 200 && p[0] < 60 && p[1] < 60).expect("blue square visible");
    ((w, h), red, blue)
}

#[test]
fn rotate_0_and_nonzero_origin() {
    for i in [0, 4] {
        let ((w, h), red, blue) = corner(i);
        assert_eq!((w, h), (300, 200));
        assert_eq!(red, (0, 170, 29, 199), "page {i}");
        assert_eq!(blue, (270, 0, 299, 29), "page {i}");
    }
}

#[test]
fn rotate_90_is_portrait_and_clockwise() {
    for i in [1, 5] {
        let ((w, h), red, blue) = corner(i);
        assert_eq!((w, h), (200, 300));
        // lower-left -> top-left, upper-right -> bottom-right
        assert_eq!(red, (0, 0, 29, 29), "page {i}");
        assert_eq!(blue, (170, 270, 199, 299), "page {i}");
    }
}

#[test]
fn rotate_180() {
    let ((w, h), red, blue) = corner(2);
    assert_eq!((w, h), (300, 200));
    assert_eq!(red, (270, 0, 299, 29));
    assert_eq!(blue, (0, 170, 29, 199));
}

#[test]
fn rotate_270_is_portrait_and_counter_clockwise() {
    let ((w, h), red, blue) = corner(3);
    assert_eq!((w, h), (200, 300));
    // lower-left -> bottom-right, upper-right -> top-left
    assert_eq!(red, (170, 270, 199, 299));
    assert_eq!(blue, (0, 0, 29, 29));
}

/// Dark (text) pixel bounding box of a page render.
fn ink(i: usize) -> (u32, u32, u32, u32) {
    let doc = PdfDocument::parse(include_bytes!("fixtures/rotated-pages.pdf").to_vec()).unwrap();
    let (w, _h, d) = render_page_rgba(&doc, i, 1.0).unwrap();
    bbox(w, &d, |p| p[0] < 80 && p[1] < 80 && p[2] < 80 && p[3] > 0).expect("text visible")
}

/// Text "Hello .." at user (40..~150, 140..164) must land at the rotated place
/// (within the engine's glyph-extent tolerance), glyphs included.
#[test]
fn text_lands_in_the_rotated_position() {
    // (page, min_x, max_x, min_y, max_y) in display pixels, with slack for glyph extents.
    let cases = [
        (0, 35, 230, 30, 66),
        (4, 35, 230, 30, 66),
        (1, 135, 170, 35, 250),
        (5, 135, 170, 35, 250),
        (2, 25, 265, 135, 170),
        (3, 30, 65, 25, 265),
    ];
    for (i, x0, x1, y0, y1) in cases {
        let (a, b, c, d) = ink(i);
        assert!(
            a >= x0 && c <= x1 && b >= y0 && d <= y1,
            "page {i}: ink bbox ({a},{b})-({c},{d}) outside ({x0},{y0})-({x1},{y1})"
        );
    }
}
