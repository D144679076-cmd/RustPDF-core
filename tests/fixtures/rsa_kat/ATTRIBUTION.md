# rsa_kat fixtures

Known-answer fixtures for the RSA PKCS#1 v1.5 behaviour-pinning tests
(`tests/rsa_kat.rs` and the unit tests in `src/signatures/rsa_ops.rs`).

- `msg.bin`: fixed message written for this repository.
- `sig_sha{256,384,512}.bin`: produced with
  `openssl dgst -shaN -sign` over `msg.bin` using `../test_key.der`
  (2048-bit RSA test key, generated for this repository). PKCS#1 v1.5 is
  deterministic, so any correct implementation must reproduce these bytes.
- `spki.der`: `openssl pkey -pubout -outform DER` of `../test_key.der`.
- `spki_other.der`: SPKI of `../chain_root_key.der` (a different key, for negative tests).

All files were generated locally; same license as the repository. Test-only, no secrets.
