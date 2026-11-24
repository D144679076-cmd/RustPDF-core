# Edit session CTM order — Implementation Report

**Date:** 2026-11-25
**Scope:** `editor::edit_session`, `editor::redact`, `editor::text_model`, `wasm::text_edit` (fix E2-1)

## What Was Implemented
- Root cause: the edit session concatenated `cm` as `ctm.concat(cm)`; PDF requires
  `CTM' = cm × CTM`, and `Matrix::concat` is `self × other`. Fixed to
  `cm.concat(&ctm)` in `extract_frames_recursive` (`cm` handling), in the Form XObject
  `/Matrix` handling (`xobj_matrix.concat(&gfx.ctm)`), in the test-only extractor copy
  `extract_raw_frames_no_doc`, and in the redaction rewriter (`redact.rs`, `cm` arm).
- Chromium/Skia emits `.24 0 0 -.24 0 842 cm` then `3.125 0 0 3.125 150 150 cm`; the wrong order
  produced y ≈ 2663 on an 842 pt page. Correct title origin on `vi/tieng-viet.pdf` p1 is
  (393.1, 688.2), scale 0.75.
- New `font_size_page` (= `Tf` × vertical scale of `Tm·CTM`) on `EditableFrame` and `EditBlock`
  (plus `EditBlock::scale_y()`); `ActiveTextEdit.scale_y`. The three `0.85/0.30` tile/box height
  sites in `wasm/text_edit.rs` (`text_edit_state`, `text_edit_render_block`,
  `render_committed_block_tile`) now use page-space sizes instead of the raw `Tf` size
  (previews were ~33% too tall on the Chromium fixtures).
- `font_size_page` is exposed in the `text_edit_enter` blocks JSON; SDK `EditBlock.fontSizePage?`.
- `tests/fixtures/vi/ATTRIBUTION.md`: tieng-viet.pdf has 17 pages, truyen-kieu.pdf 15.

## Design Decisions
- `RawFrame` tuple gained an 11th element (`font_size_page`) rather than storing the CTM on the
  frame: the CTM is not otherwise needed after extraction.
- `font_size_page` field is additive/optional in the SDK so existing consumers are unaffected.
- Redaction text bbox (`text_bbox`) still uses the unscaled `Tf` size as a conservative
  over-estimate; only the CTM order was fixed there.

## Test Coverage
- Unit (`edit_session.rs`): `nested_cm_concatenates_in_pdf_order` (real session on a crafted
  PDF + test-only extractor; hand-derived (393.0, 688.25), scale 0.75),
  `form_xobject_matrix_applied_before_ctm` (expects (20,30); wrong order gives (30,50)).
  Both fail before the fix.
- Integration (`tests/text_edit_coords.rs`, feature `writer`): `vi_blocks_inside_mediabox`,
  `vi_title_block_position`, `vi_blocks_reading_order`, `redact_box_nested_cm` (zone derived by
  hand from the spec, not from the model), `roundtrip_edit_preserves_position`,
  `rotated_pages_blocks_inside_mediabox_and_independent_of_rotate`.
  `vi_blocks_inside_mediabox`, `vi_title_block_position`, `redact_box_nested_cm` fail before the fix.
- No existing test encoded the wrong order (single `cm` cases commute).

## Known Limitations / Follow-up
- E2-2 (Standard-14 widths, G3) and E1-1/E2-3 (search, G2) are separate.
- Redaction text bbox ignores scale/rotation of the CTM (over-redacts by design).
