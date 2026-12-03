// SPDX-License-Identifier: Apache-2.0
//! The ICC colour engine against profiles built here, tag by tag, and values worked out here
//! from the profiles' definitions.

use emuella_j2k_engine::icc::{
    IccColorSpace, IccOptions, IccOutput, IccProfile, IccTransform, Intent, apply_icc,
};
use emuella_j2k_engine::{
    DecodeParams, EncodeComponent, EncodeParams, Jp2Boxes, Plane, apply_jp2, codestream_of, decode,
    encode, parse,
};

const D50: [f64; 3] = [0.9642, 1.0, 0.8249];

// --- Building profiles -----------------------------------------------------------------------

fn s15(v: f64) -> [u8; 4] {
    ((v * 65536.0).round() as i32).to_be_bytes()
}

fn xyz(v: [f64; 3]) -> Vec<u8> {
    let mut b = b"XYZ \0\0\0\0".to_vec();
    for x in v {
        b.extend(s15(x));
    }
    b
}

fn gamma(g: f64) -> Vec<u8> {
    let mut b = b"curv\0\0\0\0".to_vec();
    b.extend(1_u32.to_be_bytes());
    b.extend(((g * 256.0).round() as u16).to_be_bytes());
    b
}

fn identity() -> Vec<u8> {
    b"curv\0\0\0\0\0\0\0\0".to_vec()
}

fn table(values: &[u16]) -> Vec<u8> {
    let mut b = b"curv\0\0\0\0".to_vec();
    b.extend((values.len() as u32).to_be_bytes());
    for v in values {
        b.extend(v.to_be_bytes());
    }
    b
}

fn para(kind: u16, p: &[f64]) -> Vec<u8> {
    let mut b = b"para\0\0\0\0".to_vec();
    b.extend(kind.to_be_bytes());
    b.extend([0, 0]);
    for &v in p {
        b.extend(s15(v));
    }
    b
}

fn padded(mut b: Vec<u8>) -> Vec<u8> {
    b.resize(b.len().next_multiple_of(4), 0);
    b
}

fn profile(
    class: &[u8; 4],
    space: &[u8; 4],
    pcs: &[u8; 4],
    tags: &[(&[u8; 4], Vec<u8>)],
) -> Vec<u8> {
    let mut entries = Vec::new();
    let mut data = Vec::new();
    let mut at = 132 + 12 * tags.len();
    for (sig, body) in tags {
        let body = padded(body.clone());
        entries.extend_from_slice(&sig[..]);
        entries.extend((at as u32).to_be_bytes());
        entries.extend((body.len() as u32).to_be_bytes());
        at += body.len();
        data.extend(body);
    }
    let mut h = vec![0_u8; 128];
    h[..4].copy_from_slice(&(at as u32).to_be_bytes());
    h[8..12].copy_from_slice(&0x0430_0000_u32.to_be_bytes());
    h[12..16].copy_from_slice(class);
    h[16..20].copy_from_slice(space);
    h[20..24].copy_from_slice(pcs);
    h[36..40].copy_from_slice(b"acsp");
    for (k, v) in D50.iter().enumerate() {
        h[68 + 4 * k..72 + 4 * k].copy_from_slice(&s15(*v));
    }
    h.extend((tags.len() as u32).to_be_bytes());
    h.extend(entries);
    h.extend(data);
    h
}

fn u16_of(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// Every grid point of `grid`, the first input slowest, each coordinate from 0 to 1.
fn points(grid: &[usize]) -> Vec<Vec<f64>> {
    let mut out = vec![vec![]];
    for &g in grid {
        out = out
            .into_iter()
            .flat_map(|p| {
                (0..g).map(move |k| {
                    let mut q = p.clone();
                    q.push(k as f64 / (g - 1) as f64);
                    q
                })
            })
            .collect();
    }
    out
}

/// A lut16 with identity tables of two entries, its grid `g` points an input holding `f`'s
/// values (0 to 1) at each point.
fn lut16(inputs: usize, g: usize, f: impl Fn(&[f64]) -> [f64; 3]) -> Vec<u8> {
    let mut b = b"mft2\0\0\0\0".to_vec();
    b.extend([inputs as u8, 3, g as u8, 0]);
    for k in 0..9 {
        b.extend(s15(if k % 4 == 0 { 1.0 } else { 0.0 }));
    }
    b.extend(2_u16.to_be_bytes());
    b.extend(2_u16.to_be_bytes());
    for _ in 0..inputs {
        b.extend([0, 0, 0xff, 0xff]);
    }
    for p in points(&vec![g; inputs]) {
        for v in f(&p) {
            b.extend(u16_of(v).to_be_bytes());
        }
    }
    for _ in 0..3 {
        b.extend([0, 0, 0xff, 0xff]);
    }
    b
}

/// A lutAtoB from its parts: A curves, a grid and its values, M curves, a matrix (nine and
/// three offsets), B curves.
fn mab(
    inputs: usize,
    a: Option<Vec<Vec<u8>>>,
    clut: Option<(Vec<usize>, u8, Vec<f64>)>,
    m: Option<Vec<Vec<u8>>>,
    matrix: Option<[f64; 12]>,
    b: Vec<Vec<u8>>,
) -> Vec<u8> {
    let mut body = Vec::new();
    let mut offsets = [0_u32; 5];
    let mut put = |slot: usize, bytes: Vec<u8>, body: &mut Vec<u8>| {
        offsets[slot] = (32 + body.len()) as u32;
        body.extend(padded(bytes));
    };
    let seq = |cs: Vec<Vec<u8>>| cs.into_iter().flat_map(padded).collect::<Vec<u8>>();
    put(0, seq(b), &mut body);
    if let Some(e) = matrix {
        put(1, e.iter().flat_map(|&v| s15(v)).collect(), &mut body);
    }
    if let Some(m) = m {
        put(2, seq(m), &mut body);
    }
    if let Some((grid, bytes, values)) = clut {
        let mut c = vec![0_u8; 20];
        for (k, &g) in grid.iter().enumerate() {
            c[k] = g as u8;
        }
        c[16] = bytes;
        for v in values {
            if bytes == 1 {
                c.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            } else {
                c.extend(u16_of(v).to_be_bytes());
            }
        }
        put(3, c, &mut body);
    }
    if let Some(a) = a {
        put(4, seq(a), &mut body);
    }
    let mut t = b"mAB \0\0\0\0".to_vec();
    t.extend([inputs as u8, 3, 0, 0]);
    for o in offsets {
        t.extend(o.to_be_bytes());
    }
    t.extend(body);
    t
}

// --- Colour arithmetic, from the definitions -------------------------------------------------

fn srgb(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn lab_to_xyz(l: f64, a: f64, b: f64) -> [f64; 3] {
    let f = |t: f64| {
        if t > 6.0 / 29.0 {
            t.powi(3)
        } else {
            3.0 * (6.0_f64 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    let fy = (l + 16.0) / 116.0;
    [
        D50[0] * f(fy + a / 500.0),
        D50[1] * f(fy),
        D50[2] * f(fy - b / 200.0),
    ]
}

/// sRGB's colorants adapted to D50 by the Bradford transform, as commonly published.
const SRGB_D50: [[f64; 3]; 3] = [
    [0.436_074_7, 0.385_064_9, 0.143_080_4],
    [0.222_504_5, 0.716_878_6, 0.060_616_9],
    [0.013_932_2, 0.097_104_5, 0.714_173_3],
];

fn plane(data: Vec<i32>, bits: u32, width: u32) -> Plane {
    Plane {
        component: 0,
        width,
        height: data.len() as u32 / width,
        x0: 0,
        y0: 0,
        precision: bits,
        signed: false,
        data,
    }
}

fn run(p: &[u8], intent: Intent, output: IccOutput, input: &[f32]) -> Vec<f32> {
    let t = IccTransform::new(&IccProfile::parse(p).unwrap(), intent, output).unwrap();
    let mut out = vec![0.0; input.len() / t.input_channels() * t.output_channels()];
    t.transform(input, &mut out);
    out
}

fn close(got: f32, want: f64, tolerance: f64, what: &str) {
    assert!(
        (f64::from(got) - want).abs() <= tolerance,
        "{what}: {got} for {want}"
    );
}

/// A small generator of test values.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }
}

// --- Tests -----------------------------------------------------------------------------------

#[test]
fn the_header_and_tags_are_read() {
    let p = profile(
        b"scnr",
        b"GRAY",
        b"XYZ ",
        &[(b"wtpt", xyz([0.95, 1.0, 1.09])), (b"kTRC", gamma(2.2))],
    );
    let parsed = IccProfile::parse(&p).unwrap();
    assert_eq!(parsed.version, (4, 3));
    assert_eq!(&parsed.class, b"scnr");
    assert_eq!(parsed.color_space, IccColorSpace::Gray);
    assert!(parsed.is_matrix_shaper());
    close(parsed.media_white[2] as f32, 1.09, 1e-4, "wtpt");
    assert_eq!(parsed.tag_signatures().count(), 2);
    assert_eq!(parsed.bytes(), &p[..]);
}

/// Gray through a gamma: sRGB's curve over the gamma's luminance, at 16 bits from 8.
#[test]
fn gray_by_gamma_to_srgb() {
    let p = profile(b"mntr", b"GRAY", b"XYZ ", &[(b"kTRC", gamma(2.2))]);
    let g = (2.2_f64 * 256.0).round() / 256.0;
    let planes = vec![plane((0..256).collect(), 8, 16)];
    let options = IccOptions {
        bits: Some(16),
        ..IccOptions::default()
    };
    let out = emuella_j2k_engine::icc::transform_to_srgb(
        planes,
        &IccProfile::parse(&p).unwrap(),
        &options,
    )
    .unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].precision, out[0].width, out[0].height),
        (16, 16, 16)
    );
    for (v, &got) in out[0].data.iter().enumerate() {
        let want = srgb((v as f64 / 255.0).powf(g)) * 65535.0;
        assert!(
            (f64::from(got) - want).abs() <= 1.0,
            "{v}: {got} for {want}"
        );
    }
}

/// Each of the five parametric function types, and a sampled curve, as gray's luminance.
#[test]
fn curves_by_their_definitions() {
    let (g, a, b, c, d, e, f) = (2.5, 0.75, 0.25, 0.125, 0.5, 0.0625, 0.03125);
    let pw = |v: f64| if v > 0.0 { v.powf(g) } else { 0.0 };
    let value = |kind: u16, x: f64| match kind {
        0 => pw(x),
        1 if x >= b / a => pw(a * x - b),
        1 => 0.0,
        2 if x >= b / a => pw(a * x - b) + c,
        2 => c,
        3 if x >= d => pw(a * x + b),
        3 => c * x,
        _ if x >= d => pw(a * x + b) + e,
        _ => c * x + f,
    };
    let types: [(u16, Vec<f64>); 5] = [
        (0, vec![g]),
        (1, vec![g, a, -b]),
        (2, vec![g, a, -b, c]),
        (3, vec![g, a, b, c, d]),
        (4, vec![g, a, b, c, d, e, f]),
    ];
    let xs: Vec<f32> = (0..=40).map(|k| k as f32 / 40.0).collect();
    for (kind, params) in types {
        let p = profile(b"scnr", b"GRAY", b"XYZ ", &[(b"kTRC", para(kind, &params))]);
        let out = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &xs);
        for (k, &x) in xs.iter().enumerate() {
            let y = value(kind, f64::from(x));
            for (ch, w) in D50.iter().enumerate() {
                close(out[3 * k + ch], w * y, 1e-5, &format!("type {kind} at {x}"));
            }
        }
    }
    // A table of three points, linear between them.
    let p = profile(
        b"scnr",
        b"GRAY",
        b"XYZ ",
        &[(b"kTRC", table(&[0, 16384, 65535]))],
    );
    let out = run(
        &p,
        Intent::RelativeColorimetric,
        IccOutput::LinearSrgb,
        &[0.25, 0.75],
    );
    close(out[0], 0.5 * 16384.0 / 65535.0, 1e-5, "table at 1/4");
    close(
        out[1],
        0.5 * (16384.0 + 65535.0) / 65535.0,
        1e-5,
        "table at 3/4",
    );
}

/// An RGB profile with sRGB's colorants and curve gives sRGB back.
#[test]
fn srgb_by_matrix_and_curves_is_srgb() {
    let curve = || para(3, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045]);
    let col = |c: usize| xyz([SRGB_D50[0][c], SRGB_D50[1][c], SRGB_D50[2][c]]);
    let p = profile(
        b"mntr",
        b"RGB ",
        b"XYZ ",
        &[
            (b"rXYZ", col(0)),
            (b"gXYZ", col(1)),
            (b"bXYZ", col(2)),
            (b"rTRC", curve()),
            (b"gTRC", curve()),
            (b"bTRC", curve()),
        ],
    );
    let mut rng = Rng(1);
    let (w, h) = (64, 32);
    let planes: Vec<Plane> = (0..3)
        .map(|c| {
            let data = (0..w * h)
                .map(|i| {
                    if i < 256 {
                        i as i32
                    } else {
                        (rng.next() * 256.0) as i32
                    }
                })
                .collect();
            Plane {
                component: c,
                ..plane(data, 8, w)
            }
        })
        .collect();
    let mut with_alpha = planes.clone();
    with_alpha.push(Plane {
        component: 3,
        ..plane(vec![7; (w * h) as usize], 4, w)
    });
    let t = IccTransform::new(
        &IccProfile::parse(&p).unwrap(),
        Intent::Perceptual,
        IccOutput::Srgb,
    )
    .unwrap()
    .with_threads(3);
    let out = t.apply_planes(with_alpha, None).unwrap();
    assert_eq!(out.len(), 4);
    assert_eq!(out[3].data, vec![7; (w * h) as usize]);
    for c in 0..3 {
        assert_eq!(out[c].precision, 8);
        for (a, b) in out[c].data.iter().zip(&planes[c].data) {
            assert!((a - b).abs() <= 1, "channel {c}: {a} for {b}");
        }
    }
    // Floats, linear: the curve alone.
    let f = IccTransform::new(
        &IccProfile::parse(&p).unwrap(),
        Intent::RelativeColorimetric,
        IccOutput::LinearSrgb,
    )
    .unwrap()
    .apply_planes_f32(&planes)
    .unwrap();
    for (k, &v) in planes[1].data.iter().enumerate().take(300) {
        let x = f64::from(v) / 255.0;
        let lin = if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        };
        close(f[1][k], lin, 2e-3, "linear sRGB");
    }
}

/// Absolute colorimetry scales by the media white; a display's is its own.
#[test]
fn absolute_colorimetry_scales_by_the_media_white() {
    let white = [0.9, 1.0, 0.7];
    for (class, scaled) in [(b"scnr", true), (b"mntr", false)] {
        let p = profile(
            class,
            b"GRAY",
            b"XYZ ",
            &[(b"wtpt", xyz(white)), (b"kTRC", identity())],
        );
        let rel = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &[0.5]);
        let abs = run(&p, Intent::AbsoluteColorimetric, IccOutput::XyzD50, &[0.5]);
        for c in 0..3 {
            close(rel[c], 0.5 * D50[c], 1e-5, "relative");
            let want = if scaled { 0.5 * white[c] } else { 0.5 * D50[c] };
            close(abs[c], want, 1e-4, "absolute");
        }
    }
}

/// A lut16 to XYZ whose table is affine: tetrahedral interpolation gives the function itself.
#[test]
fn lut16_to_xyz_interpolates() {
    let m = [[0.5, 0.3, 0.1], [0.2, 0.7, 0.05], [0.05, 0.1, 0.8]];
    let f = |p: &[f64]| -> [f64; 3] {
        // u1Fixed15: 1 at 0x8000.
        std::array::from_fn(|r| (0..3).map(|k| m[r][k] * p[k]).sum::<f64>() * 32768.0 / 65535.0)
    };
    let p = profile(b"scnr", b"RGB ", b"XYZ ", &[(b"A2B0", lut16(3, 5, f))]);
    let mut rng = Rng(2);
    let input: Vec<f32> = (0..300).map(|_| rng.next() as f32).collect();
    let out = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &input);
    for (i, o) in input.chunks(3).zip(out.chunks(3)) {
        for r in 0..3 {
            let want: f64 = (0..3).map(|k| m[r][k] * f64::from(i[k])).sum();
            close(o[r], want, 1e-4, "lut16 XYZ");
        }
    }
}

/// A lut8 (`mft1`) with identity tables of 256 entries, its grid `g` points an input holding
/// `f`'s values (0 to 255) at each point.
fn lut8(inputs: usize, g: usize, f: impl Fn(&[f64]) -> [u8; 3]) -> Vec<u8> {
    let mut b = b"mft1\0\0\0\0".to_vec();
    b.extend([inputs as u8, 3, g as u8, 0]);
    for k in 0..9 {
        b.extend(s15(if k % 4 == 0 { 1.0 } else { 0.0 }));
    }
    for _ in 0..inputs {
        b.extend(0..=255_u8);
    }
    for p in points(&vec![g; inputs]) {
        b.extend(f(&p));
    }
    for _ in 0..3 {
        b.extend(0..=255_u8);
    }
    b
}

/// RGB through a lut8 to CIELAB in its 8-bit encoding (L* 100 at 255, a* and b* 0 at 128).
/// The grid holds an affine function whose values at a three-point grid are whole bytes, so
/// interpolation must give it back exactly.
#[test]
fn rgb_lut8_to_lab() {
    let bytes = |p: &[f64]| {
        [
            255.0 - 60.0 * p[0] - 40.0 * p[1] - 20.0 * p[2],
            128.0 + 40.0 * p[1] - 30.0 * p[0],
            128.0 + 50.0 * p[2] - 20.0 * p[0],
        ]
    };
    let f = |p: &[f64]| bytes(p).map(|v| v.round() as u8);
    let p = profile(b"scnr", b"RGB ", b"Lab ", &[(b"A2B0", lut8(3, 3, f))]);
    assert_eq!(IccProfile::parse(&p).unwrap().channels(), 3);
    let mut rng = Rng(8);
    let input: Vec<f32> = (0..300).map(|_| rng.next() as f32).collect();
    let out = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &input);
    for (i, o) in input.chunks(3).zip(out.chunks(3)) {
        let p: Vec<f64> = i.iter().map(|&v| f64::from(v)).collect();
        let [l, a, b] = bytes(&p);
        let want = lab_to_xyz(l / 255.0 * 100.0, a - 128.0, b - 128.0);
        for c in 0..3 {
            close(o[c], want[c], 2e-4, "lut8 RGB to XYZ");
        }
    }
}

/// CMYK through a lut16 to CIELAB in the legacy encoding.
#[test]
fn cmyk_lut16_to_lab() {
    let lab = |p: &[f64]| {
        [
            100.0 - 40.0 * p[0] - 25.0 * p[1] - 15.0 * p[2] - 15.0 * p[3],
            30.0 * p[1] - 20.0 * p[0],
            40.0 * p[2] - 10.0 * p[0],
        ]
    };
    let f = |p: &[f64]| {
        let [l, a, b] = lab(p);
        // L* 100 at 0xFF00, a* and b* 0 at 0x8000.
        [
            l / 100.0 * 65280.0 / 65535.0,
            (a + 128.0) * 256.0 / 65535.0,
            (b + 128.0) * 256.0 / 65535.0,
        ]
    };
    let p = profile(b"prtr", b"CMYK", b"Lab ", &[(b"A2B0", lut16(4, 3, f))]);
    assert_eq!(IccProfile::parse(&p).unwrap().channels(), 4);
    let mut rng = Rng(3);
    let input: Vec<f32> = (0..400).map(|_| rng.next() as f32).collect();
    let out = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &input);
    for (i, o) in input.chunks(4).zip(out.chunks(3)) {
        let p: Vec<f64> = i.iter().map(|&v| f64::from(v)).collect();
        let [l, a, b] = lab(&p);
        let want = lab_to_xyz(l, a, b);
        for c in 0..3 {
            close(o[c], want[c], 2e-4, "CMYK to XYZ");
        }
    }
}

/// A lutAtoB with every part: A curves, an uneven grid, M curves, a matrix with offsets, B
/// curves.
#[test]
fn lut_a_to_b_with_every_part() {
    let grid = vec![2, 3, 5];
    let clut = |p: &[f64]| [0.1 + 0.8 * p[0], 0.2 + 0.6 * p[1], 0.9 * p[2]];
    let values: Vec<f64> = points(&grid).iter().flat_map(|p| clut(p)).collect();
    let e = [
        0.5, 0.25, 0.0, 0.0, 0.5, 0.25, 0.25, 0.0, 0.5, 0.0625, 0.125, 0.03125,
    ];
    let t = mab(
        3,
        Some(vec![gamma(2.0); 3]),
        Some((grid, 2, values)),
        Some(vec![para(0, &[1.0]); 3]),
        Some(e),
        vec![identity(), identity(), identity()],
    );
    let p = profile(b"scnr", b"RGB ", b"XYZ ", &[(b"A2B0", t)]);
    let mut rng = Rng(4);
    let input: Vec<f32> = (0..300).map(|_| rng.next() as f32).collect();
    let out = run(&p, Intent::RelativeColorimetric, IccOutput::XyzD50, &input);
    for (i, o) in input.chunks(3).zip(out.chunks(3)) {
        let a: Vec<f64> = i.iter().map(|&v| f64::from(v).powi(2)).collect();
        let c = clut(&a);
        for r in 0..3 {
            let v = (e[3 * r] * c[0] + e[3 * r + 1] * c[1] + e[3 * r + 2] * c[2] + e[9 + r])
                .clamp(0.0, 1.0);
            close(o[r], v * 65535.0 / 32768.0, 2e-4, "lutAtoB");
        }
    }
}

/// A gray lutAtoB to CIELAB in version 4's encoding, 8-bit grid values, shown as sRGB gray.
#[test]
fn gray_lut_a_to_b_to_lab() {
    let t = mab(
        1,
        Some(vec![identity()]),
        Some((
            vec![2],
            1,
            vec![
                0.0,
                128.0 / 255.0,
                128.0 / 255.0,
                1.0,
                128.0 / 255.0,
                128.0 / 255.0,
            ],
        )),
        None,
        None,
        vec![identity(), identity(), identity()],
    );
    let p = profile(b"scnr", b"GRAY", b"Lab ", &[(b"A2B0", t)]);
    let input: Vec<f32> = (0..=20).map(|k| k as f32 / 20.0).collect();
    let out = run(&p, Intent::RelativeColorimetric, IccOutput::Srgb, &input);
    for (&x, &o) in input.iter().zip(&out) {
        let y = lab_to_xyz(100.0 * f64::from(x), 0.0, 0.0)[1];
        close(o, srgb(y), 1e-3, "gray from L*");
    }
}

/// The table for the intent asked for, `A2B0` where it is missing.
#[test]
fn intents_pick_their_tables() {
    let constant = |l: f64| lut16(3, 2, move |_| [l / 100.0 * 65280.0 / 65535.0, 0.5, 0.5]);
    let p = profile(
        b"scnr",
        b"RGB ",
        b"Lab ",
        &[(b"A2B0", constant(20.0)), (b"A2B1", constant(80.0))],
    );
    for (intent, l) in [
        (Intent::Perceptual, 20.0),
        (Intent::RelativeColorimetric, 80.0),
        (Intent::Saturation, 20.0),
    ] {
        let out = run(&p, intent, IccOutput::XyzD50, &[0.3, 0.6, 0.9]);
        close(
            out[1],
            lab_to_xyz(l, 0.0, 0.0)[1],
            1e-3,
            &format!("{intent:?}"),
        );
    }
}

/// A JP2 file's profile, written by the encoder, read back and applied.
#[test]
fn a_jp2_files_profile_is_applied() {
    let p = profile(b"mntr", b"GRAY", b"XYZ ", &[(b"kTRC", gamma(1.0))]);
    let samples: Vec<i32> = (0..32 * 8).map(|i| i % 256).collect();
    let params = EncodeParams {
        width: 32,
        height: 8,
        jp2: true,
        jp2_boxes: Jp2Boxes {
            icc_profile: Some(p.clone()),
            ..Default::default()
        },
        ..Default::default()
    };
    let input = [EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let bytes = encode(&input, &params).unwrap();
    let (cs, info) = codestream_of(&bytes).unwrap();
    let info = info.unwrap();
    assert_eq!(info.icc_profile.as_deref(), Some(&p[..]));
    let planes = decode(&parse(cs).unwrap(), &DecodeParams::default()).unwrap();
    let planes = apply_jp2(planes, &info).unwrap();
    let out = apply_icc(planes, &info, &IccOptions::default()).unwrap();
    for (&got, &v) in out[0].data.iter().zip(&samples) {
        let want = srgb(f64::from(v) / 255.0) * 255.0;
        assert!(
            (f64::from(got) - want).abs() <= 1.0,
            "{v}: {got} for {want}"
        );
    }
}

/// Damaged and hostile profiles are refused or transformed, never a panic.
#[test]
fn hostile_profiles_are_refused() {
    let good = profile(
        b"prtr",
        b"CMYK",
        b"Lab ",
        &[(b"A2B0", lut16(4, 3, |_| [0.5; 3]))],
    );
    assert!(IccProfile::parse(&good[..100]).is_err());
    // A declared size past the bytes.
    let mut p = good.clone();
    p[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(IccProfile::parse(&p).is_err());
    // A tag past the profile.
    let mut p = good.clone();
    p[136..140].copy_from_slice(&(good.len() as u32).to_be_bytes());
    assert!(IccProfile::parse(&p).is_err());
    // A tag count past the table.
    let mut p = good.clone();
    p[128..132].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(IccProfile::parse(&p).is_err());
    // A grid of 255 points in four dimensions.
    let mut p = good.clone();
    let a2b = 132 + 12;
    p[a2b + 10] = 255;
    let parsed = IccProfile::parse(&p).unwrap();
    assert!(IccTransform::new(&parsed, Intent::Perceptual, IccOutput::Srgb).is_err());
    // Every byte changed in turn, and every length: refused or transformed.
    let mut rng = Rng(5);
    let input: Vec<f32> = (0..64).map(|_| rng.next() as f32 * 1.2 - 0.1).collect();
    for k in 0..good.len() {
        for cut in [false, true] {
            let mut p = good.clone();
            if cut {
                p.truncate(k);
            } else {
                p[k] = p[k].wrapping_add((rng.next() * 255.0) as u8 + 1);
            }
            let Ok(parsed) = IccProfile::parse(&p) else {
                continue;
            };
            let _ = parsed.description();
            for intent in [Intent::Perceptual, Intent::AbsoluteColorimetric] {
                if let Ok(t) = IccTransform::new(&parsed, intent, IccOutput::Srgb) {
                    let mut out = vec![0.0; 64];
                    t.transform(&input, &mut out);
                    assert!(out.iter().all(|v| (0.0..=1.0).contains(v)));
                }
            }
        }
    }
    // Planes the profile does not describe.
    let parsed = IccProfile::parse(&good).unwrap();
    let t = IccTransform::new(&parsed, Intent::Perceptual, IccOutput::Srgb).unwrap();
    assert!(t.apply_planes(vec![plane(vec![0; 4], 8, 2)], None).is_err());
}

// --- Black-point compensation ----------------------------------------------------------------

/// `p` made a version 2.2 profile.
fn v2(mut p: Vec<u8>) -> Vec<u8> {
    p[8..12].copy_from_slice(&0x0220_0000_u32.to_be_bytes());
    p
}

fn assert_xyz(got: [f64; 3], want: [f64; 3], what: &str) {
    for c in 0..3 {
        assert!(
            (got[c] - want[c]).abs() < 2e-4,
            "{what}: {got:?} for {want:?}"
        );
    }
}

/// The black point each kind of profile gives, by its version, class, tags and intent.
#[test]
fn black_points_by_profile_and_intent() {
    use emuella_j2k_engine::icc::{PERCEPTUAL_BLACK, black_point};
    let bp = |p: &[u8], intent| black_point(&IccProfile::parse(p).unwrap(), intent).unwrap();
    // A table from L* `black` at device black to 100 at white.
    let rgb_lab = |black: f64| {
        lut16(3, 2, move |p| {
            let l = black + (100.0 - black) * (p[0] + p[1] + p[2]) / 3.0;
            [l / 100.0 * 65280.0 / 65535.0, 0.5, 0.5]
        })
    };
    let neutral = |l: f64| D50.map(|w| w * lab_to_xyz(l, 0.0, 0.0)[1]);
    // Version 4 tables are made to the perceptual reference black; colorimetry keeps its own.
    let v4 = profile(b"scnr", b"RGB ", b"Lab ", &[(b"A2B0", rgb_lab(0.0))]);
    assert_eq!(bp(&v4, Intent::Perceptual), PERCEPTUAL_BLACK);
    assert_eq!(bp(&v4, Intent::Saturation), PERCEPTUAL_BLACK);
    assert_eq!(bp(&v4, Intent::RelativeColorimetric), [0.0; 3]);
    assert_eq!(bp(&v4, Intent::AbsoluteColorimetric), [0.0; 3]);
    // Version 2: the darkest colorant through the intent's table.
    let p = v2(profile(
        b"scnr",
        b"RGB ",
        b"Lab ",
        &[(b"A2B0", rgb_lab(10.0))],
    ));
    assert_xyz(bp(&p, Intent::Perceptual), neutral(10.0), "v2 RGB");
    assert_xyz(
        bp(&p, Intent::RelativeColorimetric),
        neutral(10.0),
        "v2 RGB",
    );
    // Relative colorimetry takes a version 2 profile's media black point, as a neutral.
    let with_bkpt = v2(profile(
        b"prtr",
        b"RGB ",
        b"Lab ",
        &[
            (b"A2B0", rgb_lab(10.0)),
            (b"bkpt", xyz([0.02, 0.025, 0.03])),
        ],
    ));
    assert_xyz(
        bp(&with_bkpt, Intent::RelativeColorimetric),
        D50.map(|w| w * 0.025),
        "bkpt",
    );
    assert_xyz(bp(&with_bkpt, Intent::Perceptual), neutral(10.0), "bkpt");
    // CMYK's darkest colorant is every ink full.
    let cmyk = v2(profile(
        b"prtr",
        b"CMYK",
        b"Lab ",
        &[(
            b"A2B0",
            lut16(4, 2, |p| {
                let l = 100.0 - 85.0 * p.iter().sum::<f64>() / 4.0;
                [l / 100.0 * 65280.0 / 65535.0, 0.5, 0.5]
            }),
        )],
    ));
    assert_xyz(bp(&cmyk, Intent::Perceptual), neutral(15.0), "CMYK");
    // No black: none of lightness, one lighter than L* 50, Lab data.
    let pale = v2(profile(
        b"scnr",
        b"RGB ",
        b"Lab ",
        &[(b"A2B0", rgb_lab(60.0))],
    ));
    assert_eq!(bp(&pale, Intent::Perceptual), [0.0; 3]);
    let lab = v2(profile(
        b"spac",
        b"Lab ",
        b"Lab ",
        &[(b"A2B0", lut16(3, 2, |p| [p[0], p[1], p[2]]))],
    ));
    assert_eq!(bp(&lab, Intent::Perceptual), [0.0; 3]);
}

/// Compensation maps the black point to sRGB's black and keeps the white, linearly in XYZ
/// between them: by default for perceptual and saturation, on asking for relative, never for
/// absolute or towards XYZ.
#[test]
fn black_point_compensation_scales_between_black_and_white() {
    use emuella_j2k_engine::icc::Bpc;
    // Gray whose curve starts at 1/16.
    let lifted = profile(
        b"mntr",
        b"GRAY",
        b"XYZ ",
        &[(b"kTRC", table(&[0x1000, 0xffff]))],
    );
    let p = IccProfile::parse(&lifted).unwrap();
    let curve = |x: f64| 1.0 / 16.0 + 15.0 / 16.0 * x;
    let at = |intent, output, bpc| {
        let t = IccTransform::with_bpc(&p, intent, output, bpc).unwrap();
        let mut out = [0.0_f32; 3];
        let n = t.output_channels();
        let mut v = Vec::new();
        for x in [0.0, 0.5, 1.0] {
            t.transform(&[x], &mut out[..n]);
            v.push(out[n / 2]);
        }
        v
    };
    for (intent, bpc, compensated) in [
        (Intent::Perceptual, Bpc::Auto, true),
        (Intent::Saturation, Bpc::Auto, true),
        (Intent::RelativeColorimetric, Bpc::Auto, false),
        (Intent::RelativeColorimetric, Bpc::On, true),
        (Intent::Perceptual, Bpc::Off, false),
        (Intent::AbsoluteColorimetric, Bpc::On, false),
    ] {
        let what = format!("{intent:?} {bpc:?}");
        let got = at(intent, IccOutput::LinearSrgb, bpc);
        for (g, x) in got.iter().zip([0.0, 0.5, 1.0]) {
            let want = if compensated { x } else { curve(x) };
            close(*g, want, 1e-4, &what);
        }
        let encoded = at(intent, IccOutput::Srgb, bpc);
        close(
            encoded[1],
            srgb(if compensated { 0.5 } else { curve(0.5) }),
            1e-3,
            &what,
        );
        // The connection space is not compensated.
        let xyz = at(intent, IccOutput::XyzD50, bpc);
        close(xyz[1], curve(0.5), 1e-4, &what);
    }
    // apply_icc's options carry it.
    assert_eq!(IccOptions::default().bpc, Bpc::Auto);
}
