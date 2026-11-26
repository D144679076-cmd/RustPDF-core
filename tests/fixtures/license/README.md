# License test keypair (TEST ONLY)

`test-ed25519.key` is the **private** half of a throw-away Ed25519 key pair used only by
unit/integration tests, the editor/SDK e2e harness and CI. It is committed on purpose and
protects nothing.

- Format: 64 hex characters (the 32-byte seed).
- Public half: `e8f73b1da84debdf09a3b17c67ec0920de7dcce5fd6c307029e94a0cc1799a7d`
  (`src/license/test_pubkey.rs`). It is compiled only for unit tests and the non-default
  `license-test-key` feature (dev/e2e builds: `make ... LICENSE_TEST=1`); release builds never
  contain it and `scripts/check-license-artifact.mjs --release` fails if they do.
- Used by `src/license/test_key.rs` (same seed, checked by a unit test) and
  `packages/editor/scripts/gen-test-license.mjs`.
- Release keys use a different, maintainer-held pair whose PUBLIC half is committed in
  `src/license/release_pubkey.rs` (see `docs/guide/licensing.md`).
- This directory is excluded from the published crate (`Cargo.toml` `include`).
