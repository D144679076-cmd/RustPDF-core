//! Native integration tests for the read-only viewer WASM surface.
//!
//! Enable with `--features wasm-viewer`. Free tier: no license is activated.
//! Error paths (`JsError::new`) cannot run natively, so only happy paths are
//! covered here; the browser e2e test covers the rest. Methods returning `js_sys` types are not called natively; their Rust
//! signatures are still type-checked by referencing them.

#[cfg(feature = "wasm-viewer")]
mod viewer_tests {
    use rectopdf::wasm::document::{RenderResult, WasmDocument, WasmRenderer};
    use std::path::PathBuf;

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name);
        std::fs::read(&path).expect("fixture readable")
    }

    fn multipage() -> WasmDocument {
        WasmDocument::parse(&fixture("multipage.pdf")).expect("multipage parses")
    }

    #[test]
    fn viewer_exports_exist() {
        // Compile-time check that every advertised viewer entry point exists.
        let _: fn(&[u8]) -> Result<WasmDocument, wasm_bindgen::JsError> = WasmDocument::parse;
        let _: fn(&WasmDocument, usize, f64) -> Result<RenderResult, wasm_bindgen::JsError> =
            WasmRenderer::render_page;
        let _ = rectopdf::wasm::init_logging;
        let _ = rectopdf::wasm::is_pdf_encrypted;
        let _ = rectopdf::wasm::available_fonts;
    }

    #[test]
    fn page_count_size_and_geometry() {
        let doc = multipage();
        let n = doc.page_count().expect("page_count");
        assert!(n >= 2, "multipage fixture has >= 2 pages, got {n}");
        let size = doc.page_size(0).expect("page_size");
        assert_eq!(size.len(), 2);
        assert!(size[0] > 0.0 && size[1] > 0.0);
        assert!(!doc.page_geometry(0).expect("geometry").is_empty());
    }

    #[test]
    fn text_search_outline_metadata() {
        let doc = multipage();
        assert!(doc.extract_text(0).expect("text").contains("Page 1"));
        let hits = doc
            .search_text("Page 2", true)
            .expect("search on Free tier");
        assert!(hits.contains(r#""page_index":1"#), "hits: {hits}");
        assert!(doc.get_outline().starts_with('['));
        assert!(doc.get_metadata().starts_with('{'));
    }

    #[test]
    fn render_page_produces_rgba() {
        let doc = multipage();
        let r = WasmRenderer::render_page(&doc, 0, 1.0).expect("render");
        assert!(r.width > 0 && r.height > 0);
    }
}
