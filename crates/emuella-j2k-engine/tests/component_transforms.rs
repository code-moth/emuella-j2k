// SPDX-License-Identifier: Apache-2.0
//! Part 2's multiple component transforms (ITU-T T.801 Annex J): dependency and wavelet-based
//! transforms, stages and null components, each checked against the annex's equations worked
//! here independently of the engine. The codestreams are lossless codings of known components
//! with MCT, MCC and MCO segments put in their main headers.

use emuella_j2k_engine::{DecodeParams, EncodeComponent, EncodeParams, Error, decode, parse};

const W: u32 = 13;
const H: u32 = 7;

/// `count` 8-bit components, each a different pattern.
fn components(count: usize) -> Vec<Vec<i32>> {
    (0..count)
        .map(|c| {
            (0..W * H)
                .map(|i| ((i * (7 + 3 * c as u32) + 11 * c as u32 + i / W * 5) % 256) as i32)
                .collect()
        })
        .collect()
}

/// A lossless codestream of `planes` (unsigned 8-bit, no colour transform).
fn codestream(planes: &[Vec<i32>]) -> Vec<u8> {
    let input: Vec<_> = planes
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    emuella_j2k_engine::encode(
        &input,
        &EncodeParams {
            width: W,
            height: H,
            levels: 2,
            mct: false,
            ..Default::default()
        },
    )
    .unwrap()
}

fn segments(cs: &[u8]) -> Vec<(usize, u16, usize)> {
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        let m = u16::from_be_bytes([cs[at], cs[at + 1]]);
        if m == 0xff90 {
            return out;
        }
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        out.push((at, m, len));
        at += 2 + len;
    }
}

/// `cs` with `added` marker segments after SIZ, and COD's SGcod transform byte set to `mct`
/// (T.801 Table A.8).
fn with_transform(cs: &[u8], added: &[(u16, Vec<u8>)], mct: u8) -> Vec<u8> {
    let (at, _, len) = segments(cs)[0];
    let end = at + 2 + len;
    let mut out = cs[..end].to_vec();
    for (marker, body) in added {
        out.extend_from_slice(&marker.to_be_bytes());
        out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&cs[end..]);
    let (cod, _, _) = *segments(&out).iter().find(|s| s.1 == 0xff52).unwrap();
    // COD: marker, length, Scod, progression, layers (2), then the transform byte.
    out[cod + 8] = mct;
    out
}

/// An MCT segment (A.3.7): index, array type (0 dependency, 1 decorrelation, 2 offsets) and
/// its values as 16-bit integers or 32-bit floats.
fn mct(index: u8, kind: u8, values: &[f64], float: bool) -> (u16, Vec<u8>) {
    let imct = u16::from(index) | u16::from(kind) << 8 | if float { 2 << 10 } else { 0 };
    let mut b = vec![0, 0];
    b.extend_from_slice(&imct.to_be_bytes());
    b.extend_from_slice(&[0, 0]);
    for &v in values {
        if float {
            b.extend_from_slice(&(v as f32).to_be_bytes());
        } else {
            b.extend_from_slice(&(v as i16).to_be_bytes());
        }
    }
    (0xff74, b)
}

/// One collection of an MCC segment (A.3.8): its type, inputs, outputs, Tmcc and, for a
/// wavelet-based transform, Omcc.
struct Coll {
    kind: u8,
    inputs: Vec<u8>,
    outputs: Vec<u8>,
    t: u32,
    origin: Option<u32>,
}

fn mcc(index: u8, collections: &[Coll]) -> (u16, Vec<u8>) {
    let mut b = vec![0, 0, index, 0, 0];
    b.extend_from_slice(&(collections.len() as u16).to_be_bytes());
    for c in collections {
        b.push(c.kind);
        b.extend_from_slice(&(c.inputs.len() as u16).to_be_bytes());
        b.extend_from_slice(&c.inputs);
        b.extend_from_slice(&(c.outputs.len() as u16).to_be_bytes());
        b.extend_from_slice(&c.outputs);
        b.extend_from_slice(&c.t.to_be_bytes()[1..]);
        if let Some(o) = c.origin {
            b.extend_from_slice(&o.to_be_bytes());
        }
    }
    (0xff75, b)
}

fn mco(stages: &[u8]) -> (u16, Vec<u8>) {
    let mut b = vec![stages.len() as u8];
    b.extend_from_slice(stages);
    (0xff77, b)
}

fn decoded(cs: &[u8]) -> Result<Vec<Vec<i32>>, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?
        .into_iter()
        .map(|p| p.data)
        .collect())
}

/// The codestream's components as the transform reads them: not level shifted (J.2.1).
fn codestream_components(planes: &[Vec<i32>]) -> Vec<Vec<i64>> {
    planes
        .iter()
        .map(|p| p.iter().map(|&v| i64::from(v) - 128).collect())
        .collect()
}

/// 8-bit unsigned output: rounded, clamped.
fn to_output(v: f64) -> i32 {
    (v.round() as i64).clamp(0, 255) as i32
}

/// J-14 and J-15, worked directly: Y_j = C_j + o_j; S_j = Σ t_ji W_i + ⌊t_jj / 2⌋;
/// W_j = ⌊S_j / t_jj⌋ + Y_j.
fn reversible_dependency(c: &[Vec<i64>], t: &[Vec<i64>], o: &[i64]) -> Vec<Vec<i64>> {
    let m = c.len();
    let mut w: Vec<Vec<i64>> = Vec::new();
    for j in 0..m {
        let row: Vec<i64> = (0..c[j].len())
            .map(|i| {
                let y = c[j][i] + o[j];
                if j == 0 {
                    return y;
                }
                let mut s = t[j][j] / 2;
                for k in 0..j {
                    s += t[j][k] * w[k][i];
                }
                s.div_euclid(t[j][j]) + y
            })
            .collect();
        w.push(row);
    }
    w
}

/// The reversible dependency transform, against J-15 worked by hand.
#[test]
fn reversible_dependency_transform() {
    let planes = components(3);
    let cs = codestream(&planes);
    // Lower triangle with divisors: t10 = 3, t11 = 2; t20 = -1, t21 = 5, t22 = 8.
    let t = vec![vec![0, 0, 0], vec![3, 2, 0], vec![-1, 5, 8]];
    let o = vec![128, -20, 40];
    let added = [
        mct(1, 0, &[3.0, 2.0, -1.0, 5.0, 8.0], false),
        mct(2, 2, &[128.0, -20.0, 40.0], false),
        mcc(
            1,
            &[Coll {
                kind: 0,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                // Reversible, offsets MCT 2, array MCT 1.
                t: 0x01_02_01,
                origin: None,
            }],
        ),
        mco(&[1]),
    ];
    let got = decoded(&with_transform(&cs, &added, 2)).unwrap();
    let want = reversible_dependency(&codestream_components(&planes), &t, &o);
    for (g, w) in got.iter().zip(&want) {
        let w: Vec<i32> = w.iter().map(|&v| v.clamp(0, 255) as i32).collect();
        assert_eq!(g, &w);
    }
}

/// The irreversible dependency transform with floating-point coefficients and offsets,
/// against J-11 and J-12.
#[test]
fn irreversible_dependency_transform() {
    let planes = components(3);
    let cs = codestream(&planes);
    let (t10, t20, t21) = (0.5, 0.25, -0.75);
    let o = [128.0, 10.5, -5.25];
    let added = [
        mct(3, 0, &[t10, t20, t21], true),
        mct(4, 2, &o, true),
        mcc(
            7,
            &[Coll {
                kind: 0,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                t: 0x00_04_03,
                origin: None,
            }],
        ),
        mco(&[7]),
    ];
    let got = decoded(&with_transform(&cs, &added, 2)).unwrap();
    let c = codestream_components(&planes);
    for i in 0..c[0].len() {
        let w0 = c[0][i] as f64 + o[0];
        let w1 = c[1][i] as f64 + o[1] + t10 * w0;
        let w2 = c[2][i] as f64 + o[2] + t20 * w0 + t21 * w1;
        for (j, w) in [w0, w1, w2].into_iter().enumerate() {
            assert!(
                (got[j][i] - to_output(w)).abs() <= 1,
                "component {j}, sample {i}: {} for {w}",
                got[j][i]
            );
        }
    }
}

/// Whole-sample symmetric extension of index `i` into `0..n`.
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

/// T.800 F.3's one-dimensional synthesis over `x0..x0 + n`, worked directly: the subbands
/// interleaved by position (lows at even coordinates), then the 5-3's lifting (F-5, F-6) or
/// the 9-7's scaling and lifting (Table F.4), with whole-sample symmetric extension; a lone
/// odd sample halved.
fn synthesize_1d(y: &[f64], x0: u64, reversible: bool) -> Vec<f64> {
    let n = y.len();
    let x1 = x0 + n as u64;
    let lows = (x1.div_ceil(2) - x0.div_ceil(2)) as usize;
    let parity = (x0 & 1) as usize;
    // Position p holds coordinate x0 + p; lows at even coordinates.
    let mut x = vec![0.0; n];
    let (mut l, mut h) = (0, lows);
    for (p, v) in x.iter_mut().enumerate() {
        if (p + parity).is_multiple_of(2) {
            *v = y[l];
            l += 1;
        } else {
            *v = y[h];
            h += 1;
        }
    }
    let even = |p: usize| (x0 + p as u64).is_multiple_of(2);
    if n == 1 {
        if !even(0) {
            x[0] /= 2.0;
        }
        return x;
    }
    let nb = |x: &[f64], p: usize| x[mirror(p as isize - 1, n)] + x[mirror(p as isize + 1, n)];
    if reversible {
        for p in (0..n).filter(|&p| even(p)) {
            x[p] -= ((nb(&x, p) + 2.0) / 4.0).floor();
        }
        for p in (0..n).filter(|&p| !even(p)) {
            x[p] += (nb(&x, p) / 2.0).floor();
        }
    } else {
        const K: f64 = 1.230_174_104_914_001;
        for (p, v) in x.iter_mut().enumerate() {
            *v *= if even(p) { K } else { 1.0 / K };
        }
        for (odd, c) in [
            (false, 0.443_506_852_043_971),
            (true, 0.882_911_075_530_934),
            (false, -0.052_980_118_572_961),
            (true, -1.586_134_342_059_924),
        ] {
            for p in (0..n).filter(|&p| even(p) != odd) {
                x[p] -= c * nb(&x, p);
            }
        }
    }
    x
}

/// J.3.2.1 worked directly: the components the subbands, lowest first, of `levels` levels
/// over components `origin` on, synthesized level by level from the coarsest.
fn wavelet_reference(c: &[f64], origin: u64, levels: u32, reversible: bool) -> Vec<f64> {
    let x1 = origin + c.len() as u64;
    let mut v = c.to_vec();
    for lev in (1..=levels).rev() {
        let d = 1_u64 << (lev - 1);
        let (r0, r1) = (origin.div_ceil(d), x1.div_ceil(d));
        let n = (r1 - r0) as usize;
        let out = synthesize_1d(&v[..n], r0, reversible);
        v[..n].copy_from_slice(&out);
    }
    v
}

/// Wavelet-based transforms: the 5-3 over five components from an odd origin, two levels,
/// with offsets; and the 9-7 over four from an even one.
#[test]
fn wavelet_based_transforms() {
    for (reversible, count, levels, origin) in
        [(true, 5, 2_u32, 3_u32), (false, 4, 1, 0), (false, 4, 2, 1)]
    {
        let planes = components(count);
        let cs = codestream(&planes);
        let o: Vec<f64> = (0..count).map(|j| 128.0 - 3.0 * j as f64).collect();
        let ids: Vec<u8> = (0..count as u8).collect();
        let added = [
            mct(5, 2, &o, false),
            mcc(
                2,
                &[Coll {
                    kind: 3,
                    inputs: ids.clone(),
                    outputs: ids,
                    // Levels, offsets MCT 5, the 5-3 (1) or the 9-7 (0).
                    t: (levels << 16) | (5 << 8) | u32::from(reversible),
                    origin: Some(origin),
                }],
            ),
            mco(&[2]),
        ];
        let got = decoded(&with_transform(&cs, &added, 4)).unwrap();
        let c = codestream_components(&planes);
        for i in 0..c[0].len() {
            let column: Vec<f64> = c.iter().map(|p| p[i] as f64).collect();
            let w = wavelet_reference(&column, u64::from(origin), levels, reversible);
            for j in 0..count {
                let want = to_output(w[j] + o[j]);
                let tolerance = if reversible { 0 } else { 1 };
                assert!(
                    (got[j][i] - want).abs() <= tolerance,
                    "{} levels {levels} from {origin}: component {j}, sample {i}: {} for {}",
                    if reversible { "5-3" } else { "9-7" },
                    got[j][i],
                    w[j] + o[j]
                );
            }
        }
    }
}

/// Stages read the components the stage before left: two collections exchanging their
/// components in one stage, then a second stage offsetting one and leaving another null.
#[test]
fn stages_read_the_stage_before() {
    let planes = components(3);
    let cs = codestream(&planes);
    let offsets = [128.0, 128.0, 128.0];
    let added = [
        mct(1, 2, &offsets, false),
        // Stage 1: 0 -> 1 and 1 -> 0 (identity decorrelations), 2 -> 2.
        mcc(
            1,
            &[
                Coll {
                    kind: 1,
                    inputs: vec![0],
                    outputs: vec![1],
                    t: 0,
                    origin: None,
                },
                Coll {
                    kind: 1,
                    inputs: vec![1],
                    outputs: vec![0],
                    t: 0,
                    origin: None,
                },
                Coll {
                    kind: 1,
                    inputs: vec![2],
                    outputs: vec![2],
                    t: 0,
                    origin: None,
                },
            ],
        ),
        // Stage 2: 0 and 1 offset by 128 into 0 and 1; 2 not written, so null.
        mcc(
            2,
            &[Coll {
                kind: 1,
                inputs: vec![0, 1],
                outputs: vec![0, 1],
                t: 0x00_01_00,
                origin: None,
            }],
        ),
        mco(&[1, 2]),
    ];
    let got = decoded(&with_transform(&cs, &added, 2)).unwrap();
    assert_eq!(got[0], planes[1]);
    assert_eq!(got[1], planes[0]);
    assert!(
        got[2].iter().all(|&v| v == 0),
        "a null component reads as zero"
    );
    // MCO with no stage: no transform, and the components level shifted as usual.
    let none = with_transform(&cs, &[mco(&[])], 2);
    assert_eq!(decoded(&none).unwrap(), planes);
}

/// What the engine does not read, or a codestream states wrongly, is refused, never misread.
#[test]
fn component_transforms_it_cannot_read_are_refused() {
    let planes = components(3);
    let cs = codestream(&planes);
    let one = |kind: u8, t: u32| {
        mcc(
            1,
            &[Coll {
                kind,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                t,
                origin: None,
            }],
        )
    };
    let corrupt = |added: &[(u16, Vec<u8>)], what: &str| {
        assert!(
            matches!(
                decoded(&with_transform(&cs, added, 2)),
                Err(Error::Corrupt(_))
            ),
            "{what}"
        )
    };
    // SERM: an array of another size, a scale not a power of 2, fewer outputs than inputs.
    corrupt(
        &[mct(1, 1, &[1.0; 9], false), one(1, 0x01_00_01), mco(&[1])],
        "a SERM array of 9 elements for 3 components",
    );
    let mut scale3 = vec![0.0; 12];
    for (row, col) in [(0, 2), (1, 1), (2, 0), (3, 2)] {
        scale3[row * 3 + col] = 1.0;
    }
    scale3[3 * 3 + 2] = 3.0;
    corrupt(
        &[mct(1, 1, &scale3, false), one(1, 0x01_00_01), mco(&[1])],
        "a SERM scale of 3",
    );
    // A dependency array of the wrong size; a divisor not a power of 2; an MCC type 2.
    corrupt(
        &[mct(1, 0, &[1.0, 2.0], false), one(0, 0x00_00_01), mco(&[1])],
        "a dependency array of two elements for three components",
    );
    corrupt(
        &[
            mct(1, 0, &[1.0, 3.0, 0.0, 0.0, 4.0], false),
            one(0, 0x01_00_01),
            mco(&[1]),
        ],
        "a divisor of 3",
    );
    corrupt(&[one(2, 0), mco(&[1])], "an MCC of type 2");
    corrupt(&[mco(&[1])], "an MCO naming no MCC");
    // COD's transform byte 3 is reserved; 4 and 6 are Part 2's.
    let mut bad = with_transform(&cs, &[one(1, 0), mco(&[1])], 2);
    let (cod, _, _) = *segments(&bad).iter().find(|s| s.1 == 0xff52).unwrap();
    bad[cod + 8] = 3;
    assert!(matches!(decoded(&bad), Err(Error::Corrupt(_))));
}

/// A lossless codestream of `planes`, `precision` bits, signed or not, no colour transform.
fn codestream_of(planes: &[Vec<i32>], precision: u32, signed: bool) -> Vec<u8> {
    let input: Vec<_> = planes
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision,
            signed,
            dx: 1,
            dy: 1,
        })
        .collect();
    emuella_j2k_engine::encode(
        &input,
        &EncodeParams {
            width: W,
            height: H,
            levels: 2,
            mct: false,
            ..Default::default()
        },
    )
    .unwrap()
}

/// The inverse SERM array of T.801 O.3.2 (rows for inverse processing, raster order).
const SERM: [[i64; 3]; 4] = [
    [119, 603, 256],
    [-5, 256, -178],
    [256, -420, 145],
    [-105, 605, -256],
];

/// J-4 to J-6 worked here in floating point (exact at these sizes): row l changes component
/// N − 1 − l by −⌊(S + t/2) / t⌋, S over the others; row N changes component N − 1 to
/// sgn(t)·(P − ⌊(S + |t|/2) / |t|⌋), S over components 0 to N − 2; then the offsets.
fn serm_inverse(c: &[i64], t: &[[i64; 3]], o: &[i64]) -> Vec<i64> {
    let n = c.len();
    let mut p: Vec<f64> = c.iter().map(|&v| v as f64).collect();
    for (l, row) in t.iter().enumerate().take(n) {
        let k = n - 1 - l;
        let s: f64 = (0..n)
            .filter(|&i| i != k)
            .map(|i| row[i] as f64 * p[i])
            .sum();
        let scale = row[k] as f64;
        p[k] -= ((s + scale / 2.0) / scale).floor();
    }
    let scale = t[n][n - 1] as f64;
    let s: f64 = (0..n - 1).map(|i| t[n][i] as f64 * p[i]).sum();
    p[n - 1] = scale.signum() * (p[n - 1] - ((s + scale.abs() / 2.0) / scale.abs()).floor());
    p.iter().zip(o).map(|(&v, &o)| v as i64 + o).collect()
}

/// The forward SERM the inverse undoes: its steps in reverse order, each adding back what the
/// inverse step takes away (O.3.2: "reversing the order of the stages").
fn serm_forward(w: &[i64], t: &[[i64; 3]], o: &[i64]) -> Vec<i64> {
    let n = w.len();
    let mut p: Vec<i64> = w.iter().zip(o).map(|(&v, &o)| v - o).collect();
    let floor = |s: i64, scale: i64| (2 * s + scale).div_euclid(2 * scale);
    let scale = t[n][n - 1];
    let s: i64 = (0..n - 1).map(|i| t[n][i] * p[i]).sum();
    // P' = sgn(t)·(P − f) inverted: P = sgn(t)·P' + f.
    p[n - 1] = scale.signum() * p[n - 1] + floor(s, scale.abs());
    for l in (0..n).rev() {
        let k = n - 1 - l;
        let s: i64 = (0..n).filter(|&i| i != k).map(|i| t[l][i] * p[i]).sum();
        p[k] += floor(s, t[l][k]);
    }
    p
}

fn serm_segments(offsets: Option<&[f64]>) -> Vec<(u16, Vec<u8>)> {
    let flat: Vec<f64> = SERM.iter().flatten().map(|&v| v as f64).collect();
    let mut added = vec![mct(1, 1, &flat, false)];
    let mut t = 0x01_00_01;
    if let Some(o) = offsets {
        added.push(mct(2, 2, o, false));
        t |= 0x00_02_00;
    }
    added.push(mcc(
        1,
        &[Coll {
            kind: 1,
            inputs: vec![0, 1, 2],
            outputs: vec![0, 1, 2],
            t,
            origin: None,
        }],
    ));
    added.push(mco(&[1]));
    added
}

/// T.801 O.3.2's sample: its inverse steps J-4 give the example's 66, 87 and 136. Its last
/// step, J-5 as printed (+|t|/2), gives 84, where the example's figures (S = 38227, rounded
/// with −128) give 83; see docs/review/unverified-points.md.
#[test]
fn reversible_decorrelation_example() {
    let c = [31_i64, 41, 177];
    assert_eq!(serm_inverse(&c, &SERM, &[0, 0, 0]), vec![136, 87, 84]);
    // 10-bit unsigned components, C + 512 each, so the codestream components are C.
    let planes: Vec<Vec<i32>> = c
        .iter()
        .map(|&v| vec![v as i32 + 512; (W * H) as usize])
        .collect();
    let cs = codestream_of(&planes, 10, false);
    let got = decoded(&with_transform(&cs, &serm_segments(None), 2)).unwrap();
    for (g, w) in got.iter().zip([136, 87, 84]) {
        assert!(g.iter().all(|&v| v == w), "{w}: {:?}", &g[..4]);
    }
    // The forward steps written here invert J-4 to J-6 on this sample.
    assert_eq!(serm_forward(&[136, 87, 84], &SERM, &[0, 0, 0]), c.to_vec());
}

/// SERM with offsets over every sample of patterned components, against J-4 to J-6 worked
/// above; and the forward transform's output, coded, decoded back to its input exactly.
#[test]
fn reversible_decorrelation_transform() {
    let planes = components(3);
    let o = [40_i64, -7, 300];
    let cs = codestream(&planes);
    let got = decoded(&with_transform(
        &cs,
        &serm_segments(Some(&[40.0, -7.0, 300.0])),
        2,
    ))
    .unwrap();
    let c = codestream_components(&planes);
    for i in 0..(W * H) as usize {
        let want = serm_inverse(&[c[0][i], c[1][i], c[2][i]], &SERM, &o);
        for k in 0..3 {
            // 8-bit unsigned output, clamped.
            assert_eq!(
                i64::from(got[k][i]),
                want[k].clamp(0, 255),
                "sample {i}, {k}"
            );
        }
    }
    // Reversible: W in 0 to 255 through the forward SERM, its C coded as signed 16-bit
    // components, decoded back to W.
    let w = components(3);
    let mut coded = vec![Vec::new(); 3];
    for i in 0..(W * H) as usize {
        let sample: Vec<i64> = w.iter().map(|p| i64::from(p[i])).collect();
        let c = serm_forward(&sample, &SERM, &o);
        assert_eq!(serm_inverse(&c, &SERM, &o), sample);
        for (k, v) in c.into_iter().enumerate() {
            coded[k].push(i32::try_from(v).unwrap());
        }
    }
    let cs = codestream_of(&coded, 16, true);
    let got = decoded(&with_transform(
        &cs,
        &serm_segments(Some(&[40.0, -7.0, 300.0])),
        2,
    ))
    .unwrap();
    assert_eq!(got, w);
}

/// `seg` (an MCT or MCC as `mct` and `mcc` make them, one segment) split into a series of
/// `parts` marker segments (A.3.7, A.3.8): the first keeps its fields with Ymct/Ymcc set, the
/// rest carry Z and the index before their share of the bytes after the fields.
fn series(seg: &(u16, Vec<u8>), parts: usize) -> Vec<(u16, Vec<u8>)> {
    let (marker, body) = seg;
    // MCT: Z(2) Imct(2) Y(2); MCC: Z(2) Imcc(1) Y(2) Q(2).
    let (key, fields) = if *marker == 0xff74 {
        (body[2..4].to_vec(), 6)
    } else {
        (body[2..3].to_vec(), 7)
    };
    let y_at = 2 + key.len();
    let rest = &body[fields..];
    let size = rest.len().div_ceil(parts);
    rest.chunks(size)
        .enumerate()
        .map(|(z, chunk)| {
            let mut b = (z as u16).to_be_bytes().to_vec();
            b.extend_from_slice(&key);
            if z == 0 {
                let mut first = body[..fields].to_vec();
                first[y_at..y_at + 2].copy_from_slice(&((parts - 1) as u16).to_be_bytes());
                b = first;
            }
            b.extend_from_slice(chunk);
            (*marker, b)
        })
        .collect()
}

/// `cs` (one tile) with `added` marker segments in its first tile-part header, Psot updated.
fn in_tile_header(cs: &[u8], added: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let sot = cs.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
    let mut extra = Vec::new();
    for (marker, body) in added {
        extra.extend_from_slice(&marker.to_be_bytes());
        extra.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        extra.extend_from_slice(body);
    }
    let mut out = cs[..sot + 12].to_vec();
    let psot = u32::from_be_bytes(cs[sot + 6..sot + 10].try_into().unwrap());
    if psot != 0 {
        out[sot + 6..sot + 10].copy_from_slice(&(psot + extra.len() as u32).to_be_bytes());
    }
    out.extend(extra);
    out.extend_from_slice(&cs[sot + 12..]);
    out
}

/// MCT and MCC split over series of marker segments decode as the single segments do; a
/// series out of order, cut short, or of a part without its first, is corrupt.
#[test]
fn transform_segments_in_series() {
    let planes = components(3);
    let cs = codestream(&planes);
    let whole = serm_segments(Some(&[40.0, -7.0, 300.0]));
    let want = decoded(&with_transform(&cs, &whole, 2)).unwrap();
    // The array in three parts, the offsets in two, the MCC in two.
    let mut split = series(&whole[0], 3);
    split.extend(series(&whole[1], 2));
    split.extend(series(&whole[2], 2));
    split.push(whole[3].clone());
    assert_eq!(decoded(&with_transform(&cs, &split, 2)).unwrap(), want);
    // Parts of different series may interleave.
    let mut mixed = series(&whole[0], 3);
    mixed.insert(1, series(&whole[1], 1).remove(0));
    mixed.extend(whole[2..].iter().cloned());
    assert_eq!(decoded(&with_transform(&cs, &mixed, 2)).unwrap(), want);
    let corrupt = |added: &[(u16, Vec<u8>)], what: &str| {
        let r = decoded(&with_transform(&cs, added, 2));
        assert!(
            matches!(r, Err(Error::Corrupt(_))),
            "{what}: {:?}",
            r.map(|_| ())
        );
    };
    let mut swapped = split.clone();
    swapped.swap(1, 2);
    corrupt(&swapped, "out of order");
    let mut short = split.clone();
    short.remove(2);
    corrupt(&short, "cut short");
    let mut orphan = split.clone();
    orphan.remove(0);
    corrupt(&orphan, "no first part");
}

/// A tile's MCT, MCC and MCO override the main header's (A.3.7 to A.3.9).
#[test]
fn transform_segments_in_tile_headers() {
    let planes = components(3);
    let cs = codestream(&planes);
    let t = vec![vec![0, 0, 0], vec![3, 2, 0], vec![-1, 5, 8]];
    let o = vec![128, -20, 40];
    let main = [
        mct(1, 0, &[3.0, 2.0, -1.0, 5.0, 8.0], false),
        mct(2, 2, &[128.0, -20.0, 40.0], false),
        mcc(
            1,
            &[Coll {
                kind: 0,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                t: 0x01_02_01,
                origin: None,
            }],
        ),
        mco(&[1]),
    ];
    let base = with_transform(&cs, &main, 2);
    let c = codestream_components(&planes);
    let check = |file: &[u8], t: &[Vec<i64>], o: &[i64]| {
        let got = decoded(file).unwrap();
        let want = reversible_dependency(&c, t, o);
        for (g, w) in got.iter().zip(&want) {
            let w: Vec<i32> = w.iter().map(|&v| v.clamp(0, 255) as i32).collect();
            assert_eq!(g, &w);
        }
    };
    check(&base, &t, &o);
    // The tile's own array of the same index and type, and offsets.
    let t2 = vec![vec![0, 0, 0], vec![-1, 4, 0], vec![2, 2, 2]];
    let o2 = vec![100, 5, -3];
    let tile = in_tile_header(
        &base,
        &[
            mct(1, 0, &[-1.0, 4.0, 2.0, 2.0, 2.0], false),
            mct(2, 2, &[100.0, 5.0, -3.0], false),
        ],
    );
    check(&tile, &t2, &o2);
    // An MCT of another type with that index leaves the main header's dependency array.
    let other = in_tile_header(&base, &[mct(1, 1, &[1.0; 9], false)]);
    check(&other, &t, &o);
    // The tile's MCC of the same index, and its own MCO naming a stage of its own.
    let own = in_tile_header(
        &base,
        &[
            mct(3, 0, &[-1.0, 4.0, 2.0, 2.0, 2.0], false),
            mct(4, 2, &[100.0, 5.0, -3.0], false),
            mcc(
                7,
                &[Coll {
                    kind: 0,
                    inputs: vec![0, 1, 2],
                    outputs: vec![0, 1, 2],
                    t: 0x01_04_03,
                    origin: None,
                }],
            ),
            mco(&[7]),
        ],
    );
    check(&own, &t2, &o2);
    // A tile MCO of no stages against the main header's one turns the transform off there,
    // and the tile's components are level shifted as usual (J.2.1).
    let off = in_tile_header(&base, &[mco(&[])]);
    assert_eq!(decoded(&off).unwrap(), planes);
    // A tile MCO naming the main header's stage where the main header's MCO states none
    // turns it on there, with no level shift.
    let mut quiet = main.to_vec();
    *quiet.last_mut().unwrap() = mco(&[]);
    let quiet = with_transform(&cs, &quiet, 2);
    assert_eq!(decoded(&quiet).unwrap(), planes);
    check(&in_tile_header(&quiet, &[mco(&[1])]), &t, &o);
    // A tile MCO naming a stage nowhere given: corrupt.
    let missing = in_tile_header(&base, &[mco(&[9])]);
    assert!(matches!(decoded(&missing), Err(Error::Corrupt(_))));
}

/// Tiles of one image may turn Part 2's transform on and off apart, each level shifted or not
/// by its own stages: an 8-column tile with it off beside a 5-column one with it on.
#[test]
fn tiles_turn_the_transform_on_and_off_apart() {
    let planes = components(3);
    let input: Vec<_> = planes
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let cs = emuella_j2k_engine::encode(
        &input,
        &EncodeParams {
            width: W,
            height: H,
            tile_size: Some((8, H)),
            levels: 2,
            mct: false,
            ..Default::default()
        },
    )
    .unwrap();
    let (t, o) = (
        vec![vec![0, 0, 0], vec![3, 2, 0], vec![-1, 5, 8]],
        vec![128, -20, 40],
    );
    let main = [
        mct(1, 0, &[3.0, 2.0, -1.0, 5.0, 8.0], false),
        mct(2, 2, &[128.0, -20.0, 40.0], false),
        mcc(
            1,
            &[Coll {
                kind: 0,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                t: 0x01_02_01,
                origin: None,
            }],
        ),
        mco(&[1]),
    ];
    // The first tile's MCO states no stage.
    let file = in_tile_header(&with_transform(&cs, &main, 2), &[mco(&[])]);
    let on = reversible_dependency(&codestream_components(&planes), &t, &o);
    let got = decoded(&file).unwrap();
    for c in 0..3 {
        let want: Vec<i32> = (0..(W * H) as usize)
            .map(|i| {
                if i as u32 % W < 8 {
                    planes[c][i]
                } else {
                    on[c][i].clamp(0, 255) as i32
                }
            })
            .collect();
        assert_eq!(got[c], want, "component {c}");
    }
}

/// CBD may list more or fewer components than SIZ (A.3.6, J.2.1): the image's components
/// are the last stage's first Ncbd, each the size of its collection's inputs, at CBD's depths.
#[test]
fn cbd_of_another_number_of_components() {
    let planes = components(3);
    let cs = codestream(&planes);
    // One stage: the three offset by 128 into 0 to 2, and component 1 again, so offset, into 3.
    let stage = [
        mct(1, 2, &[128.0, 128.0, 128.0], false),
        mct(2, 2, &[128.0], false),
        mcc(
            1,
            &[
                Coll {
                    kind: 1,
                    inputs: vec![0, 1, 2],
                    outputs: vec![0, 1, 2],
                    t: 0x00_01_00,
                    origin: None,
                },
                Coll {
                    kind: 1,
                    inputs: vec![1],
                    outputs: vec![3],
                    t: 0x00_02_00,
                    origin: None,
                },
            ],
        ),
        mco(&[1]),
    ];
    let with_cbd = |depths: &[u8]| {
        let mut cbd = (depths.len() as u16).to_be_bytes().to_vec();
        cbd.extend_from_slice(depths);
        let mut added = vec![(0xff78, cbd)];
        added.extend(stage.iter().cloned());
        with_transform(&cs, &added, 2)
    };
    // Four image components from three codestream ones.
    let file = with_cbd(&[7, 7, 7, 7]);
    let header = parse(&file).unwrap().header;
    assert_eq!(header.components.len(), 4);
    assert_eq!(
        decoded(&file).unwrap(),
        [&planes[..], &planes[1..2]].concat()
    );
    // Two: the last stage's first two.
    let file = with_cbd(&[7, 7]);
    assert_eq!(decoded(&file).unwrap(), planes[..2].to_vec());
    // CBD's depths are the image's: 4 bits clamps the samples.
    let file = with_cbd(&[7, 7, 7, 3]);
    let got = decoded(&file).unwrap();
    assert_eq!(
        got[3],
        planes[1].iter().map(|&v| v.min(15)).collect::<Vec<_>>()
    );
    assert_eq!(parse(&file).unwrap().header.components[3].precision, 4);
    // The codestream's components are dequantized at SIZ's depth, not CBD's (J.2.1): an
    // irreversible coding decodes alike under 8- and 10-bit image components.
    let lossy = {
        let input: Vec<_> = planes
            .iter()
            .map(|s| EncodeComponent {
                samples: s,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        emuella_j2k_engine::encode(
            &input,
            &EncodeParams {
                width: W,
                height: H,
                levels: 2,
                reversible: false,
                mct: false,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let lossy_with = |depth: u8| {
        let mut added = vec![(0xff78, vec![0, 3, depth, depth, depth])];
        added.push(stage[0].clone());
        added.push(mcc(
            1,
            &[Coll {
                kind: 1,
                inputs: vec![0, 1, 2],
                outputs: vec![0, 1, 2],
                t: 0x00_01_00,
                origin: None,
            }],
        ));
        added.push(mco(&[1]));
        decoded(&with_transform(&lossy, &added, 2)).unwrap()
    };
    let eight = lossy_with(7);
    let ten: Vec<Vec<i32>> = lossy_with(9)
        .into_iter()
        .map(|p| p.into_iter().map(|v| v.min(255)).collect())
        .collect();
    assert_eq!(ten, eight);
    // A fifth that no stage makes has no size: not decoded.
    match decoded(&with_cbd(&[7; 5])) {
        Err(Error::Unsupported(m)) => assert!(m.contains("component 4"), "{m}"),
        other => panic!("{:?}", other.map(|_| ())),
    }
    // CBD of another count with no stage to make them is corrupt.
    let mut added = vec![(0xff78, vec![0, 4, 7, 7, 7, 7])];
    added.push(mco(&[]));
    assert!(matches!(
        decoded(&with_transform(&cs, &added, 2)),
        Err(Error::Corrupt(_))
    ));
}

/// A.3.1: a DCO "shall not be used with the multiple component transform".
#[test]
fn dco_with_the_component_transform_is_corrupt() {
    let cs = codestream(&components(3));
    let mut added = serm_segments(None);
    added.insert(0, (0xff70, vec![0, 128, 128, 128]));
    assert!(matches!(
        decoded(&with_transform(&cs, &added, 2)),
        Err(Error::Corrupt(_))
    ));
}
