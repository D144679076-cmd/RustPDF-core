# Signatures TSA Client — Implementation Report

**Date:** 2026-11-16
**Scope:** Phase A of the PAdES enterprise plan (`.fix_plan/pades-enterprise-and-render-residuals-2026-11-15.md`) — RFC 3161 TSA client + sign-time content timestamping (PAdES B-T). Builds on the offline LTV foundation of `2119eb8`.

## What Was Implemented

- **`src/signatures/tsp.rs` (new, ~350 LOC + tests):**
  - `HttpTransport` trait — *injected* HTTP abstraction (`fn post(url, content_type, body) -> Result<Vec<u8>>`); the core never opens sockets. Native hosts / REST server / browser `fetch` glue plug in; tests use mocks. Preserves the offline-only, WASM-safe design (R2); no new dependencies.
  - `build_timestamp_request(digest, nonce)` — DER `TimeStampReq` (RFC 3161 §2.4.1): SHA-256 messageImprint, anti-replay nonce, explicit `certReq=TRUE`.
  - `parse_timestamp_response(resp, digest, nonce)` — validates PKIStatus (0 accepted / 1 grantedWithMods), names `PKIFailInfo` bits on rejection (badAlg/badRequest/badDataFormat/timeNotAvailable/unacceptedPolicy/unacceptedExtension/addInfoNotAvailable), requires a token, binds the token's `messageImprint` to the requested digest and the echoed nonce to the request — replay/mismatch/imprint-drift fails closed.
  - `request_content_timestamp(digest, url, transport)` — high-level client; nonce from ns-clock ⊕ pid (native) / hashed address (WASM, no clock).
  - `tst_info_der` / `tst_imprint_digest` / `tst_nonce` — TSTInfo walkers shared with the verifier.
- **`src/signatures/cms.rs`:** `OID_AA_CONTENT_TIMESTAMP` (1.2.840.113549.1.9.16.2.9); new `build_cms_signed_data_with_content_ts(...)` — content timestamp embedded as the `id-aa-contentTimeStamp` **signed** attribute (PAdES §6.3.1); `build_cms_signed_data` / `build_cms_signed_data_with_chain` kept as documented wrappers (delegating, `#[allow(dead_code)]` + unit-test coverage).
- **`src/signatures/signer.rs`:** `SignatureOptions` gains `tsa_url: Option<String>` + `transport: Option<Arc<dyn HttpTransport>>` (manual `Debug` impl — `Arc<dyn Trait>` has none). `sign_document` fetches the content timestamp over the document hash *before* building signedAttrs — one signing pass, no re-sign dance. `tsa_url` without `transport` (or vice versa) → typed error.
- **`src/signatures/cms_parse.rs`:** `ParsedSignerInfo.content_timestamp` — generalized `find_attr_token(attrs, oid)` scanner (replaces the `id-aa-timeStampToken`-only finder) over signedAttrs.
- **`src/signatures/verifier.rs`:** content-timestamp path — token's imprint must equal the document digest (binds TSA time to *this* content), offline integrity via `revocation::verify_timestamp_token`; `genTime`/`timestamp_trusted` surfaced; signature timestamp (unsigned attr) still takes precedence when both present.
- **`src/signatures/mod.rs`:** `pub mod tsp` + re-exports (`HttpTransport`, `TimestampResponse`, request/parse fns).
- **`src/wasm/editor.rs`:** literal `SignatureOptions` constructor updated (`tsa_url: None, transport: None` — WASM LTV API exposure is Phase E, not here).

## Design Decisions

- **Injected transport, not baked-in HTTP:** keeps the core network-free (privacy-first strategy, no socket API on `wasm32-unknown-unknown` without JS glue). Feature-gating a real client (Phase B fetches) sits on top of this trait; offline behaviour is untouched when no transport is given.
- **Content timestamp, not signature timestamp, for B-T:** the token covers the *document digest* and lives in signedAttrs, so it is obtained before signing — single pass. A signature timestamp (covering the signature value) needs the documented sign→token→re-sign dance; reserved for later phases where B-T via signature-timestamp is wanted.
- **Nonce binding enforced both ways:** request carries a nonce; response must echo it *and* the imprint must match the requested digest. Prevents accepting a stale/mismatched token from a hostile or broken TSA.
- **`verify_timestamp_token` bug fix (real-world relevance):** the SignerInfo was double-parsed — `der_parse(si_body)` re-parsed the SignerInfo *content* and took the version INTEGER's value as the new "signer info", so every subsequent field (digestAlgorithm, signedAttrs, signature) was mis-walked. Tokens therefore never verified in practice. Fixed by using the first parse's content directly.

## Test Coverage

- **Unit (`signatures::tsp`, 13 tests):** request shape (version/imprint-alg/digest/nonce/certReq all decoded back), happy path + status-1, rejection with failInfo naming, granted-but-empty, imprint mismatch, nonce mismatch, token-without-nonce, truncated ×2, non-SEQUENCE, end-to-end mock transport (echoes request digest+nonce — proves nonce binding), transport-error propagation.
- **Unit (`signatures::cms`, 2 tests):** wrapper builders round-trip through the structured parser (plain + chain shapes).
- **Integration (`tests/signatures.rs`, 4 tests):** full sign→verify round-trip with a mock TSA that returns a *cryptographically real* token (signed with the test key, test cert embedded as TSA cert) → `signature_valid`, `timestamp == 20261115120000Z`, `timestamp_trusted == Some(true)`; imprint-mismatch token → `sign_document` fails closed naming the messageImprint check; `tsa_url` without transport → typed error; offline options unchanged → `timestamp == None`.
- **Verification gate:** `cargo fmt --check` ✓, `cargo clippy --features signatures -- -D warnings` ✓ (only pre-existing `fonts/predefined.rs` + `fonts/cmap.rs` dead-code warnings remain — confirmed pre-existing via stash test), full `cargo test --features signatures` 819 pass (4 `fonts::predefined` failures pre-existing on the uncommitted baseline, unrelated), `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js` ✓.

## Known Limitations / Follow-up

- No live-TSA network client yet — hosts must inject `HttpTransport` (native `reqwest` impl for the REST server and a `fetch` wrapper for JS are Phase B/E glue).
- Nonce is clock/pid-derived, not crypto-random — acceptable for anti-replay differentiator; can swap to `getrandom` later.
- Content-timestamp covers the document digest only (PAdES §6.3.1). Signature timestamps (`id-aa-signatureTimeStampToken`) and archive timestamps (B-LTA) are later phases.
- TSA chain validation still offline-only (`timestamp_trusted` verifies against the token's embedded cert; trust anchors are Phase C).
- No WASM-facing sign option yet (`sign_pdf` hardcodes `None`s) — Phase E.
- Pre-existing unrelated: 4 `fonts::predefined` unit tests + clippy dead-code warnings fail on the uncommitted baseline independent of this change.
