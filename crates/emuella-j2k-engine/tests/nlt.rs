// SPDX-License-Identifier: Apache-2.0
//! Part 2's gamma-style and table-style non-linear point transforms (NLT types 1 and 2,
//! T.801 A.3.10 and K.2.1.2, K.2.2): lossless codings with an NLT put in by hand, the
//! expected samples worked here from the normalized equations K-2 and K-7 to K-9, apart
//! from the engine's scaled forms (K-4, K-5).

use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Error, Plane, decode, parse,
};

const W: u32 = 16;
const H: u32 = 16;

fn codestream(plane: &[i32], precision: u32, signed: bool) -> Vec<u8> {
    emuella_j2k_engine::encode(
        &[EncodeComponent {
            samples: plane,
            precision,
            signed,
            dx: 1,
            dy: 1,
        }],
        &EncodeParams {
            width: W,
            height: H,
            levels: 2,
            ..Default::default()
        },
    )
    .unwrap()
}

/// `cs` with an NLT for every component after SIZ: BDnlt, Tnlt and its parameters.
fn with_nlt(cs: &[u8], bd: u8, tnlt: u8, params: &[u8]) -> Vec<u8> {
    let mut body = vec![0xff, 0xff, bd, tnlt];
    body.extend_from_slice(params);
    let mut seg = 0xff76_u16.to_be_bytes().to_vec();
    seg.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    seg.extend_from_slice(&body);
    let end = 4 + usize::from(u16::from_be_bytes([cs[4], cs[5]]));
    [&cs[..end], &seg, &cs[end..]].concat()
}

fn decoded(cs: &[u8]) -> Result<Plane, Error> {
    Ok(decode(&parse(cs)?, &DecodeParams::default())?.remove(0))
}

/// Every sample of a `bits`-bit component, signed or not, then repeats.
fn ramp(bits: u32, signed: bool) -> Vec<i32> {
    let n = 1_i64 << bits;
    let lo = if signed { -(n / 2) } else { 0 };
    (0..i64::from(W * H))
        .map(|i| (lo + (i * 37) % n) as i32)
        .collect()
}

/// Table A.45's 24-bit number: 8 integer bits, 16 fractional.
fn fixed(v: f64) -> ([u8; 3], f64) {
    let n = (v * 65536.0).round() as u32;
    let b = n.to_be_bytes();
    ([b[1], b[2], b[3]], f64::from(n) / 65536.0)
}

/// K-2 on a normalized input.
fn gamma(y: f64, [e, s, t, a, b]: [f64; 5]) -> f64 {
    if y < -t {
        -((y.abs() + b) / a).powf(1.0 / e)
    } else if y <= t {
        y / s
    } else {
        ((y + b) / a).powf(1.0 / e)
    }
}

/// A b-bit component's largest value (normalized to 1).
fn most(bits: u32, signed: bool) -> f64 {
    if signed {
        ((1_i64 << (bits - 1)) - 1) as f64
    } else {
        ((1_i64 << bits) - 1) as f64
    }
}

fn clamp(v: f64, bits: u32, signed: bool) -> i32 {
    let (lo, hi) = if signed {
        (-(1_i64 << (bits - 1)), (1_i64 << (bits - 1)) - 1)
    } else {
        (0, (1_i64 << bits) - 1)
    };
    (v.round_ties_even() as i64).clamp(lo, hi) as i32
}

#[test]
fn gamma_style_curves() {
    // Rec. ITU-R BT.709's curve (Figure K.2): E 0.45, toe slope 4.5 below 0.081, A 1.099,
    // B 0.099; 8-bit unsigned in, 12-bit unsigned out; then 12-bit signed both ways.
    for (by, sy, bz, sz) in [
        (8, false, 12, false),
        (12, true, 12, true),
        (10, false, 8, false),
    ] {
        let mut params = Vec::new();
        let mut q = [0.0; 5];
        for (k, v) in [0.45, 4.5, 0.081, 1.099, 0.099].into_iter().enumerate() {
            let (bytes, value) = fixed(v);
            params.extend_from_slice(&bytes);
            q[k] = value;
        }
        let input = ramp(by, sy);
        let bd = (bz - 1) as u8 | if sz { 0x80 } else { 0 };
        let got = decoded(&with_nlt(&codestream(&input, by, sy), bd, 1, &params)).unwrap();
        assert_eq!((got.precision, got.signed), (bz, sz));
        let (fy, fz) = (most(by, sy), most(bz, sz));
        let want: Vec<i32> = input
            .iter()
            .map(|&y| clamp(gamma(f64::from(y) / fy, q) * fz, bz, sz))
            .collect();
        let off = got.data.iter().zip(&want).filter(|(g, w)| g != w).count();
        assert_eq!(off, 0, "{by}-bit in, {bz}-bit out: {off} samples differ");
        // The curve reaches the top: the largest input gives the largest output.
        if !sy {
            let top = input.iter().position(|&y| f64::from(y) == fy).unwrap();
            assert_eq!(f64::from(got.data[top]), fz);
        }
    }
}

/// K-7 to K-9 on one sample.
#[allow(clippy::too_many_arguments)]
fn table(y: i32, by: u32, sy: bool, dmin: f64, dmax: f64, t: &[f64], bz: u32, sz: bool) -> i32 {
    let shift = if sy { (1_i64 << (by - 1)) as f64 } else { 0.0 };
    let y = ((f64::from(y) + shift) / ((1_i64 << by) - 1) as f64).clamp(dmin, dmax);
    let delta = (dmax - dmin) / (t.len() - 1) as f64;
    // The first k with D_k <= y < D_(k+1); at Dmax, the last point.
    let mut z = t[t.len() - 1];
    for k in 0..t.len() - 1 {
        let dk = dmin + k as f64 * delta;
        if dk <= y && y < dk + delta {
            z = t[k] + (y - dk) / delta * (t[k + 1] - t[k]);
            break;
        }
    }
    let scale = ((1_i64 << bz) - 1) as f64;
    let offset = if sz { (1_i64 << (bz - 1)) as f64 } else { 0.0 };
    clamp(z * scale - offset, bz, sz)
}

/// A table-style body: Npoints − 1, Dmin and Dmax as fractions of 2^32 − 1, PTval, values.
fn table_params(dmin: u32, dmax: u32, bits: u8, values: &[u32]) -> Vec<u8> {
    let mut p = ((values.len() - 1) as u16).to_be_bytes().to_vec();
    p.extend_from_slice(&dmin.to_be_bytes());
    p.extend_from_slice(&dmax.to_be_bytes());
    p.push(bits);
    for &v in values {
        match bits {
            1..=8 => p.push(v as u8),
            9..=16 => p.extend_from_slice(&(v as u16).to_be_bytes()),
            _ => p.extend_from_slice(&v.to_be_bytes()),
        }
    }
    p
}

#[test]
fn table_style_curves() {
    let unit = f64::from(u32::MAX);
    for (by, sy, bz, sz, dmin, dmax, bits, values) in [
        // Five points over the whole range, 16-bit values: 8-bit in, 10-bit out.
        (
            8,
            false,
            10,
            false,
            0,
            u32::MAX,
            16,
            vec![0, 30000, 40000, 60000, 65535],
        ),
        // A part of the range (the rest clipped), 8-bit values, signed in and out.
        (
            12,
            true,
            12,
            true,
            u32::MAX / 4,
            u32::MAX / 4 * 3,
            8,
            vec![255, 0, 128],
        ),
        // Two points, 32-bit values, an exact identity for 8 bits.
        (8, false, 8, false, 0, u32::MAX, 32, vec![0, u32::MAX]),
    ] {
        let input = ramp(by, sy);
        let bd = (bz - 1) as u8 | if sz { 0x80 } else { 0 };
        let params = table_params(dmin, dmax, bits, &values);
        let got = decoded(&with_nlt(&codestream(&input, by, sy), bd, 2, &params)).unwrap();
        assert_eq!((got.precision, got.signed), (bz, sz));
        let top = ((1_u64 << bits) - 1) as f64;
        let t: Vec<f64> = values.iter().map(|&v| f64::from(v) / top).collect();
        let (lo, hi) = (f64::from(dmin) / unit, f64::from(dmax) / unit);
        let want: Vec<i32> = input
            .iter()
            .map(|&y| table(y, by, sy, lo, hi, &t, bz, sz))
            .collect();
        assert_eq!(got.data, want, "{by}-bit in, {bz}-bit out");
    }
    // The two-point identity gives the samples back.
    let input = ramp(8, false);
    let cs = with_nlt(
        &codestream(&input, 8, false),
        7,
        2,
        &table_params(0, u32::MAX, 8, &[0, 255]),
    );
    assert_eq!(decoded(&cs).unwrap().data, input);
}

#[test]
fn malformed_gamma_and_table_segments() {
    let cs = codestream(&ramp(8, false), 8, false);
    let corrupt = |bd: u8, tnlt: u8, p: &[u8], what: &str| {
        let r = decoded(&with_nlt(&cs, bd, tnlt, p));
        assert!(
            matches!(r, Err(Error::Corrupt(_))),
            "{what}: {:?}",
            r.map(|_| ())
        );
    };
    let mut gamma = Vec::new();
    for v in [0.45, 4.5, 0.081, 1.099, 0.099] {
        gamma.extend_from_slice(&fixed(v).0);
    }
    let mut zero_e = gamma.clone();
    zero_e[..3].fill(0);
    corrupt(7, 1, &zero_e, "E zero");
    corrupt(7, 1, &gamma[..12], "a short gamma");
    corrupt(
        7,
        2,
        &table_params(10, 10, 8, &[0, 255]),
        "Dmax not past Dmin",
    );
    corrupt(7, 2, &table_params(0, u32::MAX, 0, &[0, 255]), "PTval 0");
    let mut short = table_params(0, u32::MAX, 16, &[0, 1, 2]);
    short.pop();
    corrupt(7, 2, &short, "a table cut short");
    // Npoints − 1 of 0: one point is no table.
    corrupt(7, 2, &table_params(0, u32::MAX, 8, &[7]), "one point");
    // Output past 31 bits: not decoded.
    let r = decoded(&with_nlt(&cs, 33, 1, &gamma));
    assert!(
        matches!(r, Err(Error::Unsupported(_))),
        "{:?}",
        r.map(|_| ())
    );
}
