//! E2-2 regression: the live-edit cover tile must span the whole original line
//! so no original glyph ink survives to the right of it.
#![cfg(all(feature = "wasm-core", feature = "render"))]

use rectopdf::render::render_page_rgba;
use rectopdf::wasm::editor::WasmEditor;
use rectopdf::PdfDocument;
use std::path::PathBuf;

#[test]
fn committed_block_tile_covers_the_original_line_on_multipage() {
    let bytes = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/multipage.pdf"),
    )
    .unwrap();
    let mut ed = WasmEditor::open(&bytes).expect("open");
    let json = ed.text_edit_enter(0).expect("enter");
    assert!(json.contains("Page 1"), "{json}");
    let scale = 4.0;
    let tile = ed.render_committed_block_tile(0, scale).expect("tile");
    let tile_right_px = tile.x + tile.width as f64;

    // Full-page ink right edge (dark pixels) at the same scale.
    let doc = PdfDocument::parse(bytes).unwrap();
    let (w, _h, d) = render_page_rgba(&doc, 0, scale).unwrap();
    let mut ink_right = 0u32;
    for (n, p) in d.chunks_exact(4).enumerate() {
        if p[0] < 100 && p[1] < 100 && p[2] < 100 && p[3] > 0 {
            ink_right = ink_right.max(n as u32 % w);
        }
    }
    assert!(
        (ink_right as f64) <= tile_right_px,
        "original ink reaches x={ink_right}px but the cover tile ends at {tile_right_px}px"
    );
    // ... and the tile is not absurdly wider than the ink (no 2x over-cover).
    assert!(
        tile_right_px - (ink_right as f64) < 12.0 * scale,
        "cover tile ends at {tile_right_px}px, ink at {ink_right}px"
    );
}
