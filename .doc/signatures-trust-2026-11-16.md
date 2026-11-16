# Signatures Trust Anchors — Implementation Report

**Date:** 2026-11-16
**Scope:** Phase C of the PAdES enterprise plan (`.fix_plan/pades-enterprise-and-render-residuals-2026-11-15.md`) — trust-anchor store + RFC 5280 path constraints. Builds on Phase A (`83e9de4`, RFC 3161 TSA client) and the Phase 5 chain builder.

## What Was Implemented

- **`src/signatures/trust.rs` (new, ~230 LOC + tests):**
  - `TrustAnchor` — one directly-trusted certificate: SHA-256 of its encoded `SubjectPublicKeyInfo` (primary, algorithm-independent match key), full DER (exact-byte match), subject label.
  - `TrustStore` — anchor set: `from_cert_ders`, `from_pem` (PEM `BEGIN CERTIFICATE` scanner over base64, no new deps), `mozilla()` behind the new `trust-roots` feature (bundles curl's `cacert.pem` snapshot — Mozilla root program, **MPL-2.0**, ~118 roots, ~200 KB via `include_str!`), `matches` / `matched_names` (SPKI-hash ∨ DER equality), `names`/`len`/`is_empty`.
- **`src/signatures/chain.rs`:**
  - `TrustLevel { Trusted, Untrusted, Unknown }` (Default = Unknown); `ChainOutcome.trust` added — legacy callers default to `Unknown`, so existing behaviour/tests unchanged.
  - `validate_chain_anchored(signer, pool, anchors, now)` — anchor-aware path build: when anchors are configured the path terminates at *any* anchor cert (root or intermediate; RFC 5280 §6.1.1 — the anchor's own signature is not verified); `validate_chain` now delegates with an empty store (bit-identical legacy behaviour).
  - `check_path_constraints` (runs only with anchors — legacy stays constraint-free), RFC 5280 §6.1.4 style: issuer must have `basicConstraints cA=TRUE` (absent or `cA=FALSE` → violation); `pathLenConstraint` must cover the intermediates below it; issuer `keyUsage` (if asserted) must include `keyCertSign`; signer `keyUsage` (if asserted) must include `digitalSignature` or `nonRepudiation`. BasicConstraints decoded via the typed `x509-cert` struct; KeyUsage flags parsed manually from the BIT STRING (no typed-API coupling).
  - Trust verdict: `Trusted` only when an anchor was reached **and** every checkable link verified **and** no constraint violation; `Untrusted` when the path terminates at an unanchored self-signed root, reaches an anchor over a broken link, or violates constraints; `Unknown` when no anchors configured, chain incomplete, or signer unparseable.
- **`src/signatures/verifier.rs`:** `chain_check` uses a lazily-loaded `TrustStore::mozilla()` (process-wide `OnceLock`) under `trust-roots`; falls back to legacy `validate_chain` without the feature.
- **`src/signatures/mod.rs`:** `pub mod trust` + re-exports (`validate_chain_anchored`, `TrustLevel`).
- **`Cargo.toml`:** `trust-roots = ["signatures"]` feature (bundled PEM ~200 KB only when requested — minimal default unaffected).
- **Test fixtures (openssl-generated, committed):** `tests/fixtures/chain_{root,inter,subca,bad_inter,bad_inter…,leaf,leaf2,inter_leaf,bad_leaf,nonca,victim}.der` — a root (pathlen:1), pathlen:0 intermediate, sub-CA, CA-without-`keyCertSign`, plain leaves, a non-CA issuer + its victim, and leaves under the intermediate/bad-intermediate, enabling every violation branch end-to-end.

## Design Decisions

- **SPKI-hash matching, not Name matching:** RFC 5280 anchors a *key*, not a name; hashing the encoded SPKI is algorithm-independent (ECDSA/RSA anchors match even though `verify_link` currently supports RSA PKCS#1v15 only) and immune to cert re-encoding drift. Exact-DER equality kept as secondary.
- **Anchor termination mid-path:** trust policy may pin an intermediate CA; the path stops at the first anchor match rather than walking above it.
- **Constraints only under anchors:** legacy `validate_chain` output is unchanged (empty store = pre-Phase-C behaviour exactly), so the offline verifier stays byte-compatible with prior releases.
- **`Untrusted` vs `Unknown` distinction:** a complete-but-unanchored chain *is* determinable (apex not in store → Untrusted); an incomplete chain is not (→ Unknown). Constraint failures downgrade an anchored path to Untrusted but do not flip `chain_valid` (which strictly reports cryptographic link results; doc comments make the split explicit).
- **Bundled Mozilla roots via curl cacert.pem:** canonical maintained snapshot, MPL-2.0 licensing compatible, opt-in feature so the 200 KB cost (and any policy implications) only apply when callers ask for it.
- **KeyUsage BIT STRING parsed by hand:** two-line bit test vs coupling to `x509-cert`'s `KeyUsage` newtype/flagset API; same for matching semantics (absent keyUsage ⇒ usages allowed, per RFC 5280).

## Test Coverage

- **`trust.rs` unit (6):** SPKI+DER matching, garbage rejection, PEM round-trip through `from_pem`, empty/non-cert PEM errors, subject-name label, `mozilla()` bundle load (>100 anchors incl. ISRG Root X1, behind `trust-roots`).
- **`chain.rs` unit (18 total, 14 new):** anchored chain → `Trusted`; intermediate as anchor terminates path; unanchored root → `Untrusted`; incomplete chain with anchors → `Unknown`; empty store = legacy equivalence (assert-equal to `validate_chain`); `pathLenConstraint` violation detected (pathlen:0 intermediate with sub-CA below) and absence of violation on the compliant chain; issuer missing `keyCertSign` flagged; signer missing `digitalSignature`/`nonRepudiation` flagged; non-CA issuer (`cA=FALSE`) flagged; issuer without basicConstraints flagged (direct constraint check); SPKI-hash match independence.
- **Regression:** all 61 signatures-scope unit tests + 10 integration tests pass under `signatures,trust-roots`; `cargo check` (default features) unchanged.
- **Verification gate:** `cargo fmt --check` ✓; `cargo clippy --features signatures,trust-roots -- -D warnings` ✓ (only the pre-existing `fonts/predefined.rs` / `fonts/cmap.rs` errors remain — untouched files); full `cargo test --features signatures,trust-roots` 837 pass, 4 pre-existing `fonts::predefined` failures (baseline-confirmed, unrelated); `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js` ✓.

## Known Limitations / Follow-up

- `verify_link` still RSA-PKCS#1v15 only: ECDSA anchors *match* (SPKI hash), but a chain whose intermediate link uses ECDSA signatures records "unsupported signature algorithm" in `errors` and fails `chain_valid`. Typed as a diagnostic, not a panic — documented follow-up (ECDSA via p256 crate).
- Name constraints, policy constraints, EKU checking, self-issued-intermediate pathLen exemption, and AIA fetching (Phase B) not implemented — documented gaps in the module header.
- `TrustStore::from_cert_ders` silently skips unparseable entries; callers wanting strictness should pre-parse.
- Mozilla bundle is a build-time snapshot — no runtime update; hosts can inject their own store via `validate_chain_anchored` (public API).
- Verifier trust surfacing to the WASM API remains Phase E.
