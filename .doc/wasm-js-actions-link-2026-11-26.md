# wasm JS-actions link — Implementation Report

**Date:** 2026-11-26
**Scope:** `make wasm-sdk` (feature `wasm-render` = `wasm` + `js-actions` + `render`) on `wasm32-unknown-unknown` — tracker item B2 (G4b)

## What Was Implemented
- `build.rs` `link_wasi_libc()`: for `TARGET=wasm32-unknown-unknown` + feature `js-actions`, adds the wasi sysroot `lib/wasm32-wasip1` to the link search path and links `libc.a` as `static:-bundle=c`. The sysroot comes from `WASI_SYSROOT`, `WASI_SDK`, or `--sysroot=` in `CFLAGS` (the same inputs the QuickJS C build already needs). The archive is resolved lazily, so only referenced members enter the binary.
- `src/js/libc_shim/` (`mod.rs`, `heap.rs`, `time.rs`, `symbols.rs`), the part of the C runtime wasi-libc would implement with WASI syscalls:
  - `malloc`/`calloc`/`realloc`/`free` over `std::alloc` with a 16-byte size header (16-byte aligned).
  - `abort`, `__assert_fail` (log + `unreachable`), `gettimeofday` (`Date.now()`), `localtime_r` (JS `Date` zone offset + pure calendar breakdown).
  - No-op `printf`, `fprintf`, `putchar`, `fputc`; data symbols `stdout`, `stderr`, `__stderr_FILE`, `__stdout_FILE`.
  - No-op `__stdio_exit_needed`, `__lockfile`, `__unlockfile`.
- `Cargo.toml`: `js-actions` now also enables `dep:js-sys` and `dep:wasm-bindgen` (used by the shim's time functions).
- Fixture `tests/fixtures/js_actions.pdf` (+ generator `scripts/gen_js_actions_fixture.py`), native test `tests/js_actions_fixture.rs`.
- Browser project `packages/sdk/e2e/` (harness, `serve.mjs`, Playwright tests on chromium/firefox/webkit).
- CI: composite action `.github/actions/setup-wasi`, used by `ci.yml` (e2e job and new `wasm-release-build` job) and `publish.yml`.

## Design Decisions
- **wasi-libc for the numeric core, Rust for the host-facing part.** QuickJS number to string and string to number go through `snprintf("%+.*e"/"%.*f"/...)` and `strtod`. Correctness there matters more than anything else, so the proven musl implementation is used rather than a hand-written `vsnprintf` (variadic definitions are unstable in Rust and a C shim would still need a float formatter). libm comes from the same archive (musl, correctly rounded where it matters); the `libm` crate was not needed, adding no dependency.
- **Keeping WASI imports out.** Linking `libc.a` naively pulls `fd_write`/`fd_close`/`fd_seek`/`clock_time_get` imports that a browser cannot satisfy. Chain found with `--why-extract`: `vfprintf` -> `__towrite` -> `__stdio_exit_needed` -> `stderr.c.obj` (FILE objects with WASI callbacks), `vfprintf` -> `__stderr_FILE`, `vfprintf` -> `__lockfile` -> futex -> `clock_gettime`. Each is replaced by a trivial single-threaded stub (see `symbols.rs`). Result: the final module imports only `./pdf_core_bg.js` (wasm-bindgen).
- **Own heap rather than wasi dlmalloc**: wasi's `malloc` needs `__heap_base`/sbrk coordination with Rust's allocator; routing through `std::alloc` keeps one allocator.
- **Variadic stubs** (`printf`, `fprintf`) are declared with one trailing pointer parameter; on wasm32 a variadic call passes the va-buffer pointer as the last i32, so the signature matches and lld emits no mismatch warning (verified: no warnings).
- `heap`/`time` helpers compile on native under `cfg(test)` so they are unit-tested without a browser; the `#[no_mangle]` symbols exist only on wasm32 (they would shadow the host libc).

## Test Coverage
- Unit (native): `libc_shim::heap` (alignment, calloc zeroing, realloc grow/shrink/prefix, free null + huge request, churn), `libc_shim::time` (epoch, leap day, negative offset across midnight, 2000 leap-century). 9 tests.
- Integration (native, `--features js-actions`): `tests/js_actions_fixture.rs` runs the fixture's format action and asserts exact values; existing `js::actions` tests still pass.
- Browser (`packages/sdk/e2e`, 2 tests x 3 browsers, user-like actions only): file chooser -> button click -> DOM assertions of `(0.1+0.2).toString()`=`0.30000000000000004`, `(1e21).toString()`=`1e+21`, `toFixed/toExponential/toPrecision`, hex, `parseFloat`, `Math.sqrt/pow/sin/atan2`, denormal `5e-324`, `Date.UTC` ISO string, `new Date().getFullYear()`, 20000-string join (heap), `JSON.stringify`, `app.alert`; plus no-action field. The native and wasm results are asserted identical.
- Import check: the built `.wasm` has no `wasi_snapshot_preview1`/`env` imports; `pdf_core.js` references none.
- `snprintf` formats are covered through those JS conversions in both native (system libc) and wasm (wasi-libc); the printf implementation itself is not re-tested natively because it is not our code.

## Sizes (`make wasm-sdk`, `packages/sdk/pkg/pdf_core_bg.wasm`, after wasm-opt)
- With JS actions: **10,160,651 B raw, 5,204,049 B gzip -9**.
- `make wasm-sdk-no-js` (same features minus QuickJS): 9,368,381 B raw, 4,874,838 B gzip -9. QuickJS + libc therefore adds 792,270 B raw / 329,211 B gzip.

## Known Limitations / Follow-up
- `printf`/`fprintf`/`puts`-style output from QuickJS (only reachable from `print()`/dump helpers, not exposed to PDF scripts) is discarded.
- `localtime_r` ignores DST flags (`tm_isdst` = 0) but uses the correct offset for the given instant; `tm_zone` is null.
- The wasi sysroot must be present for any `js-actions` wasm build (already required to compile QuickJS); `build.rs` warns if it cannot be located.
- The PDF JS API surface itself (AFNumber_Format, util.printd, ...) is still a stub bootstrap in `pdf_api.rs`; out of scope here.
- Pre-existing: `cargo clippy --all-targets` reports a `from_ref` lint in `src/signatures/cms.rs:473` (test code), unrelated.
