# WASM LTV/PAdES Sign Options + Fetch Transport — Implementation Report

**Date:** 2026-11-18
**Scope:** Phase E of the PAdES enterprise plan — the WASM/JS bridge for LTV/PAdES signing (`signatures::options_json`, `wasm::signing`, verifier trust-store injection)

## What Was Implemented

- **`src/signatures/pades.rs`**:
  - `impl FromStr for PadesLevel` (case-insensitive `B-B`/`B-T`/`B-LT`/`B-LTA`, inverse of `Display`) — the sign-options JSON bridge parses `pades_level` through it; unknown names are typed errors.
- **`src/signatures/options_json.rs`** (new): `parse_sign_options_json(json) -> Result<SignatureOptions>` — the host/WASM bridge into signing options. Self-contained flat-JSON extractors (no `serde`, same pattern as `wasm::editor`), native-testable on every gate run. Recognised keys: `rect` (required, `[x1,y1,x2,y2]`), `field_name`, `page_index`, `reason`, `location`, `contact_info`, `ltv`, `ltv_crls`/`ltv_ocsps`/`chain_certs` (base64 DER arrays), `tsa_url`, `pades_level`. Missing key → default; present-but-wrong-type → typed error (fail loud, never a silent downgrade). `transport` is always `None` after parsing — the caller injects it.
- **`src/signatures/verifier.rs`**:
  - Trust-store threading through `verify_signatures_impl` / `verify_field` / `chain_check`: `Some(store)` validates against caller anchors, `None` falls back to the bundled Mozilla store (`trust-roots`) or legacy anchor-free validation.
  - New public entry `verify_signatures_with_store(doc_bytes, store, transport: Option<&dyn HttpTransport>)` — hosts anchor verification to *their own* bundled roots on any feature set, with optional AIA fetching.
- **`src/signatures/mod.rs`**: `pub mod options_json`, `pub use trust::TrustStore`, re-export `verify_signatures_with_store`.
- **`src/wasm/signing.rs`** (new, `#[cfg(feature = "signatures")]`):
  - `WasmFetchTransport` — `HttpTransport` over a JS callback `(url, method, contentType, body?) => Uint8Array`. JS throw / non-`Uint8Array` return → typed `PdfError` (fail closed, R1). `unsafe impl Send + Sync` with `SAFETY:` comments (wasm32 single-threaded, R8).
  - `WasmEditor::sign_pdf_with_options` — offline sign from options JSON; `tsa_url` without a transport is a typed error.
  - `WasmEditor::sign_pdf_with_options_and_transport` — same + injected fetch callback for TSA/AIA/CRLDP I/O.
  - `WasmEditor::verify_signatures_with_transport` — verify fetching missing revocation material (offline-first).
- **`src/wasm/editor.rs`**:
  - `sigs_to_json` → `pub(crate)` + two new verify-JSON fields: `pades_level` (derived PAdES profile) and `doc_timestamp` (ETSI.RFC3161 entry marker).
  - Legacy `sign_pdf` `SignatureOptions` initializer completed (`chain_certs`, `pades_level`) — that code path had never been compiled with `signatures` before.
  - `verify_signatures` doc updated for the new JSON shape.
- **TS glue (outer repo, `packages/sdk`)**:
  - `src/signing.ts` (new): `SignOptions` (camelCase), `buildSignOptionsJson` (validates `rect`, escapes strings, base64-encodes DER byte arrays), `bytesToBase64` (no `btoa`/`Buffer` dependency), `createSyncXhrTransport` (synchronous XHR — the only blocking HTTP primitive browsers expose, required because `HttpTransport` is sync), `SigningWasm` optional-method interface + `SIGNATURES_MISSING` typed error, `SignatureVerification` type with `pades_level`/`doc_timestamp`.
  - `src/editor.ts`: `signPdf`, `signPdfWithTransport`, `verifySignatures`, `verifySignaturesWithTransport` — each checks for the optional wasm method at call time and throws `PdfEditError(SIGNATURES_MISSING)` when the build lacks `signatures`.
  - `src/index.ts` exports; `__tests__/signing.test.ts` (8 unit tests).

## Design Decisions

- **Parser lives under `signatures`, not `wasm`**: covered by native tests on every gate run and every target; the WASM layer only forwards bytes.
- **Transport never travels in JSON**: options JSON is pure data; the JS callback is injected by the caller (`sign_pdf_with_options_and_transport`). Offline entry fails typed on `tsa_url` — no hidden network.
- **Fail closed on the JS boundary**: a throwing callback or a non-`Uint8Array` return is a typed `PdfError`, not a panic and not a silent empty response — a broken transport must never mint an untimestamped/unrevoked signature while the caller believes otherwise.
- **Synchronous transport, async-looking API**: `HttpTransport` is sync by design (core stays network-free and simple), so the shipped glue uses sync XHR; hosts with an async-only stack can pass their own blocking bridge (Node: sync XHR shim or worker sync postMessage).
- **Optional-method TS interface instead of feature-detect imports**: pkg builds (Makefile/wasm-pack features) don't include `signatures`, so `signing.ts` must not hard-import non-existent symbols — `SigningWasm` + runtime `typeof` checks keep the default build compiling and give a clear typed error at call time.
- **Strict options parsing**: a wrong-typed `ltv`/`page_index`/`pades_level` is an error, absent is a default — a typo must never silently downgrade a signature's profile.
- **`verify_signatures_with_store` over exposing `chain_check`**: the store is an input to whole-document verification (one parse, all fields), and the entry point mirrors `verify_signatures_with_transport` naming.

## Test Coverage

- `pades.rs`: `from_str_round_trips_display_names` (round-trip both cases, unknown-name error).
- `options_json.rs`: 9 unit tests — full options parse, defaults, missing `rect`, wrong `rect` shape, unknown `pades_level`, invalid/empty base64 fails closed, wrong types are loud, string unescaping incl. UTF-16 surrogate pairs, key-needle non-cross-match (`ltv` vs `ltv_crls`).
- `tests/signatures.rs` (29/29 integration):
  - `sign_options_json_round_trip` — B-B from JSON offline, then B-T with injected `MockTsa`; verifies `pades_level` B-B → B-T and `timestamp_trusted`.
  - **`part1_exit_b_lt_trusted_good_with_anchored_root` — Part 1 exit criterion**: 3-level chain (inter-issued leaf, pathlen:0), intermediate+root as `chain_certs`, issuer-signed OCSP (inter key) out-of-band, real RFC 3161 token, `TrustStore` anchored at the test root → single verify reports **`pades_level: B-LT`, `trust: Trusted`, `revocation: Good`**, plus `timestamp_trusted: Some(true)`.
  - Supporting refactor: `build_ocsp_signed_by(cert, issuer, key, good, nonce)` (OCSP response signed with an arbitrary issuer key; `build_ocsp_for` delegates with the test key).
- New fixtures: `tests/fixtures/chain_inter_key.der`, `chain_inter_leaf_key.der` (PKCS#8 keys for the existing chain certs; pubkeys verified to match).
- TS: `signing.test.ts` 8 tests (base64 vectors + full byte round-trip, minimal/full/omitted-option JSON shapes, `rect` validation, injection-safe escaping); sdk suite 29/29 across 3 files; `tsc --noEmit` exit 0.

## Known Limitations / Follow-up

- Browser fetch is sync XHR (deprecated but universally available); a `fetch`-based async transport needs a core-side async redesign — out of scope for Phase E.
- `verify_ocsp_signature` matches the responder by successful key verification over embedded∪pool certs, not by responderID name — an attacker-controlled cert in the pool could theoretically verify its own OCSP response; pool provenance is CMS/DSS (already validated material), noted for hardening.
- The wasm pkg builds shipped by the Makefile don't include `signatures`; `signing.ts` degrades to typed errors there. Building a signatures-enabled pkg (`wasm-pack … --features wasm-render-no-js,signatures`) is documented in `SIGNATURES_MISSING`.
- Trust-anchor *injection* from JS (`verify_signatures_with_store` over the wire) is not yet a wasm binding — wasm verification uses the default (`trust-roots` Mozilla store when compiled in); hosts needing custom roots call the native API or await a Phase F+ binding.
- `wasm --features wasm` fails on `rquickjs-sys` bindgen in this environment (pre-existing, reproducible without these changes — missing clang sysroot headers); gate scope is `wasm-render-no-js` (± `signatures`), both green.

## Verification

- `cargo fmt --check` ✓
- `cargo clippy --features signatures,trust-roots -- -D warnings` ✓ (only the 2 pre-existing `fonts/predefined.rs` + `fonts/cmap.rs` errors remain — untouched baseline files)
- `cargo test --features signatures,trust-roots` → 859 lib tests pass, 4 pre-existing `fonts::predefined` failures (baseline); all integration suites green, signatures 29/29.
- `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js` ✓
- `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js,signatures` ✓ (first compile of this combo)
- `npx vitest run` (packages/sdk) → 29/29 ✓; `./node_modules/.bin/tsc --noEmit` → exit 0 ✓
