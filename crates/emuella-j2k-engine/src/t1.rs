// SPDX-License-Identifier: Apache-2.0
//! Part 1's code-block decoder (Annex D): the significance propagation, magnitude refinement
//! and cleanup passes over the MQ decoder (Annex C), with every code-block style.
//!
//! Each stripe column's four samples share one flag word: the significance of the eighteen
//! samples from the row above to the row below, the column either side included, the signs
//! of its six, and its four samples' visits and refinements, kept as samples turn
//! significant, so a sample's neighbourhood is one shift and each context a table lookup. Samples are reconstructed as
//! OpenJPEG reconstructs them: a sample known down to bit-plane `p` holds (2μ + 1) · 2^p, its
//! magnitude μ above `p` doubled with half a step added.

use crate::{Error, Result};

/// The significance of row `k` (0 the row above the stripe, 5 the row below) and column `dx`
/// (0 west, 1 the stripe's own, 2 east) is bit `3k + dx`.
const SIGS: u32 = 0x3_ffff;
/// The sign of the own column's row `k`, negative where set.
const fn chi(k: usize) -> u32 {
    1 << (18 + k)
}
/// The stripe's rows' visits in the current bit-plane, from bit 24.
const VISITS: u32 = 0xf << 24;
const fn visit(r: usize) -> u32 {
    1 << (24 + r)
}
/// The stripe's rows' first refinements done, from bit 28.
const fn refined(r: u32) -> u32 {
    1 << (28 + r)
}
/// A sample's own significance in its neighbourhood of nine.
const SELF: u32 = 0x10;
/// Its eight neighbours in its neighbourhood of nine.
const AROUND: u32 = 0x1ef;
/// The row below the stripe, left out in the vertically causal mode.
const BELOW: u32 = 0x7 << 15;

/// Room for the flags of any code-block: at most 4096 samples, at most 1024 a side, with the
/// padding; indices are masked to it, which no in-range index changes.
const FLAGS: usize = 4096;
/// Room for any code-block's magnitudes, four to a flag word.
const MAGS: usize = 4 * FLAGS;
/// The most samples a code-block holds.
const SAMPLES: usize = 4096;

/// A block's flags and magnitudes, kept between blocks.
pub(crate) struct Scratch {
    flags: Box<[u32; FLAGS]>,
    mags: Box<[i32; MAGS]>,
}

impl Scratch {
    pub(crate) fn new() -> Self {
        Self {
            flags: Box::new([0; FLAGS]),
            mags: Box::new([0; MAGS]),
        }
    }
}

const RUN: usize = 17;
const UNIFORM: usize = 18;

/// The zero-coding context of eight neighbours' significance (Table D.1), for LL and LH,
/// for HL (rows and columns swapped), and for HH.
const fn zero_contexts(kind: u8) -> [u8; 256] {
    let mut t = [0_u8; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u32;
        let (mut h, mut v) = (((b >> 2) & 1) + ((b >> 3) & 1), (b & 1) + ((b >> 1) & 1));
        let d = ((b >> 4) & 1) + ((b >> 5) & 1) + ((b >> 6) & 1) + ((b >> 7) & 1);
        if kind == 1 {
            let t = h;
            h = v;
            v = t;
        }
        t[i] = if kind == 3 {
            let hv = h + v;
            match (d, hv) {
                (3.., _) => 8,
                (2, 1..) => 7,
                (2, _) => 6,
                (1, 2..) => 5,
                (1, 1) => 4,
                (1, _) => 3,
                (_, 2..) => 2,
                (_, 1) => 1,
                _ => 0,
            }
        } else {
            match (h, v, d) {
                (2, _, _) => 8,
                (1, 1.., _) => 7,
                (1, _, 1..) => 6,
                (1, _, _) => 5,
                (_, 2, _) => 4,
                (_, 1, _) => 3,
                (_, _, 2..) => 2,
                (_, _, 1) => 1,
                _ => 0,
            }
        };
        i += 1;
    }
    t
}

/// The zero-coding context of a neighbourhood of nine (bits 0 to 2 the row above, west to
/// east, 3 to 5 the sample's own row, 6 to 8 the row below), by band kind.
const fn zero_nine(kind: u8) -> [u8; 512] {
    let eight = zero_contexts(kind);
    let mut t = [0_u8; 512];
    let mut n = 0;
    while n < 512 {
        // The eight-neighbour key: north, south, west, east, then the four diagonals.
        let k = bit(n, 1)
            | bit(n, 7) << 1
            | bit(n, 3) << 2
            | bit(n, 5) << 3
            | bit(n, 0) << 4
            | bit(n, 2) << 5
            | bit(n, 6) << 6
            | bit(n, 8) << 7;
        t[n] = eight[k];
        n += 1;
    }
    t
}

const fn bit(n: usize, i: usize) -> usize {
    (n >> i) & 1
}

const ZERO: [[u8; 512]; 4] = [zero_nine(0), zero_nine(1), zero_nine(2), zero_nine(3)];

/// The sign context and the bit it is flipped by (Table D.3), from four neighbours'
/// significance (bits 0 to 3: north, south, west, east) and signs (bits 4 to 7).
const fn sign_contexts() -> [(u8, u8); 256] {
    let mut t = [(0_u8, 0_u8); 256];
    let mut i = 0;
    while i < 256 {
        let h = clamp(one(i, 2, 6) + one(i, 3, 7));
        let v = clamp(one(i, 0, 4) + one(i, 1, 5));
        t[i] = match (h, v) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, _) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (9, 0),
            (0, _) => (10, 1),
            (_, 1) => (11, 1),
            (_, 0) => (12, 1),
            _ => (13, 1),
        };
        i += 1;
    }
    t
}

const fn one(i: usize, sig: usize, neg: usize) -> i32 {
    if (i >> sig) & 1 == 0 {
        0
    } else if (i >> neg) & 1 == 0 {
        1
    } else {
        -1
    }
}

const fn clamp(v: i32) -> i32 {
    if v > 1 {
        1
    } else if v < -1 {
        -1
    } else {
        v
    }
}

const SIGN: [(u8, u8); 256] = sign_contexts();

/// [`SIGN`] by the key the passes make from a flag word: significance north, west, east and
/// south at bits 1, 3, 5 and 7, signs north and south at bits 0 and 2, west and east at 8
/// and 9.
const fn sign_nine() -> [(u8, u8); 1024] {
    let mut t = [(0_u8, 0_u8); 1024];
    let mut k = 0;
    while k < 1024 {
        let sig = ((k >> 1) & 1) | ((k >> 7) & 1) << 1 | ((k >> 3) & 1) << 2 | ((k >> 5) & 1) << 3;
        let neg = (k & 1) | ((k >> 2) & 1) << 1 | ((k >> 8) & 1) << 2 | ((k >> 9) & 1) << 3;
        t[k] = SIGN[sig | neg << 4];
        k += 1;
    }
    t
}

const SIGN_NINE: [(u8, u8); 1024] = sign_nine();

/// The 47 states of Table C.2, each as (Qe, next state on an MPS, next on an LPS, switch).
#[rustfmt::skip]
const STATES: [(u32, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true), (0x3401, 2, 6, false), (0x1801, 3, 9, false),
    (0x0ac1, 4, 12, false), (0x0521, 5, 29, false), (0x0221, 38, 33, false),
    (0x5601, 7, 6, true), (0x5401, 8, 14, false), (0x4801, 9, 14, false),
    (0x3801, 10, 14, false), (0x3001, 11, 17, false), (0x2401, 12, 18, false),
    (0x1c01, 13, 20, false), (0x1601, 29, 21, false), (0x5601, 15, 14, true),
    (0x5401, 16, 14, false), (0x5101, 17, 15, false), (0x4801, 18, 16, false),
    (0x3801, 19, 17, false), (0x3401, 20, 18, false), (0x3001, 21, 19, false),
    (0x2801, 22, 19, false), (0x2401, 23, 20, false), (0x2201, 24, 21, false),
    (0x1c01, 25, 22, false), (0x1801, 26, 23, false), (0x1601, 27, 24, false),
    (0x1401, 28, 25, false), (0x1201, 29, 26, false), (0x1101, 30, 27, false),
    (0x0ac1, 31, 28, false), (0x09c1, 32, 29, false), (0x08a1, 33, 30, false),
    (0x0521, 34, 31, false), (0x0441, 35, 32, false), (0x02a1, 36, 33, false),
    (0x0221, 37, 34, false), (0x0141, 38, 35, false), (0x0111, 39, 36, false),
    (0x0085, 40, 37, false), (0x0049, 41, 38, false), (0x0025, 42, 39, false),
    (0x0015, 43, 40, false), (0x0009, 44, 41, false), (0x0005, 45, 42, false),
    (0x0001, 45, 43, false), (0x5601, 46, 46, false),
];

/// Each (state, MPS) as one entry, index `state << 1 | mps`: the MPS in bit 0, the entry after
/// an MPS from bit 1, after an LPS from bit 8, and Qe shifted up sixteen in the high half, as
/// the decoder keeps A.
const fn table() -> [u64; 128] {
    let mut t = [0_u64; 128];
    let mut i = 0;
    while i < 94 {
        let (qe, nmps, nlps, switch) = STATES[i >> 1];
        let mps = (i & 1) as u64;
        let after_mps = ((nmps as u64) << 1) | mps;
        let after_lps = ((nlps as u64) << 1) | (mps ^ switch as u64);
        t[i] = mps | (after_mps << 1) | (after_lps << 8) | ((qe as u64) << 48);
        i += 1;
    }
    t
}

const TABLE: [u64; 128] = table();
/// Qe's bits in a [`TABLE`] entry.
const QE: u64 = 0xffff << 48;

/// Each context's state and most probable symbol as its [`TABLE`] entry itself, so a decision
/// reads it with no lookup and only a change of state looks one up.
type Contexts = [u64; 32];

fn initial_contexts() -> Contexts {
    let mut c = [TABLE[0]; 32];
    c[0] = TABLE[4 << 1];
    c[RUN] = TABLE[3 << 1];
    c[UNIFORM] = TABLE[46 << 1];
    c
}

/// The MQ decoder (C.3), or the raw bits of a bypassed pass. C.3's 32-bit register C is the
/// high half of `c`, and A, like Qe in a context's entry, is kept in line with it at the top of
/// 64 bits, so none is shifted to be compared. The bytes after those C holds are read ahead
/// into the low half, `ct` bits in all that renormalization can shift in before more are read,
/// so that bytes are fetched several at a time rather than as each runs out.
#[derive(Clone, Copy)]
struct Mq<'a> {
    data: &'a [u8],
    at: usize,
    a: u64,
    c: u64,
    ct: u32,
    raw: bool,
    byte: u32,
}

impl<'a> Mq<'a> {
    fn new(data: &'a [u8], raw: bool) -> Self {
        let mut d = Self {
            data,
            at: 0,
            a: 0x8000 << 48,
            c: 0,
            ct: 0,
            raw,
            byte: 0,
        };
        if !raw {
            d.c = u64::from(d.get(0)) << 48;
            d.fill(1);
            d.c <<= 7;
            d.ct -= 7;
        }
        d
    }

    #[inline(always)]
    fn get(&self, i: usize) -> u8 {
        self.data.get(i).copied().unwrap_or(0xff)
    }

    /// Read bytes ahead, as C.3's BYTEIN takes them, until more than 32 bits are held past C,
    /// and at least `need`. A byte after 0xff with its high bit set carries into the byte
    /// before it: it is read only where it is needed, when C.3 reads it, so that C is never
    /// compared with a carry it would not yet hold.
    #[inline(never)]
    fn fill(&mut self, need: u32) {
        while self.ct <= 32 {
            let next = self.get(self.at + 1);
            if self.get(self.at) == 0xff {
                if next > 0x8f {
                    // A marker, or the end: ones from here on.
                    self.c = self.c.wrapping_add(0xff << (40 - self.ct));
                    self.ct += 8;
                } else {
                    if next & 0x80 != 0 && self.ct >= need {
                        break;
                    }
                    self.at += 1;
                    self.c = self.c.wrapping_add(u64::from(next) << (41 - self.ct));
                    self.ct += 7;
                }
            } else {
                self.at += 1;
                self.c = self.c.wrapping_add(u64::from(next) << (40 - self.ct));
                self.ct += 8;
            }
        }
    }

    /// One decision in context `cx`, its state moved on. The sub-interval, the conditional
    /// exchange and the next state are chosen without branches, as no predictor foresees
    /// them; only reading bytes ahead branches.
    #[inline(always)]
    fn decode(&mut self, cx: &mut u64) -> u32 {
        let e = *cx;
        // Qe in line with A and with C.3's C: the top sixteen bits.
        let qe = e & QE;
        let mps = (e & 1) as u32;
        let a = self.a.wrapping_sub(qe);
        // The LPS sub-interval where C is below Qe; the conditional exchange where A is.
        let lower = self.c < qe;
        let flip = lower ^ (a < qe);
        let bit = mps ^ u32::from(flip);
        let a = if lower { qe } else { a };
        self.c = if lower { self.c } else { self.c - qe };
        // The state moves where A is renormalized: the LPS sub-interval, or A below 0x8000.
        let moves = lower | (a >> 63 == 0);
        let next = TABLE[((e >> if flip { 8 } else { 1 }) & 0x7f) as usize];
        *cx = if moves { next } else { e };
        // Renormalize: shift A back to 0x8000 or above, with C.
        let n = a.leading_zeros();
        if n > self.ct {
            self.fill(n);
        }
        self.a = a << n;
        self.c <<= n;
        self.ct -= n;
        bit
    }

    #[inline(always)]
    fn raw_bit(&mut self) -> u32 {
        if self.ct == 0 {
            let next = self.get(self.at);
            if self.byte == 0xff && next > 0x8f {
                self.byte = 0xff;
                self.ct = 8;
            } else if self.byte == 0xff {
                self.byte = u32::from(next);
                self.at += 1;
                self.ct = 7;
            } else {
                self.byte = u32::from(next);
                self.at += usize::from(self.at < self.data.len());
                self.ct = 8;
            }
        }
        self.ct -= 1;
        (self.byte >> self.ct) & 1
    }
}

/// A coding pass of the block's styles.
#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Significance,
    Refinement,
    Cleanup,
}

/// Decode a Part 1 code-block of `w` × `h` onto the end of `out` (row by row), its first coded bit-plane
/// `top`, its terminated segments each (bytes, passes) over `data`, by its `style` and band
/// `kind` (0 LL, 1 HL, 2 LH, 3 HH).
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode(
    data: &[u8],
    segments: &[(usize, u16)],
    top: u32,
    w: usize,
    h: usize,
    style: u16,
    kind: u8,
    out: &mut Vec<i32>,
    scratch: &mut Scratch,
) -> Result<()> {
    let cols = w + 2;
    let stripes = h.div_ceil(4);
    if w * h > SAMPLES || (stripes + 2) * cols > FLAGS {
        return Err(Error::Corrupt("a code-block past 4096 samples".into()));
    }
    let flags = &mut *scratch.flags;
    flags[..(stripes + 2) * cols].fill(0);
    let mags = &mut *scratch.mags;
    let bypass = style & 0x01 != 0;
    // Part 1's first raw pass, or T.801 Annex P's (SXcod in bits 8 and 9).
    let raw_from = u32::from(crate::encode::bypass_start(style));
    let reset = style & 0x02 != 0;
    let causal = style & 0x08 != 0;
    let segsym = style & 0x20 != 0;
    let st = Stripes {
        w,
        h,
        cols,
        zero: &ZERO[usize::from(kind.min(3))],
    };
    let mut cx = initial_contexts();
    let mut pass_index = 0_u32;
    let mut offset = 0;
    let total: u32 = segments.iter().map(|s| u32::from(s.1)).sum();
    let passes = total.min(3 * top + 1);
    for &(len, count) in segments {
        let end = offset + len;
        let bytes = data
            .get(offset..end)
            .ok_or_else(|| Error::Corrupt("a code-block's segments pass its data".into()))?;
        offset = end;
        let mut mq: Option<Mq<'_>> = None;
        for _ in 0..count {
            if pass_index >= passes {
                break;
            }
            let (plane, pass) = if pass_index == 0 {
                (top, Pass::Cleanup)
            } else {
                let k = pass_index - 1;
                (
                    top - pass_index.div_ceil(3),
                    [Pass::Significance, Pass::Refinement, Pass::Cleanup][(k % 3) as usize],
                )
            };
            let raw = bypass && pass_index >= raw_from && pass != Pass::Cleanup;
            let d = mq.get_or_insert_with(|| Mq::new(bytes, raw));
            d.raw = raw;
            let half = 1_i32 << plane;
            let one = half << 1;
            match (pass, raw, causal) {
                (Pass::Significance, false, false) => {
                    st.significance::<false, false>(flags, mags, d, &mut cx, one | half)
                }
                (Pass::Significance, false, true) => {
                    st.significance::<false, true>(flags, mags, d, &mut cx, one | half)
                }
                (Pass::Significance, true, false) => {
                    st.significance::<true, false>(flags, mags, d, &mut cx, one | half)
                }
                (Pass::Significance, true, true) => {
                    st.significance::<true, true>(flags, mags, d, &mut cx, one | half)
                }
                (Pass::Refinement, false, false) => {
                    st.refinement::<false, false>(flags, mags, d, &mut cx, half)
                }
                (Pass::Refinement, false, true) => {
                    st.refinement::<false, true>(flags, mags, d, &mut cx, half)
                }
                (Pass::Refinement, true, false) => {
                    st.refinement::<true, false>(flags, mags, d, &mut cx, half)
                }
                (Pass::Refinement, true, true) => {
                    st.refinement::<true, true>(flags, mags, d, &mut cx, half)
                }
                (Pass::Cleanup, _, _) => {
                    if causal {
                        st.cleanup::<true>(flags, mags, d, &mut cx, one | half);
                    } else {
                        st.cleanup::<false>(flags, mags, d, &mut cx, one | half);
                    }
                    if segsym {
                        for _ in 0..4 {
                            d.decode(&mut cx[UNIFORM]);
                        }
                    }
                }
            }
            if reset {
                cx = initial_contexts();
            }
            pass_index += 1;
        }
    }
    for y in 0..h {
        let word = (y / 4 + 1) * cols + 1;
        let (flags, mags) = (&*flags, &*mags);
        match y % 4 {
            0 => out_row::<0>(flags, mags, word, w, out),
            1 => out_row::<1>(flags, mags, word, w, out),
            2 => out_row::<2>(flags, mags, word, w, out),
            _ => out_row::<3>(flags, mags, word, w, out),
        }
    }
    Ok(())
}

/// Row `R` of the stripe whose columns' words start at `word`, signed, onto `out`.
#[inline(always)]
fn out_row<const R: usize>(
    flags: &[u32; FLAGS],
    mags: &[i32; MAGS],
    word: usize,
    w: usize,
    out: &mut Vec<i32>,
) {
    out.extend((word..word + w).map(|i| {
        let f = flags[i & (FLAGS - 1)];
        let m = mags[(4 * i + R) & (MAGS - 1)];
        let m = if f & (SELF << (3 * R)) == 0 { 0 } else { m };
        if f & chi(R + 1) != 0 { -m } else { m }
    }));
}

/// Bit 3R for each row R of a stripe.
const ROWS: u32 = 0x249;

/// Four rows' bits (bit R for row R) spread to bit 3R.
const SPREAD: [u32; 16] = {
    let mut t = [0; 16];
    let mut i = 0;
    while i < 16 {
        t[i] = (i as u32 & 1) | (i as u32 & 2) << 2 | (i as u32 & 4) << 4 | (i as u32 & 8) << 6;
        i += 1;
    }
    t
};

/// The rows of a stripe column whose neighbourhood of nine in `sigs` (its significance bits,
/// with the row below cleared where the mode is causal) has a significant sample while the
/// row itself, in its word `f`, is insignificant: bit 3R for row R.
#[inline(always)]
const fn candidates(sigs: u32, f: u32) -> u32 {
    // Bit 3k: any of row k's three columns; then any of rows R to R + 2, the nine of row R.
    let across = sigs | (sigs >> 1) | (sigs >> 2);
    let nine = across | (across >> 3) | (across >> 6);
    nine & !(f >> 4) & ROWS
}

/// The flags of a block, a word to each stripe column, with a column either side and a
/// stripe above and below of padding.
struct Stripes<'z> {
    w: usize,
    h: usize,
    cols: usize,
    zero: &'z [u8; 512],
}

impl Stripes<'_> {
    /// The neighbourhood of nine of row `R` of a stripe column's word `f`: its row below
    /// left out for the stripe's last row in the vertically causal mode.
    #[inline(always)]
    fn nine<const CAUSAL: bool, const R: usize>(f: u32) -> u32 {
        let f = if CAUSAL && R == 3 { f & !BELOW } else { f };
        (f >> (3 * R)) & 0x1ff
    }

    /// Turn row `R` of the stripe column at word `i` significant, negative where `neg`: its own
    /// word `f` and its neighbours' words.
    #[inline(always)]
    fn turn<const R: usize>(&self, flags: &mut [u32; FLAGS], f: &mut u32, i: usize, neg: bool) {
        let n = u32::from(neg);
        *f |= (SELF << (3 * R)) | (n * chi(R + 1));
        flags[(i - 1) & (FLAGS - 1)] |= 0x20 << (3 * R);
        flags[(i + 1) & (FLAGS - 1)] |= 0x8 << (3 * R);
        if R == 0 {
            let up = i - self.cols;
            flags[(up - 1) & (FLAGS - 1)] |= 1 << 17;
            flags[up & (FLAGS - 1)] |= (1 << 16) | (n * chi(5));
            flags[(up + 1) & (FLAGS - 1)] |= 1 << 15;
        } else if R == 3 {
            let down = i + self.cols;
            flags[(down - 1) & (FLAGS - 1)] |= 1 << 2;
            flags[down & (FLAGS - 1)] |= (1 << 1) | (n * chi(0));
            flags[(down + 1) & (FLAGS - 1)] |= 1;
        }
    }

    /// The sign of row `R` of the column at word `i` (own word `f`), by its four neighbours.
    #[inline(always)]
    fn sign<const CAUSAL: bool, const R: usize>(
        flags: &[u32; FLAGS],
        d: &mut Mq<'_>,
        cx: &mut Contexts,
        f: u32,
        i: usize,
    ) -> bool {
        let n = Self::nine::<CAUSAL, R>(f);
        let west = flags[(i - 1) & (FLAGS - 1)];
        let east = flags[(i + 1) & (FLAGS - 1)];
        // The four neighbours' significance where the nine hold it (bits 1, 3, 5, 7: north,
        // west, east, south), the north and south signs beside them (bits 0, 2), the west
        // and east signs from their words (bits 8, 9).
        let key = (n & 0xaa)
            | ((f >> (18 + R)) & 5)
            | (((west >> (19 + R)) & 1) << 8)
            | (((east >> (19 + R)) & 1) << 9);
        let (c, xor) = SIGN_NINE[key as usize];
        (d.decode(&mut cx[usize::from(c) & 31]) ^ u32::from(xor)) != 0
    }

    /// The neighbourhood of nine of the row at bit `b` (3R for row R) of a stripe column's word
    /// `f`: its row below left out for the stripe's last row in the vertically causal mode.
    #[inline(always)]
    fn nine_at<const CAUSAL: bool>(f: u32, b: u32) -> u32 {
        let f = if CAUSAL && b == 9 { f & !BELOW } else { f };
        (f >> b) & 0x1ff
    }

    /// Turn the row at bit `b` (row `r`) of the stripe column at word `i` significant, negative
    /// where `neg`: its own word `f` and its neighbours' words.
    #[inline(always)]
    fn turn_at(&self, flags: &mut [u32; FLAGS], f: &mut u32, i: usize, b: u32, r: u32, neg: u32) {
        *f |= (SELF << b) | (neg << (19 + r));
        flags[(i - 1) & (FLAGS - 1)] |= 0x20 << b;
        flags[(i + 1) & (FLAGS - 1)] |= 0x8 << b;
        // The stripe above for the first row, below for the last, with no branch: no bits for
        // the rows between.
        let (top, bottom) = (u32::from(b == 0), u32::from(b == 9));
        let v = if b == 0 { i - self.cols } else { i + self.cols };
        flags[(v - 1) & (FLAGS - 1)] |= (top << 17) | (bottom << 2);
        flags[v & (FLAGS - 1)] |= (top * ((1 << 16) | (neg << 23))) | (bottom * (2 | (neg << 18)));
        flags[(v + 1) & (FLAGS - 1)] |= (top << 15) | bottom;
    }

    /// The sign of the row at bit `b` (row `r`) of the column at word `i` (own word `f`), by
    /// its four neighbours: 1 where negative.
    #[inline(always)]
    fn sign_at<const CAUSAL: bool>(
        flags: &[u32; FLAGS],
        d: &mut Mq<'_>,
        cx: &mut Contexts,
        f: u32,
        i: usize,
        b: u32,
        r: u32,
    ) -> u32 {
        let n = Self::nine_at::<CAUSAL>(f, b);
        let west = flags[(i - 1) & (FLAGS - 1)];
        let east = flags[(i + 1) & (FLAGS - 1)];
        // The four neighbours' significance where the nine hold it (bits 1, 3, 5, 7: north,
        // west, east, south), the north and south signs beside them (bits 0, 2), the west
        // and east signs from their words (bits 8, 9).
        let key = (n & 0xaa)
            | ((f >> (18 + r)) & 5)
            | (((west >> (19 + r)) & 1) << 8)
            | (((east >> (19 + r)) & 1) << 9);
        let (c, xor) = SIGN_NINE[key as usize];
        d.decode(&mut cx[usize::from(c) & 31]) ^ u32::from(xor)
    }

    #[inline(never)]
    fn significance<const RAW: bool, const CAUSAL: bool>(
        &self,
        flags: &mut [u32; FLAGS],
        mags: &mut [i32; MAGS],
        coder: &mut Mq<'_>,
        outer: &mut Contexts,
        start: i32,
    ) {
        // The coder's registers and the contexts held locally for the pass.
        let mut local = *coder;
        let d = &mut local;
        let mut held = *outer;
        let cx = &mut held;
        let seen = if CAUSAL { SIGS & !BELOW } else { SIGS };
        for s in 0..self.h.div_ceil(4) {
            let rows = (self.h - 4 * s).min(4);
            // Bit 3R for each of the stripe's rows.
            let in_stripe = ROWS & ((1 << (3 * rows)) - 1);
            let first = (s + 1) * self.cols + 1;
            for i in first..first + self.w {
                let mut f = flags[i & (FLAGS - 1)];
                if f & SIGS == 0 {
                    continue;
                }
                // The rows coded: insignificant with a significant neighbour, bit 3R for row
                // R. A row turning significant adds the one below it, as it goes.
                let mut coded = candidates(f & seen, f) & in_stripe;
                if coded == 0 {
                    continue;
                }
                while coded != 0 {
                    // Row r at bit b = 3r: b · 11 / 32 is r for b up to 9.
                    let b = coded.trailing_zeros();
                    coded &= coded - 1;
                    let r = (b * 11) >> 5;
                    let bit = if RAW {
                        d.raw_bit()
                    } else {
                        let n = Self::nine_at::<CAUSAL>(f, b);
                        d.decode(&mut cx[usize::from(self.zero[n as usize]) & 31])
                    };
                    if bit != 0 {
                        let neg = if RAW {
                            d.raw_bit()
                        } else {
                            Self::sign_at::<CAUSAL>(flags, d, cx, f, i, b, r)
                        };
                        mags[(4 * i + r as usize) & (MAGS - 1)] = start;
                        self.turn_at(flags, &mut f, i, b, r, neg);
                        // The row below now has a significant neighbour: coded, if
                        // insignificant.
                        coded |= (8 << b) & !(f >> 4) & in_stripe;
                    }
                    f |= visit(r as usize);
                }
                flags[i & (FLAGS - 1)] = f;
            }
        }
        *coder = local;
        *outer = held;
    }

    #[inline(never)]
    fn refinement<const RAW: bool, const CAUSAL: bool>(
        &self,
        flags: &mut [u32; FLAGS],
        mags: &mut [i32; MAGS],
        coder: &mut Mq<'_>,
        outer: &mut Contexts,
        half: i32,
    ) {
        // The coder's registers and the contexts held locally for the pass.
        let mut local = *coder;
        let d = &mut local;
        let mut held = *outer;
        let cx = &mut held;
        for s in 0..self.h.div_ceil(4) {
            let rows = (self.h - 4 * s).min(4);
            let in_stripe = ROWS & ((1 << (3 * rows)) - 1);
            let first = (s + 1) * self.cols + 1;
            for i in first..first + self.w {
                let mut f = flags[i & (FLAGS - 1)];
                // The rows refined: significant and not visited in this bit-plane, bit 3R.
                let mut todo = (f >> 4) & !SPREAD[(f >> 24) as usize & 15] & in_stripe;
                if todo == 0 {
                    continue;
                }
                while todo != 0 {
                    let b = todo.trailing_zeros();
                    todo &= todo - 1;
                    let r = (b * 11) >> 5;
                    let bit = if RAW {
                        d.raw_bit()
                    } else {
                        let around = Self::nine_at::<CAUSAL>(f, b) & AROUND != 0;
                        let c = if f & refined(r) != 0 {
                            16
                        } else {
                            14 + usize::from(around)
                        };
                        d.decode(&mut cx[c])
                    };
                    let m = &mut mags[(4 * i + r as usize) & (MAGS - 1)];
                    *m = if bit != 0 { *m + half } else { *m - half };
                    f |= refined(r);
                }
                flags[i & (FLAGS - 1)] = f;
            }
        }
        *coder = local;
        *outer = held;
    }

    #[inline(never)]
    fn cleanup<const CAUSAL: bool>(
        &self,
        flags: &mut [u32; FLAGS],
        mags: &mut [i32; MAGS],
        coder: &mut Mq<'_>,
        outer: &mut Contexts,
        start: i32,
    ) {
        #[inline(always)]
        #[allow(clippy::too_many_arguments)]
        fn row<const CAUSAL: bool, const R: usize>(
            st: &Stripes<'_>,
            flags: &mut [u32; FLAGS],
            mags: &mut [i32; MAGS],
            d: &mut Mq<'_>,
            cx: &mut Contexts,
            f: &mut u32,
            i: usize,
            start: i32,
        ) {
            if *f & ((SELF << (3 * R)) | visit(R)) != 0 {
                return;
            }
            let n = Stripes::nine::<CAUSAL, R>(*f);
            if d.decode(&mut cx[usize::from(st.zero[n as usize]) & 31]) != 0 {
                let neg = Stripes::sign::<CAUSAL, R>(flags, d, cx, *f, i);
                mags[(4 * i + R) & (MAGS - 1)] = start;
                st.turn::<R>(flags, f, i, neg);
            }
        }
        // The first significant sample of a run, at row `R`, then the rows after it.
        #[inline(always)]
        #[allow(clippy::too_many_arguments)]
        fn run_at<const CAUSAL: bool, const R: usize>(
            st: &Stripes<'_>,
            flags: &mut [u32; FLAGS],
            mags: &mut [i32; MAGS],
            d: &mut Mq<'_>,
            cx: &mut Contexts,
            f: &mut u32,
            i: usize,
            start: i32,
        ) {
            let neg = Stripes::sign::<CAUSAL, R>(flags, d, cx, *f, i);
            mags[(4 * i + R) & (MAGS - 1)] = start;
            st.turn::<R>(flags, f, i, neg);
            if R < 1 {
                row::<CAUSAL, 1>(st, flags, mags, d, cx, f, i, start);
            }
            if R < 2 {
                row::<CAUSAL, 2>(st, flags, mags, d, cx, f, i, start);
            }
            if R < 3 {
                row::<CAUSAL, 3>(st, flags, mags, d, cx, f, i, start);
            }
        }
        // The coder's registers and the contexts held locally for the pass.
        let mut local = *coder;
        let d = &mut local;
        let mut held = *outer;
        let cx = &mut held;
        let seen = if CAUSAL { !BELOW } else { !0 };
        for s in 0..self.h.div_ceil(4) {
            let rows = (self.h - 4 * s).min(4);
            let first = (s + 1) * self.cols + 1;
            for i in first..first + self.w {
                let mut f = flags[i & (FLAGS - 1)];
                macro_rules! go {
                    ($r:literal) => {
                        row::<CAUSAL, $r>(self, flags, mags, d, cx, &mut f, i, start)
                    };
                }
                if rows == 4 {
                    // A run: four samples untouched, none with a significant neighbour.
                    if f & seen & (SIGS | VISITS) == 0 {
                        if d.decode(&mut cx[RUN]) == 0 {
                            continue;
                        }
                        let r = (d.decode(&mut cx[UNIFORM]) << 1) | d.decode(&mut cx[UNIFORM]);
                        match r {
                            0 => run_at::<CAUSAL, 0>(self, flags, mags, d, cx, &mut f, i, start),
                            1 => run_at::<CAUSAL, 1>(self, flags, mags, d, cx, &mut f, i, start),
                            2 => run_at::<CAUSAL, 2>(self, flags, mags, d, cx, &mut f, i, start),
                            _ => run_at::<CAUSAL, 3>(self, flags, mags, d, cx, &mut f, i, start),
                        }
                    } else {
                        go!(0);
                        go!(1);
                        go!(2);
                        go!(3);
                    }
                } else {
                    go!(0);
                    if rows > 1 {
                        go!(1);
                        if rows > 2 {
                            go!(2);
                        }
                    }
                }
                // Visits end with the bit-plane.
                flags[i & (FLAGS - 1)] = f & !VISITS;
            }
        }
        *coder = local;
        *outer = held;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuella_j2k_tier1 as tier1;

    /// C.3's decoder as the standard draws it, a byte at a time: the read-ahead decoder gives
    /// its decisions and states over any bytes, markers, carries after 0xff and ends included.
    #[test]
    fn read_ahead_decodes_as_byte_at_a_time() {
        struct Plain<'a> {
            data: &'a [u8],
            at: usize,
            a: u32,
            c: u32,
            ct: u32,
        }
        impl Plain<'_> {
            fn get(&self, i: usize) -> u8 {
                self.data.get(i).copied().unwrap_or(0xff)
            }
            fn byte_in(&mut self) {
                let next = self.get(self.at + 1);
                if self.get(self.at) == 0xff {
                    if next > 0x8f {
                        self.c = self.c.wrapping_add(0xff00);
                        self.ct = 8;
                    } else {
                        self.at += 1;
                        self.c = self.c.wrapping_add(u32::from(next) << 9);
                        self.ct = 7;
                    }
                } else {
                    self.at += 1;
                    self.c = self.c.wrapping_add(u32::from(next) << 8);
                    self.ct = 8;
                }
            }
            fn decode(&mut self, cx: &mut u64) -> u32 {
                let e = *cx;
                let qe = (e >> 32) as u32;
                let mps = (e & 1) as u32;
                self.a -= qe;
                let bit;
                if self.c < qe {
                    if self.a < qe {
                        bit = mps;
                        *cx = TABLE[((e >> 1) & 0x7f) as usize];
                    } else {
                        bit = mps ^ 1;
                        *cx = TABLE[((e >> 8) & 0x7f) as usize];
                    }
                    self.a = qe;
                } else {
                    self.c -= qe;
                    if self.a & 0x8000_0000 != 0 {
                        return mps;
                    }
                    if self.a < qe {
                        bit = mps ^ 1;
                        *cx = TABLE[((e >> 8) & 0x7f) as usize];
                    } else {
                        bit = mps;
                        *cx = TABLE[((e >> 1) & 0x7f) as usize];
                    }
                }
                while self.a & 0x8000_0000 == 0 {
                    if self.ct == 0 {
                        self.byte_in();
                    }
                    self.a <<= 1;
                    self.c <<= 1;
                    self.ct -= 1;
                }
                bit
            }
        }
        let mut seed = 7_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        for trial in 0..3000 {
            // Bytes rich in 0xff, carries after it (0x80 to 0x8f) and markers.
            let data: Vec<u8> = (0..next() % 300)
                .map(|_| match next() % 8 {
                    0 | 1 => 0xff,
                    2 => 0x80 | (next() % 16) as u8,
                    3 => 0x90 | (next() % 16) as u8,
                    _ => next() as u8,
                })
                .collect();
            let mut plain = Plain {
                data: &data,
                at: 0,
                a: 0x8000_0000,
                c: u32::from(data.first().copied().unwrap_or(0xff)) << 16,
                ct: 0,
            };
            plain.byte_in();
            plain.c <<= 7;
            plain.ct -= 7;
            let mut fast = Mq::new(&data, false);
            let (mut cx, mut cy) = (initial_contexts(), initial_contexts());
            for k in 0..4000 {
                let i = (next() % 19) as usize;
                assert_eq!(
                    plain.decode(&mut cx[i]),
                    fast.decode(&mut cy[i]),
                    "trial {trial}, decision {k}"
                );
                assert_eq!(cx, cy, "trial {trial}, decision {k}");
            }
        }
    }

    /// Every pass end the encoder reports is a truncation point: the block cut there decodes
    /// those passes as the whole block does.
    #[test]
    fn every_pass_end_decodes_its_passes() {
        let mut seed = 11_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let mut checked = 0;
        for trial in 0..2000 {
            let (w, h) = ([4, 16, 32, 64][trial % 4], [4, 8, 32, 64][(trial / 4) % 4]);
            let style = [0_u8, 2, 8, 16, 32, 1, 0x3b][(trial / 16) % 7];
            // With bypass, T.801 Annex P's SXcod too: raw passes from the 2nd to 5th plane.
            let sx = if style & 1 != 0 {
                (trial / 3 % 4) as u8
            } else {
                0
            };
            let style16 = u16::from(style) | u16::from(sx) << 8;
            let kind = (trial % 4) as u8;
            // Small coefficients, and in some blocks a few far above them, as a region of
            // interest leaves them.
            let shift = if trial % 3 == 0 { 9 + next() % 8 } else { 0 };
            let small = 1 + next() % 12;
            let q: Vec<i32> = (0..w * h)
                .map(|_| {
                    let mut m = (next() % (1 << small)) as i32 >> (next() % small);
                    if shift > 0 && next() % 5 == 0 {
                        m = (m | 1) << shift;
                    }
                    if next() % 2 == 0 { -m } else { m }
                })
                .collect();
            let mb = (32
                - q.iter()
                    .map(|v| v.unsigned_abs())
                    .max()
                    .unwrap()
                    .leading_zeros())
            .max(1) as u8;
            let spec = tier1::CodeBlockEncodeSpec {
                dimensions: tier1::CodeBlockDimensions::new(w as u16, h as u16).unwrap(),
                subband: [
                    tier1::Subband::LowLow,
                    tier1::Subband::HighLow,
                    tier1::Subband::LowHigh,
                    tier1::Subband::HighHigh,
                ][usize::from(kind)],
                available_bitplanes: mb,
                code_block_style: style,
                bypass_extension: sx,
            };
            let (mut data, mut lens, mut ends) = (Vec::new(), Vec::new(), Vec::new());
            let mut s = tier1::CodeBlockEncodeScratch::new();
            let r = tier1::encode_baseline_code_block_passes_with_scratch(
                &q, spec, &mut data, &mut lens, &mut ends, &mut s,
            )
            .unwrap();
            if !r.included {
                continue;
            }
            let counts = crate::encode::segment_passes(style16, r.pass_count);
            assert_eq!(counts.len(), lens.len(), "trial {trial}: segments");
            let top = u32::from(mb - r.missing_bitplanes) - 1;
            let decode_with = |data: &[u8], segments: &[(usize, u16)]| {
                let mut out = Vec::new();
                let mut scratch = Scratch::new();
                decode(
                    data,
                    segments,
                    top,
                    w,
                    h,
                    style16,
                    kind,
                    &mut out,
                    &mut scratch,
                )
                .unwrap();
                out
            };
            for k in 1..=r.pass_count {
                // The segments holding the first k passes: whole, then cut at the pass end.
                let (mut whole, mut cut) = (Vec::new(), Vec::new());
                let (mut start, mut first) = (0_usize, 0_u16);
                for (&len, &n) in lens.iter().zip(&counts) {
                    if first >= k {
                        break;
                    }
                    let take = n.min(k - first);
                    whole.push((len, take));
                    let end = if take == n {
                        start + len
                    } else {
                        ends[usize::from(first + take) - 1]
                    };
                    cut.push((end - start, take));
                    start += len;
                    first += n;
                }
                let cut_end: usize = cut.iter().map(|c| c.0).sum();
                assert_eq!(
                    decode_with(&data, &whole),
                    decode_with(&data[..cut_end], &cut),
                    "trial {trial}: {w}x{h} style {style16:#x}, pass {k} of {}",
                    r.pass_count
                );
                checked += 1;
            }
        }
        assert!(checked > 5000, "{checked} cuts");
    }
}
