// SPDX-License-Identifier: Apache-2.0
//! The window of interest (T.808 C.4): the resolution `fsiz` picks, the region `roff` and
//! `rsiz` name on it, and the precincts whose packets the region's samples depend on.

use emuella_j2k_engine::{ComponentLayout, Header};

use crate::request::{Request, Round};
use crate::{Error, Result};

fn ceil_shift(a: u32, r: u32) -> u64 {
    (u64::from(a) + (1_u64 << r) - 1) >> r
}

/// The image's size at `reduce` discarded levels.
pub fn frame_size(h: &Header, reduce: u32) -> (u32, u32) {
    (
        (ceil_shift(h.x1, reduce) - ceil_shift(h.x0, reduce)) as u32,
        (ceil_shift(h.y1, reduce) - ceil_shift(h.y0, reduce)) as u32,
    )
}

/// The most levels a frame size may discard: C.4.1 does not bound `r` by the DWT levels, so
/// frames smaller than the smallest resolution are served from it.
pub const MAX_LEVEL: u32 = 31;

/// The frame sizes `r = 0, 1, ...` of Eq. C-1, while the frame is not empty and still
/// shrinks.
fn frames(h: &Header) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for r in 0..=MAX_LEVEL {
        let f = frame_size(h, r);
        if f.0 == 0 || f.1 == 0 || out.last() == Some(&f) {
            break;
        }
        out.push(f);
    }
    if out.is_empty() {
        out.push(frame_size(h, 0));
    }
    out
}

/// The `r` of Eq. C-1 for a requested frame size, as Table C.1's round-direction asks. `r`
/// may pass the levels the codestream has (C.4.1); it stops at the last non-empty frame.
pub fn choose_level(h: &Header, fx: u32, fy: u32, round: Round) -> u32 {
    let sizes = frames(h);
    let last = sizes.len().saturating_sub(1) as u32;
    let fits = |r: u32, up: bool| {
        let (w, h) = sizes[r as usize];
        if up {
            w >= fx && h >= fy
        } else {
            w <= fx && h <= fy
        }
    };
    match round {
        // The largest no larger, else the smallest.
        Round::Down => (0..=last).find(|&r| fits(r, false)).unwrap_or(last),
        // The smallest no smaller, else the largest.
        Round::Up => (0..=last).rev().find(|&r| fits(r, true)).unwrap_or(0),
        // The nearest in area, the larger of two equally near.
        Round::Closest => {
            let want = u64::from(fx) * u64::from(fy);
            (0..=last)
                .min_by_key(|&r| {
                    let (w, h) = sizes[r as usize];
                    (u64::from(w) * u64::from(h)).abs_diff(want)
                })
                .unwrap_or(0)
        }
    }
}

/// The levels to discard so the frame fits `fsiz` as `round` asks; at most `max_reduce`.
pub fn choose_reduce(h: &Header, max_reduce: u32, fx: u32, fy: u32, round: Round) -> u32 {
    choose_level(h, fx, fy, round).min(max_reduce)
}

/// A window resolved against an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// The levels discarded in the data served: `level`, at most the levels every
    /// tile-component has.
    pub reduce: u32,
    /// The `r` of Eq. C-1 the frame is at; past `reduce` when the frame asked is smaller than
    /// the smallest resolution, whose data is served for it.
    pub level: u32,
    /// The frame size at `level`.
    pub frame: (u32, u32),
    /// The region on the frame: offset and size.
    pub offset: (u32, u32),
    pub size: (u32, u32),
    /// The region on the reference grid at full resolution, `(x0, y0, x1, y1)`.
    pub area: (u32, u32, u32, u32),
    /// The components; `None` all.
    pub components: Option<Vec<usize>>,
    /// The quality layers; `None` all.
    pub layers: Option<u16>,
    /// Whether the region served differs from the region asked.
    pub modified: bool,
    /// Whether the view-window includes no compressed image data: no `fsiz` (C.4.2), an
    /// empty region (C.4.3, C.4.4), or no component of the image (C.4.8). Only the main
    /// header and metadata are served for it.
    pub empty: bool,
}

/// Resolve `req`'s window over an image whose every tile-component has at least
/// `max_reduce + 1` resolutions.
pub fn resolve(h: &Header, max_reduce: u32, req: &Request) -> Result<View> {
    let components = req.components(h.components.len());
    let Some((fx, fy, round)) = req.fsiz else {
        // C.4.3, C.4.4: an offset or a region size is valid only with a frame size.
        if req.roff.is_some() || req.rsiz.is_some() {
            return Err(Error::Request("roff or rsiz without fsiz".into()));
        }
        // C.4.2: no frame size, no compressed image data.
        return Ok(View {
            reduce: 0,
            level: 0,
            frame: frame_size(h, 0),
            offset: (0, 0),
            size: (0, 0),
            area: (h.x0, h.y0, h.x0, h.y0),
            components,
            layers: req.layers,
            modified: false,
            empty: true,
        });
    };
    let level = choose_level(h, fx, fy, round);
    let reduce = level.min(max_reduce);
    let frame = frame_size(h, level);
    let (mut ox, mut oy) = req.roff.unwrap_or((0, 0));
    let (mut sx, mut sy) = req.rsiz.unwrap_or((u32::MAX, u32::MAX));
    let mut modified = false;
    if (fx, fy) != frame {
        // The region asked on the frame asked, scaled to the frame served (Eq. C-2).
        let sc = |v: u32, num: u32, den: u32, up: bool| -> u32 {
            if den == 0 {
                return if v == 0 { 0 } else { u32::MAX };
            }
            let p = u64::from(v) * u64::from(num);
            let q = if up {
                p.div_ceil(u64::from(den))
            } else {
                p / u64::from(den)
            };
            q.min(u64::from(u32::MAX)) as u32
        };
        let (ex, ey) = (ox.saturating_add(sx), oy.saturating_add(sy));
        ox = sc(ox, frame.0, fx, false);
        oy = sc(oy, frame.1, fy, false);
        sx = sc(ex, frame.0, fx, true).saturating_sub(ox);
        sy = sc(ey, frame.1, fy, true).saturating_sub(oy);
        modified = true;
    }
    let (ex, ey) = (
        ox.saturating_add(sx).min(frame.0),
        oy.saturating_add(sy).min(frame.1),
    );
    let (ox, oy) = (ox.min(ex), oy.min(ey));
    if req.rsiz.is_some_and(|(a, b)| (a, b) != (ex - ox, ey - oy))
        || req.roff.is_some_and(|o| o != (ox, oy))
    {
        modified = true;
    }
    let to_grid = |o: u64, v: u32, lo: u32, hi: u32| -> u32 {
        (((o + u64::from(v)) << level).clamp(u64::from(lo), u64::from(hi))) as u32
    };
    let (gx, gy) = (ceil_shift(h.x0, level), ceil_shift(h.y0, level));
    let area = (
        to_grid(gx, ox, h.x0, h.x1),
        to_grid(gy, oy, h.y0, h.y1),
        to_grid(gx, ex, h.x0, h.x1),
        to_grid(gy, ey, h.y0, h.y1),
    );
    // C.4.3, C.4.4: an empty region; C.4.8: components the image lacks are disregarded.
    let empty = ex <= ox
        || ey <= oy
        || area.0 >= area.2
        || area.1 >= area.3
        || components.as_ref().is_some_and(Vec::is_empty);
    Ok(View {
        reduce,
        level,
        frame,
        offset: (ox, oy),
        size: (ex - ox, ey - oy),
        area,
        components,
        layers: req.layers,
        modified,
        empty,
    })
}

/// The tiles `area` meets.
pub fn tiles(h: &Header, area: (u32, u32, u32, u32)) -> Vec<u32> {
    let (x0, y0, x1, y1) = area;
    if x0 >= x1 || y0 >= y1 || h.tw == 0 || h.th == 0 {
        return Vec::new();
    }
    let tx0 = (x0.saturating_sub(h.tx0) / h.tw).min(h.tiles_across);
    let ty0 = (y0.saturating_sub(h.ty0) / h.th).min(h.tiles_down);
    let tx1 = ((x1 - 1).saturating_sub(h.tx0) / h.tw + 1).min(h.tiles_across);
    let ty1 = ((y1 - 1).saturating_sub(h.ty0) / h.th + 1).min(h.tiles_down);
    let mut out = Vec::new();
    for ty in ty0..ty1 {
        for tx in tx0..tx1 {
            out.push(ty * h.tiles_across + tx);
        }
    }
    out
}

/// The components a decode of `wanted` (`None` all) of a tile of `n` components needs: the
/// colour transform's three together, and every one under Part 2's array transform.
pub fn needed_components_of(
    n: usize,
    mct: bool,
    array_mct: bool,
    wanted: Option<&[usize]>,
) -> Vec<usize> {
    let mut need = vec![false; n];
    match wanted {
        None => need.iter_mut().for_each(|w| *w = true),
        Some(w) => w.iter().filter(|&&c| c < n).for_each(|&c| need[c] = true),
    }
    if array_mct {
        need.iter_mut().for_each(|w| *w = true);
    }
    if mct && n >= 3 && need[..3].iter().any(|&w| w) {
        need[..3].iter_mut().for_each(|w| *w = true);
    }
    (0..n).filter(|&c| need[c]).collect()
}

/// The precincts, as `(resolution, precinct)`, of one tile-component whose packets the
/// samples of `area` (reference grid) at `reduce` depend on, given the component's sampling.
pub fn needed_precincts(
    comp: &ComponentLayout,
    sampling: (u32, u32),
    area: (u32, u32, u32, u32),
    reduce: u32,
) -> Vec<(usize, u32)> {
    let res = &comp.resolutions;
    let n = res.len();
    if reduce as usize >= n {
        return Vec::new();
    }
    let top = n - 1 - reduce as usize;
    let (dx, dy) = (u64::from(sampling.0.max(1)), u64::from(sampling.1.max(1)));
    let (cx0, cy0) = (
        u64::from(area.0).div_ceil(dx),
        u64::from(area.1).div_ceil(dy),
    );
    let (cx1, cy1) = (
        u64::from(area.2).div_ceil(dx),
        u64::from(area.3).div_ceil(dy),
    );
    let (sx, sy) = res[top + 1..].iter().fold((0_u32, 0_u32), |(a, b), r| {
        (a + u32::from(r.split.0), b + u32::from(r.split.1))
    });
    let shift = |v: u64, s: u32| -> i64 { v.div_ceil(1_u64 << s.min(63)) as i64 };
    let m = i64::from(comp.support);
    // The region needed on each resolution's grid, from the top down.
    let mut region = (
        shift(cx0, sx),
        shift(cy0, sy),
        shift(cx1, sx),
        shift(cy1, sy),
    );
    let mut out = Vec::new();
    for r in (0..=top).rev() {
        let g = &res[r];
        let clip = |q: (i64, i64, i64, i64)| {
            (
                q.0.max(i64::from(g.x0)),
                q.1.max(i64::from(g.y0)),
                q.2.min(i64::from(g.x1)),
                q.3.min(i64::from(g.y1)),
            )
        };
        region = clip(region);
        if region.0 >= region.2 || region.1 >= region.3 {
            break;
        }
        // The precincts of this resolution's own subbands that the region needs: for a
        // resolution made by splitting, high-pass coefficient k sits at 2k + 1 and reaches
        // `m` either way, so those within reach of the region, taken back to this grid.
        let high = |lo: i64, hi: i64, split: bool| -> (i64, i64) {
            if split {
                let k0 = (lo - 1 - m).div_euclid(2) + i64::from((lo - 1 - m).rem_euclid(2) != 0);
                let k1 = (hi - 2 + m).div_euclid(2);
                (2 * k0, 2 * k1 + 2)
            } else {
                (lo, hi)
            }
        };
        let want = if r == 0 {
            region
        } else {
            let (x0, x1) = high(region.0, region.2, g.split.0);
            let (y0, y1) = high(region.1, region.3, g.split.1);
            clip((x0, y0, x1, y1))
        };
        if want.0 < want.2 && want.1 < want.3 && g.precincts_across > 0 {
            let (bx, by) = (i64::from(g.x0) >> g.ppx, i64::from(g.y0) >> g.ppy);
            let px0 = (want.0 >> g.ppx) - bx;
            let px1 = ((want.2 - 1) >> g.ppx) - bx;
            let py0 = (want.1 >> g.ppy) - by;
            let py1 = ((want.3 - 1) >> g.ppy) - by;
            for py in py0..=py1 {
                for px in px0..=px1 {
                    out.push((r, (py as u32) * g.precincts_across + px as u32));
                }
            }
        }
        if r > 0 {
            // The low-pass coefficients the region needs, on the grid below.
            let low = |lo: i64, hi: i64, split: bool| -> (i64, i64) {
                if split {
                    (
                        (lo - m).div_euclid(2) + i64::from((lo - m).rem_euclid(2) != 0),
                        (hi - 1 + m).div_euclid(2) + 1,
                    )
                } else {
                    (lo, hi)
                }
            };
            let (x0, x1) = low(region.0, region.2, g.split.0);
            let (y0, y1) = low(region.1, region.3, g.split.1);
            region = (x0, y0, x1, y1);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use emuella_j2k_engine::Component;

    fn header(w: u32, h: u32) -> Header {
        Header {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
            tx0: 0,
            ty0: 0,
            tw: w,
            th: h,
            tiles_across: 1,
            tiles_down: 1,
            components: vec![Component {
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            }],
        }
    }

    #[test]
    fn rounding() {
        let h = header(1000, 600);
        assert_eq!(choose_reduce(&h, 5, 1000, 600, Round::Down), 0);
        assert_eq!(choose_reduce(&h, 5, 999, 600, Round::Down), 1);
        assert_eq!(choose_reduce(&h, 5, 300, 300, Round::Up), 1);
        assert_eq!(choose_reduce(&h, 5, 1, 1, Round::Down), 5);
        // Past the levels the codestream has (C.4.1): the frame of Eq. C-1, the data of the
        // smallest resolution.
        assert_eq!(choose_level(&h, 1, 1, Round::Down), 10);
        assert_eq!(choose_level(&h, 0, 0, Round::Down), 10);
        assert_eq!(choose_level(&h, 5000, 5000, Round::Up), 0);
        assert_eq!(choose_reduce(&h, 5, 260, 150, Round::Closest), 2);
        let req = Request {
            fsiz: Some((250, 150, Round::Down)),
            roff: Some((10, 20)),
            rsiz: Some((30, 40)),
            ..Request::default()
        };
        let v = resolve(&h, 5, &req).unwrap();
        assert_eq!((v.reduce, v.frame), (2, (250, 150)));
        assert_eq!(v.area, (40, 80, 160, 240));
        assert!(!v.modified && !v.empty);
        let small = Request {
            fsiz: Some((20, 20, Round::Down)),
            ..Request::default()
        };
        let v = resolve(&h, 4, &small).unwrap();
        assert_eq!((v.level, v.reduce, v.frame), (6, 4, (16, 10)));
        assert_eq!(v.area, (0, 0, 1000, 600));
        assert!(v.modified);
    }

    #[test]
    fn empty_windows() {
        let h = header(1000, 600);
        let at = |roff: (u32, u32), rsiz: Option<(u32, u32)>, comps: Option<u32>| Request {
            fsiz: Some((1000, 600, Round::Down)),
            roff: Some(roff),
            rsiz,
            comps: comps.map(|c| vec![(c, Some(c))]),
            ..Request::default()
        };
        for req in [
            at((1000, 0), None, None),
            at((5, 600), Some((10, 10)), None),
            at((5, 5), Some((0, 10)), None),
            at((5, 5), Some((10, 10)), Some(3)),
            Request::default(),
        ] {
            assert!(resolve(&h, 3, &req).unwrap().empty, "{req:?}");
        }
        assert!(
            !resolve(&h, 3, &at((5, 5), Some((1, 1)), Some(0)))
                .unwrap()
                .empty
        );
        let no_frame = Request {
            roff: Some((1, 1)),
            ..Request::default()
        };
        assert!(resolve(&h, 3, &no_frame).is_err());
    }
}
