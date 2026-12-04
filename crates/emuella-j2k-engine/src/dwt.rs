// SPDX-License-Identifier: Apache-2.0
//! The inverse wavelet transforms (Annex F), level by level over a tile-component whose
//! subbands lie in place: each lower resolution in the top left, its three subbands of the
//! next level to its right, below, and below right.
//!
//! The reversible 5-3 is exact integer arithmetic, wrapping where hostile coefficients would
//! overflow. The irreversible 9-7 follows OpenJPEG's lifting step by step, high bands scaled by
//! 2/K, so that its single-precision results are OpenJPEG's.

use crate::tile::Res;

/// A line the lifting runs along: a row of samples, or a strip of rows lifted together column
/// by column, each column's arithmetic the same as a lone line's.
trait Line<T: Copy> {
    fn len(&self) -> usize;
    /// Element `t` becomes `f(x[t], x[i], x[j])`; `i` and `j` are not `t`.
    fn apply3<F: Fn(T, T, T) -> T>(&mut self, t: usize, i: usize, j: usize, f: F);
    fn apply1<F: Fn(T) -> T>(&mut self, t: usize, f: F);
}

impl<T: Copy> Line<T> for [T] {
    #[inline(always)]
    fn len(&self) -> usize {
        <[T]>::len(self)
    }
    #[inline(always)]
    fn apply3<F: Fn(T, T, T) -> T>(&mut self, t: usize, i: usize, j: usize, f: F) {
        self[t] = f(self[t], self[i], self[j]);
    }
    #[inline(always)]
    fn apply1<F: Fn(T) -> T>(&mut self, t: usize, f: F) {
        self[t] = f(self[t]);
    }
}

/// `n` rows of `s` samples, one after the other.
struct Strip<'a, T> {
    buf: &'a mut [T],
    s: usize,
    n: usize,
}

impl<T: Copy> Line<T> for Strip<'_, T> {
    #[inline(always)]
    fn len(&self) -> usize {
        self.n
    }
    #[inline(always)]
    fn apply3<F: Fn(T, T, T) -> T>(&mut self, t: usize, i: usize, j: usize, f: F) {
        let s = self.s;
        let (lo, hi) = self.buf.split_at_mut(t * s);
        let (cur, after) = hi.split_at_mut(s);
        let row = |k: usize| -> &[T] {
            if k < t {
                &lo[k * s..(k + 1) * s]
            } else {
                &after[(k - t - 1) * s..(k - t) * s]
            }
        };
        let (a, b) = (row(i), row(j));
        let (a, b) = (&a[..cur.len()], &b[..cur.len()]);
        for k in 0..cur.len() {
            cur[k] = f(cur[k], a[k], b[k]);
        }
    }
    #[inline(always)]
    fn apply1<F: Fn(T) -> T>(&mut self, t: usize, f: F) {
        for v in &mut self.buf[t * self.s..(t + 1) * self.s] {
            *v = f(*v);
        }
    }
}

/// Columns lifted together in a strip.
const STRIP: usize = 64;

/// The vertical pass of one level over `rows` (each a level's row, or the part of it one
/// thread takes), `ph` low rows first, laid out by position, lifted by `line`, and written back.
fn inverse_columns<T: Copy + Default>(
    rows: &mut [&mut [T]],
    (ph, cas): (usize, usize),
    scratch: &mut Vec<T>,
    line: impl Fn(&mut Strip<'_, T>),
) {
    let rh = rows.len();
    let rw = rows.first().map_or(0, |r| r.len());
    let mut x0 = 0;
    while x0 < rw {
        let s = (rw - x0).min(STRIP);
        // Every element is written before it is read.
        if scratch.len() < rh * s {
            scratch.resize(rh * s, T::default());
        }
        for (i, row) in rows.iter().enumerate() {
            let pos = if i < ph {
                cas + 2 * i
            } else {
                1 - cas + 2 * (i - ph)
            };
            scratch[pos * s..(pos + 1) * s].copy_from_slice(&row[x0..x0 + s]);
        }
        line(&mut Strip {
            buf: &mut scratch[..rh * s],
            s,
            n: rh,
        });
        for (y, row) in rows.iter_mut().enumerate() {
            row[x0..x0 + s].copy_from_slice(&scratch[y * s..(y + 1) * s]);
        }
        x0 += s;
    }
}

/// The samples of a level at which its passes are shared out between threads.
const SHARED: usize = 1 << 16;

/// Run `work` on each part, on a thread each but the first, which the calling thread takes.
fn run_parts<P: Send>(parts: Vec<P>, work: impl Fn(P) + Sync) {
    let mut parts = parts.into_iter();
    let Some(first) = parts.next() else {
        return;
    };
    if parts.len() == 0 {
        work(first);
        return;
    }
    let work = &work;
    std::thread::scope(|s| {
        for part in parts {
            s.spawn(move || work(part));
        }
        work(first);
    });
}

/// How many parts a level of `rw` by `rh` is shared out in on `threads` threads.
fn parts_for(rw: usize, rh: usize, threads: usize) -> usize {
    if rw * rh >= SHARED { threads.max(1) } else { 1 }
}

/// The first `rh` rows of `plane` (`stride` apart) in `parts` runs of whole rows, each a
/// multiple of `step` rows but the last: (its rows, how many).
fn row_parts<T>(
    plane: &mut [T],
    stride: usize,
    rh: usize,
    parts: usize,
    step: usize,
) -> Vec<(&mut [T], usize)> {
    let per = rh.div_ceil(parts).next_multiple_of(step);
    let mut out = Vec::with_capacity(parts);
    let mut rest = plane;
    let mut y = 0;
    while y < rh {
        let n = per.min(rh - y);
        let take = (n * stride).min(rest.len());
        let (part, after) = std::mem::take(&mut rest).split_at_mut(take);
        out.push((part, n));
        rest = after;
        y += n;
    }
    out
}

/// The first `rw` columns of the first `rh` rows of `plane` (`stride` apart) in `parts` runs
/// of whole strips: each part its rows' pieces.
fn column_parts<T>(
    plane: &mut [T],
    stride: usize,
    (rw, rh): (usize, usize),
    parts: usize,
) -> Vec<Vec<&mut [T]>> {
    let per = rw.div_ceil(parts).next_multiple_of(STRIP);
    let n = rw.div_ceil(per);
    let mut out: Vec<Vec<&mut [T]>> = (0..n).map(|_| Vec::with_capacity(rh)).collect();
    let mut rest = plane;
    for _ in 0..rh {
        let take = stride.min(rest.len());
        let (row, after) = std::mem::take(&mut rest).split_at_mut(take);
        rest = after;
        let mut row = &mut row[..rw];
        for part in &mut out {
            let at = per.min(row.len());
            let (piece, others) = std::mem::take(&mut row).split_at_mut(at);
            part.push(piece);
            row = others;
        }
    }
    out
}

/// The vertical pass of one forward level: rows laid out by position lifted by `line`, then
/// the low rows first.
fn forward_columns<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    (rw, rh, cas): (usize, usize, usize),
    scratch: &mut Vec<T>,
    line: impl Fn(&mut Strip<'_, T>),
) {
    let sn = low_count(rh, cas);
    let mut x0 = 0;
    while x0 < rw {
        let s = (rw - x0).min(STRIP);
        // Every element is written before it is read.
        if scratch.len() < rh * s {
            scratch.resize(rh * s, T::default());
        }
        for y in 0..rh {
            scratch[y * s..(y + 1) * s]
                .copy_from_slice(&plane[y * stride + x0..y * stride + x0 + s]);
        }
        line(&mut Strip {
            buf: &mut scratch[..rh * s],
            s,
            n: rh,
        });
        for pos in 0..rh {
            let i = if (pos + cas) % 2 == 0 {
                (pos - cas) / 2
            } else {
                sn + (pos - (1 - cas)) / 2
            };
            plane[i * stride + x0..i * stride + x0 + s]
                .copy_from_slice(&scratch[pos * s..(pos + 1) * s]);
        }
        x0 += s;
    }
}

fn levels(res: &[Res]) -> impl Iterator<Item = (usize, usize, usize, usize, usize, usize)> + '_ {
    (1..res.len()).map(move |r| {
        let (p, q) = (&res[r - 1], &res[r]);
        (
            (q.x1 - q.x0) as usize,
            (q.y1 - q.y0) as usize,
            (p.x1 - p.x0) as usize,
            (p.y1 - p.y0) as usize,
            (q.x0 & 1) as usize,
            (q.y0 & 1) as usize,
        )
    })
}

/// Lay a line of `sn` low then `dn` high coefficients out by position: low ones where the
/// coordinate is even.
fn interleave<T: Copy>(src: &[T], dst: &mut [T], sn: usize, cas: usize) {
    let (a, b) = (cas, 1 - cas);
    for i in 0..sn {
        dst[a + 2 * i] = src[i];
    }
    for i in 0..src.len() - sn {
        dst[b + 2 * i] = src[sn + i];
    }
}

#[inline(always)]
fn line_53<L: Line<i32> + ?Sized>(x: &mut L, cas: usize) {
    let n = x.len();
    if n == 1 {
        if cas == 1 {
            x.apply1(0, |v| v / 2);
        }
        return;
    }
    let left = |p: usize| if p == 0 { 1 } else { p - 1 };
    let right = |p: usize| if p + 1 == n { p - 1 } else { p + 1 };
    let mut p = cas;
    while p < n {
        x.apply3(p, left(p), right(p), |v, l, r| {
            v.wrapping_sub(l.wrapping_add(r).wrapping_add(2) >> 2)
        });
        p += 2;
    }
    let mut p = 1 - cas;
    while p < n {
        x.apply3(p, left(p), right(p), |v, l, r| {
            v.wrapping_add(l.wrapping_add(r) >> 1)
        });
        p += 2;
    }
}

/// One row of the reversible inverse, `sn` low then high coefficients in `row`, laid out by
/// position into `row` through `out`: [`line_53`]'s arithmetic, its ends mirrored the same way,
/// on rows of at least four.
fn row_53(row: &mut [i32], out: &mut [i32], sn: usize, cas: usize) {
    let n = row.len();
    let dn = n - sn;
    let (lows, highs) = row.split_at(sn);
    // The lows' results first, then the highs', each in a run of its own so the arithmetic
    // runs over lanes, then laid out by position.
    let (e, o) = out.split_at_mut(sn);
    let o = &mut o[..dn];
    let low = |v: i32, l: i32, r: i32| v.wrapping_sub(l.wrapping_add(r).wrapping_add(2) >> 2);
    let high = |v: i32, l: i32, r: i32| v.wrapping_add(l.wrapping_add(r) >> 1);
    if cas == 0 {
        // Low i lies between highs i - 1 and i; high i between lows i and i + 1.
        e[0] = low(lows[0], highs[0], highs[0]);
        let inner = sn.min(dn);
        for ((e, v), (l, r)) in e[1..inner]
            .iter_mut()
            .zip(&lows[1..inner])
            .zip(highs.iter().zip(&highs[1..]))
        {
            *e = low(*v, *l, *r);
        }
        if sn > dn {
            e[sn - 1] = low(lows[sn - 1], highs[dn - 1], highs[dn - 1]);
        }
        let inner = dn.min(sn - 1);
        for ((o, v), (l, r)) in o[..inner]
            .iter_mut()
            .zip(&highs[..inner])
            .zip(e.iter().zip(&e[1..]))
        {
            *o = high(*v, *l, *r);
        }
        if dn == sn {
            o[dn - 1] = high(highs[dn - 1], e[sn - 1], e[sn - 1]);
        }
        for (k, pair) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair[0] = e[k];
            pair[1] = o[k];
        }
        if n % 2 == 1 {
            row[n - 1] = e[sn - 1];
        }
    } else {
        // Low i lies between highs i and i + 1; high i between lows i - 1 and i.
        let inner = sn.min(dn - 1);
        for ((e, v), (l, r)) in e[..inner]
            .iter_mut()
            .zip(&lows[..inner])
            .zip(highs.iter().zip(&highs[1..]))
        {
            *e = low(*v, *l, *r);
        }
        if sn >= dn {
            e[sn - 1] = low(lows[sn - 1], highs[dn - 1], highs[dn - 1]);
        }
        o[0] = high(highs[0], e[0], e[0]);
        for ((o, v), (l, r)) in o[1..dn.min(sn)]
            .iter_mut()
            .zip(&highs[1..])
            .zip(e.iter().zip(&e[1..]))
        {
            *o = high(*v, *l, *r);
        }
        if dn > sn {
            o[dn - 1] = high(highs[dn - 1], e[sn - 1], e[sn - 1]);
        }
        for (k, pair) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair[0] = o[k];
            pair[1] = e[k];
        }
        if n % 2 == 1 {
            row[n - 1] = o[dn - 1];
        }
    }
}

/// The reversible inverse transform of `plane` (`stride` columns) through `res`, on up to
/// `threads` threads.
pub(crate) fn inverse_53(plane: &mut [i32], stride: usize, res: &[Res], threads: usize) {
    for (rw, rh, pw, ph, casx, casy) in levels(res) {
        if rw == 0 || rh == 0 {
            continue;
        }
        let parts = parts_for(rw, rh, threads);
        run_parts(row_parts(plane, stride, rh, parts, 1), |(rows, n)| {
            let mut b = vec![0; rw];
            for y in 0..n {
                let row = &mut rows[y * stride..y * stride + rw];
                if rw >= 4 {
                    row_53(row, &mut b, pw, casx);
                } else {
                    interleave(row, &mut b, pw, casx);
                    line_53(&mut b[..], casx);
                    row.copy_from_slice(&b);
                }
            }
        });
        run_parts(column_parts(plane, stride, (rw, rh), parts), |mut rows| {
            inverse_columns(&mut rows, (ph, casy), &mut Vec::new(), |x| line_53(x, casy));
        });
    }
}

const K: f32 = 1.230_174_1;
const TWO_INV_K: f32 = 1.625_732_4;
const ALPHA: f32 = -1.586_134_3;
const BETA: f32 = -0.052_980_118;
const GAMMA: f32 = 0.882_911_1;
const DELTA: f32 = 0.443_506_87;

/// One lifting step: the elements from `w - 1` two apart, each from its neighbours at `l`
/// onward; past `m` the last has one neighbour, counted twice.
#[inline(always)]
fn step<L: Line<f32> + ?Sized>(x: &mut L, l: usize, w: usize, end: usize, m: usize, c: f32) {
    let mut fl = l;
    let mut fw = w;
    for _ in 0..end.min(m) {
        x.apply3(fw - 1, fl, fw, |v, a, b| v + (a + b) * c);
        fl = fw;
        fw += 2;
    }
    if m < end {
        let c2 = c + c;
        x.apply3(fw - 1, fl, fl, |v, a, _| v + a * c2);
    }
}

#[inline(always)]
fn line_97<L: Line<f32> + ?Sized>(x: &mut L, sn: usize, dn: usize, cas: usize) {
    if cas == 0 {
        if !(dn > 0 || sn > 1) {
            return;
        }
    } else if !(sn > 0 || dn > 1) {
        return;
    }
    let (a, b) = if cas == 0 { (0, 1) } else { (1, 0) };
    for i in 0..sn {
        x.apply1(a + 2 * i, |v| v * K);
    }
    for i in 0..dn {
        x.apply1(b + 2 * i, |v| v * TWO_INV_K);
    }
    let ml = sn.min(dn.saturating_sub(a));
    let mh = dn.min(sn.saturating_sub(b));
    step(x, b, a + 1, sn, ml, -DELTA);
    step(x, a, b + 1, dn, mh, -GAMMA);
    step(x, b, a + 1, sn, ml, -BETA);
    step(x, a, b + 1, dn, mh, -ALPHA);
}

/// One lifting step of the irreversible inverse over lanes kept apart by parity: each of the
/// `end` rows of `t` (`s` lanes each) from two rows of `o`, the first's left neighbour mirrored
/// where `left`, the last past `m` from one neighbour counted twice: [`step`]'s arithmetic.
#[inline(always)]
fn lift_lanes(t: &mut [f32], o: &[f32], s: usize, end: usize, m: usize, left: bool, c: f32) {
    let n = end.min(m);
    // One row of lanes from two, each lane alone.
    let step = |t: &mut [f32], x: &[f32], y: &[f32]| {
        for ((t, x), y) in t[..s].iter_mut().zip(&x[..s]).zip(&y[..s]) {
            *t += (*x + *y) * c;
        }
    };
    if n > 0 {
        if left {
            // Row 0's left neighbour is its right, mirrored; row k's are rows k - 1 and k.
            step(&mut t[..s], &o[..s], &o[..s]);
            for ((t, x), y) in t[s..n * s]
                .chunks_exact_mut(s)
                .zip(o.chunks_exact(s))
                .zip(o[s..].chunks_exact(s))
            {
                step(t, x, y);
            }
        } else {
            for ((t, x), y) in t[..n * s]
                .chunks_exact_mut(s)
                .zip(o.chunks_exact(s))
                .zip(o[s..].chunks_exact(s))
            {
                step(t, x, y);
            }
        }
    }
    if m < end {
        let c2 = c + c;
        let k = if left { m.saturating_sub(1) } else { m };
        let x = &o[k * s..(k + 1) * s];
        for (t, x) in t[m * s..(m + 1) * s].iter_mut().zip(x) {
            *t += *x * c2;
        }
    }
}

/// [`line_97`] over `s` lanes: `sn` low rows then `dn` high rows in `buf`, lifted in place.
fn lanes_97(buf: &mut [f32], s: usize, sn: usize, dn: usize, cas: usize) {
    if cas == 0 {
        if !(dn > 0 || sn > 1) {
            return;
        }
    } else if !(sn > 0 || dn > 1) {
        return;
    }
    let (low, high) = buf[..(sn + dn) * s].split_at_mut(sn * s);
    for v in low.iter_mut() {
        *v *= K;
    }
    for v in high.iter_mut() {
        *v *= TWO_INV_K;
    }
    let a = cas;
    let b = 1 - cas;
    let ml = sn.min(dn.saturating_sub(a));
    let mh = dn.min(sn.saturating_sub(b));
    // Lows take their neighbours from the left where they sit at even places.
    let (lows_left, highs_left) = (cas == 0, cas == 1);
    lift_lanes(low, high, s, sn, ml, lows_left, -DELTA);
    lift_lanes(high, low, s, dn, mh, highs_left, -GAMMA);
    lift_lanes(low, high, s, sn, ml, lows_left, -BETA);
    lift_lanes(high, low, s, dn, mh, highs_left, -ALPHA);
}

/// The irreversible inverse transform of `plane` (`stride` columns) through `res`, on up to
/// `threads` threads: rows eight at a time, columns in strips, each lane's arithmetic
/// [`line_97`]'s.
pub(crate) fn inverse_97(plane: &mut [f32], stride: usize, res: &[Res], threads: usize) {
    const LANES: usize = 8;
    for (rw, rh, pw, ph, casx, casy) in levels(res) {
        if rw == 0 || rh == 0 {
            continue;
        }
        let parts = parts_for(rw, rh, threads);
        // Rows: each row's lows then highs, as lanes.
        run_parts(row_parts(plane, stride, rh, parts, LANES), |(part, n)| {
            let mut buf = vec![0.0; rw * LANES.min(n)];
            let mut y0 = 0;
            while y0 < n {
                let k = (n - y0).min(LANES);
                let rows = &mut part[y0 * stride..];
                if k == LANES {
                    gather::<LANES>(rows, stride, rw, &mut buf);
                } else {
                    for j in 0..k {
                        for (i, &v) in rows[j * stride..j * stride + rw].iter().enumerate() {
                            buf[i * k + j] = v;
                        }
                    }
                }
                lanes_97(&mut buf, k, pw, rw - pw, casx);
                if k == LANES {
                    scatter::<LANES>(rows, stride, rw, pw, casx, &buf);
                } else {
                    for j in 0..k {
                        let row = &mut rows[j * stride..j * stride + rw];
                        for i in 0..pw {
                            row[casx + 2 * i] = buf[i * k + j];
                        }
                        for i in 0..rw - pw {
                            row[1 - casx + 2 * i] = buf[(pw + i) * k + j];
                        }
                    }
                }
                y0 += k;
            }
        });
        // Columns, in strips: the low rows then the high rows are the lanes' lines.
        run_parts(column_parts(plane, stride, (rw, rh), parts), |mut rows| {
            let width = rows.first().map_or(0, |r| r.len());
            let mut buf = vec![0.0; rh * width.min(STRIP)];
            let mut x0 = 0;
            while x0 < width {
                let s = (width - x0).min(STRIP);
                for (y, row) in rows.iter().enumerate() {
                    buf[y * s..(y + 1) * s].copy_from_slice(&row[x0..x0 + s]);
                }
                lanes_97(&mut buf, s, ph, rh - ph, casy);
                for (y, row) in rows.iter_mut().enumerate() {
                    let at = if y % 2 == casy {
                        (y - casy) / 2
                    } else {
                        ph + (y - (1 - casy)) / 2
                    };
                    row[x0..x0 + s].copy_from_slice(&buf[at * s..(at + 1) * s]);
                }
                x0 += s;
            }
        });
    }
}

/// `K` rows of `rw` samples, `stride` apart, as lanes: element `i` of row `j` to `buf[i * K + j]`.
#[inline(always)]
fn gather<const K: usize>(rows: &[f32], stride: usize, rw: usize, buf: &mut [f32]) {
    let rows: [&[f32]; K] = std::array::from_fn(|j| &rows[j * stride..j * stride + rw]);
    for (i, lane) in buf[..rw * K].as_chunks_mut::<K>().0.iter_mut().enumerate() {
        for j in 0..K {
            lane[j] = rows[j][i];
        }
    }
}

/// Lanes of `pw` lows then highs back to `K` rows, laid out by position: lows where the
/// coordinate's parity is `cas`.
#[inline(always)]
fn scatter<const K: usize>(
    rows: &mut [f32],
    stride: usize,
    rw: usize,
    pw: usize,
    cas: usize,
    buf: &[f32],
) {
    let mut it = rows.chunks_mut(stride);
    let rows: [&mut [f32]; K] = std::array::from_fn(|_| {
        let r = it.next().expect("K rows");
        let n = r.len().min(rw);
        &mut r[..n]
    });
    let (low, high) = buf[..rw * K].split_at(pw * K);
    for (i, lane) in low.as_chunks::<K>().0.iter().enumerate() {
        for j in 0..K {
            rows[j][cas + 2 * i] = lane[j];
        }
    }
    for (i, lane) in high.as_chunks::<K>().0.iter().enumerate() {
        for j in 0..K {
            rows[j][1 - cas + 2 * i] = lane[j];
        }
    }
}

/// Separate a line laid out by position into its `sn` low then its high coefficients.
fn deinterleave<T: Copy>(src: &[T], dst: &mut [T], sn: usize, cas: usize) {
    let (a, b) = (cas, 1 - cas);
    for i in 0..sn {
        dst[i] = src[a + 2 * i];
    }
    for i in 0..src.len() - sn {
        dst[sn + i] = src[b + 2 * i];
    }
}

/// The number of low coefficients of `n` samples from an origin of parity `cas`.
fn low_count(n: usize, cas: usize) -> usize {
    if cas == 0 { n.div_ceil(2) } else { n / 2 }
}

#[inline(always)]
fn forward_line_53<L: Line<i32> + ?Sized>(x: &mut L, cas: usize) {
    let n = x.len();
    if n == 1 {
        if cas == 1 {
            x.apply1(0, |v| v.wrapping_mul(2));
        }
        return;
    }
    let left = |p: usize| if p == 0 { 1 } else { p - 1 };
    let right = |p: usize| if p + 1 == n { p - 1 } else { p + 1 };
    let mut p = 1 - cas;
    while p < n {
        x.apply3(p, left(p), right(p), |v, l, r| {
            v.wrapping_sub(l.wrapping_add(r) >> 1)
        });
        p += 2;
    }
    let mut p = cas;
    while p < n {
        x.apply3(p, left(p), right(p), |v, l, r| {
            v.wrapping_add(l.wrapping_add(r).wrapping_add(2) >> 2)
        });
        p += 2;
    }
}

/// Lift each column then each row of every level, top resolution first, leaving each level's
/// subbands in place.
fn forward<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    res: &[Res],
    columns: impl Fn(&mut Strip<'_, T>, usize),
    rows: impl Fn(&mut [T], &mut [T], usize),
) {
    let mut a = Vec::new();
    let mut b = Vec::new();
    for r in (1..res.len()).rev() {
        let q = &res[r];
        let (rw, rh) = ((q.x1 - q.x0) as usize, (q.y1 - q.y0) as usize);
        if rw == 0 || rh == 0 {
            continue;
        }
        let (casx, casy) = ((q.x0 & 1) as usize, (q.y0 & 1) as usize);
        forward_columns(plane, stride, (rw, rh, casy), &mut b, |x| columns(x, casy));
        a.resize(rw, T::default());
        for y in 0..rh {
            rows(&mut plane[y * stride..y * stride + rw], &mut a[..rw], casx);
        }
    }
}

/// The reversible forward transform of `plane` (`stride` columns) through `res`.
pub(crate) fn forward_53(plane: &mut [i32], stride: usize, res: &[Res]) {
    forward(
        plane,
        stride,
        res,
        |x, cas| forward_line_53(x, cas),
        |row, a, cas| {
            if row.len() >= 4 {
                forward_row_53(row, a, cas);
            } else {
                a.copy_from_slice(row);
                forward_line_53(a, cas);
                deinterleave(a, row, low_count(row.len(), cas), cas);
            }
        },
    );
}

/// One row of the reversible forward transform, laid out by position in `row`, onto its low
/// then its high coefficients there, through `tmp`: [`forward_line_53`]'s arithmetic, its ends
/// mirrored the same way, each step over a run of its own so it runs over lanes.
fn forward_row_53(row: &mut [i32], tmp: &mut [i32], cas: usize) {
    let n = row.len();
    let sn = low_count(n, cas);
    let dn = n - sn;
    deinterleave(row, tmp, sn, cas);
    let (lows, highs) = tmp.split_at_mut(sn);
    let high = |v: i32, l: i32, r: i32| v.wrapping_sub(l.wrapping_add(r) >> 1);
    let low = |v: i32, l: i32, r: i32| v.wrapping_add(l.wrapping_add(r).wrapping_add(2) >> 2);
    if cas == 0 {
        // High i lies between lows i and i + 1; low i between highs i - 1 and i.
        let inner = dn.min(sn - 1);
        for ((h, l), r) in highs[..inner]
            .iter_mut()
            .zip(&lows[..inner])
            .zip(&lows[1..])
        {
            *h = high(*h, *l, *r);
        }
        if dn == sn {
            highs[dn - 1] = high(highs[dn - 1], lows[sn - 1], lows[sn - 1]);
        }
        lows[0] = low(lows[0], highs[0], highs[0]);
        let inner = sn.min(dn);
        for ((v, l), r) in lows[1..inner].iter_mut().zip(highs.iter()).zip(&highs[1..]) {
            *v = low(*v, *l, *r);
        }
        if sn > dn {
            lows[sn - 1] = low(lows[sn - 1], highs[dn - 1], highs[dn - 1]);
        }
    } else {
        // High i lies between lows i - 1 and i; low i between highs i and i + 1.
        highs[0] = high(highs[0], lows[0], lows[0]);
        let inner = dn.min(sn);
        for ((h, l), r) in highs[1..inner].iter_mut().zip(lows.iter()).zip(&lows[1..]) {
            *h = high(*h, *l, *r);
        }
        if dn > sn {
            highs[dn - 1] = high(highs[dn - 1], lows[sn - 1], lows[sn - 1]);
        }
        let inner = sn.min(dn - 1);
        for ((v, l), r) in lows[..inner].iter_mut().zip(highs.iter()).zip(&highs[1..]) {
            *v = low(*v, *l, *r);
        }
        if sn >= dn {
            lows[sn - 1] = low(lows[sn - 1], highs[dn - 1], highs[dn - 1]);
        }
    }
    row.copy_from_slice(tmp);
}

/// One lifting step of the standard's 9-7 over a line laid out by position: the samples of
/// parity `odd` (relative to the line's origin `cas`) from their neighbours, mirrored at the ends.
#[inline(always)]
fn lift<L: Line<f32> + ?Sized>(x: &mut L, cas: usize, update_high: bool, c: f32) {
    let n = x.len();
    let left = |p: usize| if p == 0 { 1 } else { p - 1 };
    let right = |p: usize| if p + 1 == n { p - 1 } else { p + 1 };
    let mut p = if update_high { 1 - cas } else { cas };
    while p < n {
        x.apply3(p, left(p), right(p), |v, l, r| v + c * (l + r));
        p += 2;
    }
}

#[inline(always)]
fn forward_line_97<L: Line<f32> + ?Sized>(x: &mut L, cas: usize) {
    if x.len() == 1 {
        if cas == 1 {
            x.apply1(0, |v| v * 2.0);
        }
        return;
    }
    lift(x, cas, true, ALPHA);
    lift(x, cas, false, BETA);
    lift(x, cas, true, GAMMA);
    lift(x, cas, false, DELTA);
    for p in 0..x.len() {
        let low = (p + cas).is_multiple_of(2);
        let k = if low { 1.0 / K } else { K };
        x.apply1(p, |v| v * k);
    }
}

/// `K` rows of `rw` samples, `stride` apart, as lanes parted into lows then highs: the sample
/// at position `p` of row `j` to lane `j` of line `p`'s place among `sn` lows from parity `cas`.
#[inline(always)]
fn part_rows<const K: usize>(
    rows: &[f32],
    stride: usize,
    rw: usize,
    sn: usize,
    cas: usize,
    buf: &mut [f32],
) {
    let rows: [&[f32]; K] = std::array::from_fn(|j| &rows[j * stride..j * stride + rw]);
    let (low, high) = buf[..rw * K].split_at_mut(sn * K);
    for (i, lane) in low.as_chunks_mut::<K>().0.iter_mut().enumerate() {
        for j in 0..K {
            lane[j] = rows[j][cas + 2 * i];
        }
    }
    for (i, lane) in high.as_chunks_mut::<K>().0.iter_mut().enumerate() {
        for j in 0..K {
            lane[j] = rows[j][1 - cas + 2 * i];
        }
    }
}

/// Lanes back to `K` rows in their order.
#[inline(always)]
fn rows_back<const K: usize>(rows: &mut [f32], stride: usize, rw: usize, buf: &[f32]) {
    let mut it = rows.chunks_mut(stride);
    let rows: [&mut [f32]; K] = std::array::from_fn(|_| {
        let r = it.next().expect("K rows");
        let n = r.len().min(rw);
        &mut r[..n]
    });
    for (i, lane) in buf[..rw * K].as_chunks::<K>().0.iter().enumerate() {
        for j in 0..K {
            rows[j][i] = lane[j];
        }
    }
}

/// [`forward_line_97`] over `s` lanes: `sn` low rows then `dn` high rows in `buf`, already
/// apart, lifted in place by [`lift_lanes`], whose arithmetic is the line's.
fn forward_lanes_97(buf: &mut [f32], s: usize, sn: usize, dn: usize, cas: usize) {
    if sn + dn < 2 {
        if dn == 1 {
            for v in &mut buf[..s] {
                *v *= 2.0;
            }
        }
        return;
    }
    let (low, high) = buf[..(sn + dn) * s].split_at_mut(sn * s);
    let ml = sn.min(dn.saturating_sub(cas));
    let mh = dn.min(sn.saturating_sub(1 - cas));
    let (lows_left, highs_left) = (cas == 0, cas == 1);
    lift_lanes(high, low, s, dn, mh, highs_left, ALPHA);
    lift_lanes(low, high, s, sn, ml, lows_left, BETA);
    lift_lanes(high, low, s, dn, mh, highs_left, GAMMA);
    lift_lanes(low, high, s, sn, ml, lows_left, DELTA);
    for v in low.iter_mut() {
        *v *= 1.0 / K;
    }
    for v in high.iter_mut() {
        *v *= K;
    }
}

/// The irreversible forward transform, the standard's (lows by 1/K, highs by K): columns in
/// strips and rows eight at a time, each line's samples parted into lows then highs and lifted
/// as lanes, so each comes out where the subbands lie.
pub(crate) fn forward_97(plane: &mut [f32], stride: usize, res: &[Res]) {
    const LANES: usize = 8;
    let mut buf = Vec::new();
    // Where the sample at `pos` of a line of `sn` lows from parity `cas` goes.
    let place = |pos: usize, sn: usize, cas: usize| {
        if (pos + cas).is_multiple_of(2) {
            (pos - cas) / 2
        } else {
            sn + (pos - (1 - cas)) / 2
        }
    };
    for r in (1..res.len()).rev() {
        let q = &res[r];
        let (rw, rh) = ((q.x1 - q.x0) as usize, (q.y1 - q.y0) as usize);
        if rw == 0 || rh == 0 {
            continue;
        }
        let (casx, casy) = ((q.x0 & 1) as usize, (q.y0 & 1) as usize);
        let sn = low_count(rh, casy);
        let mut x0 = 0;
        while x0 < rw {
            let s = (rw - x0).min(STRIP);
            // Every element is written before it is read.
            if buf.len() < rh * s {
                buf.resize(rh * s, 0.0);
            }
            for y in 0..rh {
                let at = place(y, sn, casy);
                buf[at * s..(at + 1) * s]
                    .copy_from_slice(&plane[y * stride + x0..y * stride + x0 + s]);
            }
            forward_lanes_97(&mut buf, s, sn, rh - sn, casy);
            for y in 0..rh {
                plane[y * stride + x0..y * stride + x0 + s]
                    .copy_from_slice(&buf[y * s..(y + 1) * s]);
            }
            x0 += s;
        }
        let sn = low_count(rw, casx);
        if buf.len() < rw * LANES {
            buf.resize(rw * LANES, 0.0);
        }
        let mut y0 = 0;
        while y0 < rh {
            let k = (rh - y0).min(LANES);
            let rows = &mut plane[y0 * stride..];
            if k == LANES {
                part_rows::<LANES>(rows, stride, rw, sn, casx, &mut buf);
                forward_lanes_97(&mut buf, LANES, sn, rw - sn, casx);
                rows_back::<LANES>(rows, stride, rw, &buf);
            } else {
                for j in 0..k {
                    for (i, &v) in rows[j * stride..j * stride + rw].iter().enumerate() {
                        buf[place(i, sn, casx) * k + j] = v;
                    }
                }
                forward_lanes_97(&mut buf, k, sn, rw - sn, casx);
                for j in 0..k {
                    for (i, v) in rows[j * stride..j * stride + rw].iter_mut().enumerate() {
                        *v = buf[i * k + j];
                    }
                }
            }
            y0 += k;
        }
    }
}

/// The standard's own inverse 9-7 on one line laid out by position, in double precision: for
/// measuring each subband's synthesis gain.
pub(crate) fn standard_inverse_line_97(x: &mut [f64]) {
    let n = x.len();
    if n == 1 {
        return;
    }
    for (p, v) in x.iter_mut().enumerate() {
        *v *= if p % 2 == 0 {
            1.230_174_104_914_001
        } else {
            1.0 / 1.230_174_104_914_001
        };
    }
    let step = |x: &mut [f64], high: bool, c: f64| {
        let mut p = usize::from(high);
        while p < n {
            let l = if p == 0 { x[1] } else { x[p - 1] };
            let r = if p + 1 == n { x[p - 1] } else { x[p + 1] };
            x[p] -= c * (l + r);
            p += 2;
        }
    };
    step(x, false, 0.443_506_852_043_971);
    step(x, true, 0.882_911_075_530_934);
    step(x, false, -0.052_980_118_572_961);
    step(x, true, -1.586_134_342_059_924);
}

/// The synthesis of one region of `plane`: its rows where it splits across, then its columns
/// where it splits down, each line laid out by position from its lows and highs and lifted by
/// `line` (F.3's 2D_SR, and Part 2's one-way splits of F.3.3).
#[allow(clippy::too_many_arguments)]
fn synthesize<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    (x, y, w, h): (usize, usize, usize, usize),
    (casx, casy): (usize, usize),
    (lowx, lowy): (usize, usize),
    (across, down): (bool, bool),
    line: &impl Fn(&mut [T], usize),
    a: &mut Vec<T>,
    b: &mut Vec<T>,
) {
    if w == 0 || h == 0 {
        return;
    }
    a.resize(w.max(h), T::default());
    b.resize(w.max(h), T::default());
    if across {
        for row in 0..h {
            let at = (y + row) * stride + x;
            let row = &mut plane[at..at + w];
            interleave(row, &mut b[..w], lowx, casx);
            line(&mut b[..w], casx);
            row.copy_from_slice(&b[..w]);
        }
    }
    if down {
        for col in 0..w {
            for row in 0..h {
                a[row] = plane[(y + row) * stride + x + col];
            }
            interleave(&a[..h], &mut b[..h], lowy, casy);
            line(&mut b[..h], casy);
            for row in 0..h {
                plane[(y + row) * stride + x + col] = b[row];
            }
        }
    }
}

/// The analysis [`synthesize`] undoes: columns, then rows, each line lifted by `line` and
/// laid out lows first.
#[allow(clippy::too_many_arguments)]
fn analyse<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    (x, y, w, h): (usize, usize, usize, usize),
    (casx, casy): (usize, usize),
    (across, down): (bool, bool),
    line: &impl Fn(&mut [T], usize),
    a: &mut Vec<T>,
    b: &mut Vec<T>,
) {
    if w == 0 || h == 0 {
        return;
    }
    a.resize(w.max(h), T::default());
    b.resize(w.max(h), T::default());
    if down {
        for col in 0..w {
            for row in 0..h {
                a[row] = plane[(y + row) * stride + x + col];
            }
            line(&mut a[..h], casy);
            deinterleave(&a[..h], &mut b[..h], low_count(h, casy), casy);
            for row in 0..h {
                plane[(y + row) * stride + x + col] = b[row];
            }
        }
    }
    if across {
        for row in 0..h {
            let at = (y + row) * stride + x;
            let row = &mut plane[at..at + w];
            a[..w].copy_from_slice(row);
            line(&mut a[..w], casx);
            deinterleave(&a[..w], row, low_count(w, casx), casx);
        }
    }
}

/// The inverse transform of `plane` through `res` where a level may split one way alone
/// (Part 2's DFS), its sub-bands split again (ADS), or the kernel is ATK's: each level's
/// sub-bands split again first, those inside first (F.3.2's MOD_2D_SR), then the level's rows
/// where it splits across and its columns where it splits down, each line laid out by
/// position and lifted by `line`.
pub(crate) fn inverse_general<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    res: &[Res],
    line: impl Fn(&mut [T], usize),
) {
    let mut a = Vec::new();
    let mut b = Vec::new();
    for r in 1..res.len() {
        for n in &res[r].inner {
            synthesize(
                plane,
                stride,
                (n.x, n.y, n.w, n.h),
                (n.casx, n.casy),
                (n.lowx, n.lowy),
                (n.across, n.down),
                &line,
                &mut a,
                &mut b,
            );
        }
        let (p, q) = (&res[r - 1], &res[r]);
        let (rw, rh) = ((q.x1 - q.x0) as usize, (q.y1 - q.y0) as usize);
        let (pw, ph) = ((p.x1 - p.x0) as usize, (p.y1 - p.y0) as usize);
        let (casx, casy) = ((q.x0 & 1) as usize, (q.y0 & 1) as usize);
        if rw == 0 || rh == 0 {
            continue;
        }
        a.resize(rw.max(rh), T::default());
        b.resize(rw.max(rh), T::default());
        if q.split.0 {
            for y in 0..rh {
                let row = &mut plane[y * stride..y * stride + rw];
                interleave(row, &mut b[..rw], pw, casx);
                line(&mut b[..rw], casx);
                row.copy_from_slice(&b[..rw]);
            }
        }
        if q.split.1 {
            for x in 0..rw {
                for y in 0..rh {
                    a[y] = plane[y * stride + x];
                }
                interleave(&a[..rh], &mut b[..rh], ph, casy);
                line(&mut b[..rh], casy);
                for y in 0..rh {
                    plane[y * stride + x] = b[y];
                }
            }
        }
    }
}

/// The synthesis of one sample's components in Part 2's wavelet-based component transform
/// (T.801 J.3.2.1): `x` its subbands, the lowest first, over components `origin` to `origin` +
/// `x.len()` - 1, each level from the coarsest made by laying its lows and highs out by
/// position and lifting the line with `line`. `scratch` is reused between calls.
pub(crate) fn component_synthesis<T: Copy + Default>(
    x: &mut [T],
    origin: u64,
    levels: u8,
    line: impl Fn(&mut [T], usize),
    scratch: &mut Vec<T>,
) {
    let (x0, x1) = (origin, origin + x.len() as u64);
    for lev in (1..=u32::from(levels)).rev() {
        let d = 1_u64 << (lev - 1);
        let (r0, r1) = (x0.div_ceil(d), x1.div_ceil(d));
        let n = (r1 - r0) as usize;
        if n == 0 {
            continue;
        }
        let cas = (r0 & 1) as usize;
        let sn = (r1.div_ceil(2) - r0.div_ceil(2)) as usize;
        scratch.resize(n, T::default());
        interleave(&x[..n], &mut scratch[..n], sn, cas);
        line(&mut scratch[..n], cas);
        x[..n].copy_from_slice(&scratch[..n]);
    }
}

/// How many of `count` components from `origin` the lowest subband of `levels` levels holds.
pub(crate) fn component_lows(origin: u64, count: usize, levels: u8) -> usize {
    let d = 1_u64 << u32::from(levels).min(63);
    ((origin + count as u64).div_ceil(d) - origin.div_ceil(d)) as usize
}

/// [`line_53`] on a slice.
pub(crate) fn line_53_slice(x: &mut [i32], cas: usize) {
    line_53(x, cas);
}

/// [`line_97`] on a slice: `sn` the low samples of a line of origin parity `cas`.
pub(crate) fn line_97_slice(x: &mut [f32], cas: usize) {
    let n = x.len();
    let sn = low_count(n, cas);
    line_97(x, sn, n - sn, cas);
}

/// Whole-sample symmetric extension: `i` reflected into `0..n`.
fn mirror(mut i: isize, n: usize) -> usize {
    let n = n as isize;
    if n == 1 {
        return 0;
    }
    loop {
        if i < 0 {
            i = -i;
        } else if i >= n {
            i = 2 * (n - 1) - i;
        } else {
            return i as usize;
        }
    }
}

/// ATK's irreversible reconstruction of one line laid out by position (origin parity `cas`):
/// lows scaled by K and highs by 2/K (the band gain the dequantization leaves out, as for the
/// 9-7), then each lifting step from the first, alternately on the even and odd samples, each
/// taking its coefficients' share of the neighbour pairs nearest out.
pub(crate) fn atk_line_f32(x: &mut [f32], cas: usize, kernel: &crate::markers::Kernel) {
    let n = x.len();
    if n == 1 {
        return;
    }
    for (p, v) in x.iter_mut().enumerate() {
        *v *= if (p + cas).is_multiple_of(2) {
            kernel.k
        } else {
            2.0 / kernel.k
        };
    }
    let mut parity = usize::from(kernel.odd_first);
    for (a, _, _) in &kernel.steps {
        let mut p = if cas % 2 == parity { 0 } else { 1 };
        while p < n {
            let mut sum = 0.0_f32;
            for (j, c) in a.iter().enumerate() {
                let d = 2 * j as isize + 1;
                sum += c * (x[mirror(p as isize - d, n)] + x[mirror(p as isize + d, n)]);
            }
            x[p] -= sum;
            p += 2;
        }
        parity ^= 1;
    }
}

/// ATK's reversible reconstruction of one line: each lifting step's offset added to its
/// weighted neighbour pairs, shifted down, and taken away, as the 5-3's are.
pub(crate) fn atk_line_i32(x: &mut [i32], cas: usize, kernel: &crate::markers::Kernel) {
    let n = x.len();
    if n == 1 {
        if cas == 1 {
            x[0] /= 2;
        }
        return;
    }
    let mut parity = usize::from(kernel.odd_first);
    for (a, b, e) in &kernel.steps {
        let mut p = if cas % 2 == parity { 0 } else { 1 };
        while p < n {
            let mut sum = i64::from(*b);
            for (j, c) in a.iter().enumerate() {
                let d = 2 * j as isize + 1;
                let pair = i64::from(x[mirror(p as isize - d, n)])
                    + i64::from(x[mirror(p as isize + d, n)]);
                sum += *c as i64 * pair;
            }
            x[p] = (i64::from(x[p]) - (sum >> e)) as i32;
            p += 2;
        }
        parity ^= 1;
    }
}

/// The forward transform of `plane` through `res` where a level may split one way alone, its
/// sub-bands split again, or the kernel is ATK's: from the finest level down, its columns where
/// it splits down, then its rows where it splits across, each line lifted by `line` and laid
/// out lows first; then its sub-bands split again, the outer first.
pub(crate) fn forward_general<T: Copy + Default>(
    plane: &mut [T],
    stride: usize,
    res: &[Res],
    line: impl Fn(&mut [T], usize),
) {
    let mut a = Vec::new();
    let mut b = Vec::new();
    for r in (1..res.len()).rev() {
        let q = &res[r];
        let (rw, rh) = ((q.x1 - q.x0) as usize, (q.y1 - q.y0) as usize);
        if rw == 0 || rh == 0 {
            continue;
        }
        let (casx, casy) = ((q.x0 & 1) as usize, (q.y0 & 1) as usize);
        a.resize(rw.max(rh), T::default());
        b.resize(rw.max(rh), T::default());
        if q.split.1 {
            for x in 0..rw {
                for y in 0..rh {
                    a[y] = plane[y * stride + x];
                }
                line(&mut a[..rh], casy);
                deinterleave(&a[..rh], &mut b[..rh], low_count(rh, casy), casy);
                for y in 0..rh {
                    plane[y * stride + x] = b[y];
                }
            }
        }
        if q.split.0 {
            for y in 0..rh {
                let row = &mut plane[y * stride..y * stride + rw];
                a[..rw].copy_from_slice(row);
                line(&mut a[..rw], casx);
                deinterleave(&a[..rw], row, low_count(rw, casx), casx);
            }
        }
        for n in q.inner.iter().rev() {
            analyse(
                plane,
                stride,
                (n.x, n.y, n.w, n.h),
                (n.casx, n.casy),
                (n.across, n.down),
                &line,
                &mut a,
                &mut b,
            );
        }
    }
}

/// [`forward_line_53`] on a slice.
pub(crate) fn forward_53_slice(x: &mut [i32], cas: usize) {
    forward_line_53(x, cas);
}

/// [`forward_line_97`] on a slice.
pub(crate) fn forward_97_slice(x: &mut [f32], cas: usize) {
    forward_line_97(x, cas);
}

/// The analysis that [`atk_line_f32`] undoes: the lifting steps from the last, each adding its
/// share, then lows scaled by 1/K and highs by K (the standard's, its band gain left to the
/// quantization).
pub(crate) fn atk_forward_f32(x: &mut [f32], cas: usize, kernel: &crate::markers::Kernel) {
    let n = x.len();
    if n == 1 {
        if cas == 1 {
            x[0] *= 2.0;
        }
        return;
    }
    let first = usize::from(kernel.odd_first);
    for (s, (a, _, _)) in kernel.steps.iter().enumerate().rev() {
        let parity = first ^ (s & 1);
        let mut p = if cas % 2 == parity { 0 } else { 1 };
        while p < n {
            let mut sum = 0.0_f32;
            for (j, c) in a.iter().enumerate() {
                let d = 2 * j as isize + 1;
                sum += c * (x[mirror(p as isize - d, n)] + x[mirror(p as isize + d, n)]);
            }
            x[p] += sum;
            p += 2;
        }
    }
    for (p, v) in x.iter_mut().enumerate() {
        *v *= if (p + cas).is_multiple_of(2) {
            1.0 / kernel.k
        } else {
            kernel.k
        };
    }
}

/// The analysis that [`atk_line_i32`] undoes exactly.
pub(crate) fn atk_forward_i32(x: &mut [i32], cas: usize, kernel: &crate::markers::Kernel) {
    let n = x.len();
    if n == 1 {
        if cas == 1 {
            x[0] = x[0].wrapping_mul(2);
        }
        return;
    }
    let first = usize::from(kernel.odd_first);
    for (s, (a, b, e)) in kernel.steps.iter().enumerate().rev() {
        let parity = first ^ (s & 1);
        let mut p = if cas % 2 == parity { 0 } else { 1 };
        while p < n {
            let mut sum = i64::from(*b);
            for (j, c) in a.iter().enumerate() {
                let d = 2 * j as isize + 1;
                let pair = i64::from(x[mirror(p as isize - d, n)])
                    + i64::from(x[mirror(p as isize + d, n)]);
                sum += *c as i64 * pair;
            }
            x[p] = (i64::from(x[p]) + (sum >> e)) as i32;
            p += 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The inverse transforms give the general transform's samples, line by line, on one thread
    /// and shared out between threads, bit for bit, levels large and small, at every origin's
    /// parity.
    #[test]
    fn threads_leave_samples_alone() {
        let mut seed = 3_u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        for (w, h, x0, y0, levels) in [
            (64_usize, 64_usize, 0_u32, 0_u32, 3_u32),
            (300, 257, 1, 0, 5),
            (17, 300, 0, 1, 2),
            (600, 601, 3, 5, 5),
        ] {
            let res: Vec<Res> = (0..=levels)
                .map(|r| {
                    let d = 1 << (levels - r);
                    Res {
                        x0: x0.div_ceil(d),
                        y0: y0.div_ceil(d),
                        x1: (x0 + w as u32).div_ceil(d),
                        y1: (y0 + h as u32).div_ceil(d),
                        bands: Vec::new(),
                        split: (true, true),
                        inner: Vec::new(),
                    }
                })
                .collect();
            let ints: Vec<i32> = (0..w * h).map(|_| (next() % 4000) as i32 - 2000).collect();
            let floats: Vec<f32> = (0..w * h)
                .map(|_| next() as f32 / 65536.0 - 128.0)
                .collect();
            // Each against the general transform's, a line at a time.
            let (mut a, mut b, mut c) = (ints.clone(), ints.clone(), ints);
            inverse_general(&mut a, w, &res, line_53_slice);
            inverse_53(&mut b, w, &res, 1);
            inverse_53(&mut c, w, &res, 3);
            assert_eq!(a, b, "5-3 {w} by {h}");
            assert_eq!(a, c, "5-3 {w} by {h}, threads");
            let (mut a, mut b, mut c) = (floats.clone(), floats.clone(), floats);
            inverse_general(&mut a, w, &res, line_97_slice);
            inverse_97(&mut b, w, &res, 1);
            inverse_97(&mut c, w, &res, 3);
            let same =
                |x: &[f32], y: &[f32]| x.iter().zip(y).all(|(x, y)| x.to_bits() == y.to_bits());
            assert!(same(&a, &b), "9-7 {w} by {h}");
            assert!(same(&a, &c), "9-7 {w} by {h}, threads");
        }
    }

    /// The lanes' lifting is each line's, bit for bit, at every length and origin.
    #[test]
    fn lanes_lift_as_lines_do() {
        let mut seed = 7_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 65536.0 - 128.0
        };
        for n in 1..40 {
            for cas in 0..2 {
                let sn = low_count(n, cas);
                let lanes = 5;
                let values: Vec<Vec<f32>> = (0..lanes)
                    .map(|_| (0..n).map(|_| next()).collect())
                    .collect();
                let mut buf = vec![0.0; n * lanes];
                for (j, v) in values.iter().enumerate() {
                    for (i, &x) in v.iter().enumerate() {
                        buf[i * lanes + j] = x;
                    }
                }
                lanes_97(&mut buf, lanes, sn, n - sn, cas);
                for (j, v) in values.iter().enumerate() {
                    let mut line = vec![0.0; n];
                    interleave(v, &mut line, sn, cas);
                    line_97(&mut line[..], sn, n - sn, cas);
                    for (p, &x) in line.iter().enumerate() {
                        let at = if p % 2 == cas {
                            (p - cas) / 2
                        } else {
                            sn + (p - (1 - cas)) / 2
                        };
                        assert_eq!(
                            x.to_bits(),
                            buf[at * lanes + j].to_bits(),
                            "n {n} cas {cas}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn rounding_is_ties_to_even() {
        for v in [
            0.5_f32,
            1.5,
            2.5,
            -0.5,
            -1.5,
            -2.5,
            3.49,
            -3.51,
            1e7,
            -8_388_607.5,
            1e30,
        ] {
            assert_eq!(
                crate::tile::round_even_for_tests(v),
                v.round_ties_even(),
                "{v}"
            );
        }
    }

    /// The forward reversible rows against [`forward_line_53`] then [`deinterleave`], on every
    /// length and parity.
    #[test]
    fn forward_rows_53_match_lines() {
        let mut seed = 9_u32;
        for n in 4..40 {
            for cas in 0..2 {
                let src: Vec<i32> = (0..n)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        (seed >> 8) as i32 % 2000 - 1000
                    })
                    .collect();
                let mut line = src.clone();
                forward_line_53(&mut line[..], cas);
                let mut want = vec![0; n];
                deinterleave(&line, &mut want, low_count(n, cas), cas);
                let mut got = src.clone();
                forward_row_53(&mut got, &mut vec![0; n], cas);
                assert_eq!(got, want, "{n} {cas}");
            }
        }
    }

    /// The reversible rows' lanes against [`line_53`] on every length, split and parity.
    #[test]
    fn rows_53_match_lines() {
        let mut seed = 7_u32;
        for n in 4..40 {
            for cas in 0..2 {
                let sn = (n + 1 - cas) / 2;
                let src: Vec<i32> = (0..n)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        (seed >> 8) as i32 % 2000 - 1000
                    })
                    .collect();
                let mut want = vec![0; n];
                interleave(&src, &mut want, sn, cas);
                line_53(&mut want[..], cas);
                let mut got = src.clone();
                row_53(&mut got, &mut vec![0; n], sn, cas);
                assert_eq!(got, want, "{n} {cas}");
            }
        }
    }
}
