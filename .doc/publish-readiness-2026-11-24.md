# Publish Readiness (WS2) — Implementation Report

**Date:** 2026-11-24
**Scope:** gates green, crates.io packaging, npm packaging, release versioning (crate 0.3.0, npm 0.2.0)

## What Was Implemented
- **Gates**
  - `tests/tagged_ua.rs::tagged_minimal_marked_content_parses`: expectation corrected (2 `BMC`, not 4).
  - `src/fonts/cmap.rs`: six `cmaps`-only helpers gated `#[cfg(feature = "cmaps")]`; `src/fonts/predefined.rs`: `Mutex`/`OnceLock` imports gated, four bundled-CMap unit tests gated on `cmaps`.
  - `tests/write_edit.rs`, `tests/merge_redact.rs`: no-`crypto` `ensure_pro_license` stub compiled only with `writer` (was dead code in plain builds). Examples `generate_ocg_fixtures` / `generate_pdf2_fixtures` got `required-features = ["writer"]` (they were what actually broke plain `cargo test`; the integration tests were already gated inline by `#[cfg(feature = ...)]`).
  - `TaggedDocument::tagged_text` `#[allow(clippy::too_many_arguments)]` (public flat signature kept); `src/wasm/editor.rs` needless borrow; `src/lib.rs` `cfg_attr(feature = "mobile", allow(unpredictable_function_pointer_comparisons))` for the uniffi 0.25 scaffolding macro — together these make `cargo clippy --all-features -- -D warnings` pass.
- **crates.io**
  - `assets/fonts/` (Liberation 2.1.5 x12, DejaVu Sans 2.37, Noto Naskh Arabic Regular) + license texts + README; `font_resolver.rs` / `render/shaping.rs` paths updated; nothing in `src/` references `../commercial-fonts` for `include_bytes!` any more.
  - `Cargo.toml`: version 0.3.0, license, repository, homepage, documentation, readme, keywords, categories, `rust-version = "1.87"`, `include` whitelist.
- **npm** (parent repo): see "Design Decisions".
- **CI**: Rust matrix job (no-features, full) + `--all-features` clippy job in `.github/workflows/ci.yml`; crate + npm publish jobs in `publish.yml`.
- **Versions/changelogs**: crate 0.3.0 (`CHANGELOG.md`), npm 0.2.0 (`docs/changelog.md`).

## Design Decisions
- **tagged_ua root cause**: the *test* was wrong, not the writer. `TaggedDocument::tagged_text` = `begin_tag` (one container `/S BMC`) + `begin_content_item` (one `BDC <</MCID n>>`) + 2 x `EMC`. The fixture has two runs, so 2 BMC + 2 BDC + 4 EMC. The old assertion `BMC == 4` conflated the EMC total with the BMC count. The parser/writer behaviour is spec-correct (ISO 32000 §14.6/§14.7).
- **Liberation 2.1.5, not the 1.07.4 files in `commercial-fonts/`**: the existing Liberation files' name table says "Liberation Fonts license" (Red Hat's GPLv2 + font-exception), and the directory has no license file (`LICENSE-SUMMARY.md` calls them OFL 1.1, which is inaccurate for 1.07.x). Statically embedding GPLv2 data in an Elastic-2.0 binary is a licensing risk; 2.1.5 is SIL OFL 1.1, metric-compatible, ships a LICENSE, and the full render/snapshot suites pass unchanged.
- **DejaVu Sans** kept: Bitstream Vera license + public-domain DejaVu changes; redistribution with the license text is permitted (license file vendored).
- **Fixtures in the package**: only `tests/fixtures/*.*` under 60 KB (the three multi-MB sample PDFs and `ref/` excluded) so `cargo test --lib` still passes from the unpacked crate (verified: 1127 passed with the full feature combo). Integration tests (`tests/*.rs`) are not shipped.
- **MSRV 1.87**: the code uses `{integer}::is_multiple_of` (stable 1.87); all non-dev dependency trees need <= 1.85. Not verified with a 1.87 toolchain install, derived from clippy's `incompatible_msrv`.
- **License identifier `Elastic-2.0` (SPDX) everywhere** (crate and npm) instead of `SEE LICENSE IN LICENSE`: SPDX id is recognised by crates.io/npm/license scanners; a `LICENSE` file is also shipped in every package.
- **Peer dependency**: `pdf-core` (never published as an npm name) replaced by `@pdf-core/sdk` (`^0.2.0`) in `pdf-ui-core`/`pdf-react`/`pdf-vue`, import specifier `@pdf-core/sdk/wasm` (the SDK's existing `./wasm` export of `pkg/pdf_core.js`). One wasm instance is shared by the SDK and the UI packages. `@pdf-core/sdk` itself imports the same specifier (kept external in `vite.config.ts`; `tsconfig` `paths` falls back to `pkg/`, `pdf-editor-rust-core/pkg/`, `web-editor/src/pkg/`). `@pdf-core/viewer` was not chosen because the UI packages call editor-side APIs.
- `workspace:*` (pnpm syntax, unsupported by npm) -> `^0.2.0`; npm workspaces still link locally.
- `pdf-react`/`pdf-vue`: dropped the `paths`/alias into `pdf-ui-core/src` (broke `rootDir` and bundled the source); they now resolve the built workspace package.

## Test Coverage
- No new parsers. Verified: `cargo test` (no features); `cargo test --features writer --lib` (739); full combo `render,ua,forms,signatures,search,crypto,trust-roots` all suites green incl. snapshot/render and the 6 `tagged_ua` tests; unpacked-package `--lib` run (1127 passed).
- npm: `@pdf-core/sdk` vitest 29/29 with the renamed alias; builds of ui-core, sdk, react, vue; `npm pack --dry-run` x5 (viewer/sdk sizes use a locally built stand-in wasm).

## Known Limitations / Follow-up
- **Phase 2 check**: confirm the crate name `pdf-core` (and npm scope `@pdf-core`) is available/owned before the first publish.
- `repository` points at `RustPDF-SDK` as instructed, but the submodule's actual remote is `RustPDF-core` (`.gitmodules`); `.gitmodules` uses SSH URLs, so CI `submodules: recursive` needs a deploy key/token.
- `pdf-react` tests do not run (`vi` not imported / no `globals`) — pre-existing. `pdf-vue` has no tests.
- `make wasm-sdk` builds `wasm-render`, which includes `js-actions` (QuickJS C layer) and needs a wasi sysroot on `wasm32-unknown-unknown`; the existing publish workflow does not install one (the e2e job does and uses `wasm-render-no-js`). Likely needs `wasm-sdk-no-js` or the wasi-sdk steps before the first real publish.
- `--all-features` clippy and `cargo test --all-features` both pass natively; CI only runs clippy for it (slow, mixes native-only and WASM-bridge features).
- A transitive dependency (`spin 0.9.8`) is yanked in Cargo.lock.
- `src/wasm/text_edit.rs` has a unit test that reads `tests/fixtures/Group-3.pdf` (849 KB, excluded from the package).
- Not packaged-tested: `ui-core` emits extensionless relative ESM imports (fine for bundlers, not for bare Node ESM).
- Tag `vX.Y.Z` drives both publish jobs but the crate (0.3.0) and npm (0.2.0) versions differ; the npm job verifies tag == package versions, the crate job publishes whatever Cargo.toml says.
- A `cargo fmt` run at the start touched working-tree formatting; the jbig2 WIP files were left unstaged and uncommitted.
