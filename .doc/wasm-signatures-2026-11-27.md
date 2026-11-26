# WASM signatures in the SDK builds — Implementation Report

**Date:** 2026-11-27
**Scope:** `signatures` + `trust-roots` in `wasm-core`; size budgets; browser e2e (tracker E1-3)

## What Was Implemented
- `Cargo.toml`: `wasm-core` now also enables `signatures` and `trust-roots`. `wasm`, `wasm-no-js`, `wasm-render`, `wasm-render-no-js` inherit them; `wasm-viewer` does not use `wasm-core` and is unchanged.
- `scripts/wasm-size-budget.json`: `sdk` and `sdk-no-js` budgets raised to measured +5%.
- Browser e2e (outside this repo): `packages/editor/e2e/tests/signing.spec.ts` (SDK wrappers against the no-JS build, plus `<pdf-editor>` reopen), `packages/sdk/e2e/tests/signing.spec.ts` (raw full build with QuickJS).

## Design Decisions
- Shared base (`wasm-core`) rather than only the two render features: the signing module needs no rendering, and a non-render `wasm` build for the web-editor should behave the same.
- `trust-roots` included: the WASM API has no way to pass a caller-supplied `TrustStore`, so without bundled roots `chain_valid` would mean only "the chain links up" (anchor-free). Cost is ~0.26 MB raw / ~0.13 MB brotli (+3.5 % brotli).

## Measured sizes (LICENSE_TEST=1 builds, bytes raw / gzip -9 / brotli q11)
| Build | Raw | gzip | brotli |
|---|---|---|---|
| sdk-no-js before | 6,300,553 | 4,012,134 | 3,563,396 |
| sdk-no-js + signatures | 6,980,261 | 4,264,760 | 3,729,568 |
| sdk-no-js + signatures + trust-roots | 7,237,167 | 4,406,088 | 3,858,493 |
| sdk before | 7,091,621 | 4,340,693 | 3,804,001 |
| sdk after | 8,030,600 | 4,737,402 | 4,100,257 |
| viewer (unchanged code; re-measured) | 4,839,447 | 3,459,952 | 3,196,578 |

## Test Coverage
- Happy path: sign with test_key.der/test_cert.der in a real browser, download, re-verify: valid, signer "Test Signer", whole file covered; reopen in `<pdf-editor>`: panel lists the signer with Integrity OK.
- Error path: tampered byte in the signed range is invalid in verifier and panel; Pro licence is refused; B-T with an injected transport reaches `POST <tsa> application/timestamp-query` and fails closed when the transport throws.

## Known Limitations / Follow-up
- No real TSA/OCSP network in tests; B-T/B-LT/B-LTA success path is covered only by native tests.
- `<pdf-editor>` has no Sign UI (verify-only panel).
- No WASM API to supply a custom trust store or disable the bundled roots.
