fn main() {
    // Inject the license HMAC secret at compile time.
    // Set PDF_CORE_LICENSE_SECRET in your shell or CI secrets before building.
    // Falls back to the placeholder so `cargo build` without the var still compiles
    // (useful for CI jobs that don't need real licensing, e.g. WASM size checks).
    let secret = std::env::var("PDF_CORE_LICENSE_SECRET")
        .unwrap_or_else(|_| "REPLACE_BEFORE_PRODUCTION_DO_NOT_SHIP_THIS".to_string());
    println!("cargo:rustc-env=PDF_CORE_LICENSE_SECRET={secret}");
    println!("cargo:rerun-if-env-changed=PDF_CORE_LICENSE_SECRET");

    link_wasi_libc();
}

/// Links the wasi-libc archive that supplies the C library routines QuickJS
/// needs on `wasm32-unknown-unknown` (printf family, strtod, math, string).
///
/// Only active for `--features js-actions` on `wasm32-unknown-unknown`.  The
/// archive is resolved lazily by the linker, so only the members actually
/// referenced are pulled in; the members that would require WASI imports
/// (stdio writes, clocks, malloc) are replaced by `src/js/libc_shim.rs`.
/// The sysroot comes from `WASI_SYSROOT`, `WASI_SDK`, or the `--sysroot=`
/// flag in `CFLAGS` (the same inputs the QuickJS C build already requires).
fn link_wasi_libc() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target != "wasm32-unknown-unknown" || std::env::var_os("CARGO_FEATURE_JS_ACTIONS").is_none()
    {
        return;
    }
    println!("cargo:rerun-if-env-changed=WASI_SYSROOT");
    println!("cargo:rerun-if-env-changed=WASI_SDK");
    println!("cargo:rerun-if-env-changed=CFLAGS");
    println!("cargo:rerun-if-env-changed=CFLAGS_wasm32_unknown_unknown");
    let sysroot = std::env::var("WASI_SYSROOT")
        .ok()
        .or_else(|| {
            std::env::var("WASI_SDK")
                .ok()
                .map(|s| format!("{s}/share/wasi-sysroot"))
        })
        .or_else(|| {
            let flags = std::env::var("CFLAGS_wasm32_unknown_unknown")
                .or_else(|_| std::env::var("CFLAGS"))
                .unwrap_or_default();
            flags
                .split_whitespace()
                .find_map(|f| f.strip_prefix("--sysroot=").map(str::to_string))
        });
    let Some(sysroot) = sysroot else {
        println!(
            "cargo:warning=js-actions on wasm32-unknown-unknown needs a wasi sysroot \
             (set WASI_SYSROOT, WASI_SDK or CFLAGS=--sysroot=...); link will fail"
        );
        return;
    };
    println!("cargo:rustc-link-search=native={sysroot}/lib/wasm32-wasip1");
    println!("cargo:rustc-link-lib=static:-bundle=c");
}
