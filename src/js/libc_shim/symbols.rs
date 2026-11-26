//! `#[no_mangle]` C entry points (wasm32-unknown-unknown only).
//!
//! Variadic C functions cannot be *defined* in stable Rust.  `printf` and
//! `fprintf` are declared with one trailing pointer parameter instead: on
//! wasm32 a variadic call passes the va-buffer pointer as a final i32, so the
//! signatures match what the C caller emits and the linker accepts them.

use super::{heap, time};
use core::ffi::{c_char, c_int, c_void};

/// C `malloc`.
#[no_mangle]
pub extern "C" fn malloc(size: usize) -> *mut c_void {
    // SAFETY: result is only released via free/realloc below.
    unsafe { heap::malloc_block(size, false) as *mut c_void }
}

/// C `calloc`.
#[no_mangle]
pub extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        // SAFETY: as for malloc.
        Some(total) => unsafe { heap::malloc_block(total, true) as *mut c_void },
        None => core::ptr::null_mut(),
    }
}

/// C `free`.
///
/// # Safety
/// `ptr` must be null or from this heap, and not freed twice.
#[no_mangle]
pub unsafe extern "C" fn free(ptr: *mut c_void) {
    // SAFETY: forwarded caller contract.
    unsafe { heap::free_block(ptr as *mut u8) }
}

/// C `realloc`.
///
/// # Safety
/// `ptr` must be null or from this heap.
#[no_mangle]
pub unsafe extern "C" fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    // SAFETY: forwarded caller contract.
    unsafe { heap::realloc_block(ptr as *mut u8, size) as *mut c_void }
}

/// C `abort`: logs and traps (QuickJS only aborts on internal invariants).
#[no_mangle]
pub extern "C" fn abort() -> ! {
    log::error!("QuickJS called abort()");
    core::arch::wasm32::unreachable()
}

/// glibc/musl assertion hook used by QuickJS `assert()`.
///
/// # Safety
/// String pointers must be null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn __assert_fail(
    expr: *const c_char,
    file: *const c_char,
    line: c_int,
    _func: *const c_char,
) -> ! {
    // SAFETY: caller passes NUL-terminated strings (or null, handled).
    let (e, f) = unsafe { (cstr(expr), cstr(file)) };
    log::error!("QuickJS assertion failed: {e} ({f}:{line})");
    core::arch::wasm32::unreachable()
}

/// # Safety
/// `p` must be null or NUL-terminated.
unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: NUL-terminated per contract.
    unsafe { core::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

/// wasi-libc `struct timeval` (64-bit time_t and suseconds_t).
#[repr(C)]
pub struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

/// C `gettimeofday` backed by `Date.now()`.
///
/// # Safety
/// `tv` must be null or point to a writable `struct timeval`.
#[no_mangle]
pub unsafe extern "C" fn gettimeofday(tv: *mut Timeval, _tz: *mut c_void) -> c_int {
    if !tv.is_null() {
        let ms = js_sys::Date::now();
        let secs = (ms / 1000.0).floor();
        // SAFETY: tv non-null and writable per contract.
        unsafe {
            (*tv).tv_sec = secs as i64;
            (*tv).tv_usec = ((ms - secs * 1000.0) * 1000.0) as i64;
        }
    }
    0
}

/// C `localtime_r` using the JS engine's local time zone offset.
///
/// # Safety
/// `t` and `out` must be valid; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn localtime_r(t: *const i64, out: *mut time::Tm) -> *mut time::Tm {
    if t.is_null() || out.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: both pointers non-null and valid per contract.
    unsafe {
        let secs = *t;
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs as f64 * 1000.0));
        let off = (-d.get_timezone_offset() * 60.0) as i32;
        *out = time::breakdown(secs, off);
    }
    out
}

/// `printf`: output is discarded (no console in the sandbox); returns 0.
#[no_mangle]
pub extern "C" fn printf(_fmt: *const c_char, _va: *const c_void) -> c_int {
    0
}

/// `fprintf`: output is discarded; returns 0.
#[no_mangle]
pub extern "C" fn fprintf(_f: *mut c_void, _fmt: *const c_char, _va: *const c_void) -> c_int {
    0
}

/// `putchar`: discarded; echoes the character as C does on success.
#[no_mangle]
pub extern "C" fn putchar(c: c_int) -> c_int {
    c
}

/// `fputc`: discarded; echoes the character.
#[no_mangle]
pub extern "C" fn fputc(c: c_int, _f: *mut c_void) -> c_int {
    c
}

/// wasi-libc hook run when a stdio stream is first written (`__towrite`).
///
/// The real one registers the stream for flushing at `exit`, which drags in
/// the `stdout`/`stderr` objects and their WASI `fd_write`/`fd_close`/`fd_seek`
/// imports.  `snprintf` only writes to in-memory buffers, so a no-op is
/// correct and keeps the module free of WASI imports.
#[no_mangle]
pub extern "C" fn __stdio_exit_needed() {}

/// Opaque stream handle: our stdio output functions ignore it entirely.
#[repr(transparent)]
pub struct StreamHandle(*mut c_void);
// SAFETY: the handle is never dereferenced, only passed back to the no-op
// stdio shims, so sharing it between threads is harmless.
unsafe impl Sync for StreamHandle {}

/// C `stdout`; defined here so wasi-libc's FILE objects (and the `fd_write`
/// imports behind them) are not linked.
#[no_mangle]
pub static stdout: StreamHandle = StreamHandle(core::ptr::null_mut());
/// C `stderr`; see [`stdout`].
#[no_mangle]
pub static stderr: StreamHandle = StreamHandle(core::ptr::null_mut());

/// Placeholder for wasi-libc's static `FILE` objects.
///
/// `vfprintf`/`strtod` only take their address (to special-case `stderr`);
/// they never read it for the in-memory streams QuickJS uses.  Defining the
/// symbols here stops the real `stderr.c.obj` (and its WASI I/O callbacks)
/// from being linked.
#[repr(C, align(8))]
pub struct FileStub([u8; 256]);
// SAFETY: contents are never read or written.
unsafe impl Sync for FileStub {}

/// See [`FileStub`].
#[no_mangle]
pub static __stderr_FILE: FileStub = FileStub([0; 256]);
/// See [`FileStub`].
#[no_mangle]
pub static __stdout_FILE: FileStub = FileStub([0; 256]);

/// wasi-libc stream lock: the module is single-threaded, so locking is a
/// no-op.  Replacing it avoids the futex -> `clock_gettime` -> WASI
/// `clock_time_get` import chain.
#[no_mangle]
pub extern "C" fn __lockfile(_f: *mut c_void) -> c_int {
    0
}

/// Counterpart of [`__lockfile`].
#[no_mangle]
pub extern "C" fn __unlockfile(_f: *mut c_void) {}
