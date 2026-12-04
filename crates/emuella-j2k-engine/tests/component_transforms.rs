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
    let unsupported =
        |added: &[(u16, Vec<u8>)], what: &str| match decoded(&with_transform(&cs, added, 2)) {
            Err(Error::Unsupported(m)) => assert!(m.contains(what), "{what}: {m}"),
            other => panic!("{what}: {:?}", other.map(|_| ())),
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
    // The reversible decorrelation (SERM), not read yet.
    unsupported(&[one(1, 0x01_00_00), mco(&[1])], "reversible decorrelation");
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
