//! 6.5 Symbol dictionary and 6.4 text region decoding — port of pdf.js
//! v3.11.174 `decodeSymbolDictionary`, `decodeTextRegion`,
//! `getSymbolDictionaryHuffmanTables` and `getTextRegionHuffmanTables`
//! from `src/core/jbig2.js` (Apache 2.0), plus the Huffman-coded
//! refinement paths of ITU-T T.88 6.4.11 / 6.5.8.2 that the reference
//! rejects (structured after jbig2dec, with spec stream positioning for
//! the refinement bitmaps).

use super::arith::ArithmeticDecoder;
use super::dec::{
    check_combine_op, combine_bit, ctx, decode_iaid, decode_integer, log2,
    read_uncompressed_bitmap, Bitmap, DecodeCtx,
};
use super::generic::{decode_bitmap, decode_refinement, AtPixel};
use super::huffman::{get_custom_huffman_table, HuffmanTable};
use crate::error::{PdfError, Result};
use std::collections::HashMap;

/// Largest symbol width/height accepted in a symbol dictionary (hostile
/// streams must not trigger huge allocations).
const MAX_SYMBOL_DIM: i32 = 1 << 16;

/// Unwrap the Huffman table set of a Huffman-coded region (R1: no `expect`).
fn need_tables<T>(tables: Option<T>) -> Result<T> {
    tables.ok_or_else(|| PdfError::filter_error(0, "JBIG2: Huffman tables missing"))
}

/// Huffman tables selected for a symbol dictionary segment
/// (reference `getSymbolDictionaryHuffmanTables` result).
pub struct SymbolDictHuffmanTables {
    pub table_delta_height: HuffmanTable,
    pub table_delta_width: HuffmanTable,
    pub table_bitmap_size: HuffmanTable,
    pub table_aggregate_instances: HuffmanTable,
}

/// Huffman tables selected for a text region segment
/// (reference `getTextRegionHuffmanTables` result).
pub struct TextRegionHuffmanTables {
    pub symbol_id_table: HuffmanTable,
    pub table_first_s: HuffmanTable,
    pub table_delta_s: HuffmanTable,
    pub table_delta_t: HuffmanTable,
    pub table_rdw: HuffmanTable,
    pub table_rdh: HuffmanTable,
    pub table_rdx: HuffmanTable,
    pub table_rdy: HuffmanTable,
    pub table_rsize: HuffmanTable,
}

impl TextRegionHuffmanTables {
    /// Fixed table set for an aggregate glyph inside a symbol dictionary
    /// (6.5.8.2.3, reference `jbig2_symbol_dict.c` `tparams`): B.6/B.8/B.11
    /// for FS/DS/DT, B.15 for RDW/RDH/RDX/RDY and B.1 for RSIZE.
    ///
    /// # Errors
    /// A missing standard table (never for B.1/B.6/B.8/B.11/B.15).
    pub fn aggregate_defaults(symbol_id_table: HuffmanTable) -> Result<Self> {
        Ok(TextRegionHuffmanTables {
            symbol_id_table,
            table_first_s: HuffmanTable::standard(6)?,
            table_delta_s: HuffmanTable::standard(8)?,
            table_delta_t: HuffmanTable::standard(11)?,
            table_rdw: HuffmanTable::standard(15)?,
            table_rdh: HuffmanTable::standard(15)?,
            table_rdx: HuffmanTable::standard(15)?,
            table_rdy: HuffmanTable::standard(15)?,
            table_rsize: HuffmanTable::standard(1)?,
        })
    }
}

/// 7.4.2.1.6 Symbol dictionary Huffman table selection.
///
/// # Errors
/// Invalid selectors or a missing custom table among `referred_to`.
pub fn get_symbol_dictionary_huffman_tables(
    huffman_dh: u8,
    huffman_dw: u8,
    bitmap_size_selector: bool,
    aggregation_instances_selector: bool,
    referred_to: &[u32],
    custom_tables: &HashMap<u32, HuffmanTable>,
) -> Result<SymbolDictHuffmanTables> {
    let mut custom_index = 0usize;
    let table_delta_height = match huffman_dh {
        0 | 1 => HuffmanTable::standard(huffman_dh as usize + 4)?,
        3 => {
            let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
            custom_index += 1;
            t.clone()
        }
        _ => {
            return Err(PdfError::filter_error(
                0,
                "JBIG2: invalid Huffman DH selector",
            ))
        }
    };
    let table_delta_width = match huffman_dw {
        0 | 1 => HuffmanTable::standard(huffman_dw as usize + 2)?,
        3 => {
            let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
            custom_index += 1;
            t.clone()
        }
        _ => {
            return Err(PdfError::filter_error(
                0,
                "JBIG2: invalid Huffman DW selector",
            ))
        }
    };
    let table_bitmap_size = if bitmap_size_selector {
        let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
        custom_index += 1;
        t.clone()
    } else {
        HuffmanTable::standard(1)? // standard table B.1
    };
    let table_aggregate_instances = if aggregation_instances_selector {
        let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
        t.clone()
    } else {
        HuffmanTable::standard(1)?
    };
    Ok(SymbolDictHuffmanTables {
        table_delta_height,
        table_delta_width,
        table_bitmap_size,
        table_aggregate_instances,
    })
}

/// 7.4.3.1.7 Symbol ID Huffman table decoding: code lengths for the
/// RUNCODEs 0..=34, then the table itself; the stream is byte-aligned
/// afterwards.
///
/// # Errors
/// Invalid run-code lengths or a truncated stream.
pub fn decode_symbol_id_huffman_table(
    reader: &mut super::dec::Reader<'_>,
    number_of_symbols: usize,
) -> Result<HuffmanTable> {
    // Symbol ID Huffman table decoding: code lengths for RUNCODEs 0..=34.
    let mut run_codes: Vec<super::huffman::Line> = Vec::with_capacity(35);
    for i in 0..=34u32 {
        let code_length = reader.read_bits(4)? as u8;
        run_codes.push(super::huffman::Line::range(
            i as i64,
            code_length,
            0,
            0,
            false,
        ));
    }
    let run_codes_table = HuffmanTable::new(run_codes.clone(), false)?;

    // Interpret the RUNCODE codes and the additional bits (if any).
    let mut codes: Vec<super::huffman::Line> = Vec::new();
    let mut i = 0usize;
    while i < number_of_symbols {
        let code_length = run_codes_table.decode(reader)?.ok_or_else(|| {
            PdfError::filter_error(reader.position, "JBIG2: OOB in run-code table")
        })?;
        if code_length >= 32 {
            let (number_of_repeats, repeated_length): (u32, u8) = match code_length {
                32 => {
                    if i == 0 {
                        return Err(PdfError::filter_error(
                            reader.position,
                            "JBIG2: no previous value in symbol ID table",
                        ));
                    }
                    (reader.read_bits(2)? + 3, codes[i - 1].prefix_length)
                }
                33 => (reader.read_bits(3)? + 3, 0),
                34 => (reader.read_bits(7)? + 11, 0),
                _ => {
                    return Err(PdfError::filter_error(
                        reader.position,
                        "JBIG2: invalid code length in symbol ID table",
                    ))
                }
            };
            for _ in 0..number_of_repeats {
                codes.push(super::huffman::Line::range(
                    i as i64,
                    repeated_length,
                    0,
                    0,
                    false,
                ));
                i += 1;
            }
        } else {
            codes.push(super::huffman::Line::range(
                i as i64,
                code_length as u8,
                0,
                0,
                false,
            ));
            i += 1;
        }
    }
    reader.byte_align();
    HuffmanTable::new(codes, false)
}

/// 7.4.3.1.6 Text region segment Huffman table selection.
///
/// `huffman_flags` is the raw 16-bit field of 7.4.3.1.2. The refinement
/// tables (RDW/RDH/RDX/RDY/RSIZE) are selected unconditionally when the
/// segment is Huffman-coded, matching jbig2dec: selectors 0/1 pick
/// B.14/B.15 for the RD deltas, 2 is invalid, 3 a custom table; RSIZE
/// selector 0 picks B.1, 1 a custom table. Custom tables are consumed in
/// the order FS, DS, DT, RDW, RDH, RDX, RDY, RSIZE.
///
/// # Errors
/// Invalid selectors or a missing custom table among `referred_to`.
pub fn get_text_region_huffman_tables(
    huffman_flags: u16,
    referred_to: &[u32],
    custom_tables: &HashMap<u32, HuffmanTable>,
    number_of_symbols: usize,
    reader: &mut super::dec::Reader<'_>,
) -> Result<TextRegionHuffmanTables> {
    let symbol_id_table = decode_symbol_id_huffman_table(reader, number_of_symbols)?;

    let mut custom_index = 0usize;
    let table_first_s = match huffman_flags & 3 {
        0 | 1 => HuffmanTable::standard((huffman_flags & 3) as usize + 6)?,
        3 => {
            let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
            custom_index += 1;
            t.clone()
        }
        _ => {
            return Err(PdfError::filter_error(
                0,
                "JBIG2: invalid Huffman FS selector",
            ))
        }
    };
    let table_delta_s = match (huffman_flags >> 2) & 3 {
        0..=2 => HuffmanTable::standard(((huffman_flags >> 2) & 3) as usize + 8)?,
        3 => {
            let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
            custom_index += 1;
            t.clone()
        }
        _ => {
            return Err(PdfError::filter_error(
                0,
                "JBIG2: invalid Huffman DS selector",
            ))
        }
    };
    let table_delta_t = match (huffman_flags >> 4) & 3 {
        0..=2 => HuffmanTable::standard(((huffman_flags >> 4) & 3) as usize + 11)?,
        3 => {
            let t = get_custom_huffman_table(custom_index, referred_to, custom_tables)?;
            custom_index += 1;
            t.clone()
        }
        _ => {
            return Err(PdfError::filter_error(
                0,
                "JBIG2: invalid Huffman DT selector",
            ))
        }
    };
    // RDW (bits 6-7), RDH (8-9), RDX (10-11), RDY (12-13).
    let table_rdw = select_refinement_table(
        (huffman_flags >> 6) & 3,
        &mut custom_index,
        referred_to,
        custom_tables,
    )?;
    let table_rdh = select_refinement_table(
        (huffman_flags >> 8) & 3,
        &mut custom_index,
        referred_to,
        custom_tables,
    )?;
    let table_rdx = select_refinement_table(
        (huffman_flags >> 10) & 3,
        &mut custom_index,
        referred_to,
        custom_tables,
    )?;
    let table_rdy = select_refinement_table(
        (huffman_flags >> 12) & 3,
        &mut custom_index,
        referred_to,
        custom_tables,
    )?;
    let table_rsize = if huffman_flags & 0x4000 == 0 {
        HuffmanTable::standard(1)?
    } else {
        get_custom_huffman_table(custom_index, referred_to, custom_tables)?.clone()
    };
    Ok(TextRegionHuffmanTables {
        symbol_id_table,
        table_first_s,
        table_delta_s,
        table_delta_t,
        table_rdw,
        table_rdh,
        table_rdx,
        table_rdy,
        table_rsize,
    })
}

/// 7.4.3.1.6 refinement-table selector (RDW/RDH/RDX/RDY): 0 → B.14,
/// 1 → B.15, 3 → the next custom table, 2 invalid.
///
/// # Errors
/// Selector 2 or a missing custom table.
fn select_refinement_table(
    selector: u16,
    custom_index: &mut usize,
    referred_to: &[u32],
    custom_tables: &HashMap<u32, HuffmanTable>,
) -> Result<HuffmanTable> {
    match selector {
        0 | 1 => HuffmanTable::standard(selector as usize + 14),
        3 => {
            let t = get_custom_huffman_table(*custom_index, referred_to, custom_tables)?;
            *custom_index += 1;
            Ok(t.clone())
        }
        _ => Err(PdfError::filter_error(
            0,
            "JBIG2: invalid Huffman refinement table selector",
        )),
    }
}

/// 6.5 Decoding the symbol dictionary (reference `decodeSymbolDictionary`).
#[allow(clippy::too_many_lines)]
#[allow(clippy::too_many_arguments)]
pub fn decode_symbol_dictionary(
    huffman: bool,
    refinement: bool,
    symbols: &[Bitmap],
    number_of_new_symbols: u32,
    number_of_exported_symbols: u32,
    huffman_tables: Option<&SymbolDictHuffmanTables>,
    template_index: u8,
    at: &[AtPixel],
    refinement_template_index: u8,
    refinement_at: &[AtPixel],
    cx: &mut DecodeCtx<'_>,
) -> Result<Vec<Bitmap>> {
    let _ = number_of_exported_symbols;

    // 6.5.8.2.2 fixed table selection for single-instance Huffman
    // refinement: RDX/RDY use B.15, BMSIZE uses B.1.
    let refinement_tables: Option<(HuffmanTable, HuffmanTable, HuffmanTable)> =
        if huffman && refinement {
            Some((
                HuffmanTable::standard(15)?,
                HuffmanTable::standard(15)?,
                HuffmanTable::standard(1)?,
            ))
        } else {
            None
        };

    let mut new_symbols: Vec<Bitmap> = Vec::new();
    let mut current_height: i32 = 0;
    let mut symbol_code_length = log2(symbols.len() + number_of_new_symbols as usize);

    let mut symbol_widths: Vec<u32> = Vec::new();
    if huffman {
        // 6.5.8.2.3
        symbol_code_length = symbol_code_length.max(1);
    }

    let mut decoded_symbols: u64 = 0;
    while (new_symbols.len() as u32) < number_of_new_symbols {
        let delta_height = if huffman {
            let tables = need_tables(huffman_tables)?;
            let r = cx.reader_mut()?;
            match tables.table_delta_height.decode(r)? {
                Some(v) => v as i32,
                None => 0, // B.1 has no OOB line; reference decodes a value
            }
        } else {
            decode_integer(&mut cx.cache, ctx::IADH, &mut cx.decoder) // 6.5.6
                .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IADH overflow"))?
        };
        current_height = current_height.wrapping_add(delta_height);
        if !(0..=MAX_SYMBOL_DIM).contains(&current_height) {
            return Err(PdfError::filter_error(0, "JBIG2: symbol height out of range"));
        }
        let mut current_width: i32 = 0;
        let mut total_width: u32 = 0;
        let first_symbol = symbol_widths.len();

        loop {
            let delta_width = if huffman {
                let tables = need_tables(huffman_tables)?;
                let r = cx.reader_mut()?;
                match tables.table_delta_width.decode(r)? {
                    Some(v) => v as i32,
                    None => break, // OOB
                }
            } else {
                match decode_integer(&mut cx.cache, ctx::IADW, &mut cx.decoder) {
                    // 6.5.7
                    Some(v) => v,
                    None => break, // OOB
                }
            };
            current_width = current_width.wrapping_add(delta_width);
            if !(0..=MAX_SYMBOL_DIM).contains(&current_width) {
                return Err(PdfError::filter_error(0, "JBIG2: symbol width out of range"));
            }
            decoded_symbols += 1;
            if decoded_symbols > u64::from(number_of_new_symbols) {
                return Err(PdfError::filter_error(
                    0,
                    "JBIG2: more symbols than SDNUMNEWSYMS (missing OOB)",
                ));
            }
            total_width = total_width.saturating_add(current_width as u32);

            if refinement {
                // 6.5.8.2 Refinement/aggregate-coded symbol bitmap
                let number_of_instances = if huffman {
                    let tables = huffman_tables.ok_or_else(|| {
                        PdfError::filter_error(0, "JBIG2: Huffman tables missing")
                    })?;
                    let r = cx.reader_mut()?;
                    tables.table_aggregate_instances.decode(r)?.ok_or_else(|| {
                        PdfError::filter_error(r.position, "JBIG2: OOB in aggregate instances")
                    })? as i32
                } else {
                    decode_integer(&mut cx.cache, ctx::IAAI, &mut cx.decoder) // 6.5.8.2.1
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IAAI overflow"))?
                };
                if number_of_instances <= 0 {
                    return Err(PdfError::filter_error(
                        0,
                        "JBIG2: invalid number of symbols in aggregate glyph",
                    ));
                }
                if number_of_instances > 1 {
                    let combined: Vec<Bitmap> =
                        symbols.iter().chain(new_symbols.iter()).cloned().collect();
                    // 6.5.8.2.3: the aggregate is coded as a text region;
                    // its symbol-ID table comes from this stream (the
                    // reference restarts the Huffman state at offset 0,
                    // which loses stream continuity — we keep it).
                    let aggregate_tables;
                    let tables_ref: Option<&TextRegionHuffmanTables> = if huffman {
                        let symbol_id_table =
                            decode_symbol_id_huffman_table(cx.reader_mut()?, combined.len())?;
                        aggregate_tables =
                            TextRegionHuffmanTables::aggregate_defaults(symbol_id_table)?;
                        Some(&aggregate_tables)
                    } else {
                        None
                    };
                    let bitmap = decode_text_region(
                        huffman,
                        true,
                        current_width as u32,
                        current_height as u32,
                        0,
                        number_of_instances as u32,
                        1, // strip size (SBSTRIPS = 1)
                        &combined,
                        symbol_code_length,
                        false, // transposed
                        0,     // ds offset
                        1,     // top left 7.4.3.1.1
                        0,     // OR operator
                        tables_ref,
                        refinement_template_index,
                        refinement_at,
                        0, // log strip size
                        cx,
                    )?;
                    new_symbols.push(bitmap);
                } else if huffman {
                    // 6.5.8.2.2 (2..5): ID as raw bits, RDX/RDY via B.15,
                    // BMSIZE via B.1, then byte-align the stream.
                    let (table_rdx, table_rdy, table_bmsize) = refinement_tables
                        .as_ref()
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: tables missing"))?;
                    let (sid, rdx, rdy, blob) = {
                        let r = cx.reader_mut()?;
                        let sid = r.read_bits(symbol_code_length)? as usize;
                        let rdx = table_rdx.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDX")
                        })? as i32;
                        let rdy = table_rdy.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDY")
                        })? as i32;
                        let bmsize = table_bmsize.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in BMSIZE")
                        })? as usize;
                        r.byte_align();
                        let start = r.position;
                        let end = start.checked_add(bmsize).ok_or_else(|| {
                            PdfError::filter_error(start, "JBIG2: refinement window overflow")
                        })?;
                        if end > r.end {
                            return Err(PdfError::filter_error(
                                start,
                                "JBIG2: refinement window past end of data",
                            ));
                        }
                        // Reader positions are absolute in the segment data;
                        // index the same full slice (`r.data`), not the
                        // content-relative `cx.data` window.
                        (sid, rdx, rdy, (r.data, start, end))
                    };
                    let total = symbols.len() + new_symbols.len();
                    if sid >= total {
                        return Err(PdfError::filter_error(
                            0,
                            format!("JBIG2: refinement references unknown symbol {sid}"),
                        ));
                    }
                    let symbol = if sid < symbols.len() {
                        &symbols[sid]
                    } else {
                        &new_symbols[sid - symbols.len()]
                    };
                    // 6.5.8.2.2 (6): a fresh MQ decoder over the
                    // BMSIZE-byte window (spec positioning; the reference
                    // decodes from the stream start instead).
                    let (slice, start, end) = blob;
                    let mut blob_decoder = ArithmeticDecoder::new(slice, start, end);
                    let bitmap = decode_refinement(
                        current_width as u32,
                        current_height as u32,
                        refinement_template_index,
                        symbol,
                        rdx,
                        rdy,
                        false,
                        refinement_at,
                        &mut blob_decoder,
                        &mut cx.cache,
                    )?;
                    // 6.5.8.2.2 (7)
                    let r = cx.reader_mut()?;
                    r.position = end;
                    new_symbols.push(bitmap);
                } else {
                    let symbol_id = decode_iaid(&mut cx.cache, &mut cx.decoder, symbol_code_length);
                    let rdx = decode_integer(&mut cx.cache, ctx::IARDX, &mut cx.decoder) // 6.4.11.3
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDX overflow"))?;
                    let rdy = decode_integer(&mut cx.cache, ctx::IARDY, &mut cx.decoder) // 6.4.11.4
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDY overflow"))?;
                    let sid = symbol_id as usize;
                    if sid >= symbols.len() + new_symbols.len() {
                        return Err(PdfError::filter_error(
                            0,
                            format!("JBIG2: refinement references unknown symbol {sid}"),
                        ));
                    }
                    let symbol = if sid < symbols.len() {
                        &symbols[sid]
                    } else {
                        &new_symbols[sid - symbols.len()]
                    };
                    let bitmap = decode_refinement(
                        current_width as u32,
                        current_height as u32,
                        refinement_template_index,
                        symbol,
                        rdx,
                        rdy,
                        false,
                        refinement_at,
                        &mut cx.decoder,
                        &mut cx.cache,
                    )?;
                    new_symbols.push(bitmap);
                }
            } else if huffman {
                // Store only symbol width; decode a collective bitmap when
                // the height class is done.
                symbol_widths.push(current_width as u32);
            } else {
                // 6.5.8.1 Direct-coded symbol bitmap
                let bitmap = decode_bitmap(
                    false,
                    current_width as u32,
                    current_height as u32,
                    template_index,
                    false,
                    at,
                    &mut cx.decoder,
                    &mut cx.cache,
                    &[],
                    None,
                )?;
                new_symbols.push(bitmap);
            }
        }

        if huffman && !refinement {
            // 6.5.9 Height class collective bitmap
            let tables = need_tables(huffman_tables)?;
            let r = cx.reader_mut()?;
            let bitmap_size = tables
                .table_bitmap_size
                .decode(r)?
                .ok_or_else(|| PdfError::filter_error(r.position, "JBIG2: OOB in bitmap size"))?;
            r.byte_align();
            let collective_bitmap: Bitmap = if bitmap_size == 0 {
                // Uncompressed collective bitmap
                read_uncompressed_bitmap(r, total_width, current_height.max(0) as u32)?
            } else {
                // MMR collective bitmap over a bounded window.
                let bitmap_end = r.position + bitmap_size as usize;
                if bitmap_end > r.end {
                    return Err(PdfError::filter_error(
                        r.position,
                        "JBIG2: collective bitmap window past end of data",
                    ));
                }
                let window = &r.data[r.position..bitmap_end];
                let (bm, _consumed) = super::dec::decode_mmr_bitmap(
                    window,
                    total_width,
                    current_height.max(0) as u32,
                    false,
                )?;
                r.position = bitmap_end;
                bm
            };
            let number_of_symbols_decoded = symbol_widths.len();
            if first_symbol == number_of_symbols_decoded - 1 {
                // collectiveBitmap is a single symbol.
                new_symbols.push(collective_bitmap);
            } else {
                // Divide collectiveBitmap into symbols.
                let mut x_min = 0usize;
                for sw in &symbol_widths[first_symbol..] {
                    let x_max = x_min + *sw as usize;
                    let mut symbol_bitmap: Bitmap =
                        Vec::with_capacity(current_height.max(0) as usize);
                    for row in &collective_bitmap {
                        symbol_bitmap.push(row[x_min..x_max.min(row.len())].to_vec());
                    }
                    new_symbols.push(symbol_bitmap);
                    x_min = x_max;
                }
            }
            symbol_widths.clear();
        }
    }

    // 6.5.10 Exported symbols
    let total_symbols_length = symbols.len() + number_of_new_symbols as usize;
    let mut flags: Vec<bool> = Vec::with_capacity(total_symbols_length);
    let mut current_flag = false;
    // Standard table B.1 for Huffman export runs.
    let table_b1 = HuffmanTable::standard(1)?;
    while flags.len() < total_symbols_length {
        let run_length: i64 = if huffman {
            let r = cx.reader_mut()?;
            table_b1.decode(r)?.unwrap_or(0)
        } else {
            decode_integer(&mut cx.cache, ctx::IAEX, &mut cx.decoder).unwrap_or(0) as i64
        };
        let remaining = total_symbols_length - flags.len();
        for _ in 0..run_length.min(remaining as i64) {
            flags.push(current_flag);
        }
        current_flag = !current_flag;
    }
    let mut exported_symbols: Vec<Bitmap> = Vec::new();
    for (i, flag) in flags.iter().enumerate().take(symbols.len()) {
        if *flag {
            exported_symbols.push(symbols[i].clone());
        }
    }
    for (j, flag) in flags.iter().enumerate().skip(symbols.len()) {
        if *flag {
            exported_symbols.push(new_symbols[j - symbols.len()].clone());
        }
    }
    Ok(exported_symbols)
}

/// 6.4 Decoding a text region (reference `decodeTextRegion`).
///
/// `combination_operator`: 0 = OR, 1 = AND, 2 = XOR, 3 = XNOR. `reference_corner`
/// bit 0 selects the symbol's top (1) or bottom (0), bit 1 its right (1) /
/// left (0) origin.
#[allow(clippy::too_many_lines)]
#[allow(clippy::too_many_arguments)]
pub fn decode_text_region(
    huffman: bool,
    refinement: bool,
    width: u32,
    height: u32,
    default_pixel_value: u8,
    number_of_symbol_instances: u32,
    strip_size: u32,
    input_symbols: &[Bitmap],
    symbol_code_length: u32,
    transposed: bool,
    ds_offset: i32,
    reference_corner: u8,
    combination_operator: u8,
    huffman_tables: Option<&TextRegionHuffmanTables>,
    refinement_template_index: u8,
    refinement_at: &[AtPixel],
    log_strip_size: u32,
    cx: &mut DecodeCtx<'_>,
) -> Result<Bitmap> {
    check_combine_op(combination_operator)?;

    // Prepare bitmap
    let mut bitmap: Bitmap = Vec::with_capacity(height as usize);
    for _ in 0..height {
        bitmap.push(vec![default_pixel_value; width as usize]);
    }

    let mut strip_t: i32 = -if huffman {
        let tables = need_tables(huffman_tables)?;
        let r = cx.reader_mut()?;
        tables
            .table_delta_t
            .decode(r)?
            .ok_or_else(|| PdfError::filter_error(r.position, "JBIG2: OOB in delta T"))?
            as i32
    } else {
        decode_integer(&mut cx.cache, ctx::IADT, &mut cx.decoder) // 6.4.6
            .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IADT overflow"))?
    };
    let mut first_s: i32 = 0;
    let mut i: u32 = 0;
    let mut owned_symbols: Vec<Bitmap> = Vec::new();
    while i < number_of_symbol_instances {
        let delta_t = if huffman {
            let tables = need_tables(huffman_tables)?;
            let r = cx.reader_mut()?;
            tables
                .table_delta_t
                .decode(r)?
                .ok_or_else(|| PdfError::filter_error(r.position, "JBIG2: OOB in delta T"))?
                as i32
        } else {
            decode_integer(&mut cx.cache, ctx::IADT, &mut cx.decoder)
                .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IADT overflow"))?
        };
        strip_t = strip_t.wrapping_add(delta_t);

        let delta_first_s = if huffman {
            let tables = need_tables(huffman_tables)?;
            let r = cx.reader_mut()?;
            tables
                .table_first_s
                .decode(r)?
                .ok_or_else(|| PdfError::filter_error(r.position, "JBIG2: OOB in first S"))?
                as i32
        } else {
            decode_integer(&mut cx.cache, ctx::IAFS, &mut cx.decoder) // 6.4.7
                .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IAFS overflow"))?
        };
        first_s = first_s.wrapping_add(delta_first_s);
        let mut current_s = first_s;

        loop {
            let mut current_t: i32 = 0; // 6.4.9
            if strip_size > 1 {
                current_t = if huffman {
                    let r = cx.reader_mut()?;
                    r.read_bits(log_strip_size)? as i32
                } else {
                    decode_integer(&mut cx.cache, ctx::IAIT, &mut cx.decoder)
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IAIT overflow"))?
                };
            }
            let t = (strip_size as i64 * strip_t as i64 + current_t as i64) as i32;
            let symbol_id: u32 = if huffman {
                let tables = need_tables(huffman_tables)?;
                let r = cx.reader_mut()?;
                tables
                    .symbol_id_table
                    .decode(r)?
                    .ok_or_else(|| PdfError::filter_error(r.position, "JBIG2: OOB symbol id"))?
                    as u32
            } else {
                decode_iaid(&mut cx.cache, &mut cx.decoder, symbol_code_length)
            };
            let apply_refinement = refinement
                && (if huffman {
                    // 6.4.11 (2): RI is a raw one-bit read on Huffman streams.
                    let r = cx.reader_mut()?;
                    r.read_bits(1)? != 0
                } else {
                    decode_integer(&mut cx.cache, ctx::IARI, &mut cx.decoder)
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARI overflow"))?
                        != 0
                });

            let sid = symbol_id as usize;
            if sid >= input_symbols.len() {
                return Err(PdfError::filter_error(
                    0,
                    format!("JBIG2: symbol id {symbol_id} out of range"),
                ));
            }
            let mut symbol_bitmap: &Bitmap = &input_symbols[sid];
            let mut symbol_width = symbol_bitmap.first().map_or(0, Vec::len) as i32;
            let mut symbol_height = symbol_bitmap.len() as i32;
            if apply_refinement {
                // 6.4.11 (1..4): arithmetic integers — or, on Huffman
                // streams, RDW/RDH/RDX/RDY from the selected tables, then
                // BMSIZE and a byte-aligned fresh MQ window (spec
                // positioning; the reference decodes from the region
                // start instead).
                let ((rdw, rdh, rdx, rdy), window) = if huffman {
                    let tables = huffman_tables.ok_or_else(|| {
                        PdfError::filter_error(0, "JBIG2: Huffman tables missing")
                    })?;
                    let r = cx.reader_mut()?;
                    let rdw =
                        tables.table_rdw.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDW")
                        })? as i32;
                    let rdh =
                        tables.table_rdh.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDH")
                        })? as i32;
                    let rdx =
                        tables.table_rdx.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDX")
                        })? as i32;
                    let rdy =
                        tables.table_rdy.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RDY")
                        })? as i32;
                    let bmsize =
                        tables.table_rsize.decode(r)?.ok_or_else(|| {
                            PdfError::filter_error(r.position, "JBIG2: OOB in RSIZE")
                        })? as usize;
                    r.byte_align();
                    let start = r.position;
                    let end = start.checked_add(bmsize).ok_or_else(|| {
                        PdfError::filter_error(start, "JBIG2: refinement window overflow")
                    })?;
                    if end > r.end {
                        return Err(PdfError::filter_error(
                            start,
                            "JBIG2: refinement window past end of data",
                        ));
                    }
                    // Reader positions are absolute in the segment data;
                    // index the same full slice (`r.data`), not the
                    // content-relative `cx.data` window.
                    ((rdw, rdh, rdx, rdy), Some((r.data, start, end)))
                } else {
                    let rdw = decode_integer(&mut cx.cache, ctx::IARDW, &mut cx.decoder) // 6.4.11.1
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDW overflow"))?;
                    let rdh = decode_integer(&mut cx.cache, ctx::IARDH, &mut cx.decoder) // 6.4.11.2
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDH overflow"))?;
                    let rdx = decode_integer(&mut cx.cache, ctx::IARDX, &mut cx.decoder)
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDX overflow"))?;
                    let rdy = decode_integer(&mut cx.cache, ctx::IARDY, &mut cx.decoder)
                        .ok_or_else(|| PdfError::filter_error(0, "JBIG2: IARDY overflow"))?;
                    ((rdw, rdh, rdx, rdy), None)
                };
                symbol_width += rdw;
                symbol_height += rdh;
                let refined = if let Some((slice, start, end)) = window {
                    let mut blob_decoder = ArithmeticDecoder::new(slice, start, end);
                    let out = decode_refinement(
                        symbol_width.max(0) as u32,
                        symbol_height.max(0) as u32,
                        refinement_template_index,
                        symbol_bitmap,
                        (rdw >> 1) + rdx,
                        (rdh >> 1) + rdy,
                        false,
                        refinement_at,
                        &mut blob_decoder,
                        &mut cx.cache,
                    )?;
                    let r = cx.reader_mut()?;
                    r.position = end;
                    out
                } else {
                    decode_refinement(
                        symbol_width.max(0) as u32,
                        symbol_height.max(0) as u32,
                        refinement_template_index,
                        symbol_bitmap,
                        (rdw >> 1) + rdx,
                        (rdh >> 1) + rdy,
                        false,
                        refinement_at,
                        &mut cx.decoder,
                        &mut cx.cache,
                    )?
                };
                owned_symbols.push(refined);
                symbol_bitmap = match owned_symbols.last() {
                    Some(b) => b,
                    None => {
                        return Err(PdfError::filter_error(
                            0,
                            "JBIG2: refinement produced no bitmap",
                        ))
                    }
                };
            }

            let offset_t = t - if reference_corner & 1 != 0 {
                0
            } else {
                symbol_height - 1
            };
            let offset_s = current_s
                - if reference_corner & 2 != 0 {
                    symbol_width - 1
                } else {
                    0
                };

            if transposed {
                // Place Symbol Bitmap from T1,S1
                for s2 in 0..symbol_height {
                    let row_idx = offset_s + s2;
                    if row_idx < 0 || row_idx >= height as i32 {
                        continue;
                    }
                    if symbol_bitmap.get(s2 as usize).map_or(0, Vec::len) == 0 {
                        continue;
                    }
                    let max_width = (width as i32 - offset_t).min(symbol_width);
                    for t2 in 0..max_width {
                        let col = offset_t + t2;
                        if col < 0 || col >= width as i32 {
                            continue; // outside region — JS drops OOB writes
                        }
                        let sv = symbol_bitmap[s2 as usize][t2 as usize];
                        let cell = &mut bitmap[row_idx as usize][col as usize];
                        *cell = combine_bit(combination_operator, *cell, sv);
                    }
                }
                current_s = current_s.wrapping_add(symbol_height).wrapping_sub(1);
            } else {
                for t2 in 0..symbol_height {
                    let row_idx = offset_t + t2;
                    if row_idx < 0 || row_idx >= height as i32 {
                        continue;
                    }
                    if symbol_bitmap.get(t2 as usize).map_or(0, Vec::len) == 0 {
                        continue;
                    }
                    for s2 in 0..symbol_width {
                        let col = offset_s + s2;
                        if col < 0 || col >= width as i32 {
                            continue;
                        }
                        let sv = symbol_bitmap[t2 as usize][s2 as usize];
                        let cell = &mut bitmap[row_idx as usize][col as usize];
                        *cell = combine_bit(combination_operator, *cell, sv);
                    }
                }
                current_s = current_s.wrapping_add(symbol_width).wrapping_sub(1);
            }
            i += 1;

            let delta_s = if huffman {
                let tables = need_tables(huffman_tables)?;
                let r = cx.reader_mut()?;
                match tables.table_delta_s.decode(r)? {
                    Some(v) => v as i32,
                    None => break, // OOB — end of strip
                }
            } else {
                match decode_integer(&mut cx.cache, ctx::IADS, &mut cx.decoder) {
                    // 6.4.8
                    Some(v) => v,
                    None => break, // OOB
                }
            };
            current_s = current_s.wrapping_add(delta_s).wrapping_add(ds_offset);
        }
    }
    Ok(bitmap)
}
