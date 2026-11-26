# License test keypair (TEST ONLY)

`test-ed25519.key` is the **private** half of a throw-away Ed25519 key pair used only by
unit/integration tests, the editor/SDK e2e harness and CI. It is committed on purpose and
protects nothing.

- Format: 64 hex characters (the 32-byte seed).
- Public half (embedded by `build.rs` when `PDF_CORE_LICENSE_PUBKEY` is unset):
  `e8f73b1da84debdf09a3b17c67ec0920de7dcce5fd6c307029e94a0cc1799a7d`
- Used by `src/license/test_key.rs` (same seed, checked by a unit test) and
  `packages/editor/scripts/gen-test-license.mjs`.
- Release builds MUST use a different, maintainer-held key pair
  (`keygen --generate-keypair`, then set `PDF_CORE_LICENSE_PUBKEY`). `publish.yml` fails
  without it, and `scripts/check-license-artifact.mjs` asserts the shipped WASM contains the
  release public key and no test-key material.
- This directory is excluded from the published crate (`Cargo.toml` `include`).
