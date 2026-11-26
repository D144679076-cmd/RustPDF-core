# rsa 0.10 upgrade — Implementation Report

**Date:** 2026-11-26
**Scope:** `signatures` feature, `rsa` dependency (RUSTSEC-2023-0071)

## What Was Implemented
- `src/signatures/rsa_ops.rs` (new): `HashAlg`, `RsaVerifyError` (Key / Signature / Mismatch), `verify_pkcs1v15(spki_der, msg, hash, sig)`, `sign_pkcs1v15_sha256(pkcs8_der, msg)`, and a private `OsBlindingRng` (rand_core 0.10 `TryRng` + `TryCryptoRng` over `getrandom` 0.2).
- All 7 former direct `rsa` call sites now call `rsa_ops`: `chain.rs` (`verify_link`), `revocation.rs` (CRL, OCSP, TST), `verifier.rs` (signer), `cms.rs` (signing). Each site keeps its previous error text / continue / false semantics.
- `Cargo.toml`: `rsa = "0.10"` (`default-features = false`, features `encoding`, `pkcs1v15`); dev-dependency `rsa = { version = "0.10", features = ["getrandom"] }`.
- `.cargo/audit.toml`: RUSTSEC-2023-0071 ignore removed.
- Tests: `tests/rsa_kat.rs`, `tests/fixtures/rsa_kat/*`, unit tests in `rsa_ops.rs`; `tests/signatures.rs` adapted to `rsa::PrivateKey` / `rsa::sha2`.

## Design Decisions
- **Default features off.** rsa 0.10's default `getrandom` feature pulls getrandom 0.4, which fails on `wasm32-unknown-unknown` unless the consumer sets `--cfg getrandom_backend="wasm_js"` (spike: compile_error). A library cannot ship that via `.cargo/config.toml`. Instead signing passes its own RNG (`RandomizedSigner::try_sign_with_rng`), built on getrandom 0.2 + `js`, which the `crypto` feature already uses. No consumer config needed. Spike: rsa 0.10 with default features off builds for wasm32; the baseline (0.9) also built for wasm32 with `--features signatures`.
- **sha2 stays at 0.10 crate-wide.** rsa 0.10 re-exports its own sha2 0.11 as `rsa::sha2`, and the RSA code uses that. This avoids bumping sha2 across PDF encryption/hashing (no behaviour risk there) and avoids a renamed duplicate dependency. Cost: sha2 0.10 and 0.11 both compile in `signatures` builds (small).
- **Blinding.** 0.9 `Signer::sign` was unblinded (the Marvin issue). 0.10 `Signer` with the `getrandom` feature would blind but needs getrandom 0.4; the explicit-RNG path gives the same effect. Output stays deterministic.
- `try_sign` instead of panicking `sign` (R1).
- Hash selection stays at each call site (OID mapping differs per site); the crypto lives in one file.
- Behavioural nit: in the CRL path a non-byte-aligned signature now returns `false` before the key is parsed; the final result is `false` either way.

## Test Coverage
- `rsa_kat::kat_sign_sha256_matches_openssl_bytes` (happy): signature bytes equal `openssl dgst -sha256 -sign` output. Identical on 0.9 and 0.10.
- `kat_verify_openssl_signatures_all_hashes` (happy): SHA-256/384/512 openssl signatures verify.
- Negatives: tampered signature, tampered message, wrong hash, different key, truncated signature (integration and `rsa_ops` unit tests); bad SPKI and garbage private key.
- Existing `tests/signatures.rs` (29 tests: round trips, chain, CRL/OCSP, TSA, PAdES) unchanged in intent and green.

## Known Limitations / Follow-up
- rsa 0.10 requires Rust 1.87 (equals our MSRV).
- `cargo audit` still reports unmaintained-crate warnings (ttf-parser, rustybuzz, bincode, paste, proc-macro-error, basic-toml); unrelated.
- Timing (release, 2048-bit, 200 iterations, key parse included): sign 2.1 ms -> 3.4 ms (about 1.6x, blinding), verify 0.21 ms -> 0.10 ms.
- Cargo.lock now lists getrandom 0.4 (only via the dev-dependency feature); it is not in any library build.
