# OCG render fix and real MuPDF snapshot check — Implementation Report

**Date:** 2026-11-28
**Scope:** optional content (layers) rendering/extraction; snapshot harness enforcement

## What Was Implemented
- `src/content/interpreter.rs`: `oc_hides_marked` now evaluates the `/Resources /Properties` entry named by `/OC <name> BDC` directly as the OCG (reference) or OCMD (ISO 32000-1 §14.6.2). Only the `OC` tag gates content. Wrapper dictionaries with an `/OC` key are no longer treated as optional content.
- `src/document/ocg.rs`: OCMD evaluation follows `/P` (`AllOn`, `AnyOn` default, `AnyOff`, `AllOff`); `/OCGs` may be a single group; `/Operation` (`Any`/`All`/`Rat`) honoured only if `/P` is absent.
- `examples/generate_ocg_fixtures.rs` emits spec-conformant Properties; the three `ocg-*.pdf` fixtures were regenerated.
- `tests/snapshot.rs`: fails when `mutool` is on PATH but references are missing (opt out: `RECTO_ALLOW_MISSING_REFS=1`); prints `SNAPSHOT-SUMMARY: compared=N skipped=M`.
- Parent repo: `scripts/full-gate.sh` generates references when `mutool` exists (loud warning otherwise) and prints the summary; `.github/workflows/ci.yml` full leg installs `mupdf-tools` and generates references.

## Root Cause
The snapshot failure (mean delta about 37.8 on `ocg-layers*.pdf`) was not a render bug in MuPDF's favour: the engine only hid content when the Properties entry was a wrapper `<< /OC N 0 R >>`. The fixtures were generated in that non-standard shape, so unit tests passed. MuPDF (correctly) ignores the wrapper and shows the content; real PDFs, where the entry is the OCG itself, would have shown hidden layers in our renderer. Fixtures plus engine were fixed together.

## Design Decisions
- Dropped wrapper support rather than keeping it as a fallback: matches MuPDF/pdf.js and the spec; keeping it would hide content MuPDF shows.
- `/Operation` kept as fallback only to avoid breaking documents written by earlier versions of this crate.
- Test fails (not skips) on missing references when `mutool` is available, since a silent skip made the gate vacuous.

## Hidden content consistency
- Rendering, text extraction, search and display lists all run through the same `ContentInterpreter`, which suppresses paths, text spans, images, shadings and XObjects under hidden OC. Hidden text is therefore not extracted or searched, matching MuPDF/pdf.js. Covered by `hidden_text_is_not_extracted`.
- Annotations: the engine page render does not draw annotations; hosts must use `document::annotation_visible` for annotation `/OC`.
- Locked (`/Locked`) only restricts UI toggling (`set_layer_visibility` rejects it); it does not affect visibility.

## Test Coverage
- `tests/ocg.rs` (crafted PDFs, render-checked): `default_state_is_on_without_config`, `off_array_hides_group`, `base_state_off_with_on_array`, `base_state_off_hides_everything`, `locked_does_not_change_visibility`, `wrapper_dict_with_oc_key_is_not_optional_content` (regression), `non_oc_tag_never_gates_content`, `nested_oc_hidden_if_any_ancestor_hidden`, `content_after_emc_is_visible_again`, `ocmd_p_policies` (all four policies x on/off combos), `hidden_text_is_not_extracted`; existing fixture tests retained.
- `snapshots_match_mupdf_reference`: all 78 reference pages compared against MuPDF 1.27, all within tolerance.

## Known Limitations / Follow-up
- Not evaluated: OCMD `/VE`, `/AS`/`/Usage`, non-default `/Configs`.
- CI uses apt `mupdf-tools` (older than 1.27); check the first CI run for tolerance drift.
- Error-path: malformed/unknown OC objects are treated as visible (unchanged, covered by `filter_handles_malformed_oc_gracefully`).
