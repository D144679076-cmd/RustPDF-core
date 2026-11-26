//! Minimal C runtime for QuickJS on `wasm32-unknown-unknown` (R2/R8).
//!
//! That target ships no libc, but QuickJS is C.  The split is:
//!
//! * wasi-libc's `libc.a` (linked lazily by `build.rs`) supplies the pure
//!   routines whose correctness matters and that need no host: `snprintf`,
//!   `vsnprintf`, `strtod`, `atoi`, `str*`/`mem*` and all of libm.  Linking
//!   only referenced members keeps the module free of `wasi_snapshot_preview1`
//!   imports.
//! * This module supplies what wasi-libc would implement with WASI syscalls
//!   (so a browser could not satisfy it): the heap, `abort`/`__assert_fail`,
//!   `gettimeofday`, `localtime_r` and the stdio output functions.
//!
//! The pure helpers ([`heap`], [`time`]) also compile on native targets under
//! `cfg(test)` so they are unit tested without a browser; the `#[no_mangle]`
//! C symbols exist only on wasm32 (they would otherwise shadow the host libc).

#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
pub(crate) mod heap;
#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
pub(crate) mod time;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod symbols;
