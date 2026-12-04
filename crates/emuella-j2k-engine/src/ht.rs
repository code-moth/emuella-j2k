// SPDX-License-Identifier: Apache-2.0
//! HTJ2K code-blocks (ISO/IEC 15444-15, clause 7): the cleanup pass's MEL, VLC and MagSgn
//! streams, then the SigProp and MagRef refinement passes, for magnitudes of up to 30
//! bit-planes and in the vertically causal mode too.
//!
//! The coefficients come out as the rest of this crate keeps them: twice the magnitude, with
//! the half step of the last bit-plane decoded, signed.
//!
//! The CxtVLC codeword table is the standard's (Table C.2), as `emuella-j2k-ht` holds it.

use std::sync::OnceLock;

use emuella_j2k_ht as table_source;

use crate::{Error, Result, corrupt};

/// The CxtVLC lookup words, initial line pair then the rest, indexed by context and the next
/// seven bits: codeword length (bits 0 to 2), u_off (3), ρ (4 to 7), e₁ (8 to 11), eₖ (12 to 15).
fn tables() -> &'static [[u16; 1024]; 2] {
    static TABLES: OnceLock<[[u16; 1024]; 2]> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut out = [[0_u16; 1024]; 2];
        for (t, table) in [
            table_source::ht_vlc_initial_lookup_table(),
            table_source::ht_vlc_noninitial_lookup_table(),
        ]
        .into_iter()
        .enumerate()
        {
            for c in 0..8_u8 {
                let context = table_source::HtVlcContext::new(c).expect("contexts 0 to 7");
                for bits in 0..128_u8 {
                    out[t][(usize::from(c) << 7) | usize::from(bits)] =
                        table.lookup(context, bits).raw();
                }
            }
        }
        out
    })
}

/// MEL bits: forward, most significant bit first, a byte after 0xFF holding seven.
struct MelBits<'a> {
    data: &'a [u8],
    pos: usize,
    /// One past the last MEL byte; the byte before it shares its low nibble with VLC.
    end: usize,
    acc: u32,
    count: u32,
    unstuff: bool,
}

impl MelBits<'_> {
    fn bit(&mut self) -> u32 {
        if self.count == 0 {
            let mut d = if self.pos < self.end {
                u32::from(self.data[self.pos])
            } else {
                0xff
            };
            if self.pos + 1 == self.end {
                d |= 0x0f;
            }
            self.pos += 1;
            self.count = if self.unstuff { 7 } else { 8 };
            self.acc = d & ((1 << self.count) - 1);
            self.unstuff = d == 0xff;
        }
        self.count -= 1;
        (self.acc >> self.count) & 1
    }

    fn read(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| (v << 1) | self.bit())
    }
}

/// The MEL decoder (clause 7.3.3): runs of zero events, adapting its exponent.
struct Mel<'a> {
    bits: MelBits<'a>,
    k: usize,
    zeros: u32,
    one: bool,
}

const MEL_E: [u32; 13] = [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 4, 5];

impl Mel<'_> {
    fn event(&mut self) -> u32 {
        loop {
            if self.zeros > 0 {
                self.zeros -= 1;
                return 0;
            }
            if self.one {
                self.one = false;
                return 1;
            }
            let e = MEL_E[self.k];
            if self.bits.bit() == 1 {
                self.zeros = 1 << e;
                self.k = (self.k + 1).min(12);
            } else {
                self.zeros = self.bits.read(e);
                self.one = true;
                self.k = self.k.saturating_sub(1);
            }
        }
    }
}

/// Bits read least significant first, forward or backward (`BACK`), with HT's bit-stuffing.
struct LsbBits<'a, const BACK: bool> {
    data: &'a [u8],
    /// The next byte's index, and how many are left.
    pos: isize,
    left: usize,
    acc: u64,
    count: u32,
    unstuff: bool,
    pad: u8,
}

impl<'a> LsbBits<'a, false> {
    fn forward(data: &'a [u8], pad: u8) -> Self {
        Self {
            data,
            pos: 0,
            left: data.len(),
            acc: 0,
            count: 0,
            unstuff: false,
            pad,
        }
    }
}

impl<'a> LsbBits<'a, true> {
    /// Backward from `data`'s last byte; the VLC stream's first nibble is set by the caller.
    fn backward(data: &'a [u8], unstuff: bool) -> Self {
        Self {
            data,
            pos: data.len() as isize - 1,
            left: data.len(),
            acc: 0,
            count: 0,
            unstuff,
            pad: 0,
        }
    }
}

impl<const BACK: bool> LsbBits<'_, BACK> {
    #[inline(never)]
    fn fill(&mut self) {
        // As many whole bytes as fit, at once, where none of them holds seven bits: forward
        // none after an 0xFF, backward none with its low seven set after a byte above 0x8F.
        let take = ((64 - self.count) / 8) as usize;
        if take > 0 && (BACK || !self.unstuff) && self.left >= 8 {
            let at = self.pos as usize;
            let word = if BACK {
                at.checked_sub(7)
                    .and_then(|from| self.data.get(from..=at))
                    .map(|b| u64::from_be_bytes(b.try_into().expect("eight bytes")))
            } else {
                self.data
                    .get(at..at + 8)
                    .map(|b| u64::from_le_bytes(b.try_into().expect("eight bytes")))
            };
            if let Some(word) = word {
                // Whether any of the bytes taken holds seven bits, a byte's flag in its top
                // bit: backward, a byte whose low seven bits are set after one above 0x8F;
                // forward, any byte after an 0xFF. The bytes are tested together, each
                // sum staying within its byte.
                const LOW7: u64 = 0x7f7f_7f7f_7f7f_7f7f;
                const TOP: u64 = 0x8080_8080_8080_8080;
                // Bytes 1 to take - 1: the bytes whose byte before them is tested.
                let after = if take >= 8 {
                    u64::MAX << 8
                } else {
                    ((1_u64 << (8 * take)) - 1) & !0xff
                };
                let stuffs = if BACK {
                    let low7_set = ((word & LOW7) + 0x0101_0101_0101_0101) & TOP;
                    let above_8f = word & TOP & ((word & 0x7070_7070_7070_7070) + LOW7);
                    (self.unstuff && low7_set & 0x80 != 0)
                        || (above_8f << 8) & low7_set & after != 0
                } else {
                    let ff = ((word & LOW7) + 0x0101_0101_0101_0101) & word & TOP;
                    (ff << 8) & after != 0
                };
                if !stuffs {
                    let bits = take * 8;
                    let taken = if bits == 64 {
                        word
                    } else {
                        word & ((1 << bits) - 1)
                    };
                    self.acc |= taken << self.count;
                    self.count += bits as u32;
                    self.left -= take;
                    self.pos += if BACK {
                        -(take as isize)
                    } else {
                        take as isize
                    };
                    let last = (word >> (bits - 8)) as u8;
                    self.unstuff = if BACK { last > 0x8f } else { last == 0xff };
                    return;
                }
            }
        }
        while self.count <= 56 {
            let d = if self.left > 0 {
                self.left -= 1;
                let b = self.data[self.pos as usize];
                self.pos += if BACK { -1 } else { 1 };
                b
            } else {
                self.pad
            };
            let d = u64::from(d);
            if BACK {
                let bits = if self.unstuff && d & 0x7f == 0x7f {
                    7
                } else {
                    8
                };
                self.acc |= (d & ((1 << bits) - 1)) << self.count;
                self.count += bits;
                self.unstuff = d > 0x8f;
            } else {
                let bits = if self.unstuff { 7 } else { 8 };
                self.acc |= (d & ((1 << bits) - 1)) << self.count;
                self.count += bits;
                self.unstuff = d == 0xff;
            }
        }
    }

    #[inline(always)]
    fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.fill();
        }
        (self.acc & ((1_u64 << n) - 1)) as u32
    }

    #[inline(always)]
    fn skip(&mut self, n: u32) {
        if self.count < n {
            self.fill();
        }
        self.acc >>= n;
        self.count -= n;
    }

    /// Step past `n` bits a [`Self::peek`] of at least `n` has just looked at.
    #[inline(always)]
    fn consume(&mut self, n: u32) {
        self.acc >>= n;
        self.count -= n;
    }

    /// `n` bits, at most 32: one refill check for both the look and the step.
    #[inline(always)]
    fn read(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.fill();
        }
        let v = (self.acc & ((1_u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.count -= n;
        v
    }
}

/// A UVLC prefix (Table 3): its value and suffix length.
fn prefix(vlc: &mut LsbBits<'_, true>) -> (u32, u32) {
    let b = vlc.peek(3);
    if b & 1 == 1 {
        vlc.consume(1);
        (1, 0)
    } else if b & 2 == 2 {
        vlc.consume(2);
        (2, 0)
    } else if b & 4 == 4 {
        vlc.consume(3);
        (3, 1)
    } else {
        vlc.consume(3);
        (5, 5)
    }
}

/// The cleanup segment's three streams: MagSgn forward from its start, MEL forward from its
/// suffix, VLC backward from its end.
struct Streams<'a> {
    magsgn: LsbBits<'a, false>,
    mel: Mel<'a>,
    vlc: LsbBits<'a, true>,
}

/// The streams of the cleanup segment, the first `cleanup` bytes of `data`.
fn streams(data: &[u8], cleanup: usize) -> Result<Streams<'_>> {
    if cleanup < 2 || cleanup > data.len() {
        return corrupt("an HT cleanup segment shorter than two bytes");
    }
    let lcup = cleanup;
    let scup = (usize::from(data[lcup - 1]) << 4) | usize::from(data[lcup - 2] & 0x0f);
    if scup < 2 || scup > lcup || scup > 4079 {
        return corrupt("an HT cleanup segment's Scup out of range");
    }
    let pcup = lcup - scup;
    let magsgn = LsbBits::forward(&data[..pcup], 0xff);
    let mel = Mel {
        bits: MelBits {
            data,
            pos: pcup,
            end: lcup - 1,
            acc: 0,
            count: 0,
            unstuff: false,
        },
        k: 0,
        zeros: 0,
        one: false,
    };
    // VLC: backward from the upper nibble of the cleanup segment's second last byte.
    let mut vlc = LsbBits::backward(&data[pcup..lcup - 2], false);
    let d = u64::from(data[lcup - 2]);
    let nibble = d >> 4;
    vlc.acc = nibble;
    vlc.count = if nibble & 7 == 7 { 3 } else { 4 };
    vlc.unstuff = d > 0x8f;
    Ok(Streams { magsgn, mel, vlc })
}

/// One code-block: `data` holds the cleanup segment (`cleanup` bytes) then the refinement
/// segment. `p` is the cleanup pass's bit-plane. The coefficients go onto the end of `out`,
/// `w` by `h`, row by row.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode(
    data: &[u8],
    cleanup: usize,
    passes: u8,
    p: u32,
    w: usize,
    h: usize,
    causal: bool,
    out: &mut Vec<i32>,
) -> Result<()> {
    let Streams {
        mut magsgn,
        mut mel,
        mut vlc,
    } = streams(data, cleanup)?;
    let lcup = cleanup;
    let tables = tables();

    if passes <= 1 {
        return cleanup_alone(&mut magsgn, &mut mel, &mut vlc, tables, p, w, h, out);
    }
    let n = w * h;
    let mut sig = vec![false; n];
    let mut mu = vec![0_u32; n];
    let mut neg = vec![false; n];
    let mut exp = vec![0_u8; n];
    let s = |x: isize, y: isize, sig: &[bool]| -> bool {
        x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && sig[y as usize * w + x as usize]
    };
    let qw = w.div_ceil(2);
    let qh = h.div_ceil(2);
    let mut words = vec![0_u16; qw];
    let mut us = vec![0_u32; qw];
    for qy in 0..qh {
        let initial = qy == 0;
        let table = &tables[usize::from(!initial)];
        let r = (2 * qy) as isize;
        let mut qx = 0;
        while qx < qw {
            let pair_end = (qx + 2).min(qw);
            // CxtVLC for each quad of the pair, a MEL event where the context is zero.
            for q in qx..pair_end {
                let c = if initial {
                    if q == 0 {
                        0
                    } else {
                        let rho = (words[q - 1] >> 4) & 15;
                        u32::from(rho & 3 != 0)
                            | (u32::from(rho >> 2 & 1) << 1)
                            | (u32::from(rho >> 3 & 1) << 2)
                    }
                } else {
                    let x = (2 * q) as isize;
                    u32::from(s(x - 1, r - 1, &sig) || s(x, r - 1, &sig))
                        | (u32::from(s(x - 1, r, &sig) || s(x - 1, r + 1, &sig)) << 1)
                        | (u32::from(s(x + 1, r - 1, &sig) || s(x + 2, r - 1, &sig)) << 2)
                };
                let word = if c == 0 && mel.event() == 0 {
                    0
                } else {
                    let word = table[(c as usize) << 7 | vlc.peek(7) as usize];
                    let len = u32::from(word & 7);
                    if len == 0 {
                        return corrupt("an HT CxtVLC codeword the table lacks");
                    }
                    vlc.skip(len);
                    word
                };
                words[q] = word;
                // Significance of the quad's samples now, for the next quad's context.
                let rho = (word >> 4) & 15;
                for k in 0..4 {
                    let (x, y) = (2 * q + k / 2, 2 * qy + k % 2);
                    if rho >> k & 1 == 1 && x < w && y < h {
                        sig[y * w + x] = true;
                    }
                }
            }
            // UVLC: the u values of the pair's quads that have u_off.
            let off0 = (words[qx] >> 3) & 1 == 1;
            let off1 = pair_end > qx + 1 && (words[qx + 1] >> 3) & 1 == 1;
            let mut pf = [(0, 0); 2];
            let mut bias = 0;
            if initial && off0 && off1 {
                if mel.event() == 1 {
                    bias = 2;
                    pf[0] = prefix(&mut vlc);
                    pf[1] = prefix(&mut vlc);
                } else {
                    pf[0] = prefix(&mut vlc);
                    pf[1] = if pf[0].0 > 2 {
                        (1 + vlc.read(1), 0)
                    } else {
                        prefix(&mut vlc)
                    };
                }
            } else {
                if off0 {
                    pf[0] = prefix(&mut vlc);
                }
                if off1 {
                    pf[1] = prefix(&mut vlc);
                }
            }
            let mut u = [0_u32; 2];
            let mut sfx = [0_u32; 2];
            for i in 0..2 {
                sfx[i] = vlc.read(pf[i].1);
            }
            for i in 0..2 {
                if (i == 0 && off0) || (i == 1 && off1) {
                    u[i] = bias + pf[i].0 + sfx[i];
                    if pf[i].0 == 5 && sfx[i] >= 28 {
                        u[i] += 4 * vlc.read(4);
                    }
                }
            }
            us[qx] = u[0];
            if pair_end > qx + 1 {
                us[qx + 1] = u[1];
            }
            // MagSgn for each quad's significant samples.
            for q in qx..pair_end {
                let word = words[q];
                let rho = (word >> 4) & 15;
                if rho == 0 {
                    continue;
                }
                let kappa = if initial || rho.count_ones() < 2 {
                    1
                } else {
                    let x = 2 * q as isize;
                    let emax = (x - 1..=x + 2)
                        .filter(|&c| c >= 0 && (c as usize) < w)
                        .map(|c| exp[(2 * qy - 1) * w + c as usize])
                        .max()
                        .unwrap_or(0);
                    u32::from(emax).saturating_sub(1).max(1)
                };
                let big_u = us[q] + kappa;
                for k in 0..4 {
                    if rho >> k & 1 == 0 {
                        continue;
                    }
                    let ek = u32::from((word >> (12 + k)) & 1);
                    let e1 = u32::from((word >> (8 + k)) & 1);
                    let m = big_u.checked_sub(ek).filter(|&m| m <= 31).ok_or_else(|| {
                        Error::Corrupt(
                            "an HT sample with more magnitude bits than it can hold".into(),
                        )
                    })?;
                    let v =
                        u64::from(if m == 0 { 0 } else { magsgn.read(m) }) | (u64::from(e1) << m);
                    let (x, y) = (2 * q + k as usize / 2, 2 * qy + k as usize % 2);
                    if x < w && y < h {
                        let i = y * w + x;
                        mu[i] = ((v >> 1) + 1) as u32;
                        neg[i] = v & 1 == 1;
                        exp[i] = (64 - (v | 1).leading_zeros()) as u8;
                    }
                }
            }
            qx = pair_end;
        }
    }

    // The cleanup pass's coefficients, refined below where there are more passes.
    let cleanup_sig = sig.clone();
    let mut refined = vec![u32::MAX; n];
    let mut newly = vec![false; n];
    if passes > 1 {
        if p == 0 {
            return corrupt("HT refinement passes below the last bit-plane");
        }
        let refinement = &data[lcup..];
        let mut sigprop = LsbBits::forward(refinement, 0);
        // SigProp (clause 7.4): in stripes of four rows, four columns at a time, each sample
        // with a significant neighbour gets a bit, then the new ones a sign each.
        for y0 in (0..h).step_by(4) {
            let y1 = (y0 + 4).min(h);
            for x0 in (0..w).step_by(4) {
                let x1 = (x0 + 4).min(w);
                let mut order = Vec::new();
                for x in x0..x1 {
                    for y in y0..y1 {
                        let i = y * w + x;
                        if sig[i] {
                            continue;
                        }
                        let mut any = false;
                        for dy in -1_isize..=1 {
                            let ny = y as isize + dy;
                            // In the causal mode the next stripe's samples do not count.
                            if causal && ny >= (y0 + 4) as isize {
                                continue;
                            }
                            for dx in -1_isize..=1 {
                                if (dx != 0 || dy != 0) && s(x as isize + dx, ny, &sig) {
                                    any = true;
                                }
                            }
                        }
                        if any && sigprop.read(1) == 1 {
                            sig[i] = true;
                            newly[i] = true;
                            order.push(i);
                        }
                    }
                }
                for i in order {
                    neg[i] = sigprop.read(1) == 1;
                }
            }
        }
        if passes > 2 {
            let lref = refinement.len();
            let mut magref = LsbBits::backward(&refinement[..lref], true);
            for y0 in (0..h).step_by(4) {
                for x in 0..w {
                    for y in y0..(y0 + 4).min(h) {
                        let i = y * w + x;
                        if cleanup_sig[i] {
                            refined[i] = magref.read(1);
                        }
                    }
                }
            }
        }
    }
    for i in 0..n {
        let v: i64 = if newly[i] {
            3_i64 << (p - 1)
        } else if cleanup_sig[i] {
            let m = i64::from(mu[i]);
            if refined[i] == u32::MAX {
                (2 * m + 1) << p
            } else {
                (4 * m + 2 * i64::from(refined[i]) + 1) << (p - 1)
            }
        } else {
            0
        };
        let v = i32::try_from(v)
            .map_err(|_| Error::Corrupt("an HT coefficient past 31 bits".into()))?;
        out.push(if neg[i] { -v } else { v });
    }
    Ok(())
}

/// A UVLC prefix (Table 3) from the low bits of `b`: its value, its length in bits, and the
/// length of the suffix after it.
const fn uvlc_prefix(b: u32) -> (u32, u32, u32) {
    if b & 1 == 1 {
        (1, 1, 0)
    } else if b & 2 == 2 {
        (2, 2, 0)
    } else if b & 4 == 4 {
        (3, 3, 1)
    } else {
        (5, 3, 5)
    }
}

/// The UVLC prefixes of a quad pair (clause 7.3.6) at once, by mode and the next six VLC
/// bits. The mode's bit 0 is set where the first quad has u_off, bit 1 where the second has,
/// bit 2 in the first line pair where both have and MEL's event was 0 (the second prefix then
/// one bit where the first exceeds 2). Each word: the prefix bits taken (bits 0 to 2), then
/// each quad's prefix value and suffix length (three bits each).
const UVLC: [u16; 512] = {
    let mut t = [0_u16; 512];
    let mut mode = 0;
    while mode < 8 {
        let mut bits = 0;
        while bits < 64 {
            let b = bits as u32;
            let (taken, v0, s0, v1, s1) = match mode {
                1 => {
                    let (v, l, s) = uvlc_prefix(b);
                    (l, v, s, 0, 0)
                }
                2 => {
                    let (v, l, s) = uvlc_prefix(b);
                    (l, 0, 0, v, s)
                }
                3 => {
                    let (v0, l0, s0) = uvlc_prefix(b);
                    let (v1, l1, s1) = uvlc_prefix(b >> l0);
                    (l0 + l1, v0, s0, v1, s1)
                }
                7 => {
                    let (v0, l0, s0) = uvlc_prefix(b);
                    if v0 > 2 {
                        (l0 + 1, v0, s0, 1 + ((b >> l0) & 1), 0)
                    } else {
                        let (v1, l1, s1) = uvlc_prefix(b >> l0);
                        (l0 + l1, v0, s0, v1, s1)
                    }
                }
                _ => (0, 0, 0, 0, 0),
            };
            t[mode << 6 | bits] = (taken | v0 << 3 | s0 << 6 | v1 << 9 | s1 << 12) as u16;
            bits += 1;
        }
        mode += 1;
    }
    t
};

impl LsbBits<'_, false> {
    /// At least `n` bits held, `n` at most 56.
    #[inline(always)]
    fn ensure(&mut self, n: u32) {
        if self.count < n {
            self.fill();
        }
    }
}

/// The cleanup pass alone, each quad row's samples onto the end of `out` as it ends, keeping
/// no more than the row above it: the significance and exponents its contexts read.
/// The streams are read as [`decode`] reads them, so the coefficients are its own.
///
/// Each quad row is decoded in two passes, as the streams allow: its CxtVLC codewords, MEL
/// events and UVLC u values first, quad pair by quad pair (their contexts need only the
/// significance of the row above and of the quad to the left), then its MagSgn bits, quad by
/// quad (their κ needs the exponents of the row above). Two serial bit streams and their
/// branches are then not interleaved sample by sample.
#[allow(clippy::too_many_arguments)]
fn cleanup_alone(
    magsgn: &mut LsbBits<'_, false>,
    mel: &mut Mel<'_>,
    vlc: &mut LsbBits<'_, true>,
    tables: &[[u16; 1024]; 2],
    p: u32,
    w: usize,
    h: usize,
    out: &mut Vec<i32>,
) -> Result<()> {
    let qw = w.div_ceil(2);
    // The quad row's two rows, every quad's four samples, past the block's width where it is
    // odd; insignificant samples hold zeros.
    let (mut upper, mut lower) = (vec![0_i32; 2 * qw], vec![0_i32; 2 * qw]);
    let qh = h.div_ceil(2);
    let mut words = vec![0_u16; qw];
    let mut us = vec![0_u32; qw];
    // The row above the quad row and the quad row's own lower row: significance and
    // exponents, with a column of zeros either side.
    let (mut above_sig, mut below_sig) = (vec![false; w + 3], vec![false; w + 3]);
    let (mut above_exp, mut below_exp) = (vec![0_u8; w + 3], vec![0_u8; w + 3]);
    for qy in 0..qh {
        let initial = qy == 0;
        let table = &tables[usize::from(!initial)];
        let (r, last_row) = (2 * qy, 2 * qy + 1 >= h);
        below_sig.fill(false);
        below_exp.fill(0);
        // The context of quad `q`, the word of the quad to its left being `left`.
        let context = |q: usize, left: u16| -> u32 {
            let rho = (left >> 4) & 15;
            if initial {
                u32::from(rho & 3 != 0)
                    | (u32::from(rho >> 2 & 1) << 1)
                    | (u32::from(rho >> 3 & 1) << 2)
            } else {
                // The left quad's right column, where it lies in the block. Columns are
                // shifted by one, so x - 1 is index x.
                let rho = if last_row { rho & 5 } else { rho };
                let x = 2 * q;
                u32::from(above_sig[x] | above_sig[x + 1])
                    | (u32::from(rho & 12 != 0) << 1)
                    | (u32::from(above_sig[x + 2] | above_sig[x + 3]) << 2)
            }
        };
        // Pass one: codewords, MEL events and u values.
        let mut left = 0_u16;
        let mut qx = 0;
        while qx < qw {
            let pair = qx + 1 < qw;
            let mut pair_words = [0_u16; 2];
            for (i, slot) in pair_words
                .iter_mut()
                .enumerate()
                .take(1 + usize::from(pair))
            {
                let c = context(qx + i, left);
                let word = if c == 0 && mel.event() == 0 {
                    0
                } else {
                    let word = table[(c as usize) << 7 | vlc.peek(7) as usize];
                    let len = u32::from(word & 7);
                    if len == 0 {
                        return corrupt("an HT CxtVLC codeword the table lacks");
                    }
                    vlc.consume(len);
                    word
                };
                *slot = word;
                left = word;
                // The lower row's significance, for the next quad row's contexts.
                let x = 2 * (qx + i);
                below_sig[x + 1] |= word & 0x20 != 0;
                if x + 1 < w {
                    below_sig[x + 2] |= word & 0x80 != 0;
                }
            }
            let [w0, w1] = pair_words;
            let (off0, off1) = (u32::from(w0 >> 3 & 1), u32::from(w1 >> 3 & 1));
            let mut mode = off0 | off1 << 1;
            let mut bias = 0;
            if initial && mode == 3 {
                if mel.event() == 1 {
                    bias = 2;
                } else {
                    mode = 7;
                }
            }
            let e = u32::from(UVLC[(mode as usize) << 6 | vlc.peek(6) as usize]);
            vlc.consume(e & 7);
            let (v0, s0, v1, s1) = (e >> 3 & 7, e >> 6 & 7, e >> 9 & 7, e >> 12 & 7);
            let sfx = vlc.read(s0 + s1);
            let (sfx0, sfx1) = (sfx & ((1 << s0) - 1), sfx >> s0);
            // u is 0 for a quad without u_off: its prefix and suffix are then 0, and the bias
            // only applies where both quads have one.
            let mut u0 = bias + v0 + sfx0;
            let mut u1 = bias + v1 + sfx1;
            if v0 == 5 && sfx0 >= 28 {
                u0 += 4 * vlc.read(4);
            }
            if v1 == 5 && sfx1 >= 28 {
                u1 += 4 * vlc.read(4);
            }
            words[qx] = w0;
            us[qx] = u0;
            if pair {
                words[qx + 1] = w1;
                us[qx + 1] = u1;
            }
            qx += 2;
        }
        // Pass two: MagSgn, quad by quad: each quad's word and u, the exponents of the four
        // columns above it from x - 1, and its two columns in the rows it fills.
        let quads = words.iter().zip(&us).zip(
            above_exp.windows(4).step_by(2).zip(
                upper
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(lower.as_chunks_mut::<2>().0.iter_mut()),
            ),
        );
        for (q, ((&word, &u), (above, (up, lo)))) in quads.enumerate() {
            let word = u32::from(word);
            let rho = (word >> 4) & 15;
            let x = 2 * q;
            let mut quad = [0_i32; 4];
            if rho != 0 {
                // κ from the exponents above where two or more samples are significant past
                // the first line pair.
                let emax = above.iter().copied().max().unwrap_or(0);
                let kappa = if initial || rho.count_ones() < 2 {
                    1
                } else {
                    u32::from(emax).saturating_sub(1).max(1)
                };
                let big_u = u + kappa;
                // Each sample's magnitude bits, none for an insignificant one. U is at least
                // one, so none is below zero.
                let m: [u32; 4] = std::array::from_fn(|k| {
                    (big_u - ((word >> (12 + k)) & 1)) & 0_u32.wrapping_sub((rho >> k) & 1)
                });
                if m.iter().any(|&m| m > 31) {
                    return corrupt("an HT sample with more magnitude bits than it can hold");
                }
                let total: u32 = m.iter().sum();
                let bits: [u32; 4] = if total <= 56 {
                    // One refill check for the quad, and each sample's bits at its own offset,
                    // with no chain of shifts from one to the next.
                    magsgn.ensure(total);
                    let acc = magsgn.acc;
                    let at = [0, m[0], m[0] + m[1], m[0] + m[1] + m[2]];
                    magsgn.acc >>= total;
                    magsgn.count -= total;
                    std::array::from_fn(|k| ((acc >> at[k]) & ((1_u64 << m[k]) - 1)) as u32)
                } else {
                    std::array::from_fn(|k| magsgn.read(m[k]))
                };
                // The quad's samples (upper left, lower left, upper right, lower right), with no
                // branch on their significance: v holds the sign then the magnitude bits.
                let v: [u64; 4] = std::array::from_fn(|k| {
                    u64::from(bits[k]) | (u64::from((word >> (8 + k)) & 1) << m[k])
                });
                let sig: [u64; 4] = std::array::from_fn(|k| u64::from((rho >> k) & 1));
                // (2μ + 1) · 2^p, μ being v's magnitude part plus one; zero if insignificant.
                let value: [u64; 4] =
                    std::array::from_fn(|k| (((v[k] & !1) + 3) << p) & 0_u64.wrapping_sub(sig[k]));
                let mut keep = [true; 4];
                if value.iter().any(|&v| v > i32::MAX as u64) {
                    for k in 0..4 {
                        if value[k] > i32::MAX as u64 {
                            // Samples past the block's edges are read but not kept.
                            if x + k / 2 < w && r + k % 2 < h {
                                return corrupt("an HT coefficient past 31 bits");
                            }
                            keep[k] = false;
                        }
                    }
                }
                for k in 0..4 {
                    let neg = (v[k] & 1 & sig[k]) as i32;
                    quad[k] = (((value[k] as i32) ^ -neg) + neg) & -i32::from(keep[k]);
                }
                // The lower row's exponents, for the next quad row's κ: none for an
                // insignificant sample, nor past the block's width, where the column stays 0.
                let inside = u8::from(x + 1 < w);
                for (k, column, inside) in [(1, x + 1, 1), (3, x + 2, inside)] {
                    let e = (64 - (v[k] | 1).leading_zeros()) as u8;
                    below_exp[column] |=
                        e & 0_u8.wrapping_sub(sig[k] as u8 & inside & u8::from(keep[k]));
                }
            }
            up[0] = quad[0];
            lo[0] = quad[1];
            up[1] = quad[2];
            lo[1] = quad[3];
        }
        out.extend_from_slice(&upper[..w]);
        if !last_row {
            out.extend_from_slice(&lower[..w]);
        }
        std::mem::swap(&mut above_sig, &mut below_sig);
        std::mem::swap(&mut above_exp, &mut below_exp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bit readers, whose refills take eight bytes at a time where none is stuffed,
    /// against a byte at a time, on streams thick with the bytes that stuffing turns on
    /// (0xFF forward; above 0x8F, and low seven bits set, backward).
    #[test]
    fn bit_readers_unstuff_as_byte_at_a_time() {
        let mut seed = 11_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        // The bits a byte at a time: forward, seven after an 0xFF; backward, seven where the
        // low seven are set after a byte above 0x8F (the first byte as `unstuff` says).
        let reference = |data: &[u8], back: bool, unstuff: bool| -> Vec<u32> {
            let mut bits = Vec::new();
            let mut stuffed = unstuff;
            let bytes: Vec<u8> = if back {
                data.iter().rev().copied().collect()
            } else {
                data.to_vec()
            };
            for &d in &bytes {
                let n = if back {
                    if stuffed && d & 0x7f == 0x7f { 7 } else { 8 }
                } else if stuffed {
                    7
                } else {
                    8
                };
                for i in 0..n {
                    bits.push(u32::from(d >> i & 1));
                }
                stuffed = if back { d > 0x8f } else { d == 0xff };
            }
            bits
        };
        for trial in 0..400 {
            let len = 1 + next() as usize % 64;
            let data: Vec<u8> = (0..len)
                .map(|_| match next() % 6 {
                    0 => 0xff,
                    1 => 0x7f,
                    2 => 0x90 + (next() % 0x70) as u8,
                    3 => 0x8f,
                    _ => next() as u8,
                })
                .collect();
            for back in [false, true] {
                let unstuff = back && trial % 2 == 1;
                let want = reference(&data, back, unstuff);
                let mut got: Vec<u32> = Vec::new();
                let mut forward = LsbBits::forward(&data, 0);
                let mut backward = LsbBits::backward(&data, unstuff);
                while got.len() < want.len() {
                    let n = 1 + next() % 32;
                    let v = if back {
                        backward.read(n)
                    } else {
                        forward.read(n)
                    };
                    got.extend((0..n).map(|i| v >> i & 1));
                }
                assert_eq!(&got[..want.len()], &want[..], "trial {trial}, back {back}");
            }
        }
    }

    /// The cleanup kernel decodes the encoder's blocks of any density and size to their
    /// coefficients.
    #[test]
    fn cleanup_blocks_decode_to_their_coefficients() {
        let mut seed = 5_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let mut checked = 0;
        for trial in 0..600 {
            let (w, h) = (
                [1, 3, 4, 17, 32, 64][trial % 6],
                [1, 2, 5, 16, 33, 64][(trial / 6) % 6],
            );
            // From almost every sample significant down to almost none.
            let keep = 1 + next() % 16;
            let bits = 1 + next() % 14;
            let q: Vec<i32> = (0..w * h)
                .map(|_| {
                    if next() % 16 >= keep {
                        return 0;
                    }
                    let m = (next() % (1 << bits)) as i32;
                    if next() % 2 == 0 { -m } else { m }
                })
                .collect();
            let mb = (32
                - q.iter()
                    .map(|v| v.unsigned_abs())
                    .max()
                    .unwrap()
                    .leading_zeros())
            .max(2) as u8;
            let Some(block) =
                emuella_j2k_ht::encode_ht_cleanup_block(&q, w as u16, h as u16, w, mb).unwrap()
            else {
                continue;
            };
            let data = &block.segment;
            let p = 1;
            let mut got = Vec::new();
            let Streams {
                mut magsgn,
                mut mel,
                mut vlc,
            } = streams(data, data.len()).unwrap();
            cleanup_alone(&mut magsgn, &mut mel, &mut vlc, tables(), p, w, h, &mut got).unwrap();
            // Each coefficient twice its magnitude plus the half step, signed.
            let want: Vec<i32> = q
                .iter()
                .map(|&v| {
                    if v == 0 {
                        0
                    } else {
                        v.signum() * (4 * v.abs() + 2)
                    }
                })
                .collect();
            assert_eq!(got, want, "trial {trial}: {w} by {h}");
            checked += 1;
        }
        assert!(checked > 400, "{checked} blocks");
    }
}
