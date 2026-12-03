// SPDX-License-Identifier: Apache-2.0
//! Rate control: each Part 1 coding pass's distortion, the convex hull of a code-block's
//! truncation points, and the choice of points for a layer (post-compression rate-distortion
//! optimization, J.14 of the standard's informative annex).

/// The distortion each coding pass removes, cumulative, in squared quantization steps.
///
/// The block is simulated pass by pass as a decoder sees it: which samples each pass codes is
/// decided by the significance state alone (D.3), so the simulation needs no arithmetic coder.
/// A sample known down to bit-plane `p` is taken at the middle of its interval; a lossy one at
/// full precision at the middle of its quantization interval.
pub(crate) fn pass_distortions(
    q: &[i32],
    w: usize,
    h: usize,
    planes: u8,
    causal: bool,
    lossy: bool,
) -> Vec<f64> {
    let passes = if planes == 0 {
        0
    } else {
        1 + 3 * (usize::from(planes) - 1)
    };
    let mut out = Vec::with_capacity(passes);
    if passes == 0 {
        return out;
    }
    let half = if lossy { 0.5 } else { 0.0 };
    // Each sample's error once known down to bit-plane p, less its error unknown.
    let gain = |m: u32, p: u32| {
        let t = f64::from(m) + half;
        let k = f64::from((m >> p) << p);
        let r = if p == 0 {
            k + half
        } else {
            k + f64::from(1_u32 << (p - 1))
        };
        t * t - (t - r) * (t - r)
    };
    // A sample turns significant at its most significant bit's plane, in the significance
    // pass of that plane where a neighbor is significant by its turn in the scan, else in
    // the cleanup pass. So each plane needs only its own samples, in scan order: sorted by
    // plane (counted first), each as its column and row.
    let mut counts = vec![0_usize; usize::from(planes) + 1];
    for &v in q {
        let m = v.unsigned_abs();
        if m != 0 {
            counts[(32 - m.leading_zeros()) as usize] += 1;
        }
    }
    let mut starts = counts;
    let mut at = 0;
    for c in &mut starts {
        let n = *c;
        *c = at;
        at += n;
    }
    // Plane p's samples are at starts[p + 1] onwards; `fill` is where the next goes.
    let mut fill = starts.clone();
    let mut order = vec![0_u32; at];
    for s in 0..h.div_ceil(4) {
        for x in 0..w {
            for y in s * 4..(s * 4 + 4).min(h) {
                let m = q[y * w + x].unsigned_abs();
                if m != 0 {
                    let k = (32 - m.leading_zeros()) as usize;
                    order[fill[k]] = (x as u32) | ((y as u32) << 16);
                    fill[k] += 1;
                }
            }
        }
    }
    let pw = w + 2;
    let mut near = vec![0_u8; pw * (h + 2)];
    let mut sig = vec![false; w * h];
    // The significant samples in the order they turned so, each with its magnitude and the
    // gain it has given so far.
    let mut significant: Vec<(u32, f64)> = Vec::with_capacity(at);
    // How many of them were significant before the current bit-plane.
    let mut before = 0;
    let mut removed = 0.0;
    let top = u32::from(planes) - 1;
    for pass in 0..passes {
        let (plane, kind) = if pass == 0 {
            (top, 2)
        } else {
            (top - (pass as u32).div_ceil(3), (pass - 1) % 3)
        };
        if kind == 0 {
            before = significant.len();
        }
        if kind == 1 {
            // Magnitude refinement: the samples significant before this plane.
            for (m, given) in &mut significant[..before] {
                let g = gain(*m, plane);
                removed += g - *given;
                *given = g;
            }
            out.push(removed);
            continue;
        }
        let (from, to) = (starts[plane as usize + 1], fill[plane as usize + 1]);
        for &xy in &order[from..to] {
            let (x, y) = ((xy & 0xffff) as usize, (xy >> 16) as usize);
            let i = y * w + x;
            let c = (y + 1) * pw + x + 1;
            if sig[i] || (kind == 0 && near[c] == 0) {
                continue;
            }
            let m = q[i].unsigned_abs();
            let g = gain(m, plane);
            removed += g;
            significant.push((m, g));
            sig[i] = true;
            // In the causal mode a stripe's last row does not see the next stripe's first.
            for d in [c - 1, c + 1, c + pw - 1, c + pw, c + pw + 1] {
                near[d] += 1;
            }
            if !causal || y % 4 != 0 {
                for d in [c - pw - 1, c - pw, c - pw + 1] {
                    near[d] += 1;
                }
            }
        }
        out.push(removed);
    }
    out
}

/// The truncation points on a code-block's upper convex hull, each as (passes, slope), slopes
/// falling. `ends[k]` and `gains[k]` are the bytes and the distortion removed after pass `k`.
pub(crate) fn hull(ends: &[usize], gains: &[f64]) -> Vec<(u16, f64)> {
    let mut points: Vec<(usize, f64, u16)> = vec![(0, 0.0, 0)];
    for (k, (&r, &d)) in ends.iter().zip(gains).enumerate() {
        let last = *points.last().expect("a point");
        if d <= last.1 {
            continue;
        }
        let point = (r, d, (k + 1) as u16);
        loop {
            let n = points.len();
            if n < 2 {
                break;
            }
            let (a, b) = (points[n - 1], points[n - 2]);
            if slope(b, a) <= slope(a, point) {
                points.pop();
            } else {
                break;
            }
        }
        points.push(point);
    }
    points
        .windows(2)
        .map(|p| (p[1].2, slope(p[0], p[1])))
        .collect()
}

fn slope(a: (usize, f64, u16), b: (usize, f64, u16)) -> f64 {
    if b.0 <= a.0 {
        f64::INFINITY
    } else {
        (b.1 - a.1) / (b.0 - a.0) as f64
    }
}

/// The passes a hull keeps at a slope threshold.
pub(crate) fn pick(hull: &[(u16, f64)], threshold: f64) -> u16 {
    hull.iter()
        .take_while(|p| p.1 >= threshold)
        .last()
        .map_or(0, |p| p.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distortions as first written, each plane's samples gathered sample by sample.
    fn plain_pass_distortions(
        q: &[i32],
        w: usize,
        h: usize,
        planes: u8,
        causal: bool,
        lossy: bool,
    ) -> Vec<f64> {
        let passes = if planes == 0 {
            0
        } else {
            1 + 3 * (usize::from(planes) - 1)
        };
        let mut out = Vec::with_capacity(passes);
        if passes == 0 {
            return out;
        }
        let half = if lossy { 0.5 } else { 0.0 };
        // Each sample's error once known down to bit-plane p, less its error unknown.
        let gain = |m: u32, p: u32| {
            let t = f64::from(m) + half;
            let k = f64::from((m >> p) << p);
            let r = if p == 0 {
                k + half
            } else {
                k + f64::from(1_u32 << (p - 1))
            };
            t * t - (t - r) * (t - r)
        };
        // A sample turns significant at its most significant bit's plane, in the significance
        // pass of that plane where a neighbor is significant by its turn in the scan, else in
        // the cleanup pass. So each plane needs only its own samples, in scan order.
        let mut by_plane: Vec<Vec<(u32, u32)>> = vec![Vec::new(); usize::from(planes)];
        for s in 0..h.div_ceil(4) {
            for x in 0..w {
                for y in s * 4..(s * 4 + 4).min(h) {
                    let m = q[y * w + x].unsigned_abs();
                    if m != 0 {
                        by_plane[(31 - m.leading_zeros()) as usize].push((x as u32, y as u32));
                    }
                }
            }
        }
        let pw = w + 2;
        let mut near = vec![0_u8; pw * (h + 2)];
        let mut sig = vec![false; w * h];
        // The significant samples, each with the gain it has given so far.
        let mut significant: Vec<(usize, f64)> = Vec::new();
        let mut removed = 0.0;
        let top = u32::from(planes) - 1;
        for pass in 0..passes {
            let (plane, kind) = if pass == 0 {
                (top, 2)
            } else {
                (top - (pass as u32).div_ceil(3), (pass - 1) % 3)
            };
            if kind == 1 {
                // Magnitude refinement: the samples significant before this plane.
                for (i, given) in &mut significant {
                    let m = q[*i].unsigned_abs();
                    if m >> (plane + 1) != 0 {
                        let g = gain(m, plane);
                        removed += g - *given;
                        *given = g;
                    }
                }
                out.push(removed);
                continue;
            }
            for &(x, y) in &by_plane[plane as usize] {
                let (x, y) = (x as usize, y as usize);
                let i = y * w + x;
                let c = (y + 1) * pw + x + 1;
                if sig[i] || (kind == 0 && near[c] == 0) {
                    continue;
                }
                let g = gain(q[i].unsigned_abs(), plane);
                removed += g;
                significant.push((i, g));
                sig[i] = true;
                // In the causal mode a stripe's last row does not see the next stripe's first.
                for d in [c - 1, c + 1, c + pw - 1, c + pw, c + pw + 1] {
                    near[d] += 1;
                }
                if !causal || y % 4 != 0 {
                    for d in [c - pw - 1, c - pw, c - pw + 1] {
                        near[d] += 1;
                    }
                }
            }
            out.push(removed);
        }
        out
    }

    /// The distortions are those of the plain gathering, bit for bit, over every mode, block
    /// shape and depth.
    #[test]
    fn distortions_match_the_plain_gathering() {
        let mut seed = 21_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        for trial in 0..400 {
            let (w, h) = (
                [1, 3, 8, 17, 64][trial % 5],
                [1, 4, 6, 33, 64][(trial / 5) % 5],
            );
            let bits = 1 + next() % 12;
            let q: Vec<i32> = (0..w * h)
                .map(|_| {
                    let m = (next() % (1 << bits)) as i32 >> (next() % bits);
                    if next() % 2 == 0 { -m } else { m }
                })
                .collect();
            let planes = (32
                - q.iter()
                    .map(|v| v.unsigned_abs())
                    .max()
                    .unwrap()
                    .leading_zeros()) as u8;
            for (causal, lossy) in [(false, false), (true, false), (false, true), (true, true)] {
                let got = pass_distortions(&q, w, h, planes, causal, lossy);
                let want = plain_pass_distortions(&q, w, h, planes, causal, lossy);
                assert_eq!(
                    got.iter().map(|d| d.to_bits()).collect::<Vec<_>>(),
                    want.iter().map(|d| d.to_bits()).collect::<Vec<_>>(),
                    "trial {trial}: {w} by {h}"
                );
            }
        }
    }

    #[test]
    fn every_pass_together_removes_all_the_distortion_a_lossless_block_holds() {
        let q: Vec<i32> = (0..64).map(|i| ((i * 37) % 23) - 11).collect();
        let planes = 4;
        let d = pass_distortions(&q, 8, 8, planes, false, false);
        assert_eq!(d.len(), 10);
        let total: f64 = q.iter().map(|v| f64::from(v * v)).sum();
        assert!((d[9] - total).abs() < 1e-9, "{} {total}", d[9]);
        assert!(d.windows(2).all(|w| w[1] >= w[0]));
    }

    #[test]
    fn a_hull_keeps_falling_slopes() {
        let h = hull(&[10, 12, 30, 31], &[100.0, 101.0, 150.0, 200.0]);
        assert!(h.windows(2).all(|w| w[0].1 > w[1].1));
        assert_eq!(h.last().expect("a point").0, 4);
        assert_eq!(pick(&h, f64::INFINITY), 0);
        assert_eq!(pick(&h, 0.0), 4);
    }
}
