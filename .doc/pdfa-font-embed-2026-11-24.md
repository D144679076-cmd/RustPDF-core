# PDF/A Font Embedding — Implementation Report

**Date:** 2026-11-24
**Scope:** `compliance::pdfa_fonts` — automatic font embedding during PDF/A conversion (WS1)

## What Was Implemented
- `src/compliance/pdfa_fonts.rs`: `embed_missing_fonts(&mut PdfEditor)` (replaces the stub in `pdfa.rs`). Walks fonts reachable from every page's `/Resources` (inherited via `/Parent`, direct or indirect), Form XObjects (recursive; `visited_forms` cycle guard), annotation `/AP` `/N` `/D` `/R` streams (incl. state sub-dictionaries) and AcroForm `/DR`. Per simple font lacking `/FontFile|2|3`: resolve program, embed `/FontFile2` (Flate, `/Length1`), create/complete `/FontDescriptor`, keep or rebuild `/FirstChar`/`/LastChar`/`/Widths`, set `/Subtype /TrueType`, add `/Encoding /WinAnsiEncoding` if absent.
- `src/compliance/pdfa_font_metrics.rs`: bounds-checked reader for `head`/`hhea`/`OS/2`/`post` → FontBBox, Ascent, Descent, CapHeight, ItalicAngle, FixedPitch, weight class (the existing `TrueTypeFont` does not expose them).
- `src/fonts/font_resolver.rs` (moved from `src/render/`): new `resolve_strict(name)` + `embedded_font_bytes_exact`; legacy `embedded_font_bytes` now wraps it with the old DejaVu catch-all so renderer behaviour is unchanged.
- `PdfDocument::object_offset(id)` for R7 error offsets.
- `convert_to_pdfa_1b` and `convert_to_pdfa_2b` (hence 3b) call the embedder.
- `src/compliance/pdfa_fonts_tests.rs`: crafted-PDF tests.

## Design Decisions
- **Resolver gating:** the resolver had no render dependency (only `std` + `include_bytes!`), so rather than gating PDF/A on `render` it was moved to `fonts::font_resolver` and compiled under `any(render, writer)`; `crate::render::font_resolver` still resolves via `pub use`. Writer-only builds now carry the ~2 MB of bundled Liberation/DejaVu data (only linked when referenced). `render`-only builds unchanged. Verified on native and wasm32 (`writer`, `wasm-render-no-js`).
- **Strict lookup:** `EmbeddedFontResolver::resolve` falls back to DejaVu for *any* name, so "unresolvable" would never occur and a wrong face would be embedded under a mismatched name. `resolve_strict` serves only registered fonts and known Helvetica/Arial, Times, Courier families. `Symbol`/`ZapfDingbats` (previously DejaVu) are rejected unless the host registers a program — DejaVu has no symbol encoding, so embedding it would silently garble text.
- **Error type:** reused `PdfError::InvalidToken { offset, detail }` (R7 offset = font object's xref offset, 0 for objects created this session; font name in `detail`). A new variant was avoided because `ffi/uniffi_bridge.rs` matches `PdfError` exhaustively.
- **TrueType subtype:** a program in `/FontFile2` requires `/Subtype /TrueType`, so Type1 Standard-14 dicts are retargeted; PDF/A-1 additionally needs WinAnsi/MacRoman for nonsymbolic TrueType, hence the default `WinAnsiEncoding`.
- **Whole-face embedding, shared:** no glyf/loca subsetter exists in the crate (`writer::font_subset` also embeds whole), so one `/FontFile2` per distinct program is shared across fonts (cache keyed by lower-cased PostScript name). Subset tags (`ABCDEF+`) are stripped for lookup.
- **Existing descriptors are completed, not replaced:** present keys are preserved (`or_insert`), only `/FontFile2` is forced. Existing `/Widths` kept when numeric and `len == LastChar-FirstChar+1`; otherwise regenerated for 32..=255 via the font's encoding (+`/Differences` through the AGL).
- **Non-embedded Type0 fonts → error:** CID→glyph mapping cannot be inferred for a substitute program.
- Type3 fonts are skipped (self-contained).

## Test Coverage
`compliance::pdfa_fonts_tests` (16 tests incl. metrics; all pass, `--features writer`):
- happy: `std14_helvetica_is_embedded_with_descriptor_widths` (descriptor keys, FontFile2 + Length1 matches decoded size, Widths length, 'A'=667, no 6.2.2 violation); `pdfa_2b_conversion_also_embeds`; `existing_descriptor_without_file_gets_fontfile2_and_keeps_widths` (fixture starts with a real 6.2.2 violation; cleared after); `inconsistent_widths_are_rebuilt`; `font_in_nested_form_xobject_is_embedded` (Page→Form→Form→font, bold flag); `direct_font_dict_and_annotation_appearance_are_embedded`; `shared_font_program_is_embedded_once`; `already_embedded_font_is_untouched`; `host_registered_font_resolves_unknown_name` (subset-tag + registry); `font_cycle_between_forms_terminates`.
- error: `unresolvable_font_returns_error_naming_font` (offset > 0, name in detail); `symbol_without_registered_program_returns_error`; `unembedded_type0_font_returns_error`.
- `pdfa_font_metrics`: truncated input → `None`; sans metrics sane; mono fixed-pitch, oblique negative angle.

## Known Limitations / Follow-up
- **Validator unchanged:** `check_font_embedding` still exempts the Standard 14 (and only inspects page-level `/Resources`), so it cannot detect unembedded Standard-14 fonts nor fonts in forms/annotations. Per ISO 19005 it should require embedding for them too; the converter already satisfies that. Tightening was left out to avoid changing results for existing callers.
- Full (non-subset) faces: output grows ~100–200 KB per distinct face (Flate).
- Standard-encoded Type1 text with codes ≥ 0x80 or 0x27/0x60 is remapped through WinAnsi when `/Encoding` was absent (PDF/A-1 forbids Differences on nonsymbolic TrueType).
- Directory-based tier-3 fonts (`DirectoryFontResolver`, native) are not consulted; hosts can use `register_font`. Symbol/ZapfDingbats and non-embedded CID fonts fail conversion unless a program is registered / embedded.
- Tiling-pattern and ExtGState `/Font` resources are not walked. On error the editor may hold partial edits; callers should discard it.
- Baseline (pre-existing, unrelated): `cargo clippy -- -D warnings` with no features fails on unused code in `fonts/predefined.rs` / `fonts/cmap.rs` (`cmaps` feature off), and 4 `fonts::predefined` tests fail without `cmaps`.
