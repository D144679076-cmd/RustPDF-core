/// Public half of the committed TEST keypair (private half:
/// `tests/fixtures/license/test-ed25519.key`). Used when `PDF_CORE_LICENSE_PUBKEY`
/// is unset so dev and CI builds compile. Keys signed by the test key are
/// accepted by such builds, so release builds MUST override it.
const TEST_PUBKEY_HEX: &str = "e8f73b1da84debdf09a3b17c67ec0920de7dcce5fd6c307029e94a0cc1799a7d";

fn main() {
    emit_license_pubkey();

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

/// Resolves the Ed25519 license verification key and writes it as a `[u8; 32]`
/// const to `$OUT_DIR/license_pubkey.rs`.
///
/// `PDF_CORE_LICENSE_PUBKEY` accepts 64 hex chars or base64/base64url (32 bytes).
/// When unset the TEST public key is used, unless
/// `PDF_CORE_REQUIRE_LICENSE_PUBKEY=1` (set by the publish workflow), which makes
/// the build fail instead. Only a public key is ever embedded.
fn emit_license_pubkey() {
    println!("cargo:rerun-if-env-changed=PDF_CORE_LICENSE_PUBKEY");
    println!("cargo:rerun-if-env-changed=PDF_CORE_REQUIRE_LICENSE_PUBKEY");
    let raw = std::env::var("PDF_CORE_LICENSE_PUBKEY")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let required = std::env::var("PDF_CORE_REQUIRE_LICENSE_PUBKEY")
        .map(|v| v == "1")
        .unwrap_or(false);
    let (bytes, is_test) = match raw {
        Some(v) => match parse_pubkey(&v) {
            Some(b) => {
                let t = b == parse_hex(TEST_PUBKEY_HEX).unwrap_or_default();
                (b, t)
            }
            None => {
                panic!("PDF_CORE_LICENSE_PUBKEY must be a 32-byte Ed25519 public key (64 hex chars or base64)")
            }
        },
        None => {
            if required {
                panic!("PDF_CORE_REQUIRE_LICENSE_PUBKEY=1 but PDF_CORE_LICENSE_PUBKEY is not set");
            }
            if std::env::var("PROFILE")
                .map(|p| p == "release")
                .unwrap_or(false)
            {
                println!(
                    "cargo:warning=PDF_CORE_LICENSE_PUBKEY not set: embedding the TEST license public key (do not ship)"
                );
            }
            (parse_hex(TEST_PUBKEY_HEX).unwrap_or_default(), true)
        }
    };
    if required && is_test {
        panic!("PDF_CORE_REQUIRE_LICENSE_PUBKEY=1 but the test license public key was supplied");
    }
    let list: Vec<String> = bytes.iter().map(|b| format!("0x{b:02x}")).collect();
    let src = format!(
        "/// Ed25519 license verification key (build-time).\npub(super) const LICENSE_PUBKEY: [u8; 32] = [{}];\n/// True when the embedded key is the public TEST key.\npub(super) const LICENSE_PUBKEY_IS_TEST: bool = {};\n",
        list.join(", "),
        is_test
    );
    let out = std::env::var("OUT_DIR").unwrap_or_default();
    if std::fs::write(format!("{out}/license_pubkey.rs"), src).is_err() {
        panic!("cannot write license_pubkey.rs");
    }
}

fn parse_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn parse_pubkey(s: &str) -> Option<Vec<u8>> {
    let bytes = if s.len() == 64 {
        parse_hex(s)
    } else {
        decode_b64(s)
    }?;
    (bytes.len() == 32).then_some(bytes)
}

/// Minimal base64 / base64url decoder (padding optional).
fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}
