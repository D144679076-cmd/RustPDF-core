# Editor annotations, forms and rendering — Implementation Report

**Date:** 2026-11-28
**Scope:** engine support for the `<pdf-editor>` Annotate, Forms and Redact tools (editor step E3)

## What Was Implemented
- `src/editor/annot_ops.rs`: `add_markup`, `list_markup`, `update_markup`, `remove_markup` for highlight, underline, strike-out, square, circle, ink and text (note) annotations. Each carries `/CA` (opacity), a UTF-16 `/Contents` when non-ASCII, and a self-contained appearance stream (BBox = Rect in page coordinates, `ExtGState` with `CA`/`ca`, `Multiply` for highlights). Every operation is one undo step (`checkpoint`).
- `src/render/annots.rs`: the page renderer now draws annotation appearance streams (`/AP /N`, honouring `/AS` states, BBox/Matrix to Rect fitting, `F` hidden/no-view flags). Links, popups, redaction marks and non-signature widgets are skipped. Wired into the four `render_tile*` variants through `page_content`.
- `src/wasm/annotations.rs`: `annot_add`, `annot_list`, `annot_update`, `annot_delete`, `form_list` (pending edits visible, includes page, multiline, max length and radio kids) and `form_set` (by object number; text, checkbox, combo/list and radio; one undo step).

## Design Decisions
- Appearance from the dictionary: colour/opacity/move/resize regenerate the AP from the annotation dictionary, so the file always matches what is drawn.
- Widgets are not drawn by the renderer: the editor UI draws HTML inputs for text/check/choice fields; signature widgets are drawn (this also shows visible signatures).
- New wasm methods live in their own file (`wasm/annotations.rs`) so `wasm/editor.rs` (shared with the JS-actions work) is untouched.
- Form reads overlay the writer pool (`set_overrides`) so values reflect pending edits and undo.

## Test Coverage
- Unit (`annot_ops.rs`): kind parsing (happy/error), coordinate validation, UTF-16 round trip, highlight/ellipse/ink appearance content, unknown subtype, translate.
- Unit (`render/annots.rs`): BBox-to-Rect matrix (identity, scale+translate, short arrays).
- Integration (`tests/annot_ops.rs`): rectangle listed, rendered red, moved and recoloured (pixels), deleted and restored by undo; highlight + note round trip with Vietnamese text and see-through highlight pixels; invalid input leaves no undo step.
- MuPDF snapshot comparison (78 pages) unchanged.

## Known Limitations / Follow-up
- Resizing is only supported for square and circle; ink, notes and text markup move but do not resize.
- Radio groups depend on the reader exposing `/Kids` (listed by `form_list`); `set_text_field` writes UTF-8 `/V` and a Helvetica appearance, so non-Latin values show in the editor but not in the engine-drawn appearance.
- `FormField` reading of the pristine document ignores pending edits in `get_form_fields`/`get_field_value` (the new `form_list` does not).
- Redaction does not delete annotation text under a mark by itself; the editor deletes overlapping annotations before applying.
