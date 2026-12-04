// SPDX-License-Identifier: Apache-2.0
//! One tile: its geometry (B.5 to B.7), its packets (B.9, B.10), and its reconstruction.

use crate::blocks::{self, BlockInput};
use crate::markers;
use crate::packets::{self, Bits, CompGrid, PacketId, ResGrid, TagTree};
use crate::{Codestream, DecodeParams, Error, Plane, Result, Stop, corrupt, dwt, unsupported};

fn ceil_div(a: u64, b: u64) -> u64 {
    a.div_ceil(b)
}

fn ceil_pow2(a: u64, n: u32) -> u64 {
    if n >= 64 {
        u64::from(a != 0)
    } else {
        a.div_ceil(1 << n)
    }
}

/// `v` rounded to the nearest integer, ties to even, as `f32::round_ties_even` gives it, by
/// adding and taking away 2^23 (exact for every value below it), without a call.
#[inline(always)]
fn round_even(v: f32) -> f32 {
    const BIG: f32 = 8_388_608.0;
    let a = v.abs();
    if a < BIG {
        let r = (a + BIG) - BIG;
        if v < 0.0 { -r } else { r }
    } else {
        v
    }
}

/// `v` rounded to the nearest whole number, ties to even, within whole-number bounds `l` and
/// `h` of at most 2^22 in size, NaN taken as zero: clamped first, then rounded by adding
/// 1.5 · 2^23, whose sum's low bits are the integer, with no branch, so loops of it run over
/// lanes. For whole-number bounds, clamping first changes nothing.
#[inline(always)]
fn rounded_within(v: f32, l: f32, h: f32) -> i32 {
    const MAGIC: f32 = 12_582_912.0;
    let v = if v.is_nan() { 0.0 } else { v };
    (v.max(l).min(h) + MAGIC).to_bits() as i32 - MAGIC.to_bits() as i32
}

#[cfg(test)]
mod rounding_tests {
    /// The branch-free rounding against rounding then clamping, on edges, ties and every
    /// small half-step.
    #[test]
    fn rounded_within_is_rounding_then_clamping() {
        let reference = |v: f32, l: f32, h: f32| -> i32 {
            if v.is_nan() {
                0_i32.clamp(l as i32, h as i32)
            } else {
                (super::round_even(v) as i64).clamp(l as i64, h as i64) as i32
            }
        };
        let bounds = [
            (0.0, 255.0),
            (-128.0, 127.0),
            (-2_097_152.0, 2_097_151.0),
            (0.0, 4_194_303.0),
        ];
        let mut values = vec![
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            0.0,
            1e30,
            -1e30,
        ];
        for i in -5000..5000 {
            values.push(i as f32 * 0.5);
            values.push(i as f32 * 0.37);
        }
        for b in [255.0_f32, 127.0, 2_097_151.0, 4_194_303.0, 4_194_304.0] {
            for d in [-1.5_f32, -0.5, 0.0, 0.5, 1.5] {
                values.push(b + d);
                values.push(-b + d);
            }
        }
        for (l, h) in bounds {
            for &v in &values {
                assert_eq!(
                    super::rounded_within(v, l, h),
                    reference(v, l, h),
                    "{v} in {l}..{h}"
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn round_even_for_tests(v: f32) -> f32 {
    round_even(v)
}

/// A codeword segment of a Part 1 code-block (B.10.7).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seg {
    pub max_passes: u16,
    pub passes: u16,
    pub len: usize,
}

/// An HT set (ISO/IEC 15444-15 B.3): a cleanup pass and up to two refinement passes.
#[derive(Debug, Clone, Default)]
pub(crate) struct HtSet {
    pub index: u16,
    pub cleanup: usize,
    pub refinement: usize,
    pub passes: u8,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Block {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    included: bool,
    pub zero_planes: u8,
    lblock: u32,
    /// Coding passes signalled so far, decoded or not.
    signalled: u32,
    /// Part 1: the segments as packet headers build them, for their length fields.
    segs: Vec<Seg>,
    /// Part 1: the segments of the data kept.
    pub kept: Vec<Seg>,
    pub data: Vec<u8>,
    /// HT: whether a cleanup pass has had data, and the last set with data kept.
    ht_nonempty: bool,
    /// HTMIX: whether the block's first lengths have shown it HT, or Part 1.
    ht_decided: bool,
    pub part1: bool,
    pub ht: Option<HtSet>,
}

#[derive(Clone)]
pub(crate) struct Precinct {
    pub blocks: Vec<Block>,
    /// Part 2's quantization of this precinct (QPD or QPC), where it is not its band's.
    pub quant: Option<BandQuant>,
    incl: TagTree,
    zbp: TagTree,
}

/// A sub-band's quantization, or a precinct's of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BandQuant {
    /// Mb: magnitude bit-planes (E-2).
    pub mb: u8,
    /// Half OpenJPEG's step size, for irreversible dequantization.
    pub half_step: f32,
    /// Twice Part 2's dead-zone adjustment nz_b (Annex C), in half steps; 0 in Part 1.
    pub nz2: f32,
    /// Whether its indices are trellis coded (Part 2, Annex D).
    pub tcq: bool,
}

pub(crate) struct Band {
    /// For Tier-1's contexts, by the primary orientation (T.801 F.1.6, Table F.1): 0 LL, 1
    /// HL, 2 LH, 3 HH.
    pub kind: u8,
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    /// Where the band's first coefficient lies in the tile-component's plane, its sub-bands
    /// laid out lows first, each resolution's over the one below.
    pub ox: u32,
    pub oy: u32,
    /// Each split across, and down, from the tile-component to the band, the first first:
    /// whether the band lies in its high half.
    pub path_x: Vec<bool>,
    pub path_y: Vec<bool>,
    /// The high halves on its level's splits (Part 1's gain exponent: 0 LL, 1 HL or LH, 2
    /// HH; more where sub-levels split high halves again).
    pub highs: u8,
    /// Mb: magnitude bit-planes (E-2).
    pub mb: u8,
    /// Half OpenJPEG's step size, for irreversible dequantization.
    pub half_step: f32,
    /// Twice Part 2's dead-zone adjustment nz_b (Annex C), in half steps; 0 in Part 1.
    pub nz2: f32,
    /// Whether its indices are trellis coded (Part 2, Annex D).
    pub tcq: bool,
    pub precincts: Vec<Precinct>,
}

impl Band {
    /// The band's own quantization.
    pub fn quant(&self) -> BandQuant {
        BandQuant {
            mb: self.mb,
            half_step: self.half_step,
            nz2: self.nz2,
            tcq: self.tcq,
        }
    }
}

pub(crate) struct Res {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub bands: Vec<Band>,
    /// Whether the level that makes this resolution from the one below splits it across and
    /// down: both for every level but where Part 2's DFS says otherwise.
    pub split: (bool, bool),
    /// Part 2's sub-bands of this resolution split again (ADS), each after those inside it.
    pub inner: Vec<Inner>,
}

/// A sub-band split again within its level (Part 2's ADS): where it lies in the plane, its
/// size, its origin's parity each way, how many of its coefficients are low each way, and
/// which ways it splits.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Inner {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub casx: usize,
    pub casy: usize,
    pub lowx: usize,
    pub lowy: usize,
    pub across: bool,
    pub down: bool,
}

/// A region of the resolution `region` (x0, x1, y0, y1) after `steps`: its bounds, where it
/// lies in the plane from `origin`, and its splits across and down, each its low count before
/// the split (F.3.3: low halves from ⌈u/2⌉, high from ⌊u/2⌋).
fn follow(
    region: (u64, u64, u64, u64),
    steps: &[crate::decomp::Step],
) -> ((u64, u64, u64, u64), (u64, u64)) {
    let (mut x0, mut x1, mut y0, mut y1) = region;
    let (mut ox, mut oy) = (0, 0);
    for s in steps {
        if s.across() {
            let low = x1.div_ceil(2) - x0.div_ceil(2);
            if s.high_x {
                ox += low;
                (x0, x1) = (x0 / 2, x1 / 2);
            } else {
                (x0, x1) = (x0.div_ceil(2), x1.div_ceil(2));
            }
        }
        if s.down() {
            let low = y1.div_ceil(2) - y0.div_ceil(2);
            if s.high_y {
                oy += low;
                (y0, y1) = (y0 / 2, y1 / 2);
            } else {
                (y0, y1) = (y0.div_ceil(2), y1.div_ceil(2));
            }
        }
    }
    ((x0, x1, y0, y1), (ox, oy))
}

/// The horizontal and vertical splits of the first `k` levels of a decomposition (the
/// finest first; empty for both ways at every level).
pub(crate) fn splits(decomposition: &[u8], levels: u32, k: u32) -> (u32, u32) {
    if decomposition.is_empty() {
        return (k.min(levels), k.min(levels));
    }
    decomposition
        .iter()
        .take(k as usize)
        .fold((0, 0), |(x, y), &t| {
            (x + u32::from(t != 3), y + u32::from(t != 2))
        })
}

pub(crate) struct TileComp {
    pub res: Vec<Res>,
    pub grid: CompGrid,
}

/// A tile-component's geometry: resolutions, subbands, precincts and code-blocks.
/// A sub-band's quantization from its exponent and mantissa (E-2, E-3), dead-zone
/// adjustment and style.
fn band_quant(
    quant: &markers::Quant,
    exp: u8,
    mant: u16,
    nz: f32,
    precision: u32,
) -> Result<BandQuant> {
    let mb = i32::from(exp) + i32::from(quant.guard) - 1;
    if !(0..=30).contains(&mb) {
        return unsupported(format!("{mb} magnitude bit-planes in a subband"));
    }
    let step =
        ((1.0 + f64::from(mant) / 2048.0) * 2_f64.powi(precision as i32 - i32::from(exp))) as f32;
    Ok(BandQuant {
        mb: mb as u8,
        half_step: 0.5_f32 * step,
        nz2: 2.0 * nz,
        tcq: quant.tcq(),
    })
}

pub(crate) fn make_comp(
    comp: crate::Component,
    style: &markers::Style,
    quant: &markers::Quant,
    prec_quants: &[markers::PrecQuant],
    tile: (u32, u32, u32, u32),
) -> Result<TileComp> {
    let (dx, dy) = (u64::from(comp.dx), u64::from(comp.dy));
    let tcx0 = ceil_div(u64::from(tile.0), dx);
    let tcy0 = ceil_div(u64::from(tile.1), dy);
    let tcx1 = ceil_div(u64::from(tile.2), dx);
    let tcy1 = ceil_div(u64::from(tile.3), dy);
    let levels = u32::from(style.levels);
    let mut res = Vec::with_capacity(levels as usize + 1);
    let mut grid = Vec::with_capacity(levels as usize + 1);
    let mut qi = 0_usize;
    // Precincts and code-blocks are made for the whole tile-component before any packet is
    // read, so their count is held to a share of its samples, and to 2^21 (with code-blocks
    // of 64 by 64, a tile-component of eight billion samples): a codestream cannot ask for
    // more of them than memory holds.
    let samples = (tcx1 - tcx0).saturating_mul(tcy1 - tcy0);
    let budget = (samples / 8 + (1 << 16)).min(1 << 21);
    let mut made = 0_u64;
    let plan = crate::decomp::plan(style.levels, &style.decomposition, style.ads.as_ref())?;
    // Derived quantization (E-5, with F.2.4's n_b): a band's exponent the lowest band's less
    // the levels between them, counted in halves where a split goes one way alone.
    let depth2 = |r: u32| {
        let (nx, ny) = splits(&style.decomposition, levels, levels - r);
        nx + ny
    };
    let lowest2 = depth2(0);
    for r in 0..=levels {
        let (nx, ny) = splits(&style.decomposition, levels, levels - r);
        let (x0, y0) = (ceil_pow2(tcx0, nx), ceil_pow2(tcy0, ny));
        let (x1, y1) = (ceil_pow2(tcx1, nx), ceil_pow2(tcy1, ny));
        let (sx, sy) = if r == 0 {
            (false, false)
        } else {
            let t = plan.res_split[r as usize];
            (t != 3, t != 2)
        };
        let (ppx, ppy) = style.precincts[r as usize];
        let (ppx, ppy) = (u32::from(ppx), u32::from(ppy));
        let (pw, ph) = if x0 == x1 || y0 == y1 {
            (0, 0)
        } else {
            (
                (x1.div_ceil(1 << ppx) - (x0 >> ppx)) as u32,
                (y1.div_ceil(1 << ppy) - (y0 >> ppy)) as u32,
            )
        };
        if u64::from(pw) * u64::from(ph) > 1 << 24 {
            return corrupt("a resolution with more than 2^24 precincts");
        }
        let band_plans = &plan.bands[r as usize];
        let mut bands = Vec::with_capacity(band_plans.len());
        // Part 2's precinct quantizations of this level (A.3.11, A.3.12).
        let level_quants: Vec<&markers::PrecQuant> = prec_quants
            .iter()
            .filter(|q| u32::from(q.level) == r)
            .collect();
        if let Some(q) = level_quants
            .iter()
            .find(|q| u64::from(q.precinct) >= u64::from(pw) * u64::from(ph))
        {
            return corrupt(format!(
                "a precinct quantization for precinct {} of resolution level {r}, which has {}",
                q.precinct,
                u64::from(pw) * u64::from(ph)
            ));
        }
        for (j, bp) in band_plans.iter().enumerate() {
            let ((bx0, bx1, by0, by1), (ox, oy)) = follow((x0, x1, y0, y1), &bp.steps);
            // Precincts on the band's grid, halved along each way a split on its way halves
            // it (Table F.2), and code-blocks no larger.
            let (dx, dy) = bp.steps.iter().fold((0, 0), |(a, b), s| {
                (a + u32::from(s.across()), b + u32::from(s.down()))
            });
            if dx > ppx || dy > ppy {
                return corrupt(format!(
                    "a precinct of 2^{ppx} by 2^{ppy} at resolution {r} over sub-bands {dx} and \
                     {dy} splits deep"
                ));
            }
            let (cbgw, cbgh) = (ppx - dx, ppy - dy);
            let (tlbx, tlby) = ((x0 >> ppx) << cbgw, (y0 >> ppy) << cbgh);
            let xcb = u32::from(style.cbw).min(cbgw);
            let ycb = u32::from(style.cbh).min(cbgh);
            let index = qi;
            qi += 1;
            let nz = quant.nz(index)?;
            if nz != 0.0 && style.reversible {
                return corrupt("a variable dead-zone with a reversible transform (Annex C)");
            }
            if quant.tcq() && style.reversible {
                return corrupt("trellis coded quantization with a reversible transform (Annex D)");
            }
            let (exp, mant) = if quant.derived() {
                let n2 = depth2(r)
                    + bp.steps
                        .iter()
                        .map(|s| 1 + u32::from(s.split == 1))
                        .sum::<u32>();
                let fewer = lowest2 - n2.min(lowest2);
                if fewer % 2 != 0 {
                    return unsupported(
                        "derived quantization of a sub-band an odd number of half-levels from \
                         the lowest",
                    );
                }
                let (e, m) = quant.step(0)?;
                (e.saturating_sub((fewer / 2) as u8), m)
            } else {
                quant.step(index)?
            };
            let own = band_quant(quant, exp, mant, nz, comp.precision)?;
            // A precinct's QPD or QPC quantizes its sub-bands by their order in the level
            // (F.2.4). Derived quantization there is not read: what it derives from in a
            // level of its own is not stated.
            let prec_quant = |q: &markers::PrecQuant| -> Result<BandQuant> {
                let quant = &q.quant;
                if quant.derived() {
                    return unsupported("derived quantization in a QPD or QPC");
                }
                let nz = quant.nz(j)?;
                if nz != 0.0 && style.reversible {
                    return corrupt("a variable dead-zone with a reversible transform (Annex C)");
                }
                if quant.tcq() && style.reversible {
                    return corrupt(
                        "trellis coded quantization with a reversible transform (Annex D)",
                    );
                }
                let (exp, mant) = quant.step(j)?;
                band_quant(quant, exp, mant, nz, comp.precision)
            };
            made += u64::from(pw) * u64::from(ph);
            if made > budget {
                return Err(Error::Limit(format!(
                    "more than {budget} precincts and code-blocks in a tile-component of \
                     {samples} samples"
                )));
            }
            let mut precincts = Vec::with_capacity((pw * ph) as usize);
            for p in 0..pw * ph {
                let (px, py) = (u64::from(p % pw), u64::from(p / pw));
                let gx0 = tlbx + (px << cbgw);
                let gy0 = tlby + (py << cbgh);
                let rx0 = gx0.max(bx0);
                let ry0 = gy0.max(by0);
                let rx1 = (gx0 + (1 << cbgw)).min(bx1);
                let ry1 = (gy0 + (1 << cbgh)).min(by1);
                let (cw, ch) = if rx0 >= rx1 || ry0 >= ry1 {
                    (0, 0)
                } else {
                    (
                        (rx1.div_ceil(1 << xcb) - (rx0 >> xcb)) as u32,
                        (ry1.div_ceil(1 << ycb) - (ry0 >> ycb)) as u32,
                    )
                };
                made += u64::from(cw) * u64::from(ch);
                if made > budget {
                    return Err(Error::Limit(format!(
                        "more than {budget} precincts and code-blocks in a tile-component of \
                         {samples} samples"
                    )));
                }
                let mut blocks = Vec::with_capacity((cw * ch) as usize);
                for k in 0..cw * ch {
                    let bxs = ((rx0 >> xcb) + u64::from(k % cw)) << xcb;
                    let bys = ((ry0 >> ycb) + u64::from(k / cw)) << ycb;
                    blocks.push(Block {
                        x0: bxs.max(rx0) as u32,
                        y0: bys.max(ry0) as u32,
                        x1: (bxs + (1 << xcb)).min(rx1) as u32,
                        y1: (bys + (1 << ycb)).min(ry1) as u32,
                        lblock: 3,
                        ..Block::default()
                    });
                }
                let quant = match level_quants.iter().find(|q| u32::from(q.precinct) == p) {
                    Some(q) => Some(prec_quant(q)?).filter(|q| *q != own),
                    None => None,
                };
                precincts.push(Precinct {
                    blocks,
                    quant,
                    incl: TagTree::new(cw as usize, ch as usize),
                    zbp: TagTree::new(cw as usize, ch as usize),
                });
            }
            let mut path_x = vec![false; nx as usize];
            let mut path_y = vec![false; ny as usize];
            for s in &bp.steps {
                if s.across() {
                    path_x.push(s.high_x);
                }
                if s.down() {
                    path_y.push(s.high_y);
                }
            }
            let highs = bp
                .steps
                .iter()
                .map(|s| u8::from(s.across() && s.high_x) + u8::from(s.down() && s.high_y))
                .sum();
            bands.push(Band {
                kind: bp.kind,
                x0: bx0 as u32,
                x1: bx1 as u32,
                y1: by1 as u32,
                y0: by0 as u32,
                ox: ox as u32,
                oy: oy as u32,
                path_x,
                path_y,
                highs,
                mb: own.mb,
                half_step: own.half_step,
                nz2: own.nz2,
                tcq: own.tcq,
                precincts,
            });
        }
        let inner = plan.inner[r as usize]
            .iter()
            .map(|n| {
                let ((u0, u1, v0, v1), (ox, oy)) = follow((x0, x1, y0, y1), &n.steps);
                Inner {
                    x: ox as usize,
                    y: oy as usize,
                    w: (u1 - u0) as usize,
                    h: (v1 - v0) as usize,
                    casx: (u0 & 1) as usize,
                    casy: (v0 & 1) as usize,
                    lowx: (u1.div_ceil(2) - u0.div_ceil(2)) as usize,
                    lowy: (v1.div_ceil(2) - v0.div_ceil(2)) as usize,
                    across: n.split != 3,
                    down: n.split != 2,
                }
            })
            .collect();
        res.push(Res {
            x0: x0 as u32,
            y0: y0 as u32,
            x1: x1 as u32,
            y1: y1 as u32,
            bands,
            split: (sx, sy),
            inner,
        });
        grid.push(ResGrid {
            lx: nx,
            ly: ny,
            x0: x0 as u32,
            y0: y0 as u32,
            x1: x1 as u32,
            y1: y1 as u32,
            ppx: ppx as u8,
            ppy: ppy as u8,
            pw,
            ph,
        });
    }
    Ok(TileComp {
        res,
        grid: CompGrid {
            dx: comp.dx,
            dy: comp.dy,
            res: grid,
        },
    })
}

fn floor_log2(n: u32) -> u32 {
    31 - n.max(1).leading_zeros()
}

/// A new segment's most passes (B.10.7.1), from the style and the segment before it. With
/// bypass the first segment runs to the first raw pass (Part 1's 10, or where T.801 Annex
/// P's SXcod in bits 8 and 9 moves it), then raw pairs and cleanups alternate.
fn max_passes(cb_style: u16, previous: Option<&Seg>) -> u16 {
    if cb_style & 0x04 != 0 {
        1
    } else if cb_style & 0x01 != 0 {
        let first = crate::encode::bypass_start(cb_style);
        match previous {
            None => first,
            Some(p) if p.max_passes == 1 || p.max_passes == first => 2,
            Some(_) => 1,
        }
    } else {
        109
    }
}

/// What a packet header says of one code-block's contribution: the lengths of its new data.
enum Contribution {
    None,
    /// Part 1: (length, passes, segment index) for each length field.
    Part1(Vec<(usize, u16, usize)>),
    /// HT: (cleanup length, refinement length, passes in the set, set index, continuing).
    Ht {
        cleanup: usize,
        refinement: usize,
        passes: u8,
        set: u16,
        continuing: bool,
    },
}

pub(crate) struct Streams<'a> {
    pub data: &'a [u8],
    pub at: usize,
    pub headers: Option<&'a [u8]>,
    pub hat: usize,
}

/// Read one packet, keeping its data where `keep`.
pub(crate) fn read_packet(
    comp: &mut TileComp,
    id: PacketId,
    cb_style: u16,
    sop: bool,
    eph: bool,
    s: &mut Streams<'_>,
    keep: bool,
) -> Result<()> {
    if sop && s.data.get(s.at..s.at + 2) == Some(&[0xff, 0x91]) {
        s.at += 6;
    }
    let header: &[u8] = match s.headers {
        Some(h) => h.get(s.hat..).unwrap_or(&[]),
        None => s.data.get(s.at..).unwrap_or(&[]),
    };
    let mut bits = Bits::new(header);
    let ht = cb_style & 0x40 != 0;
    let res = &mut comp.res[usize::from(id.res)];
    let mut contributions = Vec::new();
    if bits.bit() == 1 {
        for band in &mut res.bands {
            let Some(prc) = band.precincts.get_mut(id.precinct as usize) else {
                return corrupt("a packet for a precinct the resolution lacks");
            };
            for (k, block) in prc.blocks.iter_mut().enumerate() {
                let included = if !block.included {
                    prc.incl.decode(&mut bits, k, i32::from(id.layer) + 1)
                } else {
                    bits.bit() == 1
                };
                if !included {
                    contributions.push(Contribution::None);
                    continue;
                }
                if !block.included {
                    let mut i = 0;
                    while !prc.zbp.decode(&mut bits, k, i) {
                        i += 1;
                        if i > 74 || bits.overrun {
                            return corrupt("a code-block's zero bit-planes past any bound");
                        }
                    }
                    block.zero_planes = (i - 1) as u8;
                    block.included = true;
                }
                let n = bits.passes();
                block.lblock += bits.comma()?;
                if ht && cb_style & 0x80 != 0 && !block.ht_decided && !block.part1 {
                    contributions.push(mixed_lengths(block, n, cb_style, &mut bits)?);
                } else if ht && !block.part1 {
                    contributions.push(ht_lengths(block, n, &mut bits)?);
                } else {
                    contributions.push(part1_lengths(block, n, cb_style, &mut bits, None)?);
                }
                if bits.overrun {
                    return Err(Error::Truncated(
                        "a packet header runs past the data".into(),
                    ));
                }
            }
        }
    }
    bits.align();
    if bits.overrun {
        return Err(Error::Truncated(
            "a packet header runs past the data".into(),
        ));
    }
    let mut hlen = bits.pos;
    if eph && header.get(hlen..hlen + 2) == Some(&[0xff, 0x92]) {
        hlen += 2;
    }
    match s.headers {
        Some(_) => s.hat += hlen,
        None => s.at += hlen,
    }
    // The packet's body: each contribution's bytes, in the same order.
    let mut contributions = contributions.into_iter();
    for band in &mut res.bands {
        for block in &mut band.precincts[id.precinct as usize].blocks {
            let Some(c) = contributions.next() else {
                return Ok(());
            };
            let total = match &c {
                Contribution::None => 0,
                Contribution::Part1(lens) => lens.iter().map(|l| l.0).sum(),
                Contribution::Ht {
                    cleanup,
                    refinement,
                    ..
                } => cleanup + refinement,
            };
            let bytes = s.data.get(s.at..s.at + total).ok_or_else(|| {
                Error::Truncated("a code-block's data runs past the tile's data".into())
            })?;
            s.at += total;
            if !keep {
                continue;
            }
            match c {
                Contribution::None => {}
                Contribution::Part1(lens) => {
                    block.data.extend_from_slice(bytes);
                    for (len, passes, index) in lens {
                        // Kept segments follow the signalled ones index for index.
                        while block.kept.len() <= index {
                            let max_passes = block.segs[block.kept.len()].max_passes;
                            block.kept.push(Seg {
                                max_passes,
                                passes: 0,
                                len: 0,
                            });
                        }
                        block.kept[index].passes += passes;
                        block.kept[index].len += len;
                    }
                }
                Contribution::Ht {
                    cleanup,
                    refinement,
                    passes,
                    set,
                    continuing,
                } => {
                    if continuing {
                        if let Some(h) = &mut block.ht
                            && h.index == set
                        {
                            block.data.extend_from_slice(bytes);
                            h.refinement += refinement;
                            h.passes += passes;
                        }
                    } else if cleanup > 0 {
                        block.data.clear();
                        block.data.extend_from_slice(bytes);
                        block.ht = Some(HtSet {
                            index: set,
                            cleanup,
                            refinement,
                            passes,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// A Part 1 code-block's length fields, a segment at a time (B.10.7); `first` the value and
/// width of the first field where HTMIX's test has read part of it.
fn part1_lengths(
    block: &mut Block,
    n: u32,
    cb_style: u16,
    bits: &mut Bits<'_>,
    mut first: Option<(u32, u32)>,
) -> Result<Contribution> {
    let mut lens = Vec::new();
    let mut left = n;
    while left > 0 {
        let open = block.segs.last().is_some_and(|g| g.passes < g.max_passes);
        if !open {
            let m = max_passes(cb_style, block.segs.last());
            block.segs.push(Seg {
                max_passes: m,
                passes: 0,
                len: 0,
            });
        }
        let g = block.segs.last_mut().expect("a segment");
        let take = left.min(u32::from(g.max_passes - g.passes));
        let nbits = block.lblock + floor_log2(take);
        if nbits > 32 {
            return corrupt("a codeword length field wider than 32 bits");
        }
        let len = match first.take() {
            None => bits.read(nbits) as usize,
            Some((value, width)) => {
                if width > nbits {
                    return corrupt("an HTMIX Part 1 length field narrower than HT's");
                }
                ((u64::from(value) << (nbits - width)) | u64::from(bits.read(nbits - width)))
                    as usize
            }
        };
        g.passes += take as u16;
        lens.push((len, take as u16, block.segs.len() - 1));
        left -= take;
    }
    block.signalled += n;
    Ok(Contribution::Part1(lens))
}

/// A code-block's first lengths in HTMIX (T.814 B.10.7.2): read as though its passes ended
/// in an HT cleanup pass, they are HT where Lblock exceeds 3 and the field holds more than 1
/// with its first bit clear; otherwise the field continues as a Part 1 block's. A zero field
/// is placeholder passes where the rest of a Part 1 field would be zero too.
fn mixed_lengths(
    block: &mut Block,
    n: u32,
    cb_style: u16,
    bits: &mut Bits<'_>,
) -> Result<Contribution> {
    let start = block.signalled;
    let end = start + n;
    let actual = start.max((end - 1) / 3 * 3);
    if !actual.is_multiple_of(3) {
        return corrupt("HT refinement passes before any cleanup pass");
    }
    let width = block.lblock + floor_log2(actual - start + 1);
    if width > 32 {
        return corrupt("an HT length field wider than 32 bits");
    }
    let value = bits.read(width);
    if value != 0 {
        if block.lblock > 3 && value > 1 && value >> (width - 1) == 0 {
            block.ht_decided = true;
            block.signalled = end;
            return ht_cleanup(block, n, bits, start, value as usize);
        }
        if start != 0 {
            return corrupt("Part 1 coding passes after HT placeholder passes");
        }
        block.part1 = true;
        return part1_lengths(block, n, cb_style, bits, Some((value, width)));
    }
    let all = block.lblock + floor_log2(n);
    if all > 32 {
        return corrupt("a length field wider than 32 bits");
    }
    let rest = if all > width {
        bits.read(all - width)
    } else {
        0
    };
    if rest != 0 {
        if start != 0 {
            return corrupt("Part 1 coding passes after HT placeholder passes");
        }
        block.part1 = true;
        return part1_lengths(block, n, cb_style, bits, Some((rest, all)));
    }
    block.signalled = end;
    Ok(Contribution::Ht {
        cleanup: 0,
        refinement: 0,
        passes: 0,
        set: (actual / 3) as u16,
        continuing: false,
    })
}

/// An HT code-block's length fields (ISO/IEC 15444-15 B.3, B.4).
fn ht_lengths(block: &mut Block, n: u32, bits: &mut Bits<'_>) -> Result<Contribution> {
    let start = block.signalled;
    let end = start + n;
    block.signalled = end;
    let final_set_start = (end - 1) / 3 * 3;
    let actual = start.max(final_set_start);
    let placeholder = actual - start;
    if !actual.is_multiple_of(3) {
        // Refinement passes added to the set already begun.
        if end > (start / 3 + 1) * 3 {
            return corrupt("HT refinement passes past their set");
        }
        let len = bits.read(block.lblock + u32::from(n > 1)) as usize;
        return Ok(Contribution::Ht {
            cleanup: 0,
            refinement: len,
            passes: if len == 0 { 0 } else { n as u8 },
            set: (start / 3) as u16,
            continuing: true,
        });
    }
    let cleanup_bits = block.lblock + floor_log2(placeholder + 1);
    if cleanup_bits > 32 {
        return corrupt("an HT length field wider than 32 bits");
    }
    let cleanup = bits.read(cleanup_bits) as usize;
    if cleanup == 0 {
        if !block.ht_nonempty {
            // Placeholder passes alone: one zero field as wide as all the passes need.
            let all = block.lblock + floor_log2(n);
            if all > cleanup_bits && bits.read(all - cleanup_bits) != 0 {
                return corrupt("an HT placeholder segment with a length");
            }
        }
        return Ok(Contribution::Ht {
            cleanup: 0,
            refinement: 0,
            passes: 0,
            set: (actual / 3) as u16,
            continuing: false,
        });
    }
    ht_cleanup(block, n, bits, start, cleanup)
}

/// The rest of an HT contribution once its cleanup segment's length is read: the refinement
/// segment's length where SigProp or MagRef passes follow.
fn ht_cleanup(
    block: &mut Block,
    n: u32,
    bits: &mut Bits<'_>,
    start: u32,
    cleanup: usize,
) -> Result<Contribution> {
    let end = start + n;
    let actual = start.max((end - 1) / 3 * 3);
    let coding = end - actual;
    if !(2..65535).contains(&cleanup) {
        return corrupt("an HT cleanup segment outside 2 to 65,534 bytes");
    }
    block.ht_nonempty = true;
    let refinement = if coding > 1 {
        bits.read(block.lblock + u32::from(coding > 2)) as usize
    } else {
        0
    };
    if refinement >= 2047 {
        return corrupt("an HT refinement segment of 2,047 bytes or more");
    }
    Ok(Contribution::Ht {
        cleanup,
        refinement,
        passes: if refinement == 0 { 1 } else { coding as u8 },
        set: (actual / 3) as u16,
        continuing: false,
    })
}

/// Annex D's inverse quantization of one code-block's indices (`values`, the block decoder's:
/// twice each magnitude plus the half step of the last bit-plane decoded, signed), written
/// through `put(row, column, coefficient)`. A block decoded to its last cleanup pass takes
/// the full TCQ reconstruction (D.4.1): the trellis walked in Part 1's scan order (stripes
/// of four rows, column by column; D.2), each index reconstructed by its state's union
/// quantizer (Figure D.2, Δ of D-1 the half step). Other blocks take the approximate
/// reconstruction (D.4.2): Part 1's, with the index's lowest bit cleared where it was decoded.
fn tcq_dequantize(
    block: &Block,
    band: BandQuant,
    values: &[i32],
    bw: usize,
    mut put: impl FnMut(usize, usize, f32),
) {
    let half = band.half_step;
    let planes = band.mb.saturating_sub(block.zero_planes);
    let passes: u32 = block.kept.iter().map(|g| u32::from(g.passes)).sum();
    let full = planes == 0 || passes >= 3 * u32::from(planes) - 2;
    if bw == 0 {
        return;
    }
    let bh = values.len() / bw;
    if !full {
        for (k, &v) in values.iter().enumerate() {
            // An odd value has its lowest bit-plane decoded: that bit cleared, reconstructed
            // at the middle of what is left (r = 1/2, E-6).
            let x = if v % 2 != 0 {
                let q = ((v.unsigned_abs() - 1) / 2) & !1;
                if q == 0 {
                    0.0
                } else {
                    v.signum() as f32 * (2 * q + 1) as f32 * half
                }
            } else {
                v as f32 * half
            };
            put(k / bw, k % bw, x);
        }
        return;
    }
    // Table D.4: A0 in states 0, 1, 4, 5; A1 in 2, 3, 6, 7. Table D.5: the next state by
    // the index's parity.
    const A1: [bool; 8] = [false, false, true, true, false, false, true, true];
    const NEXT: [[usize; 2]; 8] = [
        [0, 4],
        [4, 0],
        [1, 5],
        [5, 1],
        [6, 2],
        [2, 6],
        [7, 3],
        [3, 7],
    ];
    let mut state = 0;
    for top in (0..bh).step_by(4) {
        for col in 0..bw {
            for row in top..(top + 4).min(bh) {
                let v = values[row * bw + col];
                let mut q = v.signum() * ((v.unsigned_abs() as i32 - 1).max(0) / 2);
                let a1 = A1[state];
                if a1 && q.abs() == 1 {
                    q = -q;
                }
                // Figure D.2 in units of Δ: A0 (2q - 1) above zero, 2q below; A1 2q above,
                // (2q + 1) below.
                let r = match (a1, q.signum()) {
                    (_, 0) => 0,
                    (false, 1) => 2 * q - 1,
                    (false, _) => 2 * q,
                    (true, 1) => 2 * q,
                    (true, _) => 2 * q + 1,
                };
                // Towards zero by rΔ, r = 1/8 for |q| <= 2 (D.4.1's suggestion).
                let pull = if q.abs() <= 2 { 0.125 } else { 0.0 };
                let x = (r as f32 - r.signum() as f32 * pull) * half;
                put(row, col, x);
                state = NEXT[state][(q.unsigned_abs() % 2) as usize];
            }
        }
    }
}

/// Part 2's visual masking (T.801 E.3) of a tile-component's dequantized coefficients, before
/// the inverse wavelet: each sub-band of a resolution from minlevel up, in raster order,
/// E-4 with E-5 and E-6. The engine's coefficients and steps are the standard's divided by
/// gain_b (its steps leave the gain out), so |z / gain_b| is the coefficient and q̂Δ_b /
/// gain_b is q̂ times the band's step, and gain_b drops out:
/// w = 1 + a Σ|x̂_k|^β / |φ|; x = sign(z) (|z| w)^(1/α); x̂ = (q̂ Δ w)^(1/α),
/// a = (1000 / 2^(R_I - 1))^β; an empty neighbourhood gives w = 1.
fn apply_vms(plane: &mut [f32], w: usize, res: &[Res], v: &markers::Vms, precision: u32) {
    let a = (1000.0 / 2_f64.powi(precision as i32 - 1)).powf(v.beta);
    let inv_alpha = 1.0 / v.alpha;
    let win = usize::from(v.width);
    for (r, level) in res.iter().enumerate() {
        if r < usize::from(v.min_level) {
            continue;
        }
        for band in &level.bands {
            let bw = (band.x1 - band.x0) as usize;
            let bh = (band.y1 - band.y0) as usize;
            if bw == 0 || bh == 0 {
                continue;
            }
            let (ox, oy) = (band.ox as usize, band.oy as usize);
            let delta = 2.0 * f64::from(band.half_step);
            // q̂: ⌊|z| / Δ⌋, an Mb-bit number, its bits_retained most significant bits kept.
            let mb = u32::from(band.mb);
            let keep = if u32::from(v.bits) >= mb {
                u64::MAX
            } else {
                !((1_u64 << (mb - u32::from(v.bits))) - 1)
            };
            // Each coefficient's code-block, where the neighbourhood keeps within it.
            let block_of: Option<Vec<u32>> = v.blocks.then(|| {
                let mut ids = vec![0_u32; bw * bh];
                let mut id = 0;
                for p in &band.precincts {
                    for b in &p.blocks {
                        id += 1;
                        for y in b.y0..b.y1 {
                            let row = (y - band.y0) as usize * bw;
                            for x in b.x0..b.x1 {
                                ids[row + (x - band.x0) as usize] = id;
                            }
                        }
                    }
                }
                ids
            });
            let mut hat = vec![0.0_f64; bw * bh];
            for j in 0..bh {
                for i in 0..bw {
                    let k = j * bw + i;
                    let same = |n: usize| block_of.as_ref().is_none_or(|ids| ids[n] == ids[k]);
                    let (mut sum, mut count) = (0.0_f64, 0_u32);
                    // The rows above: win_width of them, 2 win_width + 1 wide; then the row's
                    // own win_width to the left (Figure E.3), within the band.
                    let (c0, c1) = (i.saturating_sub(win), (i + win).min(bw - 1));
                    for jj in j.saturating_sub(win)..j {
                        for ii in c0..=c1 {
                            let n = jj * bw + ii;
                            if same(n) {
                                sum += hat[n].abs().powf(v.beta);
                                count += 1;
                            }
                        }
                    }
                    for ii in c0..i {
                        let n = j * bw + ii;
                        if same(n) {
                            sum += hat[n].abs().powf(v.beta);
                            count += 1;
                        }
                    }
                    let weight = if count == 0 {
                        1.0
                    } else {
                        1.0 + a * sum / f64::from(count)
                    };
                    let at = (oy + j) * w + ox + i;
                    let z = f64::from(plane[at]);
                    let q = ((z.abs() / delta).floor() as u64) & keep;
                    hat[k] = (q as f64 * delta * weight).powf(inv_alpha);
                    plane[at] = (z.signum() * (z.abs() * weight).powf(inv_alpha)) as f32;
                }
            }
        }
    }
}

/// A tile-component's area at the resolution decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Rect {
    fn len(&self) -> usize {
        (self.x1 - self.x0) as usize * (self.y1 - self.y0) as usize
    }
}

/// A tile's decoded components, those not wanted `None`: the codestream's, or after Part 2's
/// component transform the image's.
type DecodedTile = Vec<Option<(Rect, Samples)>>;

/// A decoded tile with the DC offsets and NLTs its header puts in force, where it has them,
/// and whether Part 2's component transform has stages in it (no level shift then).
type TileOut = (
    DecodedTile,
    Option<Vec<f64>>,
    Option<Vec<markers::Nlt>>,
    bool,
);

/// A tile-component's samples at the resolution asked.
pub(crate) enum Samples {
    Int(Vec<i32>),
    Float(Vec<f32>),
}

/// Decode tile `t`: each component in `wanted` at resolution `levels - reduce`.
#[allow(clippy::too_many_arguments)]
fn decode_tile(
    cs: &Codestream<'_>,
    t: u32,
    wanted: &[bool],
    reduce: u32,
    layers: u16,
    threads: usize,
    max_samples: Option<u64>,
    stop: &Stop<'_>,
) -> Result<TileOut> {
    if !cs.tile_parts.iter().any(|p| p.tile == t) {
        // A tile the codestream leaves out: its samples stay zero, as OpenJPEG leaves them.
        return Ok((
            (0..cs.header.components.len()).map(|_| None).collect(),
            None,
            None,
            false,
        ));
    }
    let params = markers::tile_params(cs, t)?;
    let dco = params.dco.clone();
    let stages = params
        .part2_mct
        .as_ref()
        .or(cs.main.part2_mct.as_ref())
        .filter(|s| params.global.part2_mct && !s.is_empty());
    // Part 2's transform may take any component to make another.
    let all = vec![true; cs.main.codestream.len()];
    let wanted = if stages.is_some() { &all[..] } else { wanted };
    let rect = cs.header.tile_rect(t);
    let mut comps = (0..cs.main.codestream.len())
        .map(|c| {
            make_comp(
                cs.main.codestream[c],
                &params.styles[c],
                &params.quants[c],
                &params.prec_quants[c],
                rect,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    for (c, comp) in comps.iter().enumerate() {
        if wanted[c] && reduce >= comp.res.len() as u32 {
            return Err(Error::Request(format!(
                "a reduction of {reduce} where component {c} has {} resolution levels",
                comp.res.len()
            )));
        }
    }
    let grids: Vec<CompGrid> = comps
        .iter_mut()
        .map(|c| {
            std::mem::replace(
                &mut c.grid,
                CompGrid {
                    dx: 1,
                    dy: 1,
                    res: Vec::new(),
                },
            )
        })
        .collect();
    let sequence = packets::order(
        &grids,
        rect,
        params.global.layers,
        params.global.order,
        &params.poc,
    );
    for (comp, grid) in comps.iter_mut().zip(grids) {
        comp.grid = grid;
    }
    let mut streams = Streams {
        data: &params.data,
        at: 0,
        headers: params.headers.as_deref(),
        hat: 0,
    };
    let limit = layers.min(params.global.layers);
    for id in sequence {
        let c = usize::from(id.comp);
        let comp = &mut comps[c];
        let top = comp.res.len() as u32 - 1;
        let keep = wanted[c] && id.layer < limit && u32::from(id.res) + reduce <= top;
        if streams.at >= streams.data.len() && streams.headers.is_none() {
            break; // A tile whose last packets are absent decodes from those present.
        }
        read_packet(
            comp,
            id,
            params.styles[c].cb_style,
            params.global.sop,
            params.global.eph,
            &mut streams,
            keep,
        )?;
    }

    // The code-blocks, then each component's reconstruction.
    let mut out: DecodedTile = Vec::with_capacity(comps.len());
    for (c, comp) in comps.into_iter().enumerate() {
        if !wanted[c] {
            out.push(None);
            continue;
        }
        stop.check()?;
        let style = &params.styles[c];
        let top = comp.res.len() - 1 - reduce as usize;
        let w = (comp.res[top].x1 - comp.res[top].x0) as usize;
        let h = (comp.res[top].y1 - comp.res[top].y0) as usize;
        if max_samples.is_some_and(|m| (w * h) as u64 > m) {
            return Err(Error::Limit(format!("a {w} by {h} tile-component")));
        }
        let roi = params.roi[c];
        let vms = params.vms[c];
        if vms.is_some() && style.reversible {
            return unsupported("visual masking (VMS) of a reversibly coded component");
        }
        if vms.is_some() && !params.prec_quants[c].is_empty() {
            return unsupported("visual masking (VMS) with precinct-dependent quantization");
        }
        let ht = style.cb_style & 0x40 != 0;
        let mut jobs = Vec::new();
        for res in comp.res.iter().take(top + 1) {
            for band in &res.bands {
                let (ox, oy) = (band.ox as usize, band.oy as usize);
                for prc in &band.precincts {
                    for block in &prc.blocks {
                        if block.data.is_empty() {
                            continue;
                        }
                        jobs.push((
                            BlockInput {
                                block,
                                band,
                                q: prc.quant.unwrap_or_else(|| band.quant()),
                                cb_style: style.cb_style,
                                ht: ht && !block.part1,
                                roi,
                            },
                            ox + (block.x0 - band.x0) as usize,
                            oy + (block.y0 - band.y0) as usize,
                        ));
                    }
                }
            }
        }
        let decoded = blocks::decode_all(&jobs, threads, stop)?;
        let samples = if style.reversible {
            let mut plane = crate::zeroed::<i32>(w * h, "a tile-component")?;
            for ((job, x, y), values) in jobs.iter().zip(&decoded) {
                let bw = (job.block.x1 - job.block.x0) as usize;
                for (row, chunk) in values.chunks_exact(bw).enumerate() {
                    let at = (y + row) * w + x;
                    for (d, &v) in plane[at..at + bw].iter_mut().zip(chunk) {
                        *d = v / 2;
                    }
                }
            }
            if let Some(k) = &style.kernel {
                dwt::inverse_general(&mut plane, w, &comp.res[..=top], |x, cas| {
                    dwt::atk_line_i32(x, cas, k)
                });
            } else if style.decomposition.is_empty() && style.ads.is_none() {
                dwt::inverse_53(&mut plane, w, &comp.res[..=top], threads);
            } else {
                dwt::inverse_general(&mut plane, w, &comp.res[..=top], dwt::line_53_slice);
            }
            Samples::Int(plane)
        } else {
            let mut plane = crate::zeroed::<f32>(w * h, "a tile-component")?;
            for ((job, x, y), values) in jobs.iter().zip(&decoded) {
                let bw = (job.block.x1 - job.block.x0) as usize;
                let half = job.q.half_step;
                let nz2 = job.q.nz2;
                if job.q.tcq {
                    if job.ht || job.roi != 0 {
                        return unsupported(
                            "trellis coded quantization with HT code-blocks or a region of \
                             interest",
                        );
                    }
                    tcq_dequantize(job.block, job.q, values, bw, |row, col, v| {
                        plane[(y + row) * w + x + col] = v;
                    });
                    continue;
                }
                for (row, chunk) in values.chunks_exact(bw).enumerate() {
                    let at = (y + row) * w + x;
                    if nz2 == 0.0 {
                        for (d, &v) in plane[at..at + bw].iter_mut().zip(chunk) {
                            *d = v as f32 * half;
                        }
                    } else {
                        // C-3, the dead-zone adjustment taken towards zero on either side
                        // (read symmetrically; C-3 prints - nz_b for negative values too).
                        for (d, &v) in plane[at..at + bw].iter_mut().zip(chunk) {
                            let v = v as f32;
                            *d = if v == 0.0 {
                                0.0
                            } else {
                                (v - v.signum() * nz2) * half
                            };
                        }
                    }
                }
            }
            if let Some(v) = &vms {
                apply_vms(
                    &mut plane,
                    w,
                    &comp.res[..=top],
                    v,
                    cs.main.codestream[c].precision,
                );
            }
            if let Some(k) = &style.kernel {
                dwt::inverse_general(&mut plane, w, &comp.res[..=top], |x, cas| {
                    dwt::atk_line_f32(x, cas, k)
                });
            } else if style.decomposition.is_empty() && style.ads.is_none() {
                dwt::inverse_97(&mut plane, w, &comp.res[..=top], threads);
            } else {
                dwt::inverse_general(&mut plane, w, &comp.res[..=top], dwt::line_97_slice);
            }
            Samples::Float(plane)
        };
        let r = &comp.res[top];
        out.push(Some((
            Rect {
                x0: r.x0,
                y0: r.y0,
                x1: r.x1,
                y1: r.y1,
            },
            samples,
        )));
    }

    // Part 2's multiple component transform, stage by stage in the order MCO gives.
    if params.global.part2_mct {
        let Some(stages) = params.part2_mct.as_ref().or(cs.main.part2_mct.as_ref()) else {
            return corrupt("a tile asks for Part 2's component transform with no MCO");
        };
        if !stages.is_empty() {
            let comps_rect: Vec<Option<Rect>> =
                out.iter().map(|o| o.as_ref().map(|(r, _)| *r)).collect();
            out = apply_part2_mct(out, stages, cs.header.components.len())?;
            // Each image component the size of the main header's stages make it (the image's
            // planes are laid out so).
            for (c, o) in out.iter().enumerate() {
                let source = cs.main.output_source[c];
                let want = comps_rect.get(source).copied().flatten();
                if o.as_ref().map(|(r, _)| *r) != want {
                    return unsupported(
                        "a tile whose component transform makes an image component of another \
                         size than the main header's",
                    );
                }
            }
        }
    }

    // The colour transform, over the first three components where all are decoded alike.
    if params.global.mct {
        let size = |o: &Option<(Rect, Samples)>| {
            o.as_ref()
                .map(|(r, s)| (r.x1 - r.x0, r.y1 - r.y0, matches!(s, Samples::Int(_))))
        };
        let (a, b, c) = (size(&out[0]), size(&out[1]), size(&out[2]));
        if a.is_some() && a == b && b == c {
            let [x, y, z] = &mut out[..3] else {
                unreachable!()
            };
            let (x, y, z) = (
                &mut x.as_mut().expect("decoded").1,
                &mut y.as_mut().expect("decoded").1,
                &mut z.as_mut().expect("decoded").1,
            );
            match (x, y, z) {
                (Samples::Int(c0), Samples::Int(c1), Samples::Int(c2)) => {
                    for ((y, u), v) in c0.iter_mut().zip(c1.iter_mut()).zip(c2.iter_mut()) {
                        let g = y.wrapping_sub((u.wrapping_add(*v)) >> 2);
                        let r = v.wrapping_add(g);
                        let b = u.wrapping_add(g);
                        (*y, *u, *v) = (r, g, b);
                    }
                }
                (Samples::Float(c0), Samples::Float(c1), Samples::Float(c2)) => {
                    for ((y, u), v) in c0.iter_mut().zip(c1.iter_mut()).zip(c2.iter_mut()) {
                        let r = *y + (*v * 1.402_f32);
                        let g = *y - (*u * 0.34413_f32) - (*v * 0.71414_f32);
                        let b = *y + (*u * 1.772_f32);
                        (*y, *u, *v) = (r, g, b);
                    }
                }
                _ => return unsupported("a colour transform over components coded differently"),
            }
        }
    }
    let staged = stages.is_some();
    if !staged && out.len() != cs.header.components.len() {
        return unsupported(
            "a tile with no component transform stage where CBD states another number of \
             components than SIZ",
        );
    }
    Ok((out, dco, params.nlt, staged))
}

/// One intermediate component of Part 2's multiple component transform: its area and
/// samples, or none for a null component (T.801 J.2.3.1), which reads as zeros.
type Intermediate = Option<(Rect, Samples)>;

/// Part 2's inverse multiple component transform (T.801 J.2): each stage's collections read
/// the components the stage before left (the decoded ones first) and write the next stage's,
/// those no collection writes left null; the last stage's first `count` are the tile's image
/// components, each the area of its collection's first input that is not null. A null one
/// is zeros the size of the codestream component of its number.
fn apply_part2_mct(
    decoded: DecodedTile,
    stages: &[Vec<markers::Collection>],
    count: usize,
) -> Result<DecodedTile> {
    let rects: Vec<Option<Rect>> = decoded
        .iter()
        .map(|o| o.as_ref().map(|(r, _)| *r))
        .collect();
    let mut cur: Vec<Intermediate> = decoded;
    for stage in stages {
        let n = stage
            .iter()
            .flat_map(|k| k.outputs.iter())
            .max()
            .map_or(0, |&m| m + 1);
        let mut next: Vec<Intermediate> = (0..n).map(|_| None).collect();
        for k in stage {
            let inputs: Vec<Option<&(Rect, Samples)>> = k
                .inputs
                .iter()
                .map(|&c| cur.get(c).and_then(Option::as_ref))
                .collect();
            let rect = inputs
                .iter()
                .flatten()
                .next()
                .map(|(r, _)| *r)
                .ok_or_else(|| {
                    Error::Unsupported("a component collection of null components alone".into())
                })?;
            if inputs.iter().flatten().any(|(r, _)| *r != rect) {
                return unsupported("a component transform over components of other sizes");
            }
            let samples: Vec<Option<&Samples>> = inputs.iter().map(|i| i.map(|(_, s)| s)).collect();
            let outputs = transform_collection(k, &samples, rect.len())?;
            for (&w, v) in k.outputs.iter().zip(outputs) {
                next[w] = Some((rect, v));
            }
        }
        cur = next;
    }
    cur.resize_with(cur.len().max(count), || None);
    cur.truncate(count);
    for (c, o) in cur.iter_mut().enumerate() {
        if o.is_none() {
            let Some(&Some(rect)) = rects.get(c) else {
                return unsupported(format!(
                    "image component {c}, which no component transform stage makes"
                ));
            };
            *o = Some((rect, Samples::Int(vec![0; rect.len()])));
        }
    }
    Ok(cur)
}

/// One collection's inverse transform (T.801 J.3) over `len` samples of each input, null
/// inputs read as zeros: its outputs in order, offsets added.
fn transform_collection(
    k: &markers::Collection,
    inputs: &[Option<&Samples>],
    len: usize,
) -> Result<Vec<Samples>> {
    use markers::{ComponentKernel, Transform};
    let floats = || -> Vec<Vec<f32>> {
        inputs
            .iter()
            .map(|s| match s {
                None => vec![0.0; len],
                Some(Samples::Float(v)) => v.clone(),
                Some(Samples::Int(v)) => v.iter().map(|&x| x as f32).collect(),
            })
            .collect()
    };
    let ints = || -> Result<Vec<Vec<i32>>> {
        inputs
            .iter()
            .map(|s| match s {
                None => Ok(vec![0; len]),
                Some(Samples::Int(v)) => Ok(v.clone()),
                Some(Samples::Float(_)) => unsupported(
                    "a reversible component transform over irreversibly coded components",
                ),
            })
            .collect()
    };
    let offset = |j: usize| k.offsets.as_ref().map_or(0.0, |o| o[j]);
    let m = k.outputs.len();
    Ok(match &k.transform {
        // J-2: each output the matrix row's sum over the inputs, in single precision as
        // OpenJPEG takes it, then its offset.
        Transform::Decorrelation(matrix) => {
            let c = floats();
            (0..m)
                .map(|j| {
                    let mut w = match matrix {
                        Some(t) => {
                            let row: Vec<f32> = t[j * c.len()..(j + 1) * c.len()]
                                .iter()
                                .map(|&x| x as f32)
                                .collect();
                            (0..len)
                                .map(|i| {
                                    let mut acc = 0.0_f32;
                                    for (t, v) in row.iter().zip(&c) {
                                        acc += t * v[i];
                                    }
                                    acc
                                })
                                .collect()
                        }
                        None => c[j].clone(),
                    };
                    let o = offset(j) as f32;
                    if o != 0.0 {
                        w.iter_mut().for_each(|v| *v += o);
                    }
                    Samples::Float(w)
                })
                .collect()
        }
        // J-4 to J-6: N steps each changing one component by its row's rounded sum over the
        // others, a last one changing component N − 1 again and taking the sign of its scale,
        // then the offsets. Each S + t/2 is rounded down after its scale, exactly.
        Transform::Serm(array) => {
            let mut p = ints()?;
            let n = p.len();
            if let Some(t) = array {
                let t = |row: usize, i: usize| i128::from(t[row * n + i]);
                let floor = |sum: i128, scale: i128| (2 * sum + scale).div_euclid(2 * scale);
                for x in 0..len {
                    let mut v: Vec<i128> = p.iter().map(|c| i128::from(c[x])).collect();
                    for l in 0..n {
                        let k = n - 1 - l;
                        let sum: i128 = (0..n).filter(|&i| i != k).map(|i| t(l, i) * v[i]).sum();
                        v[k] -= floor(sum, t(l, k));
                    }
                    // J-5: the sum over components 0 to N − 2 (the scale's own term left out).
                    let scale = t(n, n - 1);
                    let sum: i128 = (0..n - 1).map(|i| t(n, i) * v[i]).sum();
                    v[n - 1] = scale.signum() * (v[n - 1] - floor(sum, scale.abs()));
                    for (c, &w) in p.iter_mut().zip(&v) {
                        c[x] = w.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32;
                    }
                }
            }
            p.into_iter()
                .enumerate()
                .map(|(j, mut c)| {
                    let o = offset(j) as i64;
                    if o != 0 {
                        for v in &mut c {
                            *v = (i64::from(*v) + o).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                                as i32;
                        }
                    }
                    Samples::Int(c)
                })
                .collect()
        }
        // J-11, J-12: each output its input and offset, with the outputs before it weighted.
        Transform::Dependency {
            array,
            reversible: false,
        } => {
            let c = floats();
            let mut w: Vec<Vec<f32>> = Vec::with_capacity(m);
            for j in 0..m {
                let o = offset(j);
                let row = array
                    .as_ref()
                    .map(|t| &t[j * j.saturating_sub(1) / 2..j * j.saturating_sub(1) / 2 + j]);
                let out: Vec<f32> = (0..len)
                    .map(|i| {
                        let mut v = f64::from(c[j][i]) + o;
                        if let Some(row) = row {
                            for (t, prev) in row.iter().zip(&w) {
                                v += t * f64::from(prev[i]);
                            }
                        }
                        v as f32
                    })
                    .collect();
                w.push(out);
            }
            w.into_iter().map(Samples::Float).collect()
        }
        // J-14, J-15: as the irreversible, each prediction's partial sum rounded down after
        // its divisor t_jj, a power of 2.
        Transform::Dependency {
            array,
            reversible: true,
        } => {
            let c = ints()?;
            let mut w: Vec<Vec<i32>> = Vec::with_capacity(m);
            for j in 0..m {
                let o = offset(j) as i64;
                // Row j: t_j0 .. t_j(j-1), then t_jj.
                let row = array.as_ref().filter(|_| j > 0).map(|t| {
                    let start = (j - 1) * (j + 2) / 2;
                    &t[start..start + j + 1]
                });
                let out: Vec<i32> = (0..len)
                    .map(|i| {
                        let y = i64::from(c[j][i]) + o;
                        let v = match row {
                            Some(row) => {
                                let d = row[j] as i64;
                                let mut s = d / 2;
                                for (t, prev) in row[..j].iter().zip(&w) {
                                    s += *t as i64 * i64::from(prev[i]);
                                }
                                s.div_euclid(d) + y
                            }
                            None => y,
                        };
                        v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
                    })
                    .collect();
                w.push(out);
            }
            w.into_iter().map(Samples::Int).collect()
        }
        // J.3.2.1: each sample's components its subbands, lowest first, synthesized along the
        // component axis from `origin`, then offset.
        Transform::Wavelet {
            kernel,
            levels,
            origin,
        } => {
            let lows = dwt::component_lows(u64::from(*origin), m, *levels);
            let reversible = match kernel {
                ComponentKernel::Irreversible97 => false,
                ComponentKernel::Reversible53 => true,
                ComponentKernel::Atk(a) => a.reversible,
            };
            if reversible {
                let c = ints()?;
                let mut w = vec![vec![0_i32; len]; m];
                let (mut line, mut scratch) = (vec![0_i32; m], Vec::new());
                for i in 0..len {
                    for (x, input) in line.iter_mut().zip(&c) {
                        *x = input[i];
                    }
                    match kernel {
                        ComponentKernel::Atk(a) => dwt::component_synthesis(
                            &mut line,
                            u64::from(*origin),
                            *levels,
                            |x, cas| dwt::atk_line_i32(x, cas, a),
                            &mut scratch,
                        ),
                        _ => dwt::component_synthesis(
                            &mut line,
                            u64::from(*origin),
                            *levels,
                            dwt::line_53_slice,
                            &mut scratch,
                        ),
                    }
                    for (j, out) in w.iter_mut().enumerate() {
                        out[i] = (i64::from(line[j]) + offset(j) as i64)
                            .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                            as i32;
                    }
                }
                w.into_iter().map(Samples::Int).collect()
            } else {
                let c = floats();
                let mut w = vec![vec![0_f32; len]; m];
                let (mut line, mut scratch) = (vec![0_f32; m], Vec::new());
                for i in 0..len {
                    // The engine's lines scale highs by 2/K, folding in the subband gain its
                    // dequantization leaves out; these subbands are the standard's, so their
                    // highs are halved first, to the standard's 1/K.
                    for (j, (x, input)) in line.iter_mut().zip(&c).enumerate() {
                        *x = if j < lows { input[i] } else { 0.5 * input[i] };
                    }
                    match kernel {
                        ComponentKernel::Atk(a) => dwt::component_synthesis(
                            &mut line,
                            u64::from(*origin),
                            *levels,
                            |x, cas| dwt::atk_line_f32(x, cas, a),
                            &mut scratch,
                        ),
                        _ => dwt::component_synthesis(
                            &mut line,
                            u64::from(*origin),
                            *levels,
                            dwt::line_97_slice,
                            &mut scratch,
                        ),
                    }
                    for (j, out) in w.iter_mut().enumerate() {
                        out[i] = line[j] + offset(j) as f32;
                    }
                }
                w.into_iter().map(Samples::Float).collect()
            }
        }
    })
}

/// Decode `params` of `cs`.
pub(crate) fn decode(
    cs: &Codestream<'_>,
    params: &DecodeParams,
    stop: &Stop<'_>,
) -> Result<Vec<Plane>> {
    let h = &cs.header;
    let n = h.components.len();
    let order: Vec<usize> = match &params.components {
        Some(v) => v.clone(),
        None => (0..n).collect(),
    };
    if order.is_empty() {
        return Err(Error::Request("no component asked for".into()));
    }
    if let Some(&c) = order.iter().find(|&&c| c >= n) {
        return Err(Error::Request(format!("component {c} of {n}")));
    }
    for c in &order {
        if h.components[*c].precision > 31 {
            return unsupported(format!("component {c} of more than 31 bits"));
        }
    }
    let mut wanted = vec![false; n];
    for &c in &order {
        wanted[c] = true;
    }
    if cs.main.global.mct && order.iter().any(|&c| c < 3) {
        // The colour transform needs all three.
        wanted[..3].iter_mut().for_each(|w| *w = true);
    }
    let (ax0, ay0, ax1, ay1) = params.area.unwrap_or((h.x0, h.y0, h.x1, h.y1));
    let (ax0, ay0) = (ax0.max(h.x0), ay0.max(h.y0));
    let (ax1, ay1) = (ax1.min(h.x1), ay1.min(h.y1));
    if ax0 >= ax1 || ay0 >= ay1 {
        return Err(Error::Request("the area holds none of the image".into()));
    }
    if params.reduce > 32 {
        return Err(Error::Request(format!("a reduction of {}", params.reduce)));
    }
    // Each component's reduction across and down: its finest levels' splits.
    let reduced = |c: usize| -> (u32, u32) {
        let c = cs.main.output_source[c];
        let style = cs.main.coc[c].as_ref().unwrap_or(&cs.main.style);
        splits(&style.decomposition, u32::from(style.levels), params.reduce)
    };
    let scale = |a: u32, d: u32, by: u32| -> u32 {
        ceil_pow2(ceil_div(u64::from(a), u64::from(d)), by) as u32
    };
    let mut planes = Vec::with_capacity(order.len());
    let mut total = 0_u64;
    for &c in &order {
        let comp = h.components[c];
        let (rx, ry) = reduced(c);
        let (x0, y0) = (scale(ax0, comp.dx, rx), scale(ay0, comp.dy, ry));
        let (x1, y1) = (scale(ax1, comp.dx, rx), scale(ay1, comp.dy, ry));
        let samples = u64::from(x1 - x0) * u64::from(y1 - y0);
        total += samples;
        if params.max_samples.is_some_and(|m| total > m) {
            return Err(Error::Limit(format!(
                "{total} samples, past the {} allowed",
                params.max_samples.unwrap_or(0)
            )));
        }
        planes.push(Plane {
            component: c,
            width: x1 - x0,
            height: y1 - y0,
            x0,
            y0,
            precision: comp.precision,
            signed: comp.signed,
            // Filled as tiles are delivered: in order where one tile covers it.
            data: crate::reserved(samples as usize, "a delivered plane")?,
        });
    }
    // The tiles the area meets.
    let p0 = (ax0 - h.tx0) / h.tw;
    let q0 = (ay0 - h.ty0) / h.th;
    let p1 = (ax1 - 1 - h.tx0) / h.tw;
    let q1 = (ay1 - 1 - h.ty0) / h.th;
    let layers = params.layers.unwrap_or(u16::MAX);
    for q in q0..=q1 {
        for p in p0..=p1 {
            stop.check()?;
            let t = q * h.tiles_across + p;
            let (comps, dco, tile_nlt, staged) = decode_tile(
                cs,
                t,
                &wanted,
                params.reduce,
                layers,
                params.threads.max(1),
                params.max_samples,
                stop,
            )?;
            for plane in &mut planes {
                let c = plane.component;
                let Some((tc, samples)) = &comps[c] else {
                    continue;
                };
                let top = tc;
                let tw = (top.x1 - top.x0) as usize;
                let comp = h.components[c];
                // Part 2's DC offset (B.2) in place of the level shift: a whole number takes
                // the shift's paths; a fraction is added before rounding.
                let offset = dco.as_ref().map(|o| o[c]);
                let fraction = offset.filter(|o| o.fract() != 0.0);
                let shift = match offset {
                    Some(o) if fraction.is_none() => o as i64,
                    Some(_) => 0,
                    // With Part 2's transform the components are not level shifted: its offsets
                    // stand for the shifts (T.801 J.2.1; where MCO states no stage, the tile's
                    // shifts are made).
                    None if staged || cs.main.codestream[c].signed => 0,
                    None => 1_i64 << (cs.main.codestream[c].precision - 1),
                };
                let (lo, hi) = if comp.signed {
                    (
                        -(1_i64 << (comp.precision - 1)),
                        (1_i64 << (comp.precision - 1)) - 1,
                    )
                } else {
                    (0, (1_i64 << comp.precision) - 1)
                };
                let xs = top.x0.max(plane.x0);
                let xe = top.x1.min(plane.x0 + plane.width);
                let ys = top.y0.max(plane.y0);
                let ye = top.y1.min(plane.y0 + plane.height);
                if xs >= xe || ys >= ye {
                    continue;
                }
                // A tile covering the whole plane writes its rows in order onto it, unwritten;
                // others onto zeros.
                let total = plane.width as usize * plane.height as usize;
                let fresh = plane.data.is_empty()
                    && (xs, xe, ys, ye)
                        == (
                            plane.x0,
                            plane.x0 + plane.width,
                            plane.y0,
                            plane.y0 + plane.height,
                        );
                if !fresh && plane.data.len() != total {
                    plane.data.resize(total, 0);
                }
                for y in ys..ye {
                    let src = (y - top.y0) as usize * tw + (xs - top.x0) as usize;
                    let dst =
                        (y - plane.y0) as usize * plane.width as usize + (xs - plane.x0) as usize;
                    let n = (xe - xs) as usize;
                    let out = Out {
                        data: &mut plane.data,
                        fresh,
                        at: dst,
                    };
                    // Up to 24 bits a sample, the bounds less the shift are exact in f32 and
                    // i32, so the clamp is made before the shift, over lanes.
                    let narrow = comp.precision <= 24;
                    if let Some(f) = fraction {
                        let near = |v: f64| (v + f).round_ties_even().clamp(lo as f64, hi as f64);
                        match samples {
                            Samples::Int(v) => {
                                out.put(&v[src..src + n], |s| near(f64::from(s)) as i32);
                            }
                            Samples::Float(v) => {
                                out.put(&v[src..src + n], |s| {
                                    let s = if s.is_nan() { 0.0 } else { f64::from(s) };
                                    near(s) as i32
                                });
                            }
                        }
                        continue;
                    }
                    match samples {
                        Samples::Int(v) if narrow => {
                            let (l, h, k) =
                                ((lo - shift) as i32, (hi - shift) as i32, shift as i32);
                            out.put(&v[src..src + n], |s| s.clamp(l, h) + k);
                        }
                        Samples::Int(v) => {
                            out.put(&v[src..src + n], |s| {
                                (i64::from(s) + shift).clamp(lo, hi) as i32
                            });
                        }
                        Samples::Float(v) if comp.precision <= 22 => {
                            // Clamped to the bounds, then rounded to the nearest, ties to even,
                            // by adding 1.5 · 2^23, whose sum's low bits are then the integer:
                            // the same as rounding first for whole-number bounds, and over lanes.
                            let (l, h, k) =
                                ((lo - shift) as f32, (hi - shift) as f32, shift as i32);
                            out.put(&v[src..src + n], |s| rounded_within(s, l, h) + k);
                        }
                        Samples::Float(v) if narrow => {
                            let (l, h, k) =
                                ((lo - shift) as f32, (hi - shift) as f32, shift as i32);
                            out.put(&v[src..src + n], |s| {
                                // NaN as zero, as the cast below makes it.
                                let s = if s.is_nan() { 0.0 } else { s };
                                // round_even's arithmetic without its branches, so the loop
                                // runs over lanes: a sign kept apart, and -0 is 0 as an i32.
                                const BIG: f32 = 8_388_608.0;
                                let a = s.abs();
                                let r = if a < BIG { (a + BIG) - BIG } else { a };
                                (r.copysign(s).max(l).min(h) as i32) + k
                            });
                        }
                        Samples::Float(v) => {
                            out.put(&v[src..src + n], |s| {
                                if s > i32::MAX as f32 {
                                    hi as i32
                                } else if s < i32::MIN as f32 {
                                    lo as i32
                                } else {
                                    (i64::from(round_even(s) as i32) + shift).clamp(lo, hi) as i32
                                }
                            });
                        }
                    }
                }
                // Part 2's NLT, last of all: the tile's own where its header has one (A.3.10).
                let nlt = tile_nlt.as_ref().map_or(&cs.main.nlt[c], |t| &t[c]);
                if nlt_depth(nlt, comp) != nlt_depth(&cs.main.nlt[c], comp) {
                    return unsupported(
                        "a tile's NLT giving samples of another depth or sign than the main \
                         header's",
                    );
                }
                if !matches!(nlt, markers::Nlt::None) {
                    let n = (xe - xs) as usize;
                    for y in ys..ye {
                        let dst = (y - plane.y0) as usize * plane.width as usize
                            + (xs - plane.x0) as usize;
                        apply_nlt(
                            nlt,
                            comp.precision,
                            comp.signed,
                            &mut plane.data[dst..dst + n],
                        );
                    }
                }
            }
        }
    }
    // A plane no tile wrote is zeros.
    for plane in &mut planes {
        plane
            .data
            .resize(plane.width as usize * plane.height as usize, 0);
    }
    // The depth and sign Part 2's NLT gives (applied tile by tile above).
    for plane in &mut planes {
        (plane.precision, plane.signed) =
            nlt_depth(&cs.main.nlt[plane.component], h.components[plane.component]);
    }
    Ok(planes)
}

/// Where a delivered row goes: onto the end of a plane being written in order (`fresh`), or
/// over its samples from `at`.
struct Out<'a> {
    data: &'a mut Vec<i32>,
    fresh: bool,
    at: usize,
}

impl Out<'_> {
    #[inline(always)]
    fn put<T: Copy>(self, src: &[T], f: impl Fn(T) -> i32) {
        if self.fresh {
            // Through a run kept in cache, so that the arithmetic runs over lanes.
            let mut run = [0; 64];
            for part in src.chunks(64) {
                for (o, &s) in run.iter_mut().zip(part) {
                    *o = f(s);
                }
                self.data.extend_from_slice(&run[..part.len()]);
            }
        } else {
            for (o, &s) in self.data[self.at..self.at + src.len()].iter_mut().zip(src) {
                *o = f(s);
            }
        }
    }
}

/// The depth and sign of the samples an NLT gives a component (its own for types 0 and 3).
fn nlt_depth(nlt: &markers::Nlt, comp: markers::Component) -> (u32, bool) {
    match nlt {
        markers::Nlt::Gamma { depth, signed, .. } | markers::Nlt::Lut { depth, signed, .. } => {
            (*depth, *signed)
        }
        _ => (comp.precision, comp.signed),
    }
}

/// Part 2's non-linear point transform (Annex K) of `data`, samples of a `precision`-bit
/// component, signed or not.
fn apply_nlt(nlt: &markers::Nlt, precision: u32, signed_in: bool, data: &mut [i32]) {
    // A b-bit component's largest value, which normalization takes to 1 (K.2.1: f_y and f_z
    // of K-3, read as 2^(b-1) - 1 for signed components; K-3 prints 2^b - 1 for both).
    let most = |bits: u32, signed: bool| {
        if signed {
            ((1_u64 << (bits - 1)) - 1) as f64
        } else {
            ((1_u64 << bits) - 1) as f64
        }
    };
    let bounds = |bits: u32, signed: bool| {
        if signed {
            (
                -(1_i64 << (bits - 1)) as f64,
                ((1_i64 << (bits - 1)) - 1) as f64,
            )
        } else {
            (0.0, ((1_i64 << bits) - 1) as f64)
        }
    };
    match nlt {
        markers::Nlt::None => {}
        &markers::Nlt::Gamma {
            e,
            s,
            t,
            a,
            b,
            depth,
            signed,
        } => {
            // K-4 (with Cor. 4's A_S = f_y / f_z^E · A), then K-5 on the samples, rounded to
            // the nearest and clamped to BDnlt's range.
            let (fy, fz) = (most(precision, signed_in), most(depth, signed));
            let (ts, ss, as_, bs) = (fy * t, fy / fz * s, fy / fz.powf(e) * a, fy * b);
            let (lo, hi) = bounds(depth, signed);
            for v in data.iter_mut() {
                let y = f64::from(*v);
                let z = if y < -ts {
                    -((y.abs() + bs) / as_).powf(1.0 / e)
                } else if y <= ts {
                    y / ss
                } else {
                    ((y + bs) / as_).powf(1.0 / e)
                };
                *v = z.round_ties_even().clamp(lo, hi) as i32;
            }
        }
        markers::Nlt::Lut {
            dmin,
            dmax,
            values,
            depth,
            signed,
        } => {
            // K-7 to K-9: the input normalized to 0..1 (signed ones shifted), clipped to Dmin
            // to Dmax, interpolated between the table's points, then scaled to BDnlt's range.
            let by = precision;
            let span = ((1_u64 << by) - 1) as f64;
            let shift = if signed_in {
                (1_u64 << (by - 1)) as f64
            } else {
                0.0
            };
            let delta = (dmax - dmin) / (values.len() - 1) as f64;
            let scale = ((1_u64 << *depth) - 1) as f64;
            let offset = if *signed {
                (1_u64 << (depth - 1)) as f64
            } else {
                0.0
            };
            let (lo, hi) = bounds(*depth, *signed);
            let last = values.len() - 1;
            for v in data.iter_mut() {
                let y = ((f64::from(*v) + shift) / span).clamp(*dmin, *dmax);
                let at = (y - dmin) / delta;
                let k = (at.floor() as usize).min(last);
                let z = if k == last {
                    values[last]
                } else {
                    values[k] + (at - k as f64) * (values[k + 1] - values[k])
                };
                *v = (z * scale - offset).round_ties_even().clamp(lo, hi) as i32;
            }
        }
        markers::Nlt::BinaryComplement => {
            // Amendment 3's binary complement: each negative `z` of a `b`-bit signed
            // component becomes min(-2^(b-1) - z - 1, -1). It leaves unsigned components be.
            if !signed_in {
                return;
            }
            let low = -(1_i64 << (precision - 1));
            for v in data.iter_mut() {
                if *v < 0 {
                    *v = (low - i64::from(*v) - 1).min(-1) as i32;
                }
            }
        }
    }
}
