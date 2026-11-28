//! JBIG2 segment-processing visitor: page state, the symbol / pattern /
//! custom-table stores and region composition (split from `segments.rs`,
//! R4). Port of pdf.js `SimpleSegmentVisitor`.

use super::dec::{check_combine_op, combine_bit, Bitmap, DecodeCtx};
use super::huffman::HuffmanTable;
use super::segments::RegionInfo;
use crate::error::{PdfError, Result};
use std::collections::HashMap;

/// 7.4.9 Page information segment.
#[derive(Debug, Clone, Copy)]
pub struct PageInfo {
    pub width: u32,
    /// `None` when the height field is 0xffffffff (unknown).
    pub height: Option<u32>,
    pub lossless: bool,
    pub refinement: bool,
    pub default_pixel_value: u8,
    pub combination_operator: u8,
    pub requires_buffer: bool,
    pub combination_operator_override: bool,
}

/// Segment-processing visitor (reference `SimpleSegmentVisitor`): page
/// state plus the symbol/pattern/custom-table stores shared across
/// segments.
#[derive(Default)]
pub struct Visitor {
    pub page_info: Option<PageInfo>,
    /// Packed 1-bpp page buffer (rowSize = (width + 7) >> 3; 1 = black).
    pub buffer: Vec<u8>,
    pub page_width: u32,
    pub page_height: u32,
    pub(super) symbols: HashMap<u32, Vec<Bitmap>>,
    pub(super) patterns: HashMap<u32, Vec<Bitmap>>,
    pub(super) custom_tables: HashMap<u32, HuffmanTable>,
    /// Intermediate region bitmaps (7.4.5.3 generic region type 36,
    /// 7.4.7 refinement type 40), keyed by segment number — consumed by
    /// later standalone refinement segments (7.4.7).
    pub(super) stored: HashMap<u32, Bitmap>,
}

impl Visitor {
    /// 7.4.9 `onPageInformation`: allocate the packed page buffer.
    pub fn on_page_information(&mut self, info: PageInfo) {
        self.page_info = Some(info);
        self.page_width = info.width;
        self.page_height = info.height.unwrap_or(0);
        let row_size = ((info.width + 7) >> 3) as usize;
        let len = row_size * self.page_height as usize;
        self.buffer.clear();
        self.buffer.resize(
            len,
            if info.default_pixel_value != 0 {
                0xff
            } else {
                0x00
            },
        );
    }

    /// Store an intermediate region bitmap under its segment number
    /// (7.4.5.3 / 7.4.7), for later consumption by refinement segments.
    pub fn store_bitmap(&mut self, segment_number: u32, bitmap: Bitmap) {
        self.stored.insert(segment_number, bitmap);
    }

    /// Look up a previously stored intermediate region bitmap.
    pub fn stored_bitmap(&self, segment_number: u32) -> Option<&Bitmap> {
        self.stored.get(&segment_number)
    }

    /// Compose a decoded region bitmap onto the packed page buffer
    /// (reference `drawBitmap`, plus the full-operator semantics of
    /// `jbig2_image_compose`). Out-of-page pixels are dropped, matching
    /// the reference's silent `Uint8ClampedArray` OOB semantics.
    ///
    /// All four operators of 7.4.1 (OR/AND/XOR/XNOR) are applied to every
    /// pixel of the overlap — AND and XNOR also write where `src` is 0.
    pub fn draw_bitmap(&mut self, region: RegionInfo, bitmap: &Bitmap) -> Result<()> {
        let Some(page) = self.page_info else {
            return Err(PdfError::filter_error(0, "JBIG2: region before page info"));
        };
        let row_size = ((page.width + 7) >> 3) as usize;
        let combination_operator = if page.combination_operator_override {
            region.combination_operator
        } else {
            page.combination_operator
        };
        check_combine_op(combination_operator)?;
        let width = region.width as usize;
        let height = region.height as usize;
        // Unknown page height (7.4.9, height field 0xffffffff): the page
        // grows on demand to fit each region — the jbig2dec/PDFium
        // behaviour. The reference allocates a zero-height buffer and
        // silently drops every row, producing an empty image.
        if page.height.is_none() && row_size > 0 && height > 0 {
            let needed = region.y as u64 + region.height as u64;
            let rows = (self.buffer.len() / row_size) as u64;
            if needed > rows {
                let needed = usize::try_from(needed)
                    .map_err(|_| PdfError::filter_error(0, "JBIG2: page height overflow"))?;
                let fill = if page.default_pixel_value != 0 {
                    0xff
                } else {
                    0x00
                };
                self.buffer.resize(needed * row_size, fill);
                self.page_height = needed as u32;
            }
        }
        for i in 0..height {
            let page_row = region.y as usize + i;
            if page_row >= self.page_height as usize {
                continue;
            }
            for j in 0..width {
                let src = bitmap.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0);
                let px = region.x as usize + j;
                let byte_index = page_row * row_size + px / 8;
                if byte_index >= self.buffer.len() {
                    continue; // outside page — JS drops OOB writes
                }
                let mask = 128u8 >> (px % 8);
                let dst = u8::from(self.buffer[byte_index] & mask != 0);
                let out = combine_bit(combination_operator, dst, src);
                if out != dst {
                    if out == 1 {
                        self.buffer[byte_index] |= mask;
                    } else {
                        self.buffer[byte_index] &= !mask;
                    }
                }
            }
        }
        Ok(())
    }

    /// Build a [`DecodeCtx`] over the segment's data window.
    pub(super) fn region_ctx<'a>(&self, data: &'a [u8], start: usize, end: usize) -> DecodeCtx<'a> {
        // Clamp so a segment length that overruns the stream never panics (R1).
        let end = end.min(data.len());
        let start = start.min(end);
        let mut cx = DecodeCtx::new(&super::dec::DecodingContext::new(data, start, end), None);
        cx.data = &data[start..end];
        cx
    }
}
