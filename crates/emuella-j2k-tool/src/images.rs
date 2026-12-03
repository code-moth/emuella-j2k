// SPDX-License-Identifier: Apache-2.0
//! Image files in and out: PNM (PGM, PPM, PAM; binary and ASCII), PGX, PNG and raw samples.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use crate::{Error, Res, fail, usage, write_file};

/// One component: its size, its bits a sample and sign, its samples row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub width: u32,
    pub height: u32,
    pub precision: u32,
    pub signed: bool,
    pub data: Vec<i32>,
}

/// The output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pgm,
    Ppm,
    Pam,
    /// PGM, PPM or PAM by the number of components.
    Pnm,
    Png,
    Pgx,
    Raw,
}

impl Format {
    pub fn parse(name: &str) -> Option<Format> {
        Some(match name.to_ascii_lowercase().as_str() {
            "pgm" => Format::Pgm,
            "ppm" => Format::Ppm,
            "pam" => Format::Pam,
            "pnm" => Format::Pnm,
            "png" => Format::Png,
            "pgx" => Format::Pgx,
            "raw" | "bin" => Format::Raw,
            _ => return None,
        })
    }

    pub fn of_path(path: &Path) -> Option<Format> {
        Format::parse(path.extension()?.to_str()?)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Pgm => "pgm",
            Format::Ppm => "ppm",
            Format::Pam => "pam",
            Format::Pnm => "pnm",
            Format::Png => "png",
            Format::Pgx => "pgx",
            Format::Raw => "raw",
        }
    }
}

fn note(message: &str) {
    eprintln!("note: {message}");
}

// ---------------------------------------------------------------------------------------------
// Reading

/// The components of an image file, by its contents: PNM, PAM, PGX or PNG.
pub fn read(path: &Path, bytes: &[u8]) -> Res<Vec<Channel>> {
    let what = |e: Error| match e {
        Error::Failed(m) => Error::Failed(format!("{}: {m}", path.display())),
        other => other,
    };
    if bytes.starts_with(b"\x89PNG") {
        read_png(bytes).map_err(what)
    } else if bytes.starts_with(b"PG") {
        read_pgx(bytes).map(|c| vec![c]).map_err(what)
    } else if bytes.first() == Some(&b'P') {
        read_pnm(bytes).map_err(what)
    } else {
        fail(format!(
            "{}: not a PNM, PAM, PGX or PNG image",
            path.display()
        ))
    }
}

/// A reader of a PNM header's whitespace-separated fields, with comments.
struct Fields<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Fields<'_> {
    fn skip_space(&mut self) {
        while let Some(&b) = self.bytes.get(self.at) {
            if b == b'#' {
                while self.bytes.get(self.at).is_some_and(|&b| b != b'\n') {
                    self.at += 1;
                }
            } else if b.is_ascii_whitespace() {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> Res<&str> {
        self.skip_space();
        let start = self.at;
        while self
            .bytes
            .get(self.at)
            .is_some_and(|b| !b.is_ascii_whitespace())
        {
            self.at += 1;
        }
        if start == self.at {
            return fail("the header is cut short");
        }
        std::str::from_utf8(&self.bytes[start..self.at])
            .map_err(|_| Error::Failed("the header is not text".into()))
    }

    fn number(&mut self) -> Res<u32> {
        let w = self.word()?;
        w.parse()
            .map_err(|_| Error::Failed(format!("`{w}` in the header is not a number")))
    }
}

fn precision_of(maxval: u32) -> u32 {
    32 - maxval.leading_zeros()
}

fn sample_count(width: u32, height: u32, depth: u32) -> Res<usize> {
    let n = u64::from(width) * u64::from(height) * u64::from(depth);
    if width == 0 || height == 0 || depth == 0 {
        return fail("an empty image");
    }
    usize::try_from(n)
        .ok()
        .filter(|&n| n <= 1 << 34)
        .ok_or_else(|| Error::Failed("an image too large to hold".into()))
}

/// Interleaved samples split into channels.
fn deinterleave(
    width: u32,
    height: u32,
    depth: usize,
    precision: u32,
    samples: &[i32],
) -> Vec<Channel> {
    (0..depth)
        .map(|c| Channel {
            width,
            height,
            precision,
            signed: false,
            data: samples.iter().skip(c).step_by(depth).copied().collect(),
        })
        .collect()
}

fn read_pnm(bytes: &[u8]) -> Res<Vec<Channel>> {
    let mut f = Fields { bytes, at: 0 };
    let magic = f.word()?.to_string();
    let (width, height, depth, maxval, ascii) = match magic.as_str() {
        "P2" | "P5" => {
            let (w, h, m) = (f.number()?, f.number()?, f.number()?);
            (w, h, 1, m, magic == "P2")
        }
        "P3" | "P6" => {
            let (w, h, m) = (f.number()?, f.number()?, f.number()?);
            (w, h, 3, m, magic == "P3")
        }
        "P7" => {
            let (mut w, mut h, mut d, mut m) = (0, 0, 0, 0);
            loop {
                match f.word()? {
                    "WIDTH" => w = f.number()?,
                    "HEIGHT" => h = f.number()?,
                    "DEPTH" => d = f.number()?,
                    "MAXVAL" => m = f.number()?,
                    "TUPLTYPE" => {
                        // The rest of the line.
                        while bytes.get(f.at).is_some_and(|&b| b != b'\n') {
                            f.at += 1;
                        }
                    }
                    "ENDHDR" => break,
                    other => return fail(format!("PAM header field `{other}`")),
                }
            }
            (w, h, d, m, false)
        }
        "P1" | "P4" => return fail("PBM bitmaps are not read; convert to PGM"),
        _ => return fail("not a PNM or PAM image"),
    };
    if maxval == 0 || maxval > 65535 {
        return fail(format!("a maximum value of {maxval}"));
    }
    let n = sample_count(width, height, depth)?;
    let mut samples = Vec::with_capacity(n);
    if ascii {
        for _ in 0..n {
            samples.push(f.number()? as i32);
        }
    } else {
        // One whitespace byte ends the header.
        let body = bytes
            .get(f.at + 1..)
            .ok_or_else(|| Error::Failed("no samples".into()))?;
        if maxval < 256 {
            let body = body
                .get(..n)
                .ok_or_else(|| Error::Failed("the samples are cut short".into()))?;
            samples.extend(body.iter().map(|&b| i32::from(b)));
        } else {
            let body = body
                .get(..2 * n)
                .ok_or_else(|| Error::Failed("the samples are cut short".into()))?;
            samples.extend(
                body.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i32::from(u16::from_be_bytes([b[0], b[1]]))),
            );
        }
    }
    if samples.iter().any(|&v| v as u32 > maxval) {
        return fail(format!("a sample above the maximum value {maxval}"));
    }
    Ok(deinterleave(
        width,
        height,
        depth as usize,
        precision_of(maxval),
        &samples,
    ))
}

fn read_pgx(bytes: &[u8]) -> Res<Channel> {
    let mut f = Fields { bytes, at: 2 };
    let order = f.word()?.to_string();
    let big = match order.as_str() {
        "ML" => true,
        "LM" => false,
        _ => return fail(format!("PGX byte order `{order}`")),
    };
    f.skip_space();
    let signed = match bytes.get(f.at) {
        Some(b'-') => {
            f.at += 1;
            true
        }
        Some(b'+') => {
            f.at += 1;
            false
        }
        _ => false,
    };
    let (precision, width, height) = (f.number()?, f.number()?, f.number()?);
    if !(1..=32).contains(&precision) {
        return fail(format!("a PGX depth of {precision}"));
    }
    let n = sample_count(width, height, 1)?;
    let size = match precision {
        1..=8 => 1,
        9..=16 => 2,
        _ => 4,
    };
    let body = bytes
        .get(f.at + 1..)
        .and_then(|b| b.get(..n * size))
        .ok_or_else(|| Error::Failed("the samples are cut short".into()))?;
    let data = body
        .chunks_exact(size)
        .map(|b| {
            let u = if big {
                b.iter().fold(0_u32, |a, &x| (a << 8) | u32::from(x))
            } else {
                b.iter().rev().fold(0_u32, |a, &x| (a << 8) | u32::from(x))
            };
            let bits = 8 * size as u32;
            if signed {
                ((u << (32 - bits)) as i32) >> (32 - bits)
            } else {
                u as i32
            }
        })
        .collect();
    Ok(Channel {
        width,
        height,
        precision,
        signed,
        data,
    })
}

fn read_png(bytes: &[u8]) -> Res<Vec<Channel>> {
    let png_error = |e: png::DecodingError| Error::Failed(format!("PNG: {e}"));
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(png_error)?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    let source_depth = info.bit_depth as u32;
    let gray_low =
        info.color_type == png::ColorType::Grayscale && source_depth < 8 && info.trns.is_none();
    let sbit = info.sbit.as_ref().map(|s| s.to_vec());
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| Error::Failed("PNG too large".into()))?;
    let mut buf = vec![0; size];
    let frame = reader.next_frame(&mut buf).map_err(png_error)?;
    let (color, depth) = (frame.color_type, frame.bit_depth);
    let channels = color.samples();
    let wide = depth == png::BitDepth::Sixteen;
    let stride = frame.line_size;
    let mut samples = Vec::with_capacity(width as usize * height as usize * channels);
    for row in buf.chunks(stride).take(height as usize) {
        if wide {
            samples.extend(
                row[..width as usize * channels * 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i32::from(u16::from_be_bytes([b[0], b[1]]))),
            );
        } else {
            samples.extend(
                row[..width as usize * channels]
                    .iter()
                    .map(|&b| i32::from(b)),
            );
        }
    }
    let stored = if wide { 16 } else { 8 };
    let mut out = deinterleave(width, height, channels, stored, &samples);
    if gray_low && sbit.is_none() {
        // Expanded by a whole factor: back to the file's own bits.
        let factor = 255 / ((1 << source_depth) - 1);
        for c in &mut out {
            c.data.iter_mut().for_each(|v| *v /= factor);
            c.precision = source_depth;
        }
    } else if let Some(sbit) = sbit {
        // Significant bits: each channel's samples were scaled up from that many bits, which
        // their top bits hold.
        let sbit = match (color, sbit.len()) {
            // A palette's sBIT names the colours' bits; alpha from tRNS is 8 bits.
            (png::ColorType::Rgba, 3) => vec![sbit[0], sbit[1], sbit[2], 8],
            (png::ColorType::GrayscaleAlpha, 1) => vec![sbit[0], 8],
            _ => sbit,
        };
        for (c, &bits) in out.iter_mut().zip(&sbit) {
            let bits = u32::from(bits);
            if bits >= 1 && bits < stored {
                let shift = stored - bits;
                c.data.iter_mut().for_each(|v| *v >>= shift);
                c.precision = bits;
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Writing

/// `v` of `from` bits as `to` bits, rounded to the nearest.
fn rescale(v: u32, from: u32, to: u32) -> u32 {
    if from == to {
        return v;
    }
    let (max_from, max_to) = ((1_u64 << from) - 1, (1_u64 << to) - 1);
    ((u64::from(v) * max_to + max_from / 2) / max_from) as u32
}

/// A channel's samples as unsigned values of its precision: signed ones offset by half the
/// range, every one held to the range.
fn unsigned(c: &Channel, warned: &mut bool) -> Vec<u32> {
    let p = c.precision.min(32);
    let max = if p >= 32 { u32::MAX } else { (1_u32 << p) - 1 };
    if c.signed && !*warned {
        note("signed samples offset by half their range for an unsigned format");
        *warned = true;
    }
    let offset = if c.signed { 1_i64 << (p - 1) } else { 0 };
    c.data
        .iter()
        .map(|&v| (i64::from(v) + offset).clamp(0, i64::from(max)) as u32)
        .collect()
}

/// Every channel as unsigned samples of `bits`, interleaved.
fn interleave(channels: &[Channel], bits: &dyn Fn(&Channel) -> u32) -> Vec<u32> {
    let mut warned = false;
    let planes: Vec<Vec<u32>> = channels
        .iter()
        .map(|c| {
            let to = bits(c);
            let from = c.precision.min(32);
            unsigned(c, &mut warned)
                .into_iter()
                .map(|v| rescale(v, from, to))
                .collect()
        })
        .collect();
    let n = planes[0].len();
    let mut out = Vec::with_capacity(n * planes.len());
    for i in 0..n {
        out.extend(planes.iter().map(|p| p[i]));
    }
    out
}

fn same_size(channels: &[Channel], format: &str) -> Res<()> {
    let first = &channels[0];
    if channels
        .iter()
        .any(|c| (c.width, c.height) != (first.width, first.height))
    {
        return usage(format!(
            "the components differ in size (subsampled); {format} needs them alike: \
             write PGX or raw, or pick components with --components"
        ));
    }
    Ok(())
}

/// Writes `channels` to `path` as `format`; with `depth`, PNM and PNG samples rescaled to that
/// many bits. Returns the files written.
pub fn write(
    path: &Path,
    format: Format,
    channels: &[Channel],
    depth: Option<u32>,
) -> Res<Vec<PathBuf>> {
    if channels.is_empty() {
        return fail("no components to write");
    }
    match format {
        Format::Pgx => write_pgx(path, channels),
        Format::Raw => {
            write_raw(path, channels)?;
            Ok(vec![path.to_path_buf()])
        }
        Format::Png => {
            write_png(path, channels, depth)?;
            Ok(vec![path.to_path_buf()])
        }
        _ => {
            write_pnm(path, format, channels, depth)?;
            Ok(vec![path.to_path_buf()])
        }
    }
}

fn write_pnm(path: &Path, format: Format, channels: &[Channel], depth: Option<u32>) -> Res<()> {
    same_size(channels, "PNM")?;
    let n = channels.len();
    let format = match (format, n) {
        (Format::Pnm, 1) => Format::Pgm,
        (Format::Pnm, 3) => Format::Ppm,
        (Format::Pnm, _) => Format::Pam,
        (Format::Pgm, 1) | (Format::Ppm, 3) | (Format::Pam, _) => format,
        (Format::Pgm, _) | (Format::Ppm, _) => {
            return usage(format!(
                "{} holds {} components; this image has {n}: write PAM (.pam), PNG or PGX, or \
                 pick components with --components",
                format.extension().to_uppercase(),
                if format == Format::Pgm { 1 } else { 3 }
            ));
        }
        _ => unreachable!("a PNM format"),
    };
    let widest = channels.iter().map(|c| c.precision).max().unwrap_or(8);
    let bits = depth.unwrap_or(widest.min(16));
    if depth.is_none() && widest > 16 {
        note(&format!("{widest}-bit samples scaled to 16 bits for PNM"));
    }
    if depth.is_none() && channels.iter().any(|c| c.precision != bits) {
        note(&format!(
            "components of other precisions scaled to {bits} bits"
        ));
    }
    let maxval = (1_u32 << bits) - 1;
    let (w, h) = (channels[0].width, channels[0].height);
    let mut out = match format {
        Format::Pgm => format!("P5\n{w} {h}\n{maxval}\n"),
        Format::Ppm => format!("P6\n{w} {h}\n{maxval}\n"),
        _ => {
            let tuple = match n {
                1 => "TUPLTYPE GRAYSCALE\n",
                2 => "TUPLTYPE GRAYSCALE_ALPHA\n",
                3 => "TUPLTYPE RGB\n",
                4 => "TUPLTYPE RGB_ALPHA\n",
                _ => "",
            };
            format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH {n}\nMAXVAL {maxval}\n{tuple}ENDHDR\n")
        }
    }
    .into_bytes();
    let samples = interleave(channels, &|_| bits);
    if bits <= 8 {
        out.extend(samples.iter().map(|&v| v as u8));
    } else {
        out.extend(samples.iter().flat_map(|&v| (v as u16).to_be_bytes()));
    }
    write_file(path, &out)
}

fn write_png(path: &Path, channels: &[Channel], depth: Option<u32>) -> Res<()> {
    same_size(channels, "PNG")?;
    let color = match channels.len() {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        4 => png::ColorType::Rgba,
        n => {
            return usage(format!(
                "PNG holds 1 to 4 components; this image has {n}: write PAM or PGX, or pick \
                 components with --components"
            ));
        }
    };
    // Each channel's own bits (or those asked), stored in 8 or 16 bits with sBIT saying how
    // many are significant.
    let own = |c: &Channel| depth.unwrap_or(c.precision.min(16));
    let widest = channels.iter().map(own).max().unwrap_or(8);
    let stored = if widest <= 8 { 8 } else { 16 };
    if depth.is_none() && channels.iter().any(|c| c.precision > 16) {
        note("samples past 16 bits scaled to 16 bits for PNG");
    }
    let significant: Vec<u8> = channels.iter().map(|c| own(c) as u8).collect();
    // Each sample of `own` bits scaled to `stored` bits.
    let samples = {
        let mut warned = false;
        let planes: Vec<Vec<u32>> = channels
            .iter()
            .map(|c| {
                let (from, mid) = (c.precision.min(32), own(c));
                unsigned(c, &mut warned)
                    .into_iter()
                    .map(|v| rescale(rescale(v, from, mid), mid, stored))
                    .collect()
            })
            .collect();
        let n = planes[0].len();
        let mut out = Vec::with_capacity(n * planes.len());
        for i in 0..n {
            out.extend(planes.iter().map(|p| p[i]));
        }
        out
    };
    let bytes: Vec<u8> = if stored == 8 {
        samples.iter().map(|&v| v as u8).collect()
    } else {
        samples
            .iter()
            .flat_map(|&v| (v as u16).to_be_bytes())
            .collect()
    };
    let mut file = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut file, channels[0].width, channels[0].height);
        encoder.set_color(color);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_depth(if stored == 8 {
            png::BitDepth::Eight
        } else {
            png::BitDepth::Sixteen
        });
        let png_error = |e: png::EncodingError| Error::Failed(format!("PNG: {e}"));
        let mut writer = encoder.write_header().map_err(png_error)?;
        if significant.iter().any(|&b| u32::from(b) != stored) {
            writer
                .write_chunk(png::chunk::sBIT, &significant)
                .map_err(png_error)?;
        }
        writer.write_image_data(&bytes).map_err(png_error)?;
        writer.finish().map_err(png_error)?;
    }
    write_file(path, &file)
}

/// Bytes a sample of `precision` bits takes in PGX and raw files.
fn bytes_for(precision: u32) -> usize {
    match precision {
        0..=8 => 1,
        9..=16 => 2,
        _ => 4,
    }
}

/// One file a component, `<stem>_<n>.pgx` where there are several.
fn write_pgx(path: &Path, channels: &[Channel]) -> Res<Vec<PathBuf>> {
    let mut written = Vec::new();
    for (i, c) in channels.iter().enumerate() {
        let target = if channels.len() == 1 {
            path.to_path_buf()
        } else {
            numbered(path, i)
        };
        let sign = if c.signed { '-' } else { '+' };
        let mut out =
            format!("PG ML {sign} {} {} {}\n", c.precision, c.width, c.height).into_bytes();
        let size = bytes_for(c.precision);
        for &v in &c.data {
            out.extend_from_slice(&v.to_be_bytes()[4 - size..]);
        }
        write_file(&target, &out)?;
        written.push(target);
    }
    Ok(written)
}

/// `dir/stem_<i>.ext` for `dir/stem.ext`.
pub fn numbered(path: &Path, i: usize) -> PathBuf {
    let stem = path
        .file_stem()
        .map_or_else(Default::default, |s| s.to_string_lossy());
    let name = match path.extension() {
        Some(ext) => format!("{stem}_{i}.{}", ext.to_string_lossy()),
        None => format!("{stem}_{i}"),
    };
    path.with_file_name(name)
}

/// Every component one after the other, row by row, each sample little-endian in 1, 2 or 4
/// bytes by its precision, two's complement where signed.
fn write_raw(path: &Path, channels: &[Channel]) -> Res<()> {
    let mut out = Vec::new();
    for c in channels {
        let size = bytes_for(c.precision);
        for &v in &c.data {
            out.extend_from_slice(&v.to_le_bytes()[..size]);
        }
    }
    write_file(path, &out)?;
    for (i, c) in channels.iter().enumerate() {
        eprintln!(
            "{}: component {i}, {}x{}, {}-bit {}, {} bytes a sample, little-endian",
            path.display(),
            c.width,
            c.height,
            c.precision,
            if c.signed { "signed" } else { "unsigned" },
            bytes_for(c.precision)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescaling_up_then_shifting_down_is_exact() {
        for from in 1..16 {
            for to in from + 1..=16 {
                for v in 0..(1_u32 << from) {
                    assert_eq!(rescale(v, from, to) >> (to - from), v, "{from} to {to}");
                }
            }
        }
    }

    #[test]
    fn pgx_round_trips_signed_and_wide_samples() {
        for (precision, signed, data) in [
            (8, false, vec![0, 255, 7, 128]),
            (12, true, vec![-2048, 2047, -1, 0]),
            (20, true, vec![-524_288, 524_287, 3, -3]),
            (5, false, vec![0, 31, 1, 2]),
        ] {
            let c = Channel {
                width: 2,
                height: 2,
                precision,
                signed,
                data,
            };
            let sign = if signed { '-' } else { '+' };
            let mut bytes = format!("PG ML {sign} {precision} 2 2\n").into_bytes();
            let size = bytes_for(precision);
            for &v in &c.data {
                bytes.extend_from_slice(&v.to_be_bytes()[4 - size..]);
            }
            assert_eq!(read_pgx(&bytes).unwrap(), c);
        }
    }

    #[test]
    fn pnm_headers_with_comments_and_ascii() {
        let c = read_pnm(b"P2\n# a comment\n2 1\n# another\n1023\n5 1000\n").unwrap();
        assert_eq!(c[0].data, vec![5, 1000]);
        assert_eq!(c[0].precision, 10);
        let c = read_pnm(b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 2\nMAXVAL 255\nTUPLTYPE GRAYSCALE_ALPHA\nENDHDR\n\x07\x09").unwrap();
        assert_eq!((c[0].data[0], c[1].data[0]), (7, 9));
    }
}
