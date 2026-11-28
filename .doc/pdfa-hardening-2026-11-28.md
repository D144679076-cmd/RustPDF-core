# PDF/A hardening (L2, L4, L6, L7) — Implementation Report

**Date:** 2026-11-28
**Scope:** `src/compliance/pdfa*.rs`, `src/fonts/font_resolver.rs`

## What Was Implemented
- `pdfa.rs` split (R4): validator checks moved to `pdfa_validate.rs`; the font rule lives in `pdfa_font_check.rs`; the converter's resource walker moved to `pdfa_font_walk.rs`.
- L2 `check_font_embedding`: no Standard-14 exemption; walks inherited page resources, Form XObjects (cycle-guarded), annotation `/AP` N/D/R, Type3 `/Resources`, tiling patterns, ExtGState `/Font`, AcroForm `/DR`. Type0 judged by descendant descriptor; direct descriptors checked.
- L6 converter walker: also tiling patterns, ExtGState `/Font`, Type3 glyph resources (`embed_type3_resources`).
- L4 `set_font_directory(Option<&Path>)` (native, thread-local) + `DirectoryFontResolver::lookup_exact`; `resolve_strict` order: `register_font` -> directory -> bundled.
- L7 `convert_transactional`: snapshot of the writer pool before conversion, restored on error.

## Design Decisions
- Validator (`PdfDocument`) and converter (`PdfEditor`) walkers are separate read-only/mutating twins; they share the same traversal order and visit set, but not code, because the converter must write back direct dictionaries.
- Directory lookup is exact (normalised name, without `MT`, with `regular`), no DejaVu catch-all, so a wrong substitute is never chosen.
- Rollback uses the existing `PdfWriter::snapshot/restore` (generation counter bumps; undo/redo stacks untouched since conversion records no checkpoint).
- Directory setting is per thread, mirroring `register_font`.

## Test Coverage
`src/compliance/pdfa_hardening_tests.rs`: unembedded Helvetica reported; direct descriptor ok; missing descriptor; Type0 happy/error; inherited resources; form / pattern / ExtGState / Type3 / annotation fonts reported (validator) and embedded (converter); XObject cycle terminates (validator and converter); directory resolver used when unregistered (native, temp dir with copied Liberation face) and failure again once cleared; failed conversion leaves `save_new` output byte-identical.

## Known Limitations / Follow-up
- Rollback restores the writer pool only; other editor fields are not modified by conversion.
- Fonts inside Type3 CharProcs XObjects are not walked.
- L1, L3, L5, L8 untouched.
