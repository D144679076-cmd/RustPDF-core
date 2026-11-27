# Search Normalisation and Diacritic-Insensitive Search — Implementation Report

**Date:** 2026-11-27
**Scope:** `text::fold`, `text::search`, `wasm::document`, SDK `PdfDocument.search` (G2-1, G2-2)

## What Was Implemented
- `src/text/fold.rs` (new): folds a string cluster by cluster (a starter char plus the combining marks after it) and records, for every folded byte, the byte range of the originating cluster (`Folded::orig_range`). `fold` (with map) and `fold_str` (no map, for queries and regex patterns).
- `search.rs`: `SearchOptions { case_sensitive, ignore_diacritics }` (+ `new`, `with_ignore_diacritics`, `Default` = case-insensitive, exact diacritics) and `search_document_with`, `search_page_with`, `search_document_regex_with`, `search_page_regex_with`. The old positional functions delegate with `ignore_diacritics = false`. The old `fold_with_map`/`fold_range_to_orig` were replaced by `fold`/`Folded::orig_range`.
- Match mapping: a match maps to `[start of first cluster, end of last cluster)`; `match_result`, `word_sub_rect` and `matched_text` are unchanged and therefore use the original text.
- WASM: `WasmDocument::search_text_opts(query, case_sensitive, ignore_diacritics)` and `search_text_regex_opts(...)`; shared `search_results_json`. `search_text`/`search_text_regex` are unchanged.
- SDK: `PdfDocument.search(query, options: boolean | SearchOptions = false)`; `SearchOptions` exported from the package. The method now calls `search_text_opts`.
- Dependency: `unicode-normalization 0.1` (pure Rust, `std` only, default features off), optional, enabled by the `search` feature.

## Design Decisions
- **Normalisation is always on, diacritic stripping is opt-in.** NFC/NFD equivalence is a correctness fix, so every search normalises; `ignore_diacritics` defaults to off.
- **Cluster-based offset map.** NFC composes across chars (`e` + U+0323 + U+0302 -> `ệ`), so per-char folding cannot work. Clusters keep the map exact and guarantee a base letter is never separated from its marks; a match ending inside a cluster's expansion (`ß` -> `ss`, `İ` -> `i`+U+0307) widens to the whole original cluster.
- **Strip rule:** NFD, drop every combining mark (`is_combining_mark`: Mn/Mc/Me), then map characters with no canonical decomposition: `đ/ð -> d`, `Đ/Ð -> D`, `ø -> o`, `Ø -> O`, `ł -> l`, `Ł -> L`, `ı -> i`, `æ -> ae`, `Æ -> AE`, `œ -> oe`, `Œ -> OE`, `ß -> ss`. Case is preserved here and lowercased afterwards when case-insensitive. Not mapped: `þ`, `ŋ`, `ħ`, `ŧ` and other rare letters (add to `strip_special` on request).
- Order for case-insensitive: normalise/strip first, then lowercase (the same pipeline on both sides, so `VIỆT` == `việt` == `viet`).
- **Regex:** the option applies. The page text is folded (NFC, plus strip when `ignore_diacritics`), the pattern is folded the same way (so an NFD `ệ` in a pattern matches NFC text), then the regex runs on the folded text and matches map back through the cluster map. Case-insensitivity uses the regex engine's own folding (lowercasing the text would break `\W`/`[A-Z]` semantics). Caveat: with `ignore_diacritics`, accented literals and ranges in the pattern (`[à-ü]`) are stripped as well.
- **Feature gating:** the plain search lives outside the `search` feature, so without it clusters are single chars, NFC is the identity and `ignore_diacritics` has no effect (case folding still works). `wasm-viewer` therefore has no normalisation; `wasm-core` (editor/SDK) has it.
- `SearchOptions` is a plain struct with public fields (not `#[non_exhaustive]`) so callers can use literals; new options should be added with a minor bump.

## Test Coverage
`src/text/fold.rs`: `lower_only_maps_length_changing_chars`, `empty_and_degenerate_ranges_do_not_panic` (happy/edge), `nfd_composes_to_nfc`, `strip_removes_marks_and_maps_specials`, `strip_range_covers_whole_original_cluster`, `combining_mark_only_input_folds_to_empty_under_strip`, `without_feature_strip_is_a_noop` (no `search`).

`src/text/search_norm_tests.rs` (synthetic words): `nfd_query_matches_nfc_text_and_reverse`, `nfd_match_reports_original_text_and_full_rect`, `ignore_diacritics_matches_all_case_forms`, `ignore_diacritics_maps_d_stroke_and_specials`, `exact_mode_keeps_diacritics_significant`, `diacritic_rect_spans_whole_original_word` (rect equals the exact-match rect; `vie` covers the whole `e`+marks cluster), `degenerate_queries_do_not_panic` (empty, lone marks, query folding to empty), `regex_matches_across_normalisation_forms`.

On `tests/fixtures/vi/tieng-viet.pdf`: `vi_fixture_ignore_diacritics_counts` and `vi_fixture_regex_ignore_diacritics`. Measured: exact `Việt` = 285, exact `Viet` = 65, `Viet` with `ignore_diacritics` (case-sensitive) = 350 = 285 + 65 (so ignoring diacritics gives a superset of `Việt`, not 285); `VIET`/`Việt` case-insensitive + ignore give the same count; `duong` finds `đường`; the rect of a loose hit equals the exact hit's rect; `matched_text` keeps accents. Existing `search_vi_*`, `search_case_fold_*`, `tests/text_edit_coords.rs` and `tests/search_free_tier.rs` pass unchanged.

SDK vitest (`packages/sdk/src/__tests__/document.test.ts`): option plumbing (default, legacy boolean, object) with a fake WASM object, and the real engine on `tieng-viet.pdf` (285 / 65 / 350, `VIET`, `duong`, NFD query).

The tests were written together with the implementation, not as a separate failing-first step.

## Known Limitations / Follow-up
- Hangul conjoining jamo (L+V+T are all starters) are not composed across clusters.
- Normalisation uses NFC only; compatibility forms (NFKC: ligatures `ﬁ`, full-width digits) are not folded.
- Rects for a diacritic hit rely on per-char advances; a mark glyph with a non-zero advance shifts the split points slightly (same as exact search).
- Editor UI toggle not added (out of scope): see report notes, call `doc.search(q, { ignoreDiacritics })`.
- The search_norm tests on the Vietnamese fixture take ~100 s in a debug build (every doc-wide search re-extracts all pages).
