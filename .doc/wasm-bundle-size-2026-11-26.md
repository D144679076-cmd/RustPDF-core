# WASM bundle size — Implementation Report

**Date:** 2026-11-26
**Scope:** G5 — measure the real WASM sizes, reduce them safely, fix every size claim

## Environment and commands

- Linux 6.18 (WSL2), rustc 1.96.1, wasm-pack 0.13.1 (wasm-opt version 117, wasm-pack's default `-O`), node 24.18.0, twiggy 0.8.0.
- Builds, from a clean submodule HEAD (`9b6a9fc`, parent `0cca13a`) for the baseline and `29ad497` for the result. wasi env exactly as `.github/actions/setup-wasi/action.yml` (subshell only):
  `make wasm-viewer`, `make wasm-sdk-no-js LICENSE_TEST=1`, `make wasm-sdk LICENSE_TEST=1`.
- Sizes: `node scripts/wasm-size.mjs` (new, committed): raw bytes, `gzip -9`, brotli quality 11 / lgwin 24 via node's built-in zlib. This equals `brotli -q 11` and needs no external binary, so CI does not need `apt install brotli` (the step was removed from `publish.yml`). `make measure-size` reports, `make check-size` enforces budgets.
- Breakdown: `cargo build --release --target wasm32-unknown-unknown --features wasm-render-no-js,license-test-key --no-default-features` (names kept, no wasm-opt), then `twiggy top -n 8000` and a per-crate aggregation of the "shallow bytes" column.
- Render timing: `node scripts/wasm-render-bench.mjs <viewer .wasm> 7` (new): loads a viewer `.wasm` in node and renders fixture pages (`multipage.pdf`, `Group-3.pdf`, `Unit_1.pdf`, `Laspeyres_and_Paasche.pdf`), 7 runs each.

## What Was Implemented

- `src/fonts/font_resolver.rs`: the 12 Liberation faces and DejaVu Sans are no longer `include_bytes!` of raw TTFs. They are four brotli bundles (`assets/fonts/bundles/{liberation-sans,liberation-serif,liberation-mono,dejavu-sans}.br`, one per family) inflated lazily, once per family, into a `OnceLock` on first use (`FontBundle`, `BundledFace`). Public behaviour is unchanged (same `FontResolver` API, same bytes). No `unwrap`/`expect` outside tests; a corrupt bundle logs `log::warn!` and yields `None`.
- `scripts/compress-fonts.mjs`: deterministic generator (brotli q11, font mode) that produces the bundles from the raw `.ttf` files, which remain in the repo as the licensed source (OFL / Bitstream Vera licence files untouched).
- New dependency `brotli-decompressor` 6.4 (pure Rust, `default-features = false, features = ["std"]`, plus `alloc-no-stdlib`, `alloc-stdlib`). `cargo build --target wasm32-unknown-unknown` is green (R2).
- `Cargo.toml` `include` excludes the raw Liberation/DejaVu `.ttf` from the published crate (the bundles ship instead); the parity test skips itself when the TTFs are absent.
- `scripts/wasm-size.mjs`, `scripts/wasm-size-budget.json`, `Makefile` `check-size` / `measure-size`, `scripts/wasm-render-bench.mjs`.
- Makefile `WASM_SMALL=1` opt-in (env-scoped `opt-level=z`, LTO, `codegen-units=1`); not the default (see below).
- Docs fixed (R20): `docs/index.md`, `docs/guide/wasm-bundle-size.md`, `docs/competitive-feature-report-2026-11-07.md` (§1 row, §2.1, §2.2, §3.7, correction list, backlog row 7), `TESTING.md`, `Cargo.toml` and `Makefile` comments, `.fix_plan/known-limitations-2026-11-24.md` (L8, R3).

## Measurements

All values are bytes of the `.wasm` after wasm-pack's wasm-opt. "Baseline" is the unchanged HEAD built here (it is 0.1 to 1.0 % larger than the 2026-11-26 numbers in the task brief, which came from an earlier tree).

### Before / after, per step

| Build | Step | raw | gzip -9 | brotli -q 11 |
|---|---|---|---|---|
| viewer | baseline (raw TTFs) | 8,028,109 | 4,412,925 | 3,155,918 |
| viewer | (a) fonts as zlib `.ttf.z` (tried, **rejected**) | 5,672,424 | 4,336,008 | 4,082,775 |
| viewer | (a) fonts as brotli bundles (**shipped**) | 5,001,066 | 3,596,223 | 3,324,517 |
| viewer | change vs baseline | -37.7 % | -18.5 % | +5.3 % |
| sdk (with JS) | baseline | 10,236,315 | 5,278,522 | 3,780,635 |
| sdk (with JS) | (a) zlib (rejected) | 7,883,319 | 5,203,331 | 4,684,755 |
| sdk (with JS) | (a) brotli bundles (shipped) | 7,213,514 | 4,461,423 | 3,923,150 |
| sdk (with JS) | change vs baseline | -29.5 % | -15.5 % | +3.8 % |
| sdk-no-js | baseline | 9,446,915 | 4,947,853 | 3,542,214 |
| sdk-no-js | (a) brotli bundles (shipped) | 6,424,815 | 4,131,800 | 3,682,180 |
| sdk-no-js | change vs baseline | -32.0 % | -16.5 % | +4.0 % |

JS glue (unchanged by this work): viewer 29,223 raw / 6,635 gzip / 5,753 brotli; sdk 106,611 / 19,370 / 16,308; sdk-no-js 101,502 / 18,700 / 15,800.
Writer-only build (`wasm-no-js`, no render, after the change): 3,767,956 raw / 2,443,938 gzip / 2,193,222 brotli (the fonts are still linked there, see L8).

### Why zlib was rejected and brotli bundles chosen

The task proposed deflate/zlib with the existing `flate2`. It was built and measured first (rows above): raw falls 29 %, but **brotli transfer rises 29 %** (3.16 to 4.08 MB), because brotli compresses raw TrueType much better than deflate, and a deflate stream is incompressible afterwards. Brotli over a whole `.wasm` also exploits the near-duplicate faces of a family.

Font bytes in isolation (13 faces, 5,116,240 raw): zlib -9 per face 2,750,305; brotli per face 2,255,647; brotli per family bundle 1,889,891 (shipped); one brotli stream for all faces 1,762,940; brotli of the raw TTFs inside the .wasm ≈ 1.76 MB. So any pre-compression costs the brotli transfer at least ~0.13 MB; per-family bundles keep that to +4 to +5 % while cutting raw 30 to 38 % and gzip 16 to 19 %. A single all-fonts stream would be ~0.13 MB smaller still but forces inflating 5 MB on first use, so it was not chosen. This is a trade-off: if your hosting serves brotli and you only care about transfer, the old raw-TTF layout is 4-5 % smaller; if you serve gzip (e.g. GitHub Pages) or care about parse/memory, the new layout is 16-19 % / 30-38 % smaller. Reverting is one commit (`29ad497`).

### Release-profile experiments (b), viewer build, with wasm-opt `-O`

Env-scoped (`CARGO_PROFILE_RELEASE_*`), measured on the viewer on top of (a). Render times are medians of 7 in node (ms), same machine, idle.

| Profile | raw | gzip -9 | brotli | multipage p0 @2x (first/median) | Group-3 p0 | Group-3 p1 | Unit_1 p0 | Laspeyres p0 |
|---|---|---|---|---|---|---|---|---|
| baseline (before (a)) | 8,028,109 | 4,412,925 | 3,155,918 | 54 / 5 | 77 | 724 | 97 | 38 |
| current: opt 3, no LTO, cgu 16 (after (a)) | 5,001,066 | 3,596,223 | 3,324,517 | 82-88 / 6 | 77-81 | 727-739 | 97-102 | 38-41 |
| opt 3 + LTO + cgu 1 | 4,908,406 | 3,570,984 | 3,309,270 | 68 / 5 | 81 | 787 | 110 | 39 |
| opt s + LTO + cgu 1 | 4,720,703 | 3,498,462 | 3,255,299 | 71 / 4 | 97 | 944 | 127 | 54 |
| opt z + LTO + cgu 1 | 4,427,323 | 3,399,429 | 3,200,272 | 92 / 4 | 129 | 1196 | 155 | 70 |

- `wasm-opt -Oz` instead of `-O` on the same input: 4,420,242 vs 4,427,323 raw (-0.16 %), brotli +0.1 %. No benefit, so no `wasm-pack` metadata was added.
- `opt-level = z` gains 11.5 % raw / 3.7 % brotli but renders ~65 % slower; `s` gains 5.6 % / 2.1 % at ~30 % slower; `opt 3 + LTO` gains 1.9 % / 0.5 % with at most a few percent render noise and a longer build. None is worth changing the default for a rendering SDK, so the **published profile is unchanged**; `make ... WASM_SMALL=1` is provided as an opt-in (z + LTO + cgu 1).
- Font inflation cost: the first render that uses a family inflates its bundle (≈ 1.6 MB for Sans): first `multipage.pdf` render 54 ms before vs 70-88 ms after, steady-state unchanged. Instantiate time is 11-30 ms in both.
- `panic = "abort"` was not set: `wasm32-unknown-unknown` already aborts on panic (no unwinding), the tree has no `catch_unwind`, and a profile-wide setting would only matter for native builds.

### Breakdown (baseline sdk-no-js, names build, before wasm-opt: 10,716,167 B)

| Part | Bytes | Share |
|---|---|---|
| `.rodata` data segment (all embedded data) | 6,452,315 | 60.2 % |
| of which Liberation x12 + DejaVu Sans raw TTF | 5,116,240 | 47.7 % |
| of which 71 Adobe CMaps (already gzip) | 782,243 | 7.3 % |
| of which ICC profile | 22,944 | 0.2 % |
| of which other tables/strings (unicode, regex, rustybuzz, ...) | ~531,000 | 5.0 % |
| `name` section (stripped by wasm-opt/bindgen) | 387,632 | 3.6 % |
| `__wasm_bindgen_unstable` custom section (stripped) | 237,114 | 2.2 % |
| code: `pdf_core` (engine) | 1,322,725 | 12.3 % |
| code: `tiny_skia` + `tiny_skia_path` | 343,018 | 3.2 % |
| code: `core` / `alloc` / `hashbrown` (std) | 513,000 | 4.8 % |
| code: `ttf_parser` | 246,810 | 2.3 % |
| code: `rustybuzz` | 230,359 | 2.1 % |
| code: `regex_syntax` + `regex_automata` | 248,945 | 2.3 % |
| code: `zune_jpeg` | 71,015 | 0.7 % |
| code: `ed25519_compact` | 64,533 | 0.6 % |
| code: `miniz_oxide`, `weezl`, `aes`, `fontdue`, ... | ~170,000 | 1.6 % |

Other findings: QuickJS plus libc shim adds 789,400 B raw (baseline sdk minus sdk-no-js, 10,236,315 vs 9,446,915); the viewer is ~1.4 MB smaller raw than sdk-no-js; trust-roots (200 KB PEM) is not part of any wasm feature set. After (a) the embedded fonts are 1,889,891 B (they were 5,116,240 B).

## Design Decisions

- **Brotli per-family bundles over zlib per-face**: see the measurement above; chosen because zlib regressed the transfer-level brotli size by 29 %.
- **Lazy inflate into `OnceLock<Option<…>>`**: first use pays one inflate per family; the cache is process-wide and `Sync`; failure is cached as `None` (no repeated work, no panic).
- **Raw TTFs kept in the repo, bundles committed with a deterministic generator and a parity test** (R21 licence texts stay next to the TTFs; the bundles are build inputs, like the CMap `.gz` files).
- **No profile change by default**: the render-time cost of `opt-level` s/z is measured and rejected; env-scoped opt-in instead of a `[profile]` so native builds are unaffected.
- Budgets in `scripts/wasm-size-budget.json` are the measured values +5 % on raw, gzip and brotli of the three `.wasm` files. They guard regressions only; a different wasm-bindgen/wasm-opt version in CI could shift sizes by a few percent, in which case re-measure and raise with a reason.

## Test Coverage

- `fonts::font_resolver::tests::bundled_fonts_match_raw_ttf` (happy path): every one of the 13 bundled faces inflates to exactly its `.ttf` source and starts with the TrueType magic.
- `corrupt_bundle_yields_none_not_panic` (error path): garbage and empty blobs return `None`.
- `bundled_faces_are_cached`: repeated resolution reuses the inflated buffer.
- Existing resolver tests (all 14 standard fonts, aliases) unchanged and green.
- Full suites after the change: cargo test: 624 passed (no features), 1338 (`render,ua,forms,signatures,search,crypto,trust-roots`, incl. `tests/snapshot.rs`), 1377 (that set + `js-actions`), 0 failed; fmt --check, clippy -D warnings (3 sets) and `cargo build --target wasm32-unknown-unknown` clean; Playwright viewer 6/6, sdk-e2e 6/6, editor 144/144 (chromium+webkit) + 72/72 (firefox, 1 worker); `make check-size` passes.

## Known Limitations / Follow-up

- Brotli transfer size of the three builds is 3.8-5.3 % **higher** than before (documented above); only raw/gzip improved.
- (c) a default-on `bundled-fonts` feature so hosts can drop the fonts was **not done**: writer-only/PDF/A code (`resolve_strict`) and text commit depend on the bundled faces, so gating needs cfg changes and test gating beyond a clean, behaviour-neutral step. The CMaps already have an opt-out (`cmaps`, off in `wasm-core`). A writer-only WASM still links the 1.89 MB of fonts (L8 stays open with the measured numbers).
- Font subsetting to fewer scripts was deliberately not done (would change Cyrillic/Greek/Vietnamese rendering).
- CMaps (0.78 MB, already gzip) and fonts could be fetched lazily by URL in the viewer; that is a larger API change.
- No competitor binary was measured; all rival sizes in the docs stay marked ⚠️.
- Ideas with a possible further brotli win: one shared brotli stream for all fonts (-0.13 MB, inflates 5 MB on first use), dropping DejaVu Sans where unused, deduplicating Liberation Sans/Serif metrics tables.

## Follow-up (same day): one Liberation bundle instead of three

Decision by the maintainer: keep pre-compressed fonts (do not revert `29ad497`), but recover the brotli loss for the common faces; rarely used fonts are to move out of the `.wasm` later (lazy fetch, separate task).

- `scripts/compress-fonts.mjs` now writes `bundles/liberation.br` (all 12 Liberation faces, order Sans, Serif, Mono x Regular, Bold, Italic, BoldItalic) and `bundles/dejavu-sans.br`; the three per-family `.br` files are removed. `font_resolver.rs`: `BUNDLE_LIBERATION` (indices 0..11) + `BUNDLE_DEJAVU`; API and bytes unchanged.
- Font bytes in isolation (node zlib, q11, lgwin 24): per family 1,889,550; **Liberation in one stream + DejaVu 1,767,941 (shipped)**; all 13 in one stream 1,761,268; raw TTFs brotli q11 1,760,709. At lower brotli qualities, as used for on-the-fly compression, the raw TTFs are larger than the bundles: q9 1,952,613, q6 2,053,959, q5 2,088,014, q4 2,230,812 (which quality jsDelivr/Cloudflare actually use for `.wasm` is **not verified**).

| Build | raw | gzip -9 | brotli -q 11 | vs raw-TTF baseline | vs per-family bundles |
|---|---|---|---|---|---|
| viewer | 4,879,171 | 3,476,008 | 3,205,027 | -39.2 % / -21.2 % / +1.6 % | -2.4 % / -3.3 % / -3.6 % |
| sdk (with JS) | 7,091,621 | 4,340,693 | 3,804,001 | -30.7 % / -17.8 % / +0.6 % | -1.7 % / -2.7 % / -3.0 % |
| sdk-no-js | 6,302,922 | 4,012,270 | 3,564,487 | -33.3 % / -18.9 % / +0.6 % | -1.9 % / -2.9 % / -3.2 % |

- Cost: the first Liberation lookup inflates ~4.4 MB (was ~1.6 MB for Sans only), and the inflated buffer stays resident. `wasm-render-bench.mjs`, viewer, 3 runs on a loaded machine (load avg 3.5-5.7): first `multipage.pdf` render 100-130 ms (was 82-88 ms with per-family bundles on an idle machine); steady-state medians unchanged within noise (multipage 5-7 ms). Numbers are noisy and should be re-taken on an idle machine before quoting them.
- Budgets in `scripts/wasm-size-budget.json` re-set to these values +5 %.
- Tests: `bundled_fonts_match_raw_ttf` now indexes the single Liberation bundle (12 faces) + DejaVu; other resolver tests unchanged.
