# Signatures LTV/DSS (Phase 5) — Implementation Report

**Date:** 2026-11-13
**Scope:** `signatures` — chain validation, offline revocation (CRL/OCSP), DSS writer, LTV signing, RFC 3161 timestamp integrity

## What Was Implemented

- **`src/signatures/chain.rs`** (new): `validate_chain()` + `ChainOutcome { chain_valid, chain_complete, chain_len, errors }`. Builds a path from the signer cert toward a self-signed root using only the embedded cert pool (CMS `[0]` ∪ DSS `/Certs` ∪ VRI `/Cert`), verifying each link's RSA PKCS#1v15 signature over the TBSCertificate (SHA-256/384/512; SHA-1 rejected). Loop detection by subject-DER set; validity-window checks with caller clock (skipped on WASM).
- **`src/signatures/revocation.rs`** (new): offline revocation checking.
  - CRL via `x509-cert 0.2.5` built-in `crl` module (`CertificateList`); v2-only — unparseable (v1/malformed) tolerated as no material with a `log::debug`. Issuer matched by exact Name DER equality; CRL's own RSA signature verified against a pool cert; serial compared by magnitude bytes; optional `nextUpdate` staleness warning.
  - OCSP hand-walked with existing DER primitives (no new heavy dep): `extract_basic_response` (envelope: responseStatus → responseBytes → basic), `parse_ocsp_response` / `parse_single_response` (certID, certStatus `[0]/[1]/[2]` implicit + explicit-tolerant, producedAt GeneralizedTime decoder), `verify_ocsp_signature` (RSA over `tbsResponseData` with responder cert from the `[0]` block or pool), `check_ocsp_for` (serial + issuerName/Key hash match under SHA-1 or SHA-256), `sha1_certid_hashes` (RFC 6960 §4.1.1; SHA-1 accepted for CertID only, rejected for signatures).
  - `verify_timestamp_token()`: RFC 3161 TimeStampToken offline integrity — walks the token's own SignedData, checks `messageDigest` against hash(TSTInfo), RSA-verifies signedAttrs against the TSA cert embedded in the token. Returns `(genTime, verified)`.
- **`src/signatures/dss.rs`** (writer added): `write_dss()` + `VriEntry` — creates/merges `Catalog /DSS` with shared `/Certs` `/OCSPs` `/CRLs` pools (dedup by DER bytes → object id) and per-signature `/VRI` entries keyed by uppercase hex SHA-1 of the CMS `/Contents`; each VRI references pooled objects (§12.8.4-permitted). Existing DSS objects are merged, not replaced.
- **`src/signatures/signer.rs`**: `SignatureOptions` gains `ltv`, `ltv_crls`, `ltv_ocsps` (+ `Default` derive). When `ltv` is set, after the CMS is patched into `/Contents`, `sign_document` opens a `PdfEditor` on the signed bytes, writes the DSS (signer cert + CMS chain pool + caller revocation material), and appends it as an incremental update — outside the signed `/ByteRange`, per §12.8.4.
- **`src/signatures/verifier.rs`**: `SignatureVerification` gains `timestamp_trusted: Option<bool>`, `chain: Option<ChainOutcome>`, `revocation: RevocationStatus`. `verify_cms_signed_data` now returns a 3-tuple; timestamp token integrity is surfaced through `revocation::verify_timestamp_token`. `extend_pool_from_dss` (via `DssKind`) merges DSS pools and the matching VRI entry into the material for chain + revocation checks.
- **`src/signatures/cms_parse.rs`**: `find_message_digest_value` made `pub(crate)` for the TST integrity check.
- **`src/wasm/editor.rs`**: `sigs_to_json` emits `timestamp_trusted`, `chain_valid/complete/len`, `revocation` (`good|revoked|unknown`); `sign_document` binding passes the new `SignatureOptions` fields (LTV off in the JS API for now).
- **`Cargo.toml`**: `sha1 = { version = "0.11", optional = true }` under the `signatures` feature; dev-deps `rsa`, `sha2`, `x509-cert`.

## Design Decisions

- **Offline-only milestone** (per plan §7): no network fetch for CRL/OCSP/TSA — material must already be embedded (CMS pools ∪ DSS). Fetching, freshness policy, and trust-anchor policy are documented gaps.
- **`RevocationStatus::Unknown` is the default and never a positive claim** — unparseable, unsigned, or non-matching material yields Unknown, not Good.
- **SHA-1 allowed for OCSP `CertID` hashes** (RFC 6960 mandates the standard algorithm), rejected for every signature algorithm (CRL, OCSP, TST, chain links).
- **CRL via `x509-cert` `crl` module instead of hand-parsing**: v2-only is acceptable (v1 CRLs are legacy; logged + treated as Unknown) — avoided duplicating RFC 5280 parsing.
- **OCSP hand-walked**: `x509-ocsp` crate not pulled in; the existing `der_parse` primitives suffice and keep the dep tree flat.
- **DSS writer pools everything, VRI references pooled objects**: simpler dedup, spec-compliant, and matches what Adobe emits for single-signature docs.
- **Integration tests hand-build DER locally**: `signatures::cms` is `pub(crate)`, so tests carry a local mirror of the DER primitive helpers.
- **Chain `errors` accumulate instead of aborting**: a partial path still yields useful diagnostics for a verifier UI.

## Test Coverage

Unit tests (in-module):
- `chain.rs`: `self_signed_cert_completes_chain`, `missing_issuer_is_incomplete_but_valid`, `garbage_signer_fails_cleanly`, `expired_window_recorded_when_now_given`.
- `dss.rs`: existing DSS parse tests unchanged (writer section additive).

Integration tests (`tests/signatures.rs`):
- `ltv_sign_embeds_dss_and_verifies_with_chain` — happy path: LTV signing produces a DSS whose pool contains the signer cert, VRI key equals SHA-1 of `/Contents`, verifier reports `signature_valid`, `covers_whole_file == false` (expected after the DSS append), `chain_valid/complete`, `revocation == Unknown`.
- `crl_revoked_and_good_paths` — verified CRL listing the signer serial → `Revoked`; same-issuer empty CRL → `Good`; unrelated-issuer CRL → no evidence (`None`).
- `ocsp_good_and_revoked_paths` — hand-built BasicOCSPResponse signed with the test key: envelope extraction, signature verification against the embedded responder cert, `Good`/`Revoked` lookups via SHA-1 certID hashes.
- `ocsp_tampered_response_does_not_verify` — byte flip inside the signed `tbsResponseData` (producedAt) → verification fails.

Suite totals: **1097 passed, 8 ignored** (all features).

## Known Limitations / Follow-up

- No network revocation fetching (CRL distribution points, OCSP GET/POST) and no TSA HTTP client — LTV material must be supplied by the caller (`ltv_crls`/`ltv_ocsps`); the WASM/JS API does not yet expose LTV signing.
- No trust-anchor policy: chain completeness means "reached a self-signed cert in the embedded pool", not "reached a trusted root". Name constraints, path-length limits, key-usage/EKU enforcement not checked.
- OCSP `responderID` is walked but not matched against the verifying cert; nonce / messageImprint binding of the timestamp token is not checked; TSA cert must chain to a trusted TSP — deferred.
- CRL entry extensions (e.g. `invalidityDate`, reason codes) ignored; CRL `crlExtensions`/`cRLNumber` not evaluated for freshness ordering.
- SHA-256 certID variant supported in `check_ocsp_for`, but the SHA-256 issuer-key hash is computed over the SPKI bit contents (same convention as SHA-1 path); real-world SHA-256 responders are rare.
- The `wasm` feature (js-actions/rquickjs) still fails at `rquickjs-sys` bindgen (`stdio.h` missing for wasm32) — pre-existing environment issue, unrelated to this change.
