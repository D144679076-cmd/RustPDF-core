# PAdES Profile Layer + DocTimeStamp — Implementation Report

**Date:** 2026-11-17
**Scope:** `signatures::pades` — Phase D of the PAdES enterprise plan (profile layer B-B/B-T/B-LT/B-LTA + DocTimeStamp)

## What Was Implemented

- **`src/signatures/pades.rs`** (new):
  - `PadesLevel` (`Bb`/`Bt`/`Blt`/`Blta`, `Default = Bb`, standard `B-B`/`B-T`/`B-LT`/`B-LTA` `Display`).
  - `detect_level(has_trusted_timestamp, has_revocation_material)` — **derived** detection: the reported level only ever claims what the signature's material proves (downgrade detection: missing/unverifiable timestamp → B-B, missing revocation material → B-T).
  - `upgrade_with_archive_timestamp` — B-LT → B-LTA only; refuses to upgrade B-B/B-T (an archive timestamp never manufactures revocation evidence).
  - `SUBFILTER_ETSI_RFC3161` — the DocTimeStamp `/SubFilter` constant.
- **`src/signatures/signer.rs`**:
  - `SignatureOptions.pades_level` — target profile with **validation, never silent sign-time downgrade**: B-T requires `tsa_url` + `transport`; B-LT/B-LTA additionally require `ltv` (typed errors otherwise). `tsa_url` set with level `Bb` keeps Phase A behaviour.
  - `add_archive_timestamp(doc_bytes, tsa_url, transport)` (public) — appends a **DocTimeStamp**: signature field with `/SubFilter /ETSI.RFC3161`, `/Contents` = the raw RFC 3161 TimeStampToken over the SHA-256 digest of the `/ByteRange` bytes (no signer key; the token *is* the signature). Auto-named fields (`ArchivalTimestamp`, `-2`, … by scanning existing AcroForm names) so repeated calls — cron-driven periodic re-timestamping — never collide. `sign_document` at B-LTA appends one automatically after the DSS step.
  - `build_timestamp_field` — DocTimeStamp field builder (invisible widget on page 1, `/ByteRange` + reserved `/Contents` placeholders reusing the existing patch machinery).
- **`src/signatures/verifier.rs`**:
  - DocTimeStamp path: `/SubFilter /ETSI.RFC3161` fields validate imprint-vs-`/ByteRange` (SHA-256/384/512 tried by length; SHA-256 is what our builder requests) + offline token integrity via `verify_timestamp_token`; TSA cert CN surfaced as `signer_name`; reported with `doc_timestamp: true`.
  - `SignatureVerification` gains `pades_level: PadesLevel` (derived via `detect_level` from `timestamp_trusted` + `revocation != Unknown`) and `doc_timestamp: bool`.
  - B-LTA upgrade pass: a DocTimeStamp entry after a signature upgrades that signature's level — only from B-LT.

## Design Decisions

- **Derived, not claimed, levels**: PAdES conformance is computed from what the file actually carries (trusted timestamp, embedded revocation material, archive timestamps). A B-T document whose token does not verify is reported B-B — "buyers see conformance, not vibes".
- **Validation over coercion at sign time**: a requested level with missing inputs is a typed error, never a silent downgrade — the caller asked for B-LTA and should know when the environment cannot deliver it.
- **DocTimeStamp = token as signature**: no separate CMS build; `/Contents` carries the RFC 3161 token directly per ETSI EN 319 142-1 Part 4. The archive timestamp is an ordinary incremental update *outside* nothing — it covers the whole current file via its own `/ByteRange`, so each new archive timestamp invalidates the previous one's whole-file coverage (expected per PAdES LTA; the verifier checks each field's own ByteRange).
- **Auto-naming** for archive timestamps enables the plan's "periodic archive timestamps appended by caller/cron" loop without caller bookkeeping.

## Test Coverage

- 3 unit tests in `pades.rs`: full detection matrix, archive-upgrade refusal below B-LT, standard `Display` names.
- 9 new integration tests in `tests/signatures.rs`:
  - `pades_b_b_round_trip_reports_baseline`, `pades_b_t_round_trip_with_tsa`, `pades_b_lt_round_trip` (fetched OCSP/CRL cached → `revocation: Good`, level B-LT), `pades_b_lta_round_trip_with_archive_timestamp` (2 entries; B-LT signature upgraded to B-LTA; DocTimeStamp `signature_valid` + `timestamp_trusted` + `covers_whole_file` + TSA CN).
  - Level validation: `pades_b_t_requires_tsa_url`, `pades_b_lt_requires_ltv`.
  - `doc_timestamp_standalone_appends_and_verifies` — double append (auto-names collide-free), 3 entries verified.
  - `doc_timestamp_imprint_mismatch_fails_closed` — tampered covered byte → DocTimeStamp reported invalid.
  - `pades_downgrade_reported_when_material_missing` — downgrade rules pinned.
- Signatures suite: 27/27 integration tests pass (18 prior + 9 new).

## Known Limitations / Follow-up

- Archive-timestamp VRI/DSS linkage: archive DocTimeStamps are plain fields, not registered in `/DSS /VRI` — acceptable (they timestamp everything, not just one signature), noted for the LTA lifecycle tooling follow-up.
- Imprint algorithm matching is by digest length (SHA-256/384/512), not by parsing the token's `hashAlgorithm` OID — a token imprinted with an exotic same-length algorithm would false-match only if the byte digests also match (practically impossible).
- Signature (not document) timestamps and B-LTA both rely on the offline token-integrity check; responder authorization remains the documented Phase B gap.
- WASM surface for `pades_level`/`add_archive_timestamp` is Phase E.

## Verification

- `cargo fmt --check` ✓
- `cargo clippy --features signatures,trust-roots -- -D warnings` ✓ (only the pre-existing `fonts/predefined.rs` + `fonts/cmap.rs` errors remain — untouched baseline files)
- `cargo test --features signatures,trust-roots` → 849 lib tests pass, 4 pre-existing `fonts::predefined` failures (baseline-confirmed, unrelated); signatures suite 27/27.
- `cargo build --target wasm32-unknown-unknown --features wasm-render-no-js` ✓
