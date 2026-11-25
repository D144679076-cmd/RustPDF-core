# Shared glyph advances (E2-2) and font ascent/descent (G1-1) — Implementation Report

**Date:** 2026-11-25
**Scope:** `fonts::types::FontWidths`, `content::interpreter`, `editor::text_shape`, `editor::text_model`, `text::*` (search/extraction), `editor::redact_bbox`, `wasm::text_edit` tiles

## What Was Implemented
- `FontWidths` gained `base_widths` (Standard-14 AFM table), `missing_width`, `ascent`, `descent`.
  `get_width` order: explicit `/Widths` > `/FontDescriptor /MissingWidth` > AFM table > legacy 1000 default.
  `known_width` returns real data only (never the default).
- `parse_simple_widths` loads the AFM table through `StandardFont::from_name` (subset prefixes, Arial / TimesNewRoman / CourierNew aliases) and `/MissingWidth`; ascent/descent come from `/FontDescriptor /Ascent /Descent`, else the AFM values (`StandardFont::ascent_descent`), else 0.8 / 0.2 (`DEFAULT_ASCENT_EM` / `DEFAULT_DESCENT_EM`). CID fonts read the descendant font's descriptor.
- `PdfFontMetrics::from_font_info` uses `known_width` (no more 0.5 em for Standard-14), so `sum(char_advances)` equals the editor width. `PdfFontMetrics` exposes `ascent_em()` / `descent_em()`.
- `TextSpan` / `TextWord` carry `ascent` / `descent` (em fractions). Search rectangles use them instead of the fixed 0.8 / 0.2 (G2).
- `EditBlock` carries `ascent` / `descent`; `tile_extent_em` floors them at 0.8 / 0.25 (accents, underline) and replaces the three hard-coded 0.85 / 0.30 tile constants in `wasm/text_edit.rs`.
- Redaction `text_bbox` (moved to `editor/redact_bbox.rs`, R4) now uses the page-space font size (`Tf` x scale of `tm * ctm`) instead of the raw `Tf` operand (G1-1), 0.2 em below the baseline and 1 em above, and handles a flipped y axis.

## Design Decisions
- The AFM table lives on `FontWidths` as `&'static [u16; 256]`: no allocation, the interpreter, renderer (`char_advances`) and editor share one source.
- Explicit `/Widths` entries win even when 0; `known_width` ignores zeros so the editor can still estimate.
- Tile extent is floored (0.8 / 0.25) rather than using raw AFM (0.718 / 0.207): an under-sized cover leaves stray glyph ink, an over-sized one is invisible.
- Redaction does not resolve the font (the rewriter has no resources); it keeps a generous 1 em top and only fixes the size scale. Never under-covers relative to the old box.
- Non-Standard-14 fonts without `/Widths` keep the old behaviour (interpreter 1 em, editor 0.5 em). A substitute-font hmtx lookup is not available at parse time without the renderer's `font_resolver`; recorded as a limitation.

## Test Coverage
- `tests/shared_glyph_advances.rs` (red at 02a7a84, green now):
  - `standard14_without_widths_uses_afm_tables`, `courier_and_aliases_resolve` (A=667, space=278, i=222; Courier 600; Arial, Helvetica-Bold, ABCDEF+TimesNewRoman).
  - `explicit_widths_and_missing_width_win_over_the_table`.
  - `editor_block_width_equals_sum_of_interpreter_advances`.
  - `multipage_ink_extent_matches_mupdf`, `rotated_pages_ink_extent_matches_mupdf` (committed MuPDF 1.27 extents, tolerance 3% / min 2 px).
  - `ascent_descent_from_afm_descriptor_or_default`.
- `tests/shared_glyph_tile.rs` (feature `wasm-core` + `render`): the committed-block cover tile spans the original line on `multipage.pdf` (was: ink at 663 px, tile ended at 551 px at 4x).
- Unit tests: `fonts::types` (table / MissingWidth / known_width / ascent_descent_em), `fonts::standard` (AFM ascent/descent), `editor::redact_bbox` (unscaled, scaled Tm/cm, flipped).

MuPDF comparison (dark-pixel extent at 72 dpi, multipage.pdf page 1 "Page 1"; rotated-pages.pdf page 1 "Hello ..."):

| Page | MuPDF width | Before | After |
|------|-------------|--------|-------|
| multipage p1 | 34 px (101..134) | 65 px (101..165) | within 3% / 2 px |
| rotated-pages p1 | 88 px (42..129) | 178 px (42..219) | within 3% / 2 px |

## Known Limitations / Follow-up
- Non-Standard-14 non-embedded fonts without `/Widths` still use 1 em (interpreter) vs 0.5 em (editor).
- Redaction boxes use default ascent/descent, not the font's.
- Per-code AFM table assumes WinAnsi/Standard code layout; `Symbol` / `ZapfDingbats` use their built-in encodings.
