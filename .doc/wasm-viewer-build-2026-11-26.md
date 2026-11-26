# wasm-viewer build — Implementation Report

**Date:** 2026-11-26
**Scope:** `wasm-viewer` feature / `@pdf-core/viewer` package (tracker item B1)

## What Was Implemented
- `src/lib.rs`: `pub mod wasm` now gated on `any(feature = "wasm-core", feature = "wasm-viewer")` (root cause of the export-less 46 KB binary).
- `src/wasm/mod.rs`: `activate_license`, `current_license_tier`, `current_license_info` gated on `crypto` (the `license` module needs hmac/sha2/base64); `bbox_from_quad_points` gated on `wasm-core`. `editor`, `text_edit` stay `wasm-core`; `signing` stays `signatures`.
- `src/wasm/document.rs`: `resolve_font_name` gated on `writer` (calls `crate::editor`); `RenderResult::new` / test helper `bytes` gated on `wasm-core`.
- Viewer JS API (same names as the SDK, no parallel API): `WasmDocument` (`parse`, `page_count`, `page_size`, `page_geometry`, `get_metadata`, `get_outline`, `list_layers`, `list_annotations`, `extract_text`, `extract_text_spans`, `extract_text_columns`, `extract_text_dehyphenated`, `search_text`), `WasmRenderer.render_page` + `RenderResult` (`width`, `height`, `rgba_bytes()`), `WasmStreamingDocument`, `init_logging`, `is_pdf_encrypted`, `available_fonts`.
- `Makefile` `wasm-viewer`: removes the `pkg/.gitignore` wasm-pack writes (it made `npm pack` skip the output); `packages/viewer/.gitignore` ignores `pkg/*` instead.
- `packages/viewer`: `files` = `pkg/pdf_core_viewer*`, README with usage, `@playwright/test` devDependency + `e2e` script, browser harness and tests in `packages/viewer/e2e/`.

## Design Decisions
- `search` NOT added to `wasm-viewer`: plain `search_text` (Free tier) does not need it; the feature only adds regex search (`search_text_regex`), costing ~0.7 MB raw (7.7 MB -> 8.4 MB). Regex search stays SDK-only.
- No `crypto` in the viewer (lean): license activation is absent, which is behaviour-equivalent because no viewer function calls `license::require` (all are ungated or Free tier). Encrypted PDFs cannot be opened (`parse_with_password` / `get_permissions` are SDK-only); `is_pdf_encrypted` lets hosts detect and redirect.
- Native tests cover happy paths only: `JsError::new` panics on non-wasm targets (same constraint as `tests/wasm_api.rs`); error paths are covered by the browser test (non-PDF file shows an error in the DOM).
- Browser harness is served by a dependency-free `e2e/serve.mjs`; the test drives the real `<input type=file>` chooser (R19, no `page.evaluate`).

## Test Coverage
- `tests/wasm_viewer_api.rs` (`--features wasm-viewer`, 4 tests): export signatures exist; page count/size/geometry; extract_text + search_text (Free tier, no license) + outline/metadata; render_page returns non-empty dimensions.
- `packages/viewer/e2e/tests/viewer.spec.ts` x chromium/firefox/webkit (6 runs): file chooser open, page count, page size, extracted text, canvas size + `toHaveScreenshot` baseline per browser, search via UI; non-PDF error path.

## Known Limitations / Follow-up
- Size (G5 to optimise): `pdf_core_viewer_bg.wasm` raw 8,022,713 bytes (7.7 MiB), gzip -9 4,368,498 bytes. Dominated by embedded fonts/CMaps (`render`/`cmaps`), far above the Makefile's "< 500 KB brotli" target.
- `wasm-pack` also copies `pkg/README.md` and `pkg/LICENSE` into the tarball (npm always includes README/LICENSE files); harmless.
- `cargo clippy --tests` has pre-existing lints unrelated to this change; the gate runs lib clippy only.
- `make wasm-sdk` / sdk `pkg/.gitignore` has the same npm-pack concern; not touched here.
