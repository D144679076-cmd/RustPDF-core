# Search Unicode and Highlight Bounds — Implementation Report

**Date:** 2026-11-25
**Scope:** `text::search`, `text::extractor`/`layout`, `wasm::json_str`, SDK `PdfDocument.search` (G2: E2-3, E1-1)

## What Was Implemented
- `wasm::json_str` now escapes `"` `\`, all chars < U+0020 (`\b \f \n \r \t`, else `\u00XX`) and U+2028/U+2029. All ~34 callers fixed at once.
- Extractor (`build_line`) drops `\0` from word text (advances kept parallel); empty words are discarded. `matched_text` also strips `\0`.
- `search.rs`: refactored into `find_matches`, `join_words`, `fold_with_map`, `fold_range_to_orig`, `word_sub_rect`, `match_result`. The regex path shares `match_result`.
- Fixed the multibyte slice panic: search resumes after the first matched char's `len_utf8()`, not `+1`.
- Case-insensitive search folds char by char and keeps a folded-byte to original-byte map, so word offsets stay valid when lowercasing changes byte length (`İ`).
- `TextWord` gained `size_px` (page-space size from the render matrix) and `char_advances` (per char, user space; cleared when unavailable or after bidi reordering).
- Highlight rect: `y1 = baseline - 0.2*size_px`, `y2 = baseline + 0.8*size_px`; x from cumulative `char_advances` (even split fallback).
- Interpreter: `TextSpan.width` is now scaled by the Tm x CTM factor (`font_size_px / Tf`); it was computed from the raw Tf size. The extractor's line-cluster (0.5x) and word-merge (0.3x) thresholds now use the page-space size. On `Unit_1.pdf` (Tf 327.68, Tm 0.09) this fixed the root cause of the garbled extraction (all lines clustered into one, words interleaved) and the 'tall/misplaced' highlights.
- SDK: new `PdfSearchError` (`kind`/`code` = `'search'`); `PdfDocument.search` wraps `JSON.parse` failures with the original message and `cause`.

## Design Decisions
- Added fields to `TextWord` rather than changing `font_size` semantics, so existing consumers are unaffected.
- Ascent/descent are fixed fractions (0.8/0.2); G3 will provide real font metrics.
- Span width scaling is the minimal fix for Tm-scaled text; Standard-14 widths remain G3.
- NFC/NFD normalisation and diacritic-insensitive search are out of scope (known-limitations G2-1/G2-2).

## Test Coverage
- `wasm::json_tests::json_str_escapes_control_chars` (happy; strict round trip incl. U+0000-U+001F, U+2028/9). Needs `--features wasm-core`.
- `search_vi_viet_hits_all_valid_json` (285 hits, no NUL, finite bounds), `search_vi_case_insensitive`, `search_query_starting_with_multibyte_no_panic`, `search_regex_multibyte_no_panic`.
- `search_case_fold_length_change` (real PDF) and `search_case_fold_length_change_synthetic` (`İ`/`ẞ`), `lowercase_fold_maps_offsets_inside_word`.
- `search_rect_height_scaled` and `search_unit1_headline_rect_matches_visible_text` on `Unit_1.pdf` (Tm-scaled words: height within 15% of page-space size, inside the page; title rect ~30x245 pt at the title line).
- SDK vitest: wrapped parse error and well-formed output. Playwright: `Việt` shows a count; `Unit_1.pdf` highlight screenshot.

## Known Limitations / Follow-up
- No NFC/NFD normalisation, no diacritic-insensitive matching.
- Rotated text highlights are unchanged (horizontal assumption).
