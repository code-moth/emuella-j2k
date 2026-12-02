// SPDX-License-Identifier: Apache-2.0
//! Packet headers (ISO/IEC 15444-1 B.10): the bit reader, tag trees, and the order packets
//! come in (B.12), progression order changes included.

use crate::markers::Poc;
use crate::{Error, Result};

/// Packet header bits: after a byte of 0xFF only seven bits of the next byte are read.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pub pos: usize,
    buf: u32,
    ct: u32,
    pub overrun: bool,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            ct: 0,
            overrun: false,
        }
    }

    fn byte_in(&mut self) {
        self.buf = (self.buf << 8) & 0xffff;
        self.ct = if self.buf == 0xff00 { 7 } else { 8 };
        if let Some(&b) = self.data.get(self.pos) {
            self.buf |= u32::from(b);
            self.pos += 1;
        } else {
            self.overrun = true;
        }
    }

    pub fn bit(&mut self) -> u32 {
        if self.ct == 0 {
            self.byte_in();
        }
        self.ct -= 1;
        (self.buf >> self.ct) & 1
    }

    pub fn read(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit();
        }
        v
    }

    /// The end of a header: the next byte boundary, past a stuffed byte after 0xFF.
    pub fn align(&mut self) {
        if self.buf & 0xff == 0xff {
            self.byte_in();
        }
        self.ct = 0;
    }

    /// The number of coding passes (Table B.4).
    pub fn passes(&mut self) -> u32 {
        if self.bit() == 0 {
            return 1;
        }
        if self.bit() == 0 {
            return 2;
        }
        let n = self.read(2);
        if n != 3 {
            return 3 + n;
        }
        let n = self.read(5);
        if n != 31 {
            return 6 + n;
        }
        37 + self.read(7)
    }

    /// Lblock's increment: ones up to a zero.
    pub fn comma(&mut self) -> Result<u32> {
        let mut n = 0;
        while self.bit() == 1 {
            n += 1;
            if n > 32 || self.overrun {
                return Err(Error::Corrupt("a code-block's Lblock grows past 32".into()));
            }
        }
        Ok(n)
    }
}

/// A tag tree (B.10.2) over `w` by `h` leaves.
#[derive(Clone)]
pub(crate) struct TagTree {
    /// Each node's parent, the root's `usize::MAX`.
    parent: Vec<usize>,
    value: Vec<i32>,
    low: Vec<i32>,
}

impl TagTree {
    pub fn new(w: usize, h: usize) -> Self {
        let mut levels = vec![(w, h)];
        let (mut lw, mut lh) = (w, h);
        while lw * lh > 1 {
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
            levels.push((lw, lh));
        }
        let total: usize = levels.iter().map(|(a, b)| a * b).sum();
        let mut parent = vec![usize::MAX; total];
        let mut start = 0;
        for l in 0..levels.len() - 1 {
            let (aw, ah) = levels[l];
            let next = start + aw * ah;
            let pw = levels[l + 1].0;
            for y in 0..ah {
                for x in 0..aw {
                    parent[start + y * aw + x] = next + (y / 2) * pw + x / 2;
                }
            }
            start = next;
        }
        if w * h == 0 {
            parent.clear();
        }
        let n = parent.len();
        Self {
            parent,
            value: vec![i32::MAX; n],
            low: vec![0; n],
        }
    }

    /// Whether leaf `leaf`'s value is below `threshold`, reading the bits that settle it.
    pub fn decode(&mut self, bits: &mut Bits<'_>, leaf: usize, threshold: i32) -> bool {
        let mut path = [0_usize; 32];
        let mut depth = 0;
        let mut node = leaf;
        while self.parent[node] != usize::MAX {
            path[depth] = node;
            depth += 1;
            node = self.parent[node];
        }
        let mut low = 0;
        loop {
            if low > self.low[node] {
                self.low[node] = low;
            } else {
                low = self.low[node];
            }
            while low < threshold && low < self.value[node] {
                if bits.bit() == 1 {
                    self.value[node] = low;
                } else {
                    low += 1;
                }
                if bits.overrun {
                    break;
                }
            }
            self.low[node] = low;
            if depth == 0 {
                break;
            }
            depth -= 1;
            node = path[depth];
        }
        self.value[node] < threshold
    }
}

/// A packet: layer, resolution, component and precinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PacketId {
    pub layer: u16,
    pub res: u8,
    pub comp: u16,
    pub precinct: u32,
}

/// What the packet order needs of each tile-component.
pub(crate) struct CompGrid {
    pub dx: u32,
    pub dy: u32,
    /// Each resolution's area on the component's grid, precinct exponents and precinct counts.
    pub res: Vec<ResGrid>,
}

pub(crate) struct ResGrid {
    /// The resolution's scale across and down, as powers of two: its levels' splits.
    pub lx: u32,
    pub ly: u32,
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub ppx: u8,
    pub ppy: u8,
    pub pw: u32,
    pub ph: u32,
}

fn ceil_div(a: u128, b: u128) -> u128 {
    a.div_ceil(b)
}

/// Every packet of a tile in order: the progression's, or each POC entry's in turn, each packet
/// once.
pub(crate) fn order(
    comps: &[CompGrid],
    tile: (u32, u32, u32, u32),
    layers: u16,
    progression: u8,
    poc: &[Poc],
) -> Vec<PacketId> {
    let max_res = comps.iter().map(|c| c.res.len()).max().unwrap_or(0) as u8;
    let entries: Vec<Poc> = if poc.is_empty() {
        vec![Poc {
            rs: 0,
            cs: 0,
            lye: layers,
            re: max_res,
            ce: comps.len() as u16,
            order: progression,
        }]
    } else {
        poc.to_vec()
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let check_seen = !poc.is_empty();
    for e in entries {
        let ce = (e.ce as usize).min(comps.len()) as u16;
        let re = e.re.min(max_res);
        let lye = e.lye.min(layers);
        if e.cs >= ce || e.rs >= re || lye == 0 {
            continue;
        }
        let mut emit = |id: PacketId| {
            if !check_seen || seen.insert(id) {
                out.push(id);
            }
        };
        let precincts =
            |c: usize, r: usize| -> u32 { comps[c].res.get(r).map_or(0, |g| g.pw * g.ph) };
        match e.order {
            0 => {
                for l in 0..lye {
                    for r in e.rs..re {
                        for c in e.cs..ce {
                            for p in 0..precincts(c as usize, r as usize) {
                                emit(PacketId {
                                    layer: l,
                                    res: r,
                                    comp: c,
                                    precinct: p,
                                });
                            }
                        }
                    }
                }
            }
            1 => {
                for r in e.rs..re {
                    for l in 0..lye {
                        for c in e.cs..ce {
                            for p in 0..precincts(c as usize, r as usize) {
                                emit(PacketId {
                                    layer: l,
                                    res: r,
                                    comp: c,
                                    precinct: p,
                                });
                            }
                        }
                    }
                }
            }
            _ => position_order(comps, tile, e.rs, re, e.cs, ce, lye, e.order, &mut emit),
        }
    }
    out
}

/// RPCL, PCRL and CPRL: packets by position on the reference grid (B.12.1.3 to B.12.1.5).
#[allow(clippy::too_many_arguments)]
fn position_order(
    comps: &[CompGrid],
    tile: (u32, u32, u32, u32),
    rs: u8,
    re: u8,
    cs: u16,
    ce: u16,
    lye: u16,
    progression: u8,
    emit: &mut dyn FnMut(PacketId),
) {
    let (tx0, ty0, tx1, ty1) = (
        u128::from(tile.0),
        u128::from(tile.1),
        u128::from(tile.2),
        u128::from(tile.3),
    );
    // The precinct at (x, y), where one begins there.
    let at = |c: usize, r: usize, x: u128, y: u128| -> Option<u32> {
        let comp = &comps[c];
        let g = comp.res.get(r)?;
        let (lx, ly) = (g.lx, g.ly);
        let (dx, dy) = (u128::from(comp.dx) << lx, u128::from(comp.dy) << ly);
        let trx0 = ceil_div(tx0, dx);
        let try0 = ceil_div(ty0, dy);
        let rpx = u32::from(g.ppx) + lx;
        let rpy = u32::from(g.ppy) + ly;
        let sx = u128::from(comp.dx) << rpx;
        let sy = u128::from(comp.dy) << rpy;
        if !(y.is_multiple_of(sy) || (y == ty0 && !(try0 << ly).is_multiple_of(1_u128 << rpy))) {
            return None;
        }
        if !(x.is_multiple_of(sx) || (x == tx0 && !(trx0 << lx).is_multiple_of(1_u128 << rpx))) {
            return None;
        }
        if g.pw == 0 || g.ph == 0 || g.x0 == g.x1 || g.y0 == g.y1 {
            return None;
        }
        let prci = (ceil_div(x, dx) >> g.ppx) - (u128::from(g.x0) >> g.ppx);
        let prcj = (ceil_div(y, dy) >> g.ppy) - (u128::from(g.y0) >> g.ppy);
        let p = prci + prcj * u128::from(g.pw);
        u32::try_from(p).ok().filter(|&p| p < g.pw * g.ph)
    };
    // The smallest step of precinct origins, over the components and resolutions given.
    let step = |cs: std::ops::Range<usize>| -> (u128, u128) {
        let mut sx = u128::MAX;
        let mut sy = u128::MAX;
        for c in cs {
            let comp = &comps[c];
            for g in &comp.res {
                sx = sx.min(u128::from(comp.dx) << (u32::from(g.ppx) + g.lx));
                sy = sy.min(u128::from(comp.dy) << (u32::from(g.ppy) + g.ly));
            }
        }
        (sx, sy)
    };
    let positions = |sx: u128, sy: u128| -> Vec<(u128, u128)> {
        let mut v = Vec::new();
        if sx == u128::MAX || sy == u128::MAX {
            return v;
        }
        let mut y = ty0;
        while y < ty1 {
            let mut x = tx0;
            while x < tx1 {
                v.push((x, y));
                x += sx - (x % sx);
            }
            y += sy - (y % sy);
        }
        v
    };
    match progression {
        2 => {
            let (sx, sy) = step(0..comps.len());
            let pos = positions(sx, sy);
            for r in rs..re {
                for &(x, y) in &pos {
                    for c in cs..ce {
                        if let Some(p) = at(c as usize, r as usize, x, y) {
                            for l in 0..lye {
                                emit(PacketId {
                                    layer: l,
                                    res: r,
                                    comp: c,
                                    precinct: p,
                                });
                            }
                        }
                    }
                }
            }
        }
        3 => {
            let (sx, sy) = step(0..comps.len());
            for (x, y) in positions(sx, sy) {
                for c in cs..ce {
                    for r in rs..re {
                        if let Some(p) = at(c as usize, r as usize, x, y) {
                            for l in 0..lye {
                                emit(PacketId {
                                    layer: l,
                                    res: r,
                                    comp: c,
                                    precinct: p,
                                });
                            }
                        }
                    }
                }
            }
        }
        _ => {
            for c in cs..ce {
                let (sx, sy) = step(c as usize..c as usize + 1);
                for (x, y) in positions(sx, sy) {
                    for r in rs..re {
                        if let Some(p) = at(c as usize, r as usize, x, y) {
                            for l in 0..lye {
                                emit(PacketId {
                                    layer: l,
                                    res: r,
                                    comp: c,
                                    precinct: p,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}
