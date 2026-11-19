# JPX Residuals (ROI, Precincts, HT detect-reject) — Implementation Report

**Date:** 2026-11-19
**Scope:** `parser::jpx` — Phase F of `.fix_plan/pades-enterprise-and-render-residuals-2026-11-15.md`

## What Was Implemented

- **ROI (`RGN` maxshift decode)** — `codestream.rs`: `RGN` marker (FF5E) parsed per tile-component with `roishift` stored on `Tccp`; `mod.rs` applies `roi_unshift` after Tier-1 and before the reversible `/2` copy (OpenJPEG `t1.c` order); `t1.rs` computes `bpno_plus_one = roishift + numbps` (≥31 → typed error).
- **Precinct partitions** — `packets.rs`: per-(comp,res) precinct geometry from COD/COC `pdx/pdy` bytes; 5 progression-order packet iterators (LRCP/RLCP/RPCL/PCRL/CPRL) replicated from OpenJPEG `pi.c` incl. the real `min_precinct_step` filter (`v <= u32::MAX`), grid-alignment candidate test (RPCL/PCRL/CPRL), tile-origin special case, and `HashSet<PacketPos>` dedup; precinct index bounds-checked.
- **HT detect-reject** — `codestream.rs`: CAP/Part-15 markers parsed and skipped; `cblksty` HT bits (`0x40`/`0x80`) → typed reject at COD/COC (full HT decoder timeboxed out per plan risk register). BYPASS/LAZY raw passes implemented instead (per-segment condition `bpno < numbps - 4 && passtype < 2 && LAZY`, matching OpenJPEG `t1.c`).
- **Geometry DoS guards (R1)** — `MAX_PRECINCTS_PER_RES = 1<<16`, `MAX_CBLKS = 1<<22`, `pdx/pdy = 0` at res>0 → typed error, i64 grid math, inverted empty-band bounds → `cw/ch .max(0)`; `decode_cblk` gains `if bpno < 0 { break; }` pass guard.
- **Fixtures** — `tests/gen_jpx_fixtures.py`: 8 new fixture pairs (16 files) — `jpx_precincts` (multi-precinct, 84 PLT-verified packets), `jpx_bypass`, `jpx_flat_sparse`, `jpx_prog_{rlcp,rpcl,pcrl,cprl}`, `jpx_roi` (glymur encode + hand-injected `RGN`), each with OpenJPEG/glymur reference `.raw`.
- **Tests** — `tests/jpx_parity.rs` gains 5 parity tests (`precincts`, `bypass`, `progression_orders` ×4 orders, `roi`, `flat_sparse`) via `exact()` helper (reversible → `diff_count == 0`); `bio.rs` gains 3 tag-tree regression tests.

## Design Decisions

- **HT scope**: detect-and-reject over partial decode — a typed error on `cblksty` HT bits beats mis-decoded pixels; full HT decoder deferred (rare in scans, plan timebox).
- **Raw/BYPASS condition per segment** (not per packet): OpenJPEG `t1.c` decides raw mode from the current `bpno`/`passtype` at each pass; clippy's `int_plus_one` rewrite `bpno < numbps - 4` is the algebraic equivalent of `bpno + 1 <= numbps - 4`.
- **Reference ground truth**: PLT marker records in `jpx_precincts` are full packet sizes in encoding order (varint LSB 7-bit) — used to localize a 44-vs-77-byte packet-header divergence to the tag-tree bug below; reversible fixtures must be pixel-exact vs OpenJPEG (≤2 abs-diff rule reserved for the 2 pre-existing lossy fixtures).
- **glymur `psizes` ordering**: entries are sizes with `psizes[0]` = highest resolution; fixtures use `cbsize=(4,4)` + `psizes=[(8,8)]*3` because glymur enforces highest-res precinct ≥ 2× code-block.
- **Position orders** use pure u64 math with i64 step accumulation to avoid wrap on adversarial geometry.

## Bugs Found and Fixed

1. **`t1.rs` raw sigpass read one bit and always wrote** — `sigpass_step_raw` must read the significance bit *then* the sign bit and write only when significant; the old code consumed one bit per coefficient, misaligning every raw (BYPASS) segment. Fixed → `jpx_bypass` parity ndiff = 0.
2. **`bio.rs` tag-tree parent grid off-by-shape** — `TagTree::new` used `(w+1).div_ceil(2)` (= `ceil((w+1)/2)`), so 2×2 leaves built a 2×2 "parent" grid, the level loop broke immediately with **no root**, and leaf-only decode misread packet headers (the 44-vs-77 divergence). OpenJPEG `tgt_create`/C `(w+1)/2` is *floor* for even `w` = Rust `w.div_ceil(2)`. Fixed → all multi-precinct fixtures decode pixel-exact.

## Test Coverage

- `jpx_parity.rs` (happy path): `precincts_match_reference`, `bypass_codeblocks_match_reference`, `progression_orders_match_reference` (rlcp/rpcl/pcrl/cprl), `roi_match_reference`, `flat_sparse_match_reference` — all `exact()`, diff_count == 0.
- `bio.rs` (regression): `tagtree_2x2_has_single_root` (parent.len()==5, all leaves → root 4), `tagtree_2x2_inclusion_consumes_root_and_leaf_bits` (5-bit consumption), `tagtree_3x3_leaf_structure` (+parent.len()==14).
- Error paths: HT `cblksty` reject, ROI `bpno ≥ 31`, precinct-grid overflow, `pdx/pdy=0` at res>0 (unit tests in `codestream.rs`/`packets.rs`).

## Known Limitations / Follow-up

- Full HT (Part 15) block decoder not implemented — typed reject only (plan timebox).
- CAP/CPF markers parsed-and-skipped; extended capabilities beyond HT not interpreted.
- Lossy + ROI combination untested (fixtures are reversible); ROI reference comes from OpenJPEG's ROI decoder via glymur.
- Gate: `fmt` clean; clippy = exactly the 2 pre-existing `fonts` errors; lib 876 pass / 4 pre-existing `fonts::predefined` fails; `jpx_parity` 10/10; snapshot harness 0 failed; wasm `wasm-render-no-js` (±`,signatures`) both green.
