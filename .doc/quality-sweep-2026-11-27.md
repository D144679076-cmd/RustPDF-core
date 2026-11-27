# Engine quality sweep (W4a) — Implementation Report

**Date:** 2026-11-27
**Scope:** clippy --all-targets, PdfError offsets, packaged-crate tests, MSRV

## What Was Implemented
- `cargo clippy --all-targets -D warnings` is clean for: no features; `render,ua,forms,signatures,search,crypto,trust-roots`; that set + `js-actions`; `--all-features`. Fixes only in test code, plus one dead test helper removed (`RenderResult::bytes`).
- `PdfError::{WriteError, InvalidStructure, LicenseRequired}` gained `offset: usize` (0 = no position). `License` already had it. `Display` unchanged.
- Tests reading `Group-3.pdf`, `Unit_1.pdf`, `vi/tieng-viet.pdf` skip when the fixture is absent; `tests/fixtures/rsa_kat/*` added to the package `include`.
- `rust-version` 1.87 -> 1.88; bundled font faces are `static` instead of `const`.

## Design Decisions
- `Display` of the three variants is not changed: their offset is always 0, and printing "at byte offset 0" adds noise; the license message is parsed by the JS SDK.
- MSRV 1.88: `cargo +1.87 check --features signatures` fails because `rsa 0.10` needs `sha2 0.11`, whose releases require rustc 1.88. Pinning `Cargo.lock` would not help consumers.
- Font faces: `const X: BundledFace = face(&STATIC_WITH_ONCELOCK, i)` is rejected before rustc 1.89; `static` has the same behaviour.

## Test Coverage
- `error::tests::positionless_variants_carry_zero_offset_and_stable_display` (happy path: offsets and Display).
- Skip paths are exercised only in the packaged crate.

## Known Limitations / Follow-up
- Lib unit tests still do not compile from the unpacked package: `src/license/test_key.rs` (TEST seed) is excluded on purpose but imported by `license/tests.rs` and others. Needs a maintainer decision.
- Key material still shipped (maintainer decision): `tests/fixtures/{test_key,chain_*_key}.der` (6 files, about 7 KB, TEST keys), public `rsa_kat` vectors; `src/signatures/cacert.pem` (195 KB) is `include_str!`-ed by `trust.rs` and must stay.
