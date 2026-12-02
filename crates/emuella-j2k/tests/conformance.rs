// SPDX-License-Identifier: Apache-2.0
//! The decoder against published conformance data, where `EMUELLA_CONFORMANCE_DATA` names a
//! folder that `scripts/fetch-conformance-data.sh` filled:
//!
//! - `openjpeg-data/{input,baseline}/conformance`: the ITU-T T.803 | ISO/IEC 15444-4
//!   codestreams and reference decodes, as the OpenJPEG data repository keeps them;
//! - `jp2k_test_codestreams/openjph`: HTJ2K codestreams with `mse_pae.txt`.
//!
//! Without it every test here passes at once and says so. Run them with
//!
//! ```sh
//! EMUELLA_CONFORMANCE_DATA=<folder> cargo test --release -p emuella-j2k --test conformance -- --nocapture
//! ```
//!
//! Each set is decoded by the general engine and by the facade's `decode` (which routes to the
//! core or to the engine) wherever the facade can make the request: it has no resolution
//! reduction, so reduced decodes are the engine's alone. Every comparison is printed; a test
//! fails if any is outside its tolerance.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use emuella_j2k::{ComponentLayout, DecodeMode, DecodeOptions, ImageData, SampleEndian, decode};
use emuella_j2k_engine as engine;

/// A decoded component: columns, rows, bits, and its samples row by row.
#[derive(Clone)]
struct Comp {
    w: usize,
    h: usize,
    bits: u32,
    v: Vec<i64>,
}

fn data_dir(set: &str) -> Option<PathBuf> {
    let Some(root) = std::env::var_os("EMUELLA_CONFORMANCE_DATA") else {
        eprintln!("EMUELLA_CONFORMANCE_DATA is not set: skipping {set}");
        return None;
    };
    let dir = PathBuf::from(root).join(set);
    if dir.is_dir() {
        Some(dir)
    } else {
        eprintln!("{} is missing: skipping {set}", dir.display());
        None
    }
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The engine's decode of `bytes`, with a JP2 file's palette and channel definitions applied
/// where `jp2` asks.
fn engine_decode(bytes: &[u8], reduce: u32, jp2: bool) -> Result<Vec<Comp>, String> {
    let (cs, info) = engine::codestream_of(bytes).map_err(|e| e.to_string())?;
    let parsed = engine::parse(cs).map_err(|e| e.to_string())?;
    let params = engine::DecodeParams {
        reduce,
        threads: threads(),
        ..Default::default()
    };
    let mut planes = engine::decode(&parsed, &params).map_err(|e| e.to_string())?;
    if jp2 && let Some(info) = info {
        planes = engine::apply_jp2(planes, &info).map_err(|e| e.to_string())?;
    }
    Ok(planes
        .into_iter()
        .map(|p| Comp {
            w: p.width as usize,
            h: p.height as usize,
            bits: p.precision,
            v: p.data.into_iter().map(i64::from).collect(),
        })
        .collect())
}

/// The engine's decode of a JP2 file with its boxes applied, and its ICC profile where it has
/// one, to sRGB.
fn engine_decode_srgb(bytes: &[u8]) -> Result<Vec<Comp>, String> {
    let (cs, info) = engine::codestream_of(bytes).map_err(|e| e.to_string())?;
    let info = info.ok_or("not a JP2 file")?;
    let parsed = engine::parse(cs).map_err(|e| e.to_string())?;
    let params = engine::DecodeParams {
        threads: threads(),
        ..Default::default()
    };
    let planes = engine::decode(&parsed, &params).map_err(|e| e.to_string())?;
    let planes = engine::apply_jp2(planes, &info).map_err(|e| e.to_string())?;
    let options = engine::icc::IccOptions {
        threads: threads(),
        ..Default::default()
    };
    let planes = engine::icc::apply_icc(planes, &info, &options).map_err(|e| e.to_string())?;
    Ok(planes
        .into_iter()
        .map(|p| Comp {
            w: p.width as usize,
            h: p.height as usize,
            bits: p.precision,
            v: p.data.into_iter().map(i64::from).collect(),
        })
        .collect())
}

/// The facade's whole-image decode of `bytes`, native components or rendered channels.
fn facade_decode(bytes: &[u8], mode: DecodeMode) -> Result<Vec<Comp>, String> {
    let options = DecodeOptions::default()
        .with_mode(mode)
        .with_target_layout(ComponentLayout::Planar);
    let image = decode(bytes, &options).map_err(|e| format!("{e:?}"))?;
    let ImageData::Planes(planes) = image.data else {
        return Err("interleaved output for a planar request".into());
    };
    let mut out = Vec::new();
    for (info, plane) in image.component_info.iter().zip(planes) {
        let (w, h) = (info.width as usize, info.height as usize);
        let n = (w * h).max(1);
        let size = plane.len() / n;
        if size == 0 || plane.len() != size * w * h || size > 8 {
            return Err(format!("{} bytes for {w}x{h} samples", plane.len()));
        }
        let format = info.sample_format;
        let big = format.byte_order == Some(SampleEndian::Big);
        let v = plane
            .chunks_exact(size)
            .map(|s| {
                let mut x: u64 = 0;
                for i in 0..size {
                    let b = if big { s[i] } else { s[size - 1 - i] };
                    x = (x << 8) | u64::from(b);
                }
                let shift = 64 - 8 * size as u32;
                if format.signed {
                    ((x << shift) as i64) >> shift
                } else {
                    x as i64
                }
            })
            .collect();
        out.push(Comp {
            w,
            h,
            bits: u32::from(format.bits_per_sample),
            v,
        });
    }
    Ok(out)
}

/// Peak absolute error and mean squared error of `got` against `want`, `got` first brought to
/// `want_bits` by dropping (or adding) low bits, over the `want` window at `got`'s top left.
fn errors(got: &Comp, want: &Comp, want_bits: u32) -> Result<(i64, f64), String> {
    if got.w < want.w || got.h < want.h {
        return Err(format!(
            "{}x{} decoded, {}x{} expected",
            got.w, got.h, want.w, want.h
        ));
    }
    let scale = |v: i64| {
        if got.bits > want_bits {
            v >> (got.bits - want_bits)
        } else {
            v << (want_bits - got.bits)
        }
    };
    let (mut peak, mut sum) = (0i64, 0f64);
    for y in 0..want.h {
        for x in 0..want.w {
            let d = scale(got.v[y * got.w + x]) - want.v[y * want.w + x];
            peak = peak.max(d.abs());
            sum += (d * d) as f64;
        }
    }
    Ok((peak, sum / (want.w * want.h).max(1) as f64))
}

/// Collects one line for each comparison and the failures among them.
#[derive(Default)]
struct Report {
    lines: String,
    passed: usize,
    failed: Vec<String>,
}

impl Report {
    fn check(&mut self, label: &str, measured: Result<(i64, f64), String>, peak: i64, mse: f64) {
        match measured {
            Ok((p, m)) if p <= peak && m <= mse + 1e-9 => {
                self.passed += 1;
                let _ = writeln!(
                    self.lines,
                    "ok   {label}: peak {p} mse {m:.4} (allowed {peak}, {mse})"
                );
            }
            Ok((p, m)) => {
                let line = format!("FAIL {label}: peak {p} mse {m:.4} (allowed {peak}, {mse})");
                let _ = writeln!(self.lines, "{line}");
                self.failed.push(line);
            }
            Err(e) => {
                let line = format!("FAIL {label}: {e}");
                let _ = writeln!(self.lines, "{line}");
                self.failed.push(line);
            }
        }
    }

    fn note(&mut self, line: String) {
        let _ = writeln!(self.lines, "{line}");
    }

    fn finish(self, set: &str) {
        println!("{}", self.lines);
        println!(
            "{set}: {} within tolerance, {} not",
            self.passed,
            self.failed.len()
        );
        assert!(self.failed.is_empty(), "{set}:\n{}", self.failed.join("\n"));
    }
}

// --- Reference image readers ---------------------------------------------------------------

/// A PGX file (T.803's reference format): `PG ML|LM [+|-]depth width height`, then samples.
fn read_pgx(path: &Path) -> (Comp, bool) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let nl = bytes
        .iter()
        .position(|&b| b == b'\n')
        .expect("a PGX header");
    let head = std::str::from_utf8(&bytes[..nl]).expect("a text header");
    let mut rest = head.strip_prefix("PG").expect("PG").trim_start();
    let big = rest.starts_with("ML");
    rest = rest[2..].trim_start();
    let signed = rest.starts_with('-');
    rest = rest.trim_start_matches(['+', '-']).trim_start();
    let n: Vec<usize> = rest
        .split_whitespace()
        .map(|t| t.parse().expect("a number"))
        .collect();
    let (bits, w, h) = (n[0] as u32, n[1], n[2]);
    let size = match bits {
        0..=8 => 1,
        9..=16 => 2,
        _ => 4,
    };
    let data = &bytes[nl + 1..nl + 1 + w * h * size];
    let v = data
        .chunks_exact(size)
        .map(|s| {
            let mut x: u32 = 0;
            for i in 0..size {
                let b = if big { s[i] } else { s[size - 1 - i] };
                x = (x << 8) | u32::from(b);
            }
            let shift = 32 - 8 * size as u32;
            if signed {
                i64::from(((x << shift) as i32) >> shift)
            } else {
                i64::from(x)
            }
        })
        .collect();
    (Comp { w, h, bits, v }, signed)
}

/// A binary PGM or PPM file's planes.
fn read_pnm(path: &Path) -> Vec<Comp> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut at = 0;
    let mut tokens = Vec::new();
    while tokens.len() < 4 {
        while b[at].is_ascii_whitespace() {
            at += 1;
        }
        if b[at] == b'#' {
            while b[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while !b[at].is_ascii_whitespace() {
            at += 1;
        }
        tokens.push(String::from_utf8_lossy(&b[start..at]).into_owned());
    }
    at += 1;
    let channels = if tokens[0] == "P6" { 3 } else { 1 };
    let (w, h, max): (usize, usize, u32) = (
        tokens[1].parse().unwrap(),
        tokens[2].parse().unwrap(),
        tokens[3].parse().unwrap(),
    );
    let size = if max > 255 { 2 } else { 1 };
    let samples: Vec<i64> = b[at..at + w * h * channels * size]
        .chunks_exact(size)
        .map(|s| s.iter().fold(0i64, |x, &c| (x << 8) | i64::from(c)))
        .collect();
    let bits = 32 - max.leading_zeros();
    (0..channels)
        .map(|c| Comp {
            w,
            h,
            bits,
            v: samples.iter().skip(c).step_by(channels).copied().collect(),
        })
        .collect()
}

/// A planar 8-bit YUV frame cut into planes of the sizes `like` has.
fn read_yuv(path: &Path, like: &[Comp]) -> Vec<Comp> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut at = 0;
    like.iter()
        .map(|c| {
            let n = c.w * c.h;
            let v = b[at..at + n].iter().map(|&x| i64::from(x)).collect();
            at += n;
            Comp {
                w: c.w,
                h: c.h,
                bits: 8,
                v,
            }
        })
        .collect()
}

/// A baseline TIFF's samples, interleaved: uncompressed or LZW, with or without horizontal
/// differencing, 8 bits a sample, chunky. Enough for T.803's JP2 references.
fn read_tiff(path: &Path) -> (usize, usize, usize, Vec<u8>) {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let big = &b[..2] == b"MM";
    let u16_at = |o: usize| {
        let x = [b[o], b[o + 1]];
        if big {
            u16::from_be_bytes(x)
        } else {
            u16::from_le_bytes(x)
        }
    };
    let u32_at = |o: usize| {
        let x = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        if big {
            u32::from_be_bytes(x)
        } else {
            u32::from_le_bytes(x)
        }
    };
    let ifd = u32_at(4) as usize;
    let mut tags = std::collections::HashMap::new();
    for i in 0..u16_at(ifd) as usize {
        let e = ifd + 2 + 12 * i;
        let (tag, kind, count) = (u16_at(e), u16_at(e + 2), u32_at(e + 4) as usize);
        if kind != 3 && kind != 4 {
            // Only SHORT and LONG fields bear on the samples.
            continue;
        }
        let width = if kind == 3 { 2 } else { 4 };
        let at = if count * width <= 4 {
            e + 8
        } else {
            u32_at(e + 8) as usize
        };
        let values: Vec<usize> = (0..count)
            .map(|k| {
                if kind == 3 {
                    usize::from(u16_at(at + 2 * k))
                } else {
                    u32_at(at + 4 * k) as usize
                }
            })
            .collect();
        tags.insert(tag, values);
    }
    let one = |t: u16, d: usize| tags.get(&t).map_or(d, |v| v[0]);
    let (w, h, spp) = (one(256, 0), one(257, 0), one(277, 1));
    assert!(
        tags[&258].iter().all(|&b| b == 8) && one(284, 1) == 1,
        "{}: 8-bit chunky TIFF expected",
        path.display()
    );
    let (compression, predictor) = (one(259, 1), one(317, 1));
    let mut out = Vec::with_capacity(w * h * spp);
    for (&off, &len) in tags[&273].iter().zip(&tags[&279]) {
        let strip = &b[off..off + len];
        match compression {
            1 => out.extend_from_slice(strip),
            5 => lzw(strip, &mut out),
            c => panic!("{}: TIFF compression {c}", path.display()),
        }
    }
    out.truncate(w * h * spp);
    if predictor == 2 {
        for row in out.chunks_exact_mut(w * spp) {
            for i in spp..row.len() {
                row[i] = row[i].wrapping_add(row[i - spp]);
            }
        }
    }
    (w, h, spp, out)
}

/// TIFF's LZW: codes of 9 to 12 bits, most significant first, widening one code early.
fn lzw(data: &[u8], out: &mut Vec<u8>) {
    let mut table: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
    table.push(Vec::new());
    table.push(Vec::new());
    let (mut bit, mut width) = (0usize, 9u32);
    let mut read = |width: u32| -> Option<usize> {
        if bit + width as usize > data.len() * 8 {
            return None;
        }
        let mut code = 0usize;
        for _ in 0..width {
            code = (code << 1) | usize::from((data[bit / 8] >> (7 - bit % 8)) & 1);
            bit += 1;
        }
        Some(code)
    };
    let mut prev: Option<usize> = None;
    while let Some(code) = read(width) {
        match code {
            256 => {
                table.truncate(258);
                width = 9;
                prev = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let entry = if code < table.len() {
            table[code].clone()
        } else {
            let p = &table[prev.expect("a code before a new one")];
            let mut e = p.clone();
            e.push(p[0]);
            e
        };
        out.extend_from_slice(&entry);
        if let Some(p) = prev {
            let mut e = table[p].clone();
            e.push(entry[0]);
            table.push(e);
        }
        prev = Some(code);
        if table.len() + 1 >= 1 << width && width < 12 {
            width += 1;
        }
    }
}

// --- Part 4 -----------------------------------------------------------------------------

/// The main header's COD: whether it states the colour transform, and whether the 5-3.
fn colour_transform(cs: &[u8]) -> (bool, bool) {
    let mut at = 2;
    while at + 4 <= cs.len() {
        let marker = u16::from_be_bytes([cs[at], cs[at + 1]]);
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        if marker == 0xff52 {
            return (cs[at + 8] != 0, cs[at + 13] == 1);
        }
        if marker == 0xff90 {
            break;
        }
        at += 2 + len;
    }
    (false, false)
}

/// Class 0 compares component 0 as coded: before the inverse colour transform. Where COD
/// states one, it is made again from the decoded components by the forward transform, exactly
/// for the reversible one and to within rounding for the irreversible one.
fn coded_component0(comps: &[Comp], mct: bool, reversible: bool) -> Comp {
    let c = &comps[0];
    if !mct || comps.len() < 3 || comps[1].w != c.w || comps[2].w != c.w || comps[1].h != c.h {
        return c.clone();
    }
    let s = 1i64 << (c.bits - 1);
    let v = (0..c.v.len())
        .map(|i| {
            let (r, g, b) = (comps[0].v[i], comps[1].v[i], comps[2].v[i]);
            if reversible {
                ((r - s) + 2 * (g - s) + (b - s)).div_euclid(4) + s
            } else {
                (0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64).round() as i64
            }
        })
        .collect();
    Comp { v, ..c.clone() }
}

/// T.803 (02/2024) Table C.1 (class 0, profile 0) and Table C.4 (class 0, profile 1): test
/// codestream, reference, resolution reduction, peak error, MSE.
const CLASS0: &[(&str, &str, u32, i64, f64)] = &[
    ("p0_01", "c0p0_01", 0, 0, 0.0),
    ("p0_02", "c0p0_02", 0, 0, 0.0),
    ("p0_03", "c0p0_03r0", 0, 0, 0.0),
    ("p0_03", "c0p0_03r1", 1, 0, 0.0),
    ("p0_04", "c0p0_04", 3, 33, 55.8),
    ("p0_05", "c0p0_05", 3, 54, 68.0),
    ("p0_06", "c0p0_06", 3, 109, 743.0),
    ("p0_07", "c0p0_07", 0, 10, 0.34),
    ("p0_08", "c0p0_08", 5, 7, 6.72),
    ("p0_09", "c0p0_09", 2, 4, 1.47),
    ("p0_10", "c0p0_10", 0, 10, 2.84),
    ("p0_11", "c0p0_11", 0, 0, 0.0),
    ("p0_12", "c0p0_12", 0, 0, 0.0),
    ("p0_13", "c0p0_13", 0, 0, 0.0),
    ("p0_14", "c0p0_14", 2, 0, 0.0),
    ("p0_15", "c0p0_15r0", 0, 0, 0.0),
    ("p0_15", "c0p0_15r1", 1, 0, 0.0),
    ("p0_16", "c0p0_16", 0, 0, 0.0),
    ("p1_01", "c0p1_01", 0, 0, 0.0),
    ("p1_02", "c0p1_02", 3, 35, 74.0),
    ("p1_03", "c0p1_03", 3, 28, 18.8),
    ("p1_04", "c0p1_04r0", 0, 2, 0.550),
    ("p1_04", "c0p1_04r3", 3, 128, 2042.0),
    ("p1_05", "c0p1_05", 4, 128, 16384.0),
    ("p1_06", "c0p1_06", 1, 128, 16384.0),
    ("p1_07", "c0p1_07", 0, 0, 0.0),
];

/// A component's allowed peak error and MSE.
type Allowed = (i64, f64);

/// T.803 (02/2024) Table C.6 (class 1, profile 0) and Table C.7 (class 1, profile 1): test
/// codestream, resolution reduction, then each component's peak error and MSE. p0_13 has 257
/// components; the table, and the references, cover its first four.
const CLASS1: &[(&str, u32, &[Allowed])] = &[
    ("p0_01", 0, &[(0, 0.0)]),
    ("p0_02", 0, &[(0, 0.0)]),
    ("p0_03", 0, &[(0, 0.0)]),
    ("p0_04", 0, &[(5, 0.776), (4, 0.626), (6, 1.070)]),
    ("p0_05", 0, &[(2, 0.319), (2, 0.323), (2, 0.317), (0, 0.0)]),
    (
        "p0_06",
        0,
        &[(635, 11287.0), (403, 6124.0), (378, 3968.0), (0, 0.0)],
    ),
    ("p0_07", 0, &[(0, 0.0); 3]),
    ("p0_08", 1, &[(0, 0.0); 3]),
    ("p0_09", 0, &[(0, 0.0)]),
    ("p0_10", 0, &[(0, 0.0); 3]),
    ("p0_11", 0, &[(0, 0.0)]),
    ("p0_12", 0, &[(0, 0.0)]),
    ("p0_13", 0, &[(0, 0.0); 4]),
    ("p0_14", 0, &[(0, 0.0); 3]),
    ("p0_15", 0, &[(0, 0.0)]),
    ("p0_16", 0, &[(0, 0.0)]),
    ("p1_01", 0, &[(0, 0.0)]),
    ("p1_02", 0, &[(5, 0.765), (4, 0.616), (6, 1.051)]),
    ("p1_03", 0, &[(2, 0.311), (2, 0.280), (1, 0.267), (0, 0.0)]),
    ("p1_04", 0, &[(624, 3080.0)]),
    ("p1_05", 0, &[(40, 8.458), (40, 9.716), (40, 10.154)]),
    ("p1_06", 0, &[(2, 0.600); 3]),
    ("p1_07", 0, &[(0, 0.0); 2]),
];

fn part4_dirs() -> Option<(PathBuf, PathBuf)> {
    let dir = data_dir("openjpeg-data")?;
    Some((
        dir.join("input/conformance"),
        dir.join("baseline/conformance"),
    ))
}

#[test]
fn part4_class0() {
    let Some((input, baseline)) = part4_dirs() else {
        return;
    };
    let mut report = Report::default();
    for &(tcs, reference, reduce, peak, mse) in CLASS0 {
        let bytes = std::fs::read(input.join(format!("{tcs}.j2k"))).unwrap();
        let (want, _) = read_pgx(&baseline.join(format!("{reference}.pgx")));
        let (mct, reversible) = colour_transform(&bytes);
        let measure = |comps: Result<Vec<Comp>, String>| {
            comps.and_then(|c| errors(&coded_component0(&c, mct, reversible), &want, want.bits))
        };
        let label = format!("engine {tcs} reduce {reduce} vs {reference}");
        report.check(
            &label,
            measure(engine_decode(&bytes, reduce, false)),
            peak,
            mse,
        );
        if reduce == 0 {
            let label = format!("facade {tcs} vs {reference}");
            let got = facade_decode(&bytes, DecodeMode::Components);
            report.check(&label, measure(got), peak, mse);
        }
    }
    report.finish("Part 4 class 0");
}

#[test]
fn part4_class1() {
    let Some((input, baseline)) = part4_dirs() else {
        return;
    };
    let mut report = Report::default();
    for &(tcs, reduce, tolerances) in CLASS1 {
        let bytes = std::fs::read(input.join(format!("{tcs}.j2k"))).unwrap();
        let mut decodes = vec![("engine", engine_decode(&bytes, reduce, false))];
        if reduce == 0 {
            decodes.push(("facade", facade_decode(&bytes, DecodeMode::Components)));
        }
        for (who, comps) in decodes {
            for (c, &(peak, mse)) in tolerances.iter().enumerate() {
                let (want, _) = read_pgx(&baseline.join(format!("c1{tcs}_{c}.pgx")));
                let measured = comps.clone().and_then(|comps| {
                    let got = comps.get(c).ok_or("too few components")?;
                    if (got.w, got.h) != (want.w, want.h) {
                        return Err(format!("{}x{} for {}x{}", got.w, got.h, want.w, want.h));
                    }
                    errors(got, &want, want.bits)
                });
                let label = format!("{who} {tcs} reduce {reduce} component {c}");
                report.check(&label, measured, peak, mse);
            }
        }
    }
    report.finish("Part 4 class 1");
}

/// sYCC (IEC 61966-2-1 Amd. 1) to sRGB for 8-bit samples, chroma repeated over its sampling.
fn sycc_to_rgb(comps: &[Comp]) -> Vec<Comp> {
    let y = &comps[0];
    let (w, h) = (y.w, y.h);
    let at = |c: &Comp, x: usize, row: usize| {
        let (sx, sy) = (w.div_ceil(c.w), h.div_ceil(c.h));
        c.v[(row / sy) * c.w + x / sx] as f64
    };
    let mut out: [Vec<i64>; 3] = std::array::from_fn(|_| Vec::with_capacity(w * h));
    for row in 0..h {
        for x in 0..w {
            let l = at(y, x, row);
            let cb = at(&comps[1], x, row) - 128.0;
            let cr = at(&comps[2], x, row) - 128.0;
            let rgb = [
                l + 1.402 * cr,
                l - 0.344_136 * cb - 0.714_136 * cr,
                l + 1.772 * cb,
            ];
            for (o, v) in out.iter_mut().zip(rgb) {
                o.push(v.round().clamp(0.0, 255.0) as i64);
            }
        }
    }
    out.into_iter().map(|v| Comp { w, h, bits: 8, v }).collect()
}

/// The JP2 files of T.803 Table G.1 against their references (8-bit RGB TIFF, peak error 4).
/// Files 5, 7 and 8 are coloured by ICC profiles: the engine's ICC transform takes them to
/// sRGB (`engine::icc::apply_icc`), and they are judged like the rest. Files 2 and 3 are sYCC:
/// the test converts the engine's components to sRGB. Every file renders through the facade,
/// file 9's palette, file 2's channel definitions and the ICC files by the engine where the
/// routes refuse them: its channels are the engine's, exactly, or after sYCC's conversion to
/// within one. Without the `general` feature, refusals are noted.
#[test]
fn part4_jp2_files() {
    let Some((input, baseline)) = part4_dirs() else {
        return;
    };
    let mut report = Report::default();
    for n in 1..=9 {
        let bytes = std::fs::read(input.join(format!("file{n}.jp2"))).unwrap();
        let (w, h, spp, tiff) = read_tiff(&baseline.join(format!("jp2_{n}.tif")));
        let sycc = matches!(n, 2 | 3);
        let decodes = [
            ("engine", engine_decode_srgb(&bytes)),
            ("facade", facade_decode(&bytes, DecodeMode::Rendered)),
        ];
        // Without the `general` feature the facade's routes alone render, and refuse some.
        let general = cfg!(feature = "general");
        if general {
            let label = format!("facade file{n}.jp2 vs engine");
            let measured = match &decodes {
                [(_, Ok(engine)), (_, Ok(facade))] if engine.len() == facade.len() => {
                    let engine = if sycc {
                        sycc_to_rgb(engine)
                    } else {
                        engine.clone()
                    };
                    engine
                        .iter()
                        .zip(facade)
                        .try_fold((0, 0.0), |(peak, mse), (e, f)| {
                            let (p, m) = errors(f, e, e.bits)?;
                            Ok((p.max(peak), m.max(mse)))
                        })
                }
                [(_, e), (_, f)] => Err(format!(
                    "{} against {} channels",
                    f.as_ref()
                        .map_or_else(Clone::clone, |c| c.len().to_string()),
                    e.as_ref()
                        .map_or_else(Clone::clone, |c| c.len().to_string()),
                )),
            };
            report.check(&label, measured, i64::from(sycc), f64::INFINITY);
        }
        for (who, comps) in decodes {
            let label = format!("{who} file{n}.jp2 vs jp2_{n}.tif");
            let measured = comps.and_then(|mut comps| {
                // The facade renders sYCC to RGB itself where it serves it.
                if sycc && who == "engine" {
                    comps = sycc_to_rgb(&comps);
                }
                let mut peak = 0;
                let mut sum = 0.0;
                for c in 0..spp {
                    let got = comps.get(c).or(comps.first()).ok_or("no components")?;
                    let want = Comp {
                        w,
                        h,
                        bits: 8,
                        v: tiff
                            .iter()
                            .skip(c)
                            .step_by(spp)
                            .map(|&x| i64::from(x))
                            .collect(),
                    };
                    if (got.w, got.h) != (w, h) {
                        return Err(format!("{}x{} for {w}x{h}", got.w, got.h));
                    }
                    let (p, m) = errors(got, &want, 8)?;
                    peak = peak.max(p);
                    sum += m;
                }
                Ok((peak, sum / spp as f64))
            });
            if who == "facade"
                && !general
                && let Err(e) = &measured
                && e.starts_with("Unsupported")
            {
                report.note(format!("--   {label}: the facade refuses it ({e})"));
            } else {
                report.check(&label, measured, 4, f64::INFINITY);
            }
        }
    }
    report.finish("Part 4 JP2 files");
}

// --- HTJ2K ------------------------------------------------------------------------------

/// Entries of `mse_pae.txt` whose figures no decoder reproduces today, with what OpenJPH's own
/// `ojph_expand` (at 1d155a0) measures in their place (per component: MSE, peak). OpenJPEG's
/// `opj_decompress` and this decoder agree with it to within the tolerance below.
const HT_REMEASURED: &[(&str, &[(f64, i64)])] = &[(
    // mse_pae.txt states 100.906/39, 76.113/35, 72.835/34. The reversible twin
    // (simple_enc_rev53_tall_narrow1) matches the same reference exactly.
    "simple_enc_irv97_tall_narrow1.j2c",
    &[(96.757, 41), (69.675, 39), (66.788, 35)],
)];

#[test]
fn htj2k_openjph_set() {
    let Some(dir) = data_dir("jp2k_test_codestreams/openjph") else {
        return;
    };
    let text = std::fs::read_to_string(dir.join("mse_pae.txt")).unwrap();
    // Each entry: codestream, reference, then each component's MSE and peak.
    type Entry = (String, String, Vec<(f64, i64)>);
    let mut entries: Vec<Entry> = Vec::new();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        match t.as_slice() {
            [mse, pae] if mse.parse::<f64>().is_ok() => {
                if let Some(e) = entries.last_mut() {
                    e.2.push((mse.parse().unwrap(), pae.parse::<f64>().unwrap() as i64));
                }
            }
            [file, reference] => entries.push((file.to_string(), reference.to_string(), vec![])),
            _ => {}
        }
    }
    let mut report = Report::default();
    let mut missing = 0;
    for (file, reference, mut stated) in entries {
        let (path, ref_path) = (dir.join(&file), dir.join(&reference));
        if !path.is_file() || !ref_path.is_file() {
            missing += 1;
            continue;
        }
        if let Some((_, m)) = HT_REMEASURED.iter().find(|(f, _)| *f == file) {
            report.note(format!(
                "--   {file}: mse_pae.txt's figures {stated:?} replaced by {m:?}, as \
                 OpenJPH's own decoder measures"
            ));
            stated = m.to_vec();
        }
        let bytes = std::fs::read(&path).unwrap();
        let decodes = [
            ("engine", engine_decode(&bytes, 0, false)),
            ("facade", facade_decode(&bytes, DecodeMode::Components)),
        ];
        for (who, comps) in decodes {
            let comps = match comps {
                Ok(c) => c,
                Err(e) => {
                    report.check(&format!("{who} {file}"), Err(e), 0, 0.0);
                    continue;
                }
            };
            let wants = match reference.rsplit('.').next() {
                Some("ppm" | "pgm") => read_pnm(&ref_path),
                Some("yuv") => read_yuv(&ref_path, &comps),
                other => {
                    report.note(format!("--   {who} {file}: no reader for {other:?}"));
                    continue;
                }
            };
            for (c, &(mse, peak)) in stated.iter().enumerate() {
                let label = format!("{who} {file} component {c}");
                let measured = match (comps.get(c), wants.get(c)) {
                    (Some(got), Some(want)) if (got.w, got.h) == (want.w, want.h) => {
                        errors(got, want, got.bits)
                    }
                    (Some(got), Some(want)) => {
                        Err(format!("{}x{} for {}x{}", got.w, got.h, want.w, want.h))
                    }
                    _ => Err("component missing".into()),
                };
                // OpenJPH measured with its own decoder, which rounds the irreversible path
                // differently from this one in a few samples: the MSE to within 1% (or 0.001)
                // and the peak to within one. Lossless entries must be exact.
                let (peak_allowed, mse_allowed) = if mse == 0.0 && peak == 0 {
                    (0, 0.0)
                } else {
                    (peak + 1, mse + (mse * 0.01).max(0.001))
                };
                let measured = measured.and_then(|(p, m)| {
                    if mse > 0.0 && m < mse - (mse * 0.01).max(0.001) {
                        Err(format!("mse {m:.4} well below the stated {mse}"))
                    } else {
                        Ok((p, m))
                    }
                });
                report.check(&label, measured, peak_allowed, mse_allowed);
            }
        }
    }
    report.note(format!(
        "{missing} entries of mse_pae.txt have no codestream or reference in the set"
    ));
    report.finish("HTJ2K (OpenJPH set)");
}
