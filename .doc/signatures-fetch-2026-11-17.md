# Signatures Fetch (AIA chasing) — Implementation Report

**Date:** 2026-11-17
**Scope:** `signatures::fetch` — Phase B of the PAdES enterprise plan (OCSP/CRL network fetch over the injected `HttpTransport`)

## What Was Implemented

- **`src/signatures/fetch.rs`** (new):
  - `aia_ocsp_urls` / `aia_ca_issuers_urls` — `id-ad-ocsp` / `id-ad-caIssuers` URI extraction from the AIA extension (§4.2.2.1).
  - `crl_distribution_urls` — CRLDP (§4.2.1.13) URI extraction; handles both explicit `GeneralNames SEQUENCE` and openssl's `fullName [0] IMPLICIT` encoding (GeneralNames SEQ tag lost under IMPLICIT tagging).
  - `validate_http_url` — scheme gate (`http`/`https` only) with a typed error raised *before* any I/O.
  - `build_ocsp_request(cert, issuer, nonce)` — RFC 6960 §4.1.1 `OCSPRequest`: SHA-1 certID over the issuer's Name/key, RFC 8954 nonce as a request extension when requested.
  - `response_nonce` — nonce-echo parser for `BasicOCSPResponse` `responseExtensions` (accepts `[1] EXPLICIT INTEGER` and bare INTEGER forms).
  - `fetch_ocsp` — POST to the AIA OCSP responder; fails closed on: non-http URL, transport error, non-success envelope, no basic response, responder-signature verify failure, certID not covering (issuer, serial), missing/mismatched nonce echo.
  - `fetch_crl` — GET from a CRLDP URL; verified via `revocation::check_crl_for` against the issuer cert (Name DER match + RSA signature verify).
  - `refresh_material(signer, issuer, transport)` — best-effort pool population: all reachable OCSP responses + CRLs; individual failures logged and skipped; returns `(crl_ders, ocsp_ders)`.
- **`src/signatures/tsp.rs`**: `HttpTransport::get()` default method (typed error by default — POST-only impls compile unchanged); `nonce_value()` made `pub(crate)` (shared with fetch + verifier).
- **`src/signatures/revocation.rs`**: **RFC 6960 certID bug fix** — `sha1_certid_hashes(cert, issuer)` now hashes the *issuer's* key bits (previously hashed the signer's own key, only correct for self-signed certs); new `sha256_certid_hashes(cert, issuer)`. All existing unit tests updated (self-signed test cert callers unaffected semantically).
- **`src/signatures/verifier.rs`**: `verify_signatures_with_transport(doc, transport)` — offline-first: embedded material verdict reused as-is; fetch fallback (AIA OCSP → CRLDP CRL) only when the offline verdict is `Unknown`. Offline `revocation_check` now requires the issuer cert in the pool for OCSP certID matching (fails closed → `Unknown` without it) and uses the issuer-correct SHA-1/SHA-256 hashes.
- **`src/signatures/signer.rs`**: `SignatureOptions.chain_certs: Vec<Vec<u8>>` — extra chain certs embedded into the CMS `[0]` certificates block (enables issuer-aware revocation checks downstream). `ltv + transport` auto-populates the DSS pools via `refresh_material` (fetch failures log a warning and degrade to caller-supplied pools; signing never fails for network reasons). Validation relaxed: `transport` without `tsa_url` is now valid (drives LTV fetch); only `tsa_url` without `transport` errors. `signer_and_issuer(pool)` helper (pub(crate)) — locates the signer cert and the cert whose subject equals the signer's issuer.
- **`src/signatures/mod.rs`**: `pub mod fetch` + re-exports (`aia_ocsp_urls`, `aia_ca_issuers_urls`, `crl_distribution_urls`, `build_ocsp_request`, `fetch_ocsp`, `fetch_crl`, `FetchedOcsp`, `FetchedMaterial`); `verify_signatures_with_transport` re-exported.
- **Fixtures** (openssl-generated, committed): `chain_aia_leaf.der` (AIA: OCSP `http://ocsp.example.test/ocsp`, caIssuers `http://ca.example.test/ca.crt`; CRLDP `http://crl.example.test/aia_leaf.crl`; issued by chain_root), `chain_aia_leaf_key.der`, `chain_root_key.der` — both keys PKCS#8 DER.

## Design Decisions

- **Injected transport, never sockets** (plan §Part 1 design decision): all fetch I/O goes through `HttpTransport`; core stays network-free and WASM-safe. `get()` is a default method so existing POST-only impls keep compiling.
- **Fail-closed fetched material**: a fetched OCSP response is trusted only after the *same* offline checks as embedded material — responder signature verify, certID binding to (issuer, serial), and nonce echo when requested. A fetched CRL only counts after issuer Name match + signature verify against the issuer cert.
- **Issuer cert required for OCSP matching**: certID `issuerKeyHash` is over the *issuer's* key (RFC 6960 §4.1.1); without the issuer cert in the pool the match is impossible, so the verdict stays `Unknown` (never fetched, never guessed).
- **Nonce enforcement** (RFC 8954): `refresh_material`/`revocation_check_net` always send a nonce and the fetch path rejects missing or mismatched echoes — replay protection end-to-end in tests.
- **Fetch failure semantics**: signer-side fetch failures degrade to caller-supplied LTV pools (warn + continue); verifier-side fetch failures leave `Unknown`. Neither path turns a network outage into a signature error.
- **Scheme gate before I/O**: `ldap://`/`file://` URLs are rejected with a typed error and the transport is never invoked (unit-tested with a panicking transport).

## Test Coverage

- 9 unit tests in `fetch.rs`: AIA OCSP/caIssuers/CRLDP extraction (×3), no-AIA cert → empty, non-http URL rejection before transport, OCSP request shape round-trip (certID binds the *issuer's* key, requestList is a SEQUENCE), request without nonce has no extensions, nonce parser wrapped-INTEGER + absent cases.
- 7 new integration tests in `tests/signatures.rs` (mock transport echoing request nonces, CRL signed with the root key):
  - `fetch_ocsp_good_and_revoked_round_trip` (happy path, both statuses)
  - `fetch_ocsp_certid_binding_fails_closed` (response about a different cert → rejected)
  - `fetch_ocsp_nonce_not_echoed_fails` / `fetch_ocsp_nonce_mismatch_fails` (replay/mismatch fail closed)
  - `fetch_crl_good_and_revoked_round_trip` (issuer-key-signed CRL, both statuses)
  - `verify_with_transport_resolves_revocation_good` (offline `Unknown` → transport `Good`)
  - `verify_with_transport_revoked_wins` (revoked CRL overrides fetched-OCSP Good)
  - `ltv_transport_sign_populates_dss_pools` (LTV + transport → DSS `/OCSPs`/`/CRLs` populated, then re-verified offline)
- Full signatures suite: 18/18 integration tests pass.

## Known Limitations / Follow-up

- Responder *authorization* (RFC 6960 §4.2.2.2 `id-kp-OCSPSigning` delegated responder certs) is not enforced — pre-existing gap in the offline path too; signature verification only (embedded responder certs ∪ pool).
- No OCSP GET (RFC 6960 A.1) — POST only (universal in practice).
- `verify_signatures_with_transport` fetches only when the offline verdict is `Unknown`; embedded Good/Revoked verdicts never trigger a fetch (by design — embedded material is document-attested).
- CRLDP fetch does not chase `Reasons`/`cRLIssuer` subfields; single GeneralName URI per DP is used.
- WASM callers must inject a browser-`fetch`-based `HttpTransport`; the core itself stays network-free (Phase E adds the WASM LTV API surface).

## Verification

- `cargo fmt --check` ✓
- `cargo clippy --features signatures,trust-roots -- -D warnings` ✓ (only the pre-existing `fonts/predefined.rs` + `fonts/cmap.rs` errors remain — untouched baseline files)
- `cargo test --features signatures,trust-roots` → 846 lib tests pass, 4 pre-existing `fonts::predefined` failures (baseline-confirmed, unrelated); signatures integration suite 18/18.
- `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js` ✓
