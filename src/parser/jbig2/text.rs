//! JBIG2 text region decoding procedure (6.4, split from `symbol.rs`, R4).

use super::arith::ArithmeticDecoder;
use super::dec::{
    check_combine_op, combine_bit, ctx, decode_iaid, decode_integer, Bitmap, DecodeCtx,
};
use super::generic::{decode_refinement, AtPixel};
use super::symbol::{need_tables, TextRegionHuffmanTables};
use crate::error::{PdfError, Result};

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
