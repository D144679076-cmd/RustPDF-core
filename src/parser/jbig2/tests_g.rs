//! Phase G tests (R5): Huffman + refinement symbol dictionaries, Huffman
//! text regions, halftone skip / combination operators and intermediate
//! text/halftone regions.
//!
//! Happy paths decode the fixtures of `tests_phase_g.rs` (built by
//! `tests/gen_jbig2_phase_g.py`, see its header for which reference decoder
//! — MuPDF/jbig2dec, pdf.js or the encoder's own model — backs each one) and
//! compare the packed page buffer exactly. Error paths mutate crafted bytes
//! and require a `PdfError`, never a panic (R1).

use super::segments::{self, read_segments};
use super::tests_phase_g::*;
use super::*;

/// Look up a fixture by name.
fn fixture(name: &str) -> &'static Fixture {
    FIXTURES
        .iter()
        .find(|f| f.0 == name)
        .unwrap_or_else(|| panic!("unknown fixture {name}"))
}

/// Decode a fixture and require the exact reference page.
fn assert_fixture(name: &str) {
    let (_, stream, expect, w, h) = fixture(name);
    let (gw, gh, buf) = decode(stream, None).expect("fixture decodes");
    assert_eq!((gw, gh), (*w, *h), "{name}: page size");
    assert_eq!(buf.as_slice(), *expect, "{name}: page bytes");
}

/// `(data_start, data_end)` of the first segment of `kind` in `stream`.
fn data_range(stream: &[u8], kind: u8) -> (usize, usize) {
    let segs = read_segments(stream, 0, stream.len(), false).expect("parse");
    let s = segs
        .iter()
        .find(|s| s.header.kind == kind)
        .unwrap_or_else(|| panic!("no segment of type {kind}"));
    (s.start, s.end)
}

macro_rules! fixture_tests {
    ($($test:ident => $name:expr),+ $(,)?) => {
        $(#[test] fn $test() { assert_fixture($name); })+
    };
}

fixture_tests! {
    symbol_dictionary_huffman_mmr_bitmap => "sd_huffman_mmr_text_arith",
    symbol_dictionary_huffman_uncompressed_with_huffman_text => "sd_huffman_raw_text_huffman",
    symbol_dictionary_refinement_aggregate => "sd_arith_refagg",
    text_region_arithmetic_refinement => "text_arith_refine",
    text_region_huffman_refinement => "text_huffman_refine",
    halftone_region_or_control => "halftone_op_or",
    halftone_region_and_default_black => "halftone_op_and_def1",
    halftone_region_xor_default_black => "halftone_op_xor_def1",
    halftone_region_xnor_default_black => "halftone_op_xnor_def1",
    halftone_region_xor_default_white => "halftone_op_xor_def0",
    halftone_region_xnor_default_white => "halftone_op_xnor_def0",
    halftone_region_skip => "halftone_skip",
    halftone_region_skip_with_and => "halftone_skip_and",
    page_composition_and => "page_op_and",
    page_composition_xor => "page_op_xor",
    page_composition_xnor => "page_op_xnor",
    intermediate_text_region_refined => "intermediate_text_refined",
    intermediate_halftone_region_refined => "intermediate_halftone_refined",
}

// --- error paths -------------------------------------------------------

/// Every strict prefix of every Phase G stream must decode to Ok or Err,
/// never panic or hang (R1).
#[test]
fn truncated_streams_never_panic() {
    for (_, stream, _, _, _) in FIXTURES {
        for cut in 0..stream.len() {
            let _ = decode(&stream[..cut], None);
        }
    }
}

/// Huffman symbol dictionary: reserved table selections are errors.
#[test]
fn symbol_dictionary_huffman_bad_table_selection() {
    let (_, stream, _, _, _) = fixture("sd_huffman_mmr_text_arith");
    let (start, _) = data_range(stream, 0);
    // SDHUFFDH = 3 is reserved (7.4.2.1.1); DH = 2 / DW = 2 select a user
    // table, but no table segment is referred to.
    for flags in [0x0001u16 | (3 << 2), 0x0001 | (2 << 2), 0x0001 | (2 << 4)] {
        let mut bad = stream.to_vec();
        bad[start..start + 2].copy_from_slice(&flags.to_be_bytes());
        assert!(
            decode(&bad, None).is_err(),
            "flags {flags:#06x} must be rejected"
        );
    }
}

/// Huffman symbol dictionary: a collective bitmap whose BMSIZE overruns the
/// segment is an error, as is a truncated header.
#[test]
fn symbol_dictionary_huffman_truncated_is_error() {
    let (_, stream, _, _, _) = fixture("sd_huffman_raw_text_huffman");
    let (start, end) = data_range(stream, 0);
    // Cut inside the Huffman-coded height-class data: the segment length
    // field still claims the full size, so the reader runs off the end.
    let mut bad = stream[..start + 12].to_vec();
    bad.extend(std::iter::repeat_n(0xff, end - start - 12));
    assert!(decode(&bad, None).is_err());
}

/// Huffman text region: SBNUMINSTANCES far larger than the data must fail
/// (the reader runs out), not loop or allocate unboundedly.
#[test]
fn text_region_huffman_instance_count_overflow_is_error() {
    let (_, stream, _, _, _) = fixture("sd_huffman_raw_text_huffman");
    let (start, _) = data_range(stream, 6);
    // region info (17) + flags (2) + huffman flags (2) -> SBNUMINSTANCES.
    let off = start + 17 + 2 + 2;
    let mut bad = stream.to_vec();
    bad[off..off + 4].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
    assert!(decode(&bad, None).is_err());
}

/// Huffman text region: a corrupted symbol-ID run-code table (35 four-bit
/// code lengths) is detected: all-ones lengths form an over-subscribed code.
#[test]
fn text_region_huffman_bad_symbol_id_table_is_error() {
    let (_, stream, _, _, _) = fixture("sd_huffman_raw_text_huffman");
    let (start, _) = data_range(stream, 6);
    let table = start + 17 + 2 + 2 + 4;
    let mut bad = stream.to_vec();
    for b in &mut bad[table..table + 17] {
        *b = 0x11; // every run code has length 1
    }
    assert!(decode(&bad, None).is_err());
}

/// Text region with an invalid Huffman table selection (flag value 3 for
/// SBHUFFFS is reserved; value 2 needs a user table that is absent).
#[test]
fn text_region_huffman_bad_table_selection() {
    let (_, stream, _, _, _) = fixture("sd_huffman_raw_text_huffman");
    let (start, _) = data_range(stream, 6);
    let off = start + 17 + 2;
    for hf in [3u16, 2u16 << 2, 2u16 << 4] {
        let mut bad = stream.to_vec();
        bad[off..off + 2].copy_from_slice(&hf.to_be_bytes());
        assert!(decode(&bad, None).is_err(), "huffman flags {hf:#06x}");
    }
}

/// Halftone region: HCOMBOP > 3 (bits 4-6 of the flags byte) is invalid.
#[test]
fn halftone_region_invalid_operator_is_error() {
    let (_, stream, _, _, _) = fixture("halftone_skip");
    let (start, _) = data_range(stream, 22);
    let flags = start + 17;
    for op in 4u8..8 {
        let mut bad = stream.to_vec();
        bad[flags] = (bad[flags] & !0x70) | (op << 4);
        assert!(decode(&bad, None).is_err(), "HCOMBOP {op}");
    }
}

/// Page composition: an external combination operator above 3 (only
/// consulted when the page allows overriding it) is invalid.
#[test]
fn page_composition_invalid_operator_is_error() {
    let (_, stream, _, _, _) = fixture("page_op_and");
    let segs = read_segments(stream, 0, stream.len(), false).expect("parse");
    let second = segs
        .iter()
        .filter(|s| s.header.kind == 38)
        .nth(1)
        .expect("second generic region");
    let mut bad = stream.to_vec();
    bad[second.start + 16] = 4; // region info: combination operator byte
    assert!(decode(&bad, None).is_err());
}

/// Page composition honours the operator-override bit: without it the page
/// default operator (OR) replaces the region's own operator.
#[test]
fn page_composition_without_override_uses_page_default() {
    let (_, stream, expect, w, h) = fixture("page_op_and");
    let segs = read_segments(stream, 0, stream.len(), false).expect("parse");
    let info = segs
        .iter()
        .find(|s| s.header.kind == 48)
        .expect("page info");
    let mut plain = stream.to_vec();
    plain[info.start + 16] &= !0x40; // clear the override flag
    let (gw, gh, buf) = decode(&plain, None).expect("decodes");
    assert_eq!((gw, gh), (*w, *h));
    assert_ne!(
        buf.as_slice(),
        *expect,
        "AND must not apply without override"
    );
}

/// An intermediate region is stored, not drawn: without a consumer the
/// page stays blank (types 4 and 20).
#[test]
fn intermediate_regions_are_not_drawn() {
    for (name, kind, refine) in [
        ("intermediate_text_refined", 4u8, 42u8),
        ("intermediate_halftone_refined", 20u8, 42u8),
    ] {
        let (_, stream, _, w, h) = fixture(name);
        let segs = read_segments(stream, 0, stream.len(), false).expect("parse");
        let mut visitor = segments::Visitor::default();
        let upto: Vec<_> = segs
            .into_iter()
            .take_while(|s| s.header.kind != refine)
            .collect();
        segments::process_segments(&upto, &mut visitor).expect("process");
        let stored = visitor
            .stored_bitmap(
                upto.iter()
                    .find(|s| s.header.kind == kind)
                    .expect("intermediate")
                    .header
                    .number,
            )
            .expect("stored under its own segment number");
        assert_eq!(stored.len() as u32, *h, "{name}: stored rows");
        assert_eq!(stored[0].len() as u32, *w, "{name}: stored width");
        assert!(visitor.buffer.iter().all(|&b| b == 0), "{name}: page drawn");
    }
}

/// A refinement region referring to an intermediate text/halftone region
/// that was never decoded is an error (missing reference bitmap).
#[test]
fn refinement_of_missing_intermediate_region_is_error() {
    let (_, stream, _, _, _) = fixture("intermediate_halftone_refined");
    let segs = read_segments(stream, 0, stream.len(), false).expect("parse");
    // Drop the intermediate halftone segment, keep the rest.
    let mut visitor = segments::Visitor::default();
    let rest: Vec<_> = segs.into_iter().filter(|s| s.header.kind != 20).collect();
    assert!(segments::process_segments(&rest, &mut visitor).is_err());
}
