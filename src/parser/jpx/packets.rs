//! Tile geometry (resolution / band / precinct / code-block layout per
//! `tcd.c`) and Tier-2 packet decoding (packet iterator + packet headers
//! per `t2.c` / `pi.c`).
//!
//! Phase F: full precinct partitions — every resolution carries a
//! `pw × ph` precinct grid (default 1×1 at 2^15), each band owns its
//! per-precinct code-block grids and tag trees, and all five progression
//! orders iterate the precinct dimension (position orders RPCL/PCRL/CPRL
//! replicate `pi.c`'s tile-grid walk with subsampling alignment).

use crate::error::{PdfError, Result};

use std::collections::HashSet;

use super::bio::{BioReader, TagTree};
use super::codestream::{ProgOrder, Tccp};
use super::wavelet::gain;

fn ceildivpow2(a: i32, b: u32) -> i32 {
    (a + ((1i32 << b) - 1)) >> b
}
fn floordivpow2(a: i32, b: u32) -> i32 {
    a >> b
}

/// One code-block segment: coding passes, raw bytes (accumulated over the
/// packets in which the segment was extended), and the length announced by
/// the current packet header (`pending_len`).
#[derive(Debug, Default)]
pub struct SegData {
    pub numpasses: u32,
    pub data: Vec<u8>,
    pub pending_len: u32,
}

/// One code block.
#[derive(Debug, Default)]
pub struct Cblk {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    /// Effective bit-plane count (`band.numbps + 1 - imsb`).
    pub numbps: u32,
    pub numlenbits: u32,
    pub segs: Vec<SegData>,
}

/// One precinct of one subband (`opj_tcd_precinct_t`): band-space bounds,
/// the code-block grid it owns, and the per-precinct inclusion /
/// zero-bitplane tag trees.
#[derive(Debug)]
pub struct Precinct {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    /// Code-block grid width/height within this precinct.
    pub cw: usize,
    pub ch: usize,
    pub cblks: Vec<Cblk>,
    pub incltree: TagTree,
    pub imsbtree: TagTree,
}

/// One subband with its precincts (row-major over the resolution's
/// `pw × ph` grid).
pub struct Band {
    pub bandno: u8,
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    /// Number of plain bit planes from the quantizer (`expn + numgbits - 1`).
    pub numbps: u32,
    pub precincts: Vec<Precinct>,
}

impl Band {
    /// `opj_tcd_is_band_empty`.
    pub fn is_empty(&self) -> bool {
        self.x0 == self.x1 || self.y0 == self.y1
    }
}

/// One resolution level with its precinct grid (`tcd.c`: `res->pw/ph`
/// from the per-resolution precinct exponents; 0 when the resolution is
/// empty — such resolutions carry no packets at all).
pub struct Resolution {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub pw: usize,
    pub ph: usize,
    /// Precinct exponents for this resolution (SPcod/SPcoc).
    pub pdx: u32,
    pub pdy: u32,
    pub bands: Vec<Band>,
}

/// Build the resolution/band/precinct/code-block tree for one tile
/// component (`tcd.c` `opj_tcd_init_tile`). Every resolution carries a
/// `pw × ph` precinct grid derived from the per-resolution precinct
/// exponents (`tccp.prcw/prch`; default 15 = one precinct); every band
/// owns per-precinct code-block grids and inclusion / zero-bitplane tag
/// trees.
pub fn build_geometry(
    tcx0: i32,
    tcy0: i32,
    tcx1: i32,
    tcy1: i32,
    tccp: &Tccp,
) -> Result<Vec<Resolution>> {
    let numres = tccp.num_decomps as usize + 1;
    if tccp.prcw.len() < numres || tccp.prch.len() < numres {
        return Err(PdfError::invalid_token(
            0,
            "precinct size list shorter than resolution count",
        ));
    }
    // DoS guard (R1): crafted precinct exponents can request astronomically
    // many precincts / code blocks on a large image.
    const MAX_PRECINCTS_PER_RES: usize = 1 << 16;
    const MAX_CBLKS: usize = 1 << 22;
    let mut total_cblks: usize = 0;
    let mut res = Vec::with_capacity(numres);
    for resno in 0..numres {
        let levelno = (numres - 1 - resno) as u32;
        let rx0 = ceildivpow2(tcx0, levelno);
        let ry0 = ceildivpow2(tcy0, levelno);
        let rx1 = ceildivpow2(tcx1, levelno);
        let ry1 = ceildivpow2(tcy1, levelno);

        let pdx = tccp.prcw[resno];
        let pdy = tccp.prch[resno];
        // Precinct grid over the resolution (B.6): top-left = floored
        // multiple of 2^pdx, bottom-right = ceiled multiple (OpenJPEG
        // errors when that overflows i32 — same guard, as typed error).
        let tlprcx = floordivpow2(rx0, pdx) << pdx;
        let tlprcy = floordivpow2(ry0, pdy) << pdy;
        let brprcx64 = (ceildivpow2(rx1, pdx) as i64) << pdx;
        let brprcy64 = (ceildivpow2(ry1, pdy) as i64) << pdy;
        if brprcx64 > i32::MAX as i64 || brprcy64 > i32::MAX as i64 {
            return Err(PdfError::invalid_token(
                0,
                "precinct grid overflows coordinate range",
            ));
        }
        let brprcx = brprcx64 as i32;
        let brprcy = brprcy64 as i32;
        let pw = if rx0 == rx1 {
            0
        } else {
            ((brprcx - tlprcx) >> pdx) as usize
        };
        let ph = if ry0 == ry1 {
            0
        } else {
            ((brprcy - tlprcy) >> pdy) as usize
        };
        if pw.checked_mul(ph).is_none_or(|n| n > MAX_PRECINCTS_PER_RES) {
            return Err(PdfError::invalid_token(
                0,
                format!("precinct grid {pw}x{ph} exceeds limit at res {resno}"),
            ));
        }

        // Code-block grid origin inside a precinct: resolution 0's precinct
        // lives in resolution coordinates; high-pass bands are half-size so
        // the origin halves with them (tcd.c).
        let (tlcbgx, tlcbgy, cbgw_exp, cbgh_exp) = if resno == 0 {
            (tlprcx, tlprcy, pdx, pdy)
        } else {
            if pdx == 0 || pdy == 0 {
                // PPx/PPy of a high-pass resolution must be ≥ 1 (the band
                // grid is 2^(PPx-1) — exponent 0 would underflow).
                return Err(PdfError::invalid_token(
                    0,
                    format!("precinct exponent 0 at resolution {resno} > 0"),
                ));
            }
            (
                ceildivpow2(tlprcx, 1),
                ceildivpow2(tlprcy, 1),
                pdx - 1,
                pdy - 1,
            )
        };
        let cblkw_exp = (tccp.cbw_exp + 2).min(cbgw_exp);
        let cblkh_exp = (tccp.cbh_exp + 2).min(cbgh_exp);

        let nbands = if resno == 0 { 1 } else { 3 };
        let mut bands = Vec::with_capacity(nbands);
        for bandno in 0..nbands {
            let gbandno = if resno == 0 { 0 } else { bandno as u8 + 1 };
            let x0b = if gbandno == 1 || gbandno == 3 { 1 } else { 0 };
            let y0b = if gbandno == 2 || gbandno == 3 { 1 } else { 0 };
            let (bx0, by0, bx1, by1) = if gbandno == 0 {
                (rx0, ry0, rx1, ry1)
            } else {
                (
                    ceildivpow2(tcx0 - ((1i32 << levelno) * x0b), levelno + 1),
                    ceildivpow2(tcy0 - ((1i32 << levelno) * y0b), levelno + 1),
                    ceildivpow2(tcx1 - ((1i32 << levelno) * x0b), levelno + 1),
                    ceildivpow2(tcy1 - ((1i32 << levelno) * y0b), levelno + 1),
                )
            };

            // step-size exponent for this band (res0: 0; res r band b:
            // 3*(r-1) + b + 1)
            let ss_idx = if resno == 0 {
                0
            } else {
                3 * (resno - 1) + bandno + 1
            };
            let expn = *tccp
                .expn
                .get(ss_idx)
                .ok_or_else(|| PdfError::invalid_token(0, "QCD step-size list too short"))?;
            let numbps = (expn as u32 + tccp.numgbits as u32)
                .saturating_sub(1)
                .max(gain(gbandno));

            let mut precincts = Vec::with_capacity(pw * ph);
            for precno in 0..pw * ph {
                // precinct's code-block grid cell within the band
                let cbgx0 = tlcbgx + ((precno % pw) as i32) * (1i32 << cbgw_exp);
                let cbgy0 = tlcbgy + ((precno / pw) as i32) * (1i32 << cbgh_exp);
                let cbgx1 = cbgx0 + (1i32 << cbgw_exp);
                let cbgy1 = cbgy0 + (1i32 << cbgh_exp);
                // precinct bounds clipped to the band (empty band may invert
                // them — the precinct then simply owns no code blocks)
                let prcx0 = cbgx0.max(bx0);
                let prcy0 = cbgy0.max(by0);
                let prcx1 = cbgx1.min(bx1);
                let prcy1 = cbgy1.min(by1);

                let tlcx = floordivpow2(prcx0, cblkw_exp) << cblkw_exp;
                let tlcy = floordivpow2(prcy0, cblkh_exp) << cblkh_exp;
                let brcx = ceildivpow2(prcx1, cblkw_exp) << cblkw_exp;
                let brcy = ceildivpow2(prcy1, cblkh_exp) << cblkh_exp;
                let cw = ((brcx - tlcx) >> cblkw_exp).max(0) as usize;
                let ch = ((brcy - tlcy) >> cblkh_exp).max(0) as usize;

                let mut cblks = Vec::with_capacity(cw * ch);
                for c in 0..cw * ch {
                    let cx0 = tlcx + (c % cw) as i32 * (1i32 << cblkw_exp);
                    let cy0 = tlcy + (c / cw) as i32 * (1i32 << cblkh_exp);
                    cblks.push(Cblk {
                        x0: cx0.max(prcx0),
                        y0: cy0.max(prcy0),
                        x1: (cx0 + (1i32 << cblkw_exp)).min(prcx1),
                        y1: (cy0 + (1i32 << cblkh_exp)).min(prcy1),
                        numbps: 0,
                        numlenbits: 0,
                        segs: Vec::new(),
                    });
                }
                total_cblks = total_cblks.saturating_add(cw * ch);
                if total_cblks > MAX_CBLKS {
                    return Err(PdfError::invalid_token(0, "code-block count exceeds limit"));
                }
                precincts.push(Precinct {
                    x0: prcx0,
                    y0: prcy0,
                    x1: prcx1,
                    y1: prcy1,
                    cw,
                    ch,
                    cblks,
                    incltree: TagTree::new(cw, ch),
                    imsbtree: TagTree::new(cw, ch),
                });
            }
            bands.push(Band {
                bandno: gbandno,
                x0: bx0,
                y0: by0,
                x1: bx1,
                y1: by1,
                numbps,
                precincts,
            });
        }
        res.push(Resolution {
            x0: rx0,
            y0: ry0,
            x1: rx1,
            y1: ry1,
            pw,
            ph,
            pdx,
            pdy,
            bands,
        });
    }
    Ok(res)
}

/// `opj_t2_getnumpasses`.
fn getnumpasses(bio: &mut BioReader) -> u32 {
    if bio.read(1) == 0 {
        return 1;
    }
    if bio.read(1) == 0 {
        return 2;
    }
    let n = bio.read(2);
    if n != 3 {
        return 3 + n;
    }
    let n = bio.read(5);
    if n != 31 {
        return 6 + n;
    }
    37 + bio.read(7)
}

/// `opj_t2_getcommacode` — unary count of leading 1 bits.
fn getcommacode(bio: &mut BioReader) -> u32 {
    let mut n = 0;
    while bio.read(1) == 1 {
        n += 1;
    }
    n
}

fn floorlog2(v: u32) -> u32 {
    31 - v.leading_zeros()
}

/// Segment max-passes budget (`opj_t2_init_seg`): deterministic per
/// `(cblksty, seg index)` — seg 0 starts at 10 for LAZY, then the 2/1
/// pattern; TERMALL pins 1; otherwise 109.
fn seg_maxpasses(cblksty: u8, segno: usize) -> u32 {
    const TERMALL: u8 = super::t1::CBLKSTY_TERMALL;
    const LAZY: u8 = super::t1::CBLKSTY_LAZY;
    if cblksty & TERMALL != 0 {
        1
    } else if cblksty & LAZY != 0 {
        if segno == 0 {
            10
        } else {
            let prev = seg_maxpasses(cblksty, segno - 1);
            if prev == 1 || prev == 10 {
                2
            } else {
                1
            }
        }
    } else {
        109
    }
}

/// Packet stream position: `(layno, resno, compno, precno)`.
pub type PacketPos = (u32, usize, usize, usize);

/// Context for the position-based progression orders (RPCL/PCRL/CPRL,
/// `pi.c`): component subsampling factors (SIZ XRsiz/YRsiz) and the tile's
/// extent on the reference grid.
#[derive(Debug)]
pub struct PositionCtx<'a> {
    pub subs_x: &'a [u32],
    pub subs_y: &'a [u32],
    /// `(tx0, ty0, tx1, ty1)` of the tile on the reference grid.
    pub tile: (i32, i32, i32, i32),
}

/// Smallest precinct-grid step over `geoms[0..]` (component subsampling ×
/// 2^(pdx + levelno)), mirroring `pi.c`'s `pi->dx`/`pi->dy` initialisation.
/// `subs[comp_base + c]` is the subsampling of `geoms[c]`. Errors when no
/// (shift, product) fits `u32` — `pi.c` returns FALSE then.
fn min_precinct_step(geoms: &[Vec<Resolution>], subs: &[u32], comp_base: usize) -> Result<u64> {
    let mut min: Option<u64> = None;
    for (c, g) in geoms.iter().enumerate() {
        let s = (*subs.get(comp_base + c).unwrap_or(&1)).max(1) as u64;
        let numres_c = g.len();
        for (r, res) in g.iter().enumerate() {
            let sh = res.pdx as u64 + (numres_c - 1 - r) as u64;
            if sh < 32 {
                let v = s << sh;
                if v <= u32::MAX as u64 {
                    min = Some(min.map_or(v, |m: u64| m.min(v)));
                }
            }
        }
    }
    min.ok_or_else(|| PdfError::invalid_token(0, "position progression step overflows"))
}

/// Iterate packet positions in the given progression order (ISO 15444-1
/// Annex B / `pi.c`): LRCP/RLCP walk the index grid directly; the position
/// orders RPCL/PCRL/CPRL walk the tile grid in reference coordinates with
/// subsampling alignment, deduplicating emitted positions like `pi.c`'s
/// `include` array.
pub fn packet_iter(
    prog: ProgOrder,
    num_layers: u32,
    numres: usize,
    ncomp: usize,
    geoms: &[Vec<Resolution>],
    ctx: &PositionCtx,
) -> Result<Vec<PacketPos>> {
    // precinct count of (comp, res) — 0 skips the resolution entirely
    // (resolutions without a precinct grid carry no packets, pi.c).
    let nprec = |c: usize, r: usize| -> usize {
        geoms
            .get(c)
            .and_then(|g| g.get(r))
            .map(|res| res.pw * res.ph)
            .unwrap_or(0)
    };
    let mut out: Vec<PacketPos> = Vec::new();
    match prog {
        ProgOrder::Lrcp => {
            for l in 0..num_layers {
                for r in 0..numres {
                    for c in 0..ncomp {
                        for p in 0..nprec(c, r) {
                            out.push((l, r, c, p));
                        }
                    }
                }
            }
        }
        ProgOrder::Rlcp => {
            for r in 0..numres {
                for l in 0..num_layers {
                    for c in 0..ncomp {
                        for p in 0..nprec(c, r) {
                            out.push((l, r, c, p));
                        }
                    }
                }
            }
        }
        ProgOrder::RpcL | ProgOrder::Pcrl | ProgOrder::Cprl => {
            let (tx0, ty0, tx1, ty1) = ctx.tile;
            if tx1 <= tx0 || ty1 <= ty0 {
                return Ok(out);
            }
            let mut seen: HashSet<PacketPos> = HashSet::new();
            // emit all layers of one position, deduplicated (pi.c include[])
            macro_rules! emit {
                ($r:expr, $c:expr, $p:expr) => {{
                    for l in 0..num_layers {
                        let pos = (l, $r, $c, $p);
                        if seen.insert(pos) {
                            out.push(pos);
                        }
                    }
                }};
            }
            // per-(comp, res) candidate test shared by all three orders:
            // alignment of (x, y) with the component's precinct grid at this
            // resolution (ISO 15444-1 B.12.1.3/4/5, pi.c opj_pi_next_rpcl).
            // Returns the precinct index when the position selects one.
            let candidate = |c: usize, r: usize, x: u64, y: u64| -> Option<usize> {
                let res = geoms.get(c)?.get(r)?;
                let nres_c = geoms[c].len();
                let levelno = (nres_c - 1 - r) as u32;
                let dx = (*ctx.subs_x.get(c).unwrap_or(&1)).max(1) as u64;
                let dy = (*ctx.subs_y.get(c).unwrap_or(&1)).max(1) as u64;
                if res.pw == 0 || res.ph == 0 {
                    return None;
                }
                // shifts are exact in u64 for levelno ≤ 16 (num_decomps cap)
                let dxl = dx << levelno;
                let dyl = dy << levelno;
                let rpx = res.pdx as u64 + levelno as u64;
                let rpy = res.pdy as u64 + levelno as u64;
                let dxr = dx << rpx;
                let dyr = dy << rpy;
                let (tx0, ty0, tx1, ty1) = ctx.tile;
                let trx0 = ceildiv_u64(tx0 as u64, dxl);
                let try0 = ceildiv_u64(ty0 as u64, dyl);
                let trx1 = ceildiv_u64(tx1 as u64, dxl);
                let try1 = ceildiv_u64(ty1 as u64, dyl);
                // grid alignment (or the tile-origin special case)
                let y_ok = y.is_multiple_of(dyr)
                    || (y == ty0 as u64 && !(try0 << levelno).is_multiple_of(1u64 << rpy));
                if !y_ok {
                    return None;
                }
                let x_ok = x.is_multiple_of(dxr)
                    || (x == tx0 as u64 && !(trx0 << levelno).is_multiple_of(1u64 << rpx));
                if !x_ok {
                    return None;
                }
                if trx0 == trx1 || try0 == try1 {
                    return None;
                }
                let prci = (ceildiv_u64(x, dxl) >> res.pdx) - (trx0 >> res.pdx);
                let prcj = (ceildiv_u64(y, dyl) >> res.pdy as u64) - (try0 >> res.pdy as u64);
                let precno = (prci + prcj * res.pw as u64) as usize;
                // R1 hardening: pi.c assumes geometry guarantees the index
                // stays inside the grid; verify instead of risking a panic.
                if precno >= res.pw * res.ph {
                    return None;
                }
                Some(precno)
            };
            // tile-grid walk: x/y advance to the next multiple of the
            // smallest precinct step (pi.c: x += dx - x % dx).
            let (dxm, dym) = match prog {
                ProgOrder::Cprl => (None, None), // recomputed per component
                _ => (
                    Some(min_precinct_step(geoms, ctx.subs_x, 0)?),
                    Some(min_precinct_step(geoms, ctx.subs_y, 0)?),
                ),
            };
            match prog {
                // Resolution-Position-Component-Layer: res → y → x → comp
                ProgOrder::RpcL => {
                    let dxm = dxm.unwrap();
                    let dym = dym.unwrap();
                    for r in 0..numres {
                        let mut y = ty0 as i64;
                        while y < ty1 as i64 {
                            let mut x = tx0 as i64;
                            while x < tx1 as i64 {
                                for (c, g) in geoms.iter().enumerate().take(ncomp) {
                                    if r >= g.len() {
                                        continue;
                                    }
                                    if let Some(p) = candidate(c, r, x as u64, y as u64) {
                                        emit!(r, c, p);
                                    }
                                }
                                x += (dxm as i64) - (x % dxm as i64);
                            }
                            y += (dym as i64) - (y % dym as i64);
                        }
                    }
                }
                // Position-Component-Resolution-Layer: y → x → comp → res
                ProgOrder::Pcrl => {
                    let dxm = dxm.unwrap();
                    let dym = dym.unwrap();
                    let mut y = ty0 as i64;
                    while y < ty1 as i64 {
                        let mut x = tx0 as i64;
                        while x < tx1 as i64 {
                            for (c, g) in geoms.iter().enumerate().take(ncomp) {
                                for r in 0..numres.min(g.len()) {
                                    if let Some(p) = candidate(c, r, x as u64, y as u64) {
                                        emit!(r, c, p);
                                    }
                                }
                            }
                            x += (dxm as i64) - (x % dxm as i64);
                        }
                        y += (dym as i64) - (y % dym as i64);
                    }
                }
                // Component-Position-Resolution-Layer: comp → y → x → res
                // (the step is per-component here — pi.c resets pi->dx/dy
                // for every component).
                ProgOrder::Cprl => {
                    for c in 0..ncomp {
                        let one_x = std::slice::from_ref(ctx.subs_x.get(c).unwrap_or(&1));
                        let one_y = std::slice::from_ref(ctx.subs_y.get(c).unwrap_or(&1));
                        let dxm = min_precinct_step(&geoms[c..c + 1], one_x, 0)?;
                        let dym = min_precinct_step(&geoms[c..c + 1], one_y, 0)?;
                        let mut y = ty0 as i64;
                        while y < ty1 as i64 {
                            let mut x = tx0 as i64;
                            while x < tx1 as i64 {
                                for r in 0..numres.min(geoms[c].len()) {
                                    if let Some(p) = candidate(c, r, x as u64, y as u64) {
                                        emit!(r, c, p);
                                    }
                                }
                                x += (dxm as i64) - (x % dxm as i64);
                            }
                            y += (dym as i64) - (y % dym as i64);
                        }
                    }
                }
                // (outer match only reaches the three position orders)
                _ => {}
            }
        }
    }
    Ok(out)
}

/// `opj_uint64_ceildiv_res_uint32`: ceil(a / b) for `b > 0`.
fn ceildiv_u64(a: u64, b: u64) -> u64 {
    a.div_ceil(b)
}

/// Decode all packets of one tile from `data` into the per-component
/// geometry built by [`build_geometry`], visiting positions in the
/// codestream's progression order (all five orders, including the tile-grid
/// walks of RPCL/PCRL/CPRL).
pub fn read_packets(
    comps: &mut [Vec<Resolution>],
    data: &[u8],
    tccps: &[Tccp],
    numres: usize,
    ctx: &PositionCtx,
    csty_sop: bool,
    csty_eph: bool,
) -> Result<()> {
    let tccp0 = &tccps[0];
    let num_layers = tccp0.num_layers;
    let positions = packet_iter(tccp0.prog, num_layers, numres, comps.len(), comps, ctx)?;
    let mut offset = 0usize;
    for (layno, resno, compno, precno) in positions {
        if offset >= data.len() {
            log::warn!(
                "JPX: packet stream truncated after {offset} bytes; remaining packets skipped"
            );
            break;
        }
        let tccp = &tccps[compno];
        offset = read_one_packet(
            comps, data, offset, layno, resno, compno, precno, tccp, csty_sop, csty_eph,
        )?;
    }
    Ok(())
}

/// Read one packet header at `offset`, then copy its body segments.
/// `precno` selects the precinct of `(resno, compno)` this packet carries.
/// Returns the new offset.
#[allow(clippy::too_many_arguments)]
fn read_one_packet(
    comps: &mut [Vec<Resolution>],
    data: &[u8],
    mut offset: usize,
    layno: u32,
    resno: usize,
    compno: usize,
    precno: usize,
    tccp: &Tccp,
    csty_sop: bool,
    csty_eph: bool,
) -> Result<usize> {
    if csty_sop && offset + 6 <= data.len() && data[offset] == 0xff && data[offset + 1] == 0x91 {
        offset += 6;
    }

    let mut bio = BioReader::new(&data[offset..]);
    let present = bio.read(1);
    // (bandno, cblkno, segno) of segments extended by this packet, in
    // header order — the body copies bytes in the same order.
    let mut new_segs: Vec<(usize, usize, usize)> = Vec::new();
    if present == 1 {
        // tag trees of THIS precinct reset on the first-layer packet
        // (t2.c: layno == 0); later layers reuse them
        if layno == 0 {
            let res = &mut comps[compno][resno];
            for band in res.bands.iter_mut() {
                if band.is_empty() {
                    continue;
                }
                let prec = band.precincts.get_mut(precno).ok_or_else(|| {
                    PdfError::invalid_token(offset, "precinct index out of range")
                })?;
                prec.incltree.reset();
                prec.imsbtree.reset();
                for cblk in prec.cblks.iter_mut() {
                    cblk.segs.clear();
                }
            }
        }
        let band_count = comps[compno][resno].bands.len();
        for bandno in 0..band_count {
            let band = &mut comps[compno][resno].bands[bandno];
            if band.is_empty() {
                continue;
            }
            let band_numbps = band.numbps;
            let prec = band
                .precincts
                .get_mut(precno)
                .ok_or_else(|| PdfError::invalid_token(offset, "precinct index out of range"))?;
            for cblkno in 0..prec.cw * prec.ch {
                let included = if prec.cblks[cblkno].segs.is_empty() {
                    prec.incltree.decode(&mut bio, cblkno, layno as i32 + 1)
                } else {
                    bio.read(1)
                };
                if included == 0 {
                    continue;
                }
                if prec.cblks[cblkno].segs.is_empty() {
                    // zero-bitplane tag tree (opj_tgt_decode loop)
                    let mut i = 0i32;
                    while prec.imsbtree.decode(&mut bio, cblkno, i) == 0 {
                        i += 1;
                        if i > 65535 {
                            return Err(PdfError::invalid_token(
                                offset,
                                "zero-bitplane tag tree runaway",
                            ));
                        }
                    }
                    let cblk = &mut prec.cblks[cblkno];
                    cblk.numbps = (band_numbps as i32 + 1 - i).max(0) as u32;
                    cblk.numlenbits = 3;
                }
                let numpasses = getnumpasses(&mut bio);
                {
                    let cblk = &mut prec.cblks[cblkno];
                    cblk.numlenbits += getcommacode(&mut bio);

                    // segment splitting (opj_t2_read_packet_header tail)
                    let mut n = numpasses as i32;
                    let mut segno = if cblk.segs.is_empty() {
                        0usize
                    } else {
                        let last = cblk.segs.len() - 1;
                        if cblk.segs[last].numpasses >= seg_maxpasses(tccp.cblk_sty, last) {
                            cblk.segs.len()
                        } else {
                            last
                        }
                    };
                    while n > 0 {
                        let mp = seg_maxpasses(tccp.cblk_sty, segno);
                        let cur = if segno < cblk.segs.len() {
                            cblk.segs[segno].numpasses
                        } else {
                            0
                        };
                        let newp = mp.saturating_sub(cur).min(n as u32).max(1);
                        let bit_number = cblk.numlenbits + floorlog2(newp);
                        if bit_number > 32 {
                            return Err(PdfError::invalid_token(
                                offset,
                                "invalid length bit count",
                            ));
                        }
                        let newlen = bio.read(bit_number);
                        if segno < cblk.segs.len() {
                            cblk.segs[segno].numpasses += newp;
                            cblk.segs[segno].pending_len = newlen;
                        } else {
                            cblk.segs.push(SegData {
                                numpasses: newp,
                                data: Vec::new(),
                                pending_len: newlen,
                            });
                        }
                        new_segs.push((bandno, cblkno, segno));
                        n -= newp as i32;
                        segno += 1;
                    }
                }
            }
        }
    }

    // byte-align; header length = consumed bytes
    bio.inalign();
    let header_len = bio.consumed();
    offset += header_len;

    if csty_eph {
        if offset + 2 <= data.len() && data[offset] == 0xff && data[offset + 1] == 0x92 {
            offset += 2;
        } else {
            log::warn!("JPX: expected EPH marker after packet header");
        }
    }

    // body: copy segment data in header order (opj_t2_read_packet_data)
    for (bandno, cblkno, segno) in new_segs {
        let seg =
            &mut comps[compno][resno].bands[bandno].precincts[precno].cblks[cblkno].segs[segno];
        let len = seg.pending_len as usize;
        if offset + len > data.len() {
            return Err(PdfError::eof(offset, "packet body truncated"));
        }
        seg.data.extend_from_slice(&data[offset..offset + len]);
        offset += len;
    }
    Ok(offset)
}

// ---------------------------------------------------------------------------
// Tests (R5)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Geometry for `decomps + 1` resolutions on a `w × h` tile component
    /// with the given precinct exponents.
    fn geom(decomps: u32, w: i32, h: i32, pdx: u32) -> Vec<Resolution> {
        let tccp = Tccp {
            num_decomps: decomps,
            expn: vec![8; 3 * decomps as usize + 1],
            prcw: vec![pdx; decomps as usize + 1],
            prch: vec![pdx; decomps as usize + 1],
            ..Default::default()
        };
        build_geometry(0, 0, w, h, &tccp).unwrap()
    }

    fn positions(
        prog: ProgOrder,
        layers: u32,
        numres: usize,
        geoms: &[Vec<Resolution>],
    ) -> Vec<PacketPos> {
        let subs = [1u32];
        let (w, h) = (
            geoms[0][geoms[0].len() - 1].x1,
            geoms[0][geoms[0].len() - 1].y1,
        );
        let ctx = PositionCtx {
            subs_x: &subs,
            subs_y: &subs,
            tile: (0, 0, w, h),
        };
        packet_iter(prog, layers, numres, geoms.len(), geoms, &ctx).unwrap()
    }

    #[test]
    fn geometry_builds_precinct_grid() {
        // 32×32, 1 decomposition, 2^15 precincts → 1×1 everywhere by default
        let g = geom(1, 32, 32, 15);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].pw, g[0].ph), (1, 1));
        assert_eq!((g[1].pw, g[1].ph), (1, 1));
        assert_eq!(g[1].bands.len(), 3);

        // precinct exponent 2 → 4×4 samples: res1 (full size) 8×8, res0
        // (half size) 4×4
        let g = geom(1, 32, 32, 2);
        assert_eq!((g[0].pw, g[0].ph), (4, 4));
        assert_eq!((g[1].pw, g[1].ph), (8, 8));
        // each band owns pw×ph precincts with working tag trees
        for band in g[1].bands.iter() {
            assert_eq!(band.precincts.len(), 64);
            for p in band.precincts.iter() {
                assert!(p.cblks.len() == p.cw * p.ch);
            }
        }
    }

    #[test]
    fn position_orders_cover_same_packet_set_as_lrcp() {
        let geoms = geom(2, 32, 32, 15);
        let g = std::slice::from_ref(&geoms);
        let base: HashSet<PacketPos> = positions(ProgOrder::Lrcp, 2, 3, g).into_iter().collect();
        assert_eq!(base.len(), 2 * 3); // layers × resolutions, single precinct
        for prog in [
            ProgOrder::Rlcp,
            ProgOrder::RpcL,
            ProgOrder::Pcrl,
            ProgOrder::Cprl,
        ] {
            let v = positions(prog, 2, 3, g);
            let set: HashSet<PacketPos> = v.iter().copied().collect();
            assert_eq!(set.len(), v.len(), "{prog:?} emitted duplicates");
            assert_eq!(set, base, "{prog:?} packet set differs from LRCP");
        }
    }

    #[test]
    fn position_orders_walk_all_small_precincts() {
        let geoms = geom(1, 32, 32, 2);
        let g = std::slice::from_ref(&geoms);
        let base: HashSet<PacketPos> = positions(ProgOrder::Lrcp, 1, 2, g).into_iter().collect();
        // res0: 4×4, res1: 8×8 precincts
        assert_eq!(base.len(), 16 + 64);
        for prog in [ProgOrder::RpcL, ProgOrder::Pcrl, ProgOrder::Cprl] {
            let v = positions(prog, 1, 2, g);
            let set: HashSet<PacketPos> = v.iter().copied().collect();
            assert_eq!(set.len(), v.len(), "{prog:?} emitted duplicates");
            assert_eq!(set, base, "{prog:?} missed precincts");
        }
    }

    #[test]
    fn lrcp_order_is_layer_major() {
        let geoms = geom(1, 8, 8, 15);
        let v = positions(ProgOrder::Lrcp, 2, 2, std::slice::from_ref(&geoms));
        assert_eq!(
            v,
            vec![(0, 0, 0, 0), (0, 1, 0, 0), (1, 0, 0, 0), (1, 1, 0, 0),]
        );
    }
}
