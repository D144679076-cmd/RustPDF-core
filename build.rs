fn main() {
    check_release_key();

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

/// Guards against shipping a crate/WASM that cannot (or must not) verify real keys.
///
/// The release public key is committed in `src/license/release_pubkey.rs` (all
/// zero until the maintainer generates the pair). When
/// `RECTOPDF_REQUIRE_RELEASE_KEY=1` is set, or the crate is being built inside
/// `target/package/` (i.e. by `cargo publish`/`cargo package`), the build fails if
/// that key is still the placeholder or if the test-key feature is enabled.
fn check_release_key() {
    println!("cargo:rerun-if-env-changed=RECTOPDF_REQUIRE_RELEASE_KEY");
    println!("cargo:rerun-if-changed=src/license/release_pubkey.rs");
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let packaging = dir.replace('\\', "/").contains("target/package/");
    let required = packaging
        || std::env::var("RECTOPDF_REQUIRE_RELEASE_KEY")
            .map(|v| v == "1")
            .unwrap_or(false);
    if !required {
        return;
    }
    if std::env::var_os("CARGO_FEATURE_LICENSE_TEST_KEY").is_some() {
        panic!("license-test-key must not be enabled for a release/publish build");
    }
    let src = std::fs::read_to_string("src/license/release_pubkey.rs").unwrap_or_default();
    let nonzero = src
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|t| t.strip_prefix("0x"))
        .filter(|t| t.len() == 2 && u8::from_str_radix(t, 16).map(|v| v != 0).unwrap_or(false))
        .count();
    if nonzero == 0 {
        panic!(
            "src/license/release_pubkey.rs is still the all-zero placeholder: generate the release \
             key pair (keygen --generate-keypair) and commit its public key before publishing"
        );
    }
}
