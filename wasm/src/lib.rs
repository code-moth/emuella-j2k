// SPDX-License-Identifier: Apache-2.0
//! emuella-j2k for JavaScript: decode, describe and encode JPEG 2000 and HTJ2K images through
//! WebAssembly, on `emuella-j2k-engine`.
//!
//! This module is the pure Rust layer, built and tested on any target: choosing the codestream
//! of a file, decoding it to interleaved samples, turning those into RGBA, describing a file as
//! JSON and encoding interleaved samples. [`js`] binds it to JavaScript with wasm-bindgen.
//!
//! Everything runs on the calling thread: the WebAssembly build has no threads.

use std::borrow::Cow;
use std::fmt::Write as _;

use emuella_j2k_engine as engine;
use engine::{DecodeParams, EncodeComponent, EncodeParams, Jp2Info, Plane, Progression};

pub mod js;

/// The most samples a decode delivers unless the caller says otherwise: 64 Mi samples, which
/// the decoder holds as 256 MiB of 32-bit integers.
pub const DEFAULT_MAX_SAMPLES: u64 = 1 << 26;

/// The enumerated colour spaces this layer shows specially.
const SRGB: u32 = 16;
const GREY: u32 = 17;
const SYCC: u32 = 18;
const CMYK: u32 = 12;

/// The JPEG 2000 family file signature box.
const SIGNATURE: &[u8] = &[0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];

/// What a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Codestream,
    Jp2,
    Jph,
    Jpx,
    Mj2,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Codestream => "codestream",
            Kind::Jp2 => "JP2",
            Kind::Jph => "JPH",
            Kind::Jpx => "JPX",
            Kind::Mj2 => "MJ2",
        }
    }
}

/// The top-level boxes of a file: type and payload; a box cut short ends the walk.
fn boxes(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while rest.len() >= 8 {
        let len32 = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
        let kind = [rest[4], rest[5], rest[6], rest[7]];
        let (head, len) = match len32 {
            0 => (8, rest.len() as u64),
            1 => match rest.get(8..16) {
                Some(b) => (16, u64::from_be_bytes(b.try_into().expect("8 bytes"))),
                None => break,
            },
            n => (8, u64::from(n)),
        };
        if len < head as u64 || len > rest.len() as u64 {
            break;
        }
        let len = len as usize;
        out.push((kind, &rest[head..len]));
        rest = &rest[len..];
    }
    out
}

/// Whether `bytes` is a codestream or which file of the JPEG 2000 family.
pub fn kind(bytes: &[u8]) -> Result<Kind, String> {
    if bytes.starts_with(&[0xff, 0x4f, 0xff, 0x51]) {
        return Ok(Kind::Codestream);
    }
    if !bytes.starts_with(SIGNATURE) {
        return Err("neither a codestream nor a JP2, JPH, JPX or MJ2 file".into());
    }
    if engine::is_mj2(bytes) {
        return Ok(Kind::Mj2);
    }
    let brand = boxes(bytes)
        .into_iter()
        .find(|(k, _)| k == b"ftyp")
        .and_then(|(_, p)| p.get(..4));
    Ok(match brand {
        Some(b"jpx ") => Kind::Jpx,
        Some(b"jph ") => Kind::Jph,
        _ => Kind::Jp2,
    })
}

/// The codestream a decode reads, and what its file says about colour.
pub struct Selected<'a> {
    pub kind: Kind,
    pub codestream: Cow<'a, [u8]>,
    pub info: Option<Jp2Info>,
    /// The codestreams (JPX) or frames (MJ2) the file holds; 1 otherwise.
    pub count: usize,
    /// MJ2: a frame's second field, and whether the first holds the frame's top line.
    pub second_field: Option<(&'a [u8], bool)>,
}

/// The codestream of `bytes`: in a JPX file codestream `index`, in an MJ2 file frame `index`
/// (its first field, the second in `second_field`), else the one there is.
pub fn select(bytes: &[u8], index: Option<usize>) -> Result<Selected<'_>, String> {
    let kind = kind(bytes)?;
    let n = index.unwrap_or(0);
    match kind {
        Kind::Codestream | Kind::Jp2 | Kind::Jph => {
            if n != 0 {
                return Err(format!("index {n} asked of a {} file", kind.name()));
            }
            let (cs, info) = engine::codestream_of(bytes).map_err(|e| e.to_string())?;
            Ok(Selected {
                kind,
                codestream: Cow::Borrowed(cs),
                info,
                count: 1,
                second_field: None,
            })
        }
        Kind::Jpx => {
            let file = engine::jpx(bytes).map_err(|e| e.to_string())?;
            let count = file.codestreams.len();
            let cs = file
                .codestreams
                .into_iter()
                .nth(n)
                .ok_or_else(|| format!("codestream {n} asked; the file holds {count}"))?;
            Ok(Selected {
                kind,
                codestream: cs.bytes,
                info: Some(cs.info),
                count,
                second_field: None,
            })
        }
        Kind::Mj2 => {
            let movie = engine::mj2_frames(bytes).map_err(|e| e.to_string())?;
            let count = movie.frames.len();
            let frame = movie
                .frames
                .get(n)
                .ok_or_else(|| format!("frame {n} asked; the file holds {count}"))?;
            Ok(Selected {
                kind,
                codestream: Cow::Borrowed(frame.codestream),
                second_field: frame.second_field.map(|s| (s, movie.top_stored_first())),
                info: Some(movie.info),
                count,
            })
        }
    }
}

/// What to decode.
#[derive(Debug, Clone, Default)]
pub struct DecodeOptions {
    /// Resolution levels to discard: each halves the size.
    pub reduce: u32,
    /// Quality layers to decode; `None` every one.
    pub layers: Option<u16>,
    /// The area on the reference grid at full resolution, `(x0, y0, x1, y1)`.
    pub area: Option<(u32, u32, u32, u32)>,
    /// The components to deliver, in order; `None` every one. Giving them skips the JP2
    /// presentation (palette and channel definitions).
    pub components: Option<Vec<usize>>,
    /// The JPX codestream or MJ2 frame.
    pub index: Option<usize>,
    /// MJ2: of a frame of two fields, only the one stored first (1) or second (2); `None`
    /// decodes both and weaves them into the frame, the top field's rows the even ones.
    pub field: Option<u8>,
    /// The codestream's components as they are, without the JP2 presentation.
    pub raw: bool,
    /// The most samples the planes may hold; `None` [`DEFAULT_MAX_SAMPLES`], 0 no limit.
    pub max_samples: Option<u64>,
}

/// Interleaved samples, in the narrowest array that holds every channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Samples {
    /// Every channel unsigned and of at most 8 bits.
    U8(Vec<u8>),
    /// Every channel unsigned and of at most 16 bits.
    U16(Vec<u16>),
    /// Otherwise: signed channels or more than 16 bits.
    I32(Vec<i32>),
}

/// A decoded image: its channels interleaved, each at the size of the largest (subsampled
/// channels repeated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    /// Each channel's bits and sign.
    pub precisions: Vec<u32>,
    pub signed: Vec<bool>,
    /// The enumerated colour space the file names, if any.
    pub color_space: Option<u32>,
    /// The channel that is opacity, if any.
    pub alpha: Option<usize>,
    pub samples: Samples,
}

impl Image {
    /// The most bits any channel holds.
    pub fn bit_depth(&self) -> u32 {
        self.precisions.iter().copied().max().unwrap_or(0)
    }
}

/// Decode `bytes`, a codestream or a JP2, JPH, JPX or MJ2 file.
pub fn decode(bytes: &[u8], options: &DecodeOptions) -> Result<Image, String> {
    let mut selected = select(bytes, options.index)?;
    if options.field.is_some() && selected.kind != Kind::Mj2 {
        return Err("a field is for MJ2 files".into());
    }
    let mut second = None;
    match (options.field, selected.second_field) {
        (None, Some(s)) => {
            if options.area.is_some() {
                return Err("an area of a frame of two fields: give a field, 1 or 2".into());
            }
            second = Some(s);
        }
        (Some(2), Some((s, _))) => selected.codestream = Cow::Borrowed(s),
        (Some(2), None) => return Err("field 2 of a frame of one field".into()),
        (Some(f), _) if f != 1 => return Err(format!("field {f}: 1 or 2")),
        _ => {}
    }
    let cs = engine::parse(&selected.codestream).map_err(|e| e.to_string())?;
    let params = DecodeParams {
        area: options.area,
        reduce: options.reduce,
        components: options.components.clone(),
        layers: options.layers,
        threads: 1,
        max_samples: match options.max_samples {
            None => Some(DEFAULT_MAX_SAMPLES),
            Some(0) => None,
            Some(n) => Some(n),
        },
    };
    let mut planes = engine::decode(&cs, &params).map_err(|e| e.to_string())?;
    if let Some((second, top_first)) = second {
        let other = engine::parse(second)
            .and_then(|c| engine::decode(&c, &params))
            .map_err(|e| e.to_string())?;
        planes = engine::weave_fields(planes, other, top_first).map_err(|e| e.to_string())?;
    }
    let present = !options.raw && options.components.is_none();
    let info = selected.info.as_ref().filter(|_| present);
    let planes = match info {
        Some(info) => engine::apply_jp2(planes, info).map_err(|e| e.to_string())?,
        None => planes,
    };
    let color_space = info.and_then(|i| i.color_space);
    let alpha = alpha_channel(planes.len(), info, color_space);
    let sampling: Vec<(u32, u32)> = cs.header.components.iter().map(|c| (c.dx, c.dy)).collect();
    Ok(interleave(&planes, &sampling, color_space, alpha))
}

/// The channel that is opacity: the last of two or four where the file's channel definitions
/// name an opacity, or name nothing and the colour space is not CMYK.
fn alpha_channel(channels: usize, info: Option<&Jp2Info>, space: Option<u32>) -> Option<usize> {
    if channels != 2 && channels != 4 {
        return None;
    }
    let defs = info
        .map(|i| i.channel_definitions.as_slice())
        .unwrap_or(&[]);
    let opacity = if defs.is_empty() {
        space != Some(CMYK)
    } else {
        defs.iter().any(|d| d.1 == 1 || d.1 == 2)
    };
    opacity.then_some(channels - 1)
}

/// `planes` interleaved at the largest plane's size, a subsampled plane's samples repeated
/// over the reference grid.
fn interleave(
    planes: &[Plane],
    sampling: &[(u32, u32)],
    color_space: Option<u32>,
    alpha: Option<usize>,
) -> Image {
    let channels = planes.len();
    let (width, height) = planes
        .iter()
        .map(|p| (p.width, p.height))
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
        .unwrap_or((0, 0));
    // The finest sampling among the planes stands for the output grid.
    let step = |p: &Plane| sampling.get(p.component).copied().unwrap_or((1, 1));
    let finest = planes
        .iter()
        .map(step)
        .min_by_key(|&(dx, dy)| u64::from(dx) * u64::from(dy))
        .unwrap_or((1, 1));
    let origin = planes
        .iter()
        .find(|p| step(p) == finest)
        .map(|p| (p.x0, p.y0))
        .unwrap_or((0, 0));
    let n = width as usize * height as usize;
    // Each plane's column for each output column, and row for each row.
    let maps: Vec<(Vec<usize>, Vec<usize>)> = planes
        .iter()
        .map(|p| {
            let (dx, dy) = step(p);
            let axis = |count: u32, o: u32, fine: u32, coarse: u32, p0: u32, len: u32| {
                (0..count)
                    .map(|i| {
                        if len == 0 {
                            return 0;
                        }
                        let r = u64::from(o + i) * u64::from(fine);
                        let c = (r / u64::from(coarse.max(1))).saturating_sub(u64::from(p0));
                        c.min(u64::from(len - 1)) as usize
                    })
                    .collect()
            };
            if p.width == width && p.height == height {
                (
                    (0..width as usize).collect(),
                    (0..height as usize).collect(),
                )
            } else {
                (
                    axis(width, origin.0, finest.0, dx, p.x0, p.width),
                    axis(height, origin.1, finest.1, dy, p.y0, p.height),
                )
            }
        })
        .collect();
    let gather = |out: &mut dyn FnMut(usize, i32)| {
        for y in 0..height as usize {
            for x in 0..width as usize {
                for (c, (p, (cols, rows))) in planes.iter().zip(&maps).enumerate() {
                    let v = p
                        .data
                        .get(rows[y] * p.width as usize + cols[x])
                        .copied()
                        .unwrap_or(0);
                    out((y * width as usize + x) * channels + c, v);
                }
            }
        }
    };
    let unsigned = planes.iter().all(|p| !p.signed);
    let bits = planes.iter().map(|p| p.precision).max().unwrap_or(0);
    let samples = if unsigned && bits <= 8 {
        let mut v = vec![0u8; n * channels];
        gather(&mut |i, s| v[i] = s.clamp(0, 255) as u8);
        Samples::U8(v)
    } else if unsigned && bits <= 16 {
        let mut v = vec![0u16; n * channels];
        gather(&mut |i, s| v[i] = s.clamp(0, 65535) as u16);
        Samples::U16(v)
    } else {
        let mut v = vec![0i32; n * channels];
        gather(&mut |i, s| v[i] = s);
        Samples::I32(v)
    };
    Image {
        width,
        height,
        channels,
        precisions: planes.iter().map(|p| p.precision).collect(),
        signed: planes.iter().map(|p| p.signed).collect(),
        color_space,
        alpha,
        samples,
    }
}

/// A sample of `bits` bits, signed or not, at 8 bits.
fn to_8(v: i32, bits: u32, signed: bool) -> u8 {
    let bits = bits.clamp(1, 38);
    let v = i64::from(v) + if signed { 1i64 << (bits - 1) } else { 0 };
    let top = (1i64 << bits.min(62)) - 1;
    let v = v.clamp(0, top);
    ((v * 255 * 2 + top) / (2 * top)) as u8
}

/// `image` as RGBA, 8 bits a channel: one channel as grey, two as grey and opacity, three as
/// colour (sYCC converted), four as colour and opacity (CMYK converted).
pub fn to_rgba8(image: &Image) -> Vec<u8> {
    let n = image.width as usize * image.height as usize;
    let c = image.channels;
    let mut out = vec![255u8; n * 4];
    if c == 0 {
        return out;
    }
    let get = |i: usize, ch: usize| -> u8 {
        let k = i * c + ch;
        let v = match &image.samples {
            Samples::U8(s) => i32::from(s[k]),
            Samples::U16(s) => i32::from(s[k]),
            Samples::I32(s) => s[k],
        };
        to_8(v, image.precisions[ch], image.signed[ch])
    };
    let alpha = image.alpha;
    let colour = c - usize::from(alpha.is_some());
    let space = image.color_space;
    for i in 0..n {
        let px = &mut out[i * 4..i * 4 + 4];
        if colour >= 3 && space == Some(CMYK) && c >= 4 {
            let k = 255 - u32::from(get(i, 3));
            for (j, o) in px[..3].iter_mut().enumerate() {
                *o = ((255 - u32::from(get(i, j))) * k / 255) as u8;
            }
        } else if colour >= 3 && space == Some(SYCC) {
            let (y, cb, cr) = (
                f32::from(get(i, 0)),
                f32::from(get(i, 1)) - 128.0,
                f32::from(get(i, 2)) - 128.0,
            );
            let r = y + 1.402 * cr;
            let g = y - 0.344_136 * cb - 0.714_136 * cr;
            let b = y + 1.772 * cb;
            for (o, v) in px[..3].iter_mut().zip([r, g, b]) {
                *o = v.round().clamp(0.0, 255.0) as u8;
            }
        } else if colour >= 3 {
            for (j, o) in px[..3].iter_mut().enumerate() {
                *o = get(i, j);
            }
        } else {
            let g = get(i, 0);
            px[..3].fill(g);
        }
        if let Some(a) = alpha {
            px[3] = get(i, a);
        }
    }
    out
}

/// Main header coding style, read from the COD and CAP markers: (layers, levels, progression,
/// reversible, HTJ2K).
fn coding_style(cs: &[u8]) -> Option<(u16, u8, u8, bool, bool)> {
    let mut at = 2;
    let mut ht = false;
    while at + 4 <= cs.len() {
        let marker = u16::from_be_bytes([cs[at], cs[at + 1]]);
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        let body = cs.get(at + 4..at + 2 + len)?;
        match marker {
            0xff50 => ht = true,
            0xff52 if body.len() >= 10 => {
                let layers = u16::from_be_bytes([body[2], body[3]]);
                return Some((layers, body[5], body[1], body[9] == 1, ht));
            }
            0xff90 | 0xff93 | 0xffd9 => return None,
            _ => {}
        }
        if len < 2 {
            return None;
        }
        at += 2 + len;
    }
    None
}

fn progression_name(order: u8) -> &'static str {
    match order {
        0 => "LRCP",
        1 => "RLCP",
        2 => "RPCL",
        3 => "PCRL",
        4 => "CPRL",
        _ => "unknown",
    }
}

fn colour_space_label(space: u32) -> &'static str {
    match space {
        SRGB => "sRGB",
        GREY => "greyscale",
        SYCC => "sYCC",
        s => engine::color_space_name(s).unwrap_or("other"),
    }
}

fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A description of `bytes` as a JSON object: the file, the image and tile geometry, the
/// components, the main coding style and what the JP2 header says.
pub fn info_json(bytes: &[u8], index: Option<usize>) -> Result<String, String> {
    let selected = select(bytes, index)?;
    let cs = engine::parse(&selected.codestream).map_err(|e| e.to_string())?;
    let h = &cs.header;
    let mut o = String::new();
    o.push_str("{\"kind\":");
    json_str(&mut o, selected.kind.name());
    let _ = write!(
        o,
        ",\"count\":{},\"width\":{},\"height\":{},\"x0\":{},\"y0\":{},\"tiles\":{{\"width\":{},\"height\":{},\"x0\":{},\"y0\":{},\"across\":{},\"down\":{}}},\"components\":[",
        selected.count,
        h.x1 - h.x0,
        h.y1 - h.y0,
        h.x0,
        h.y0,
        h.tw,
        h.th,
        h.tx0,
        h.ty0,
        h.tiles_across,
        h.tiles_down
    );
    for (i, c) in h.components.iter().enumerate() {
        let _ = write!(
            o,
            "{}{{\"precision\":{},\"signed\":{},\"dx\":{},\"dy\":{}}}",
            if i > 0 { "," } else { "" },
            c.precision,
            c.signed,
            c.dx,
            c.dy
        );
    }
    o.push(']');
    if let Some((layers, levels, order, reversible, ht)) = coding_style(&selected.codestream) {
        let _ = write!(
            o,
            ",\"layers\":{layers},\"levels\":{levels},\"progression\":\"{}\",\"reversible\":{reversible},\"htj2k\":{ht}",
            progression_name(order)
        );
    }
    if let Some(info) = &selected.info {
        o.push_str(",\"jp2\":{\"boxes\":[");
        for (i, b) in info.header_boxes.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            json_str(&mut o, b);
        }
        o.push_str("],\"colorSpace\":");
        match info.color_space {
            Some(s) => {
                let _ = write!(o, "{s},\"colorSpaceName\":");
                json_str(&mut o, colour_space_label(s));
            }
            None => o.push_str("null"),
        }
        let _ = write!(o, ",\"icc\":{},\"channelDefinitions\":[", info.icc);
        for (i, d) in info.channel_definitions.iter().enumerate() {
            let _ = write!(
                o,
                "{}{{\"channel\":{},\"type\":{},\"association\":{}}}",
                if i > 0 { "," } else { "" },
                d.0,
                d.1,
                d.2
            );
        }
        o.push(']');
        if let Some(p) = &info.palette {
            let _ = write!(
                o,
                ",\"palette\":{{\"columns\":{},\"entries\":{}}}",
                p.columns.len(),
                p.entries.first().map_or(0, Vec::len)
            );
        }
        o.push('}');
    }
    o.push('}');
    Ok(o)
}

/// Interleaved samples to encode.
#[derive(Debug, Clone, Copy)]
pub enum Pixels<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
}

impl Pixels<'_> {
    fn len(&self) -> usize {
        match self {
            Pixels::U8(s) => s.len(),
            Pixels::U16(s) => s.len(),
        }
    }

    fn get(&self, i: usize) -> i32 {
        match self {
            Pixels::U8(s) => i32::from(s[i]),
            Pixels::U16(s) => i32::from(s[i]),
        }
    }
}

/// How to encode.
#[derive(Debug, Clone)]
pub struct EncodeOptions {
    /// Interleaved channels in the input; `None` from its length.
    pub channels: Option<usize>,
    /// Bits a sample; `None` 8 for bytes, 16 for 16-bit samples.
    pub bit_depth: Option<u32>,
    /// Keep an opacity channel (the second of two, the fourth of four); dropped otherwise.
    pub alpha: bool,
    /// The kept opacity channel's colours are premultiplied by it; straight otherwise. A JP2
    /// or JPH file says which.
    pub premultiplied: bool,
    /// Lossless (5-3), else 9-7 quantized by `step`.
    pub lossless: bool,
    /// The irreversible quantization step as a fraction of each component's range.
    pub step: Option<f32>,
    /// HTJ2K code-blocks.
    pub ht: bool,
    /// Wavelet decomposition levels.
    pub levels: Option<u8>,
    /// Quality layers by bits per pixel, rising.
    pub layers: Vec<f64>,
    /// Quality layers by PSNR in decibels, rising.
    pub psnr: Vec<f64>,
    /// A JP2 (JPH with `ht`) file; else a bare codestream.
    pub jp2: bool,
    pub progression: Progression,
    pub tile_size: Option<(u32, u32)>,
    /// Code-block size exponents.
    pub code_block: Option<(u8, u8)>,
    /// The colour transform over the first three components.
    pub mct: bool,
    pub comment: Option<String>,
    /// Part 1's code-block style, comma-separated names: bypass, reset, restart, causal,
    /// erterm, segmark.
    pub code_block_style: Option<String>,
    /// Part 2's arbitrary decomposition (DFS): each level's split, finest first (1 both ways,
    /// 2 across, 3 down); sets the levels.
    pub decomposition: Vec<u8>,
    /// Part 2's sub-level decompositions (ADS): each level's most sub-levels, then the
    /// sub-bands' splits.
    pub sub_levels: Option<engine::SubLevels>,
    /// The wavelet as a Part 2 arbitrary kernel (ATK): rev53, irv53 or irv97.
    pub kernel: Option<String>,
    /// An irreversible array-based component transform: its decoding matrix row by row, and
    /// offsets (empty: the level shifts).
    pub array_mct: Option<(Vec<f32>, Vec<f32>)>,
    /// Part 2's non-linear point transform: Amendment 3's binary complement (of signed
    /// components only; these are unsigned), or the gamma or table styles.
    pub nlt: Option<engine::NonLinearity>,
    /// With bypass, raw passes from an earlier bit-plane, 1 to 3 (Annex P).
    pub bypass_extension: u8,
    /// Part 2's variable DC offsets (DCO), one a channel, in place of the level shift.
    pub dc_offsets: Vec<i32>,
    /// A lossy coding's dead-zone adjustment, -1 to below 1 (Annex C).
    pub dead_zone: f32,
    /// Trellis coded quantization of a lossy coding (Annex D).
    pub tcq: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            channels: None,
            bit_depth: None,
            alpha: false,
            premultiplied: false,
            lossless: true,
            step: None,
            ht: false,
            levels: None,
            layers: Vec::new(),
            psnr: Vec::new(),
            jp2: true,
            progression: Progression::Lrcp,
            tile_size: None,
            code_block: None,
            mct: true,
            comment: None,
            code_block_style: None,
            decomposition: Vec::new(),
            sub_levels: None,
            kernel: None,
            array_mct: None,
            nlt: None,
            bypass_extension: 0,
            dc_offsets: Vec::new(),
            dead_zone: 0.0,
            tcq: false,
        }
    }
}

/// A progression order by name.
pub fn progression(name: &str) -> Result<Progression, String> {
    Ok(match name.to_ascii_uppercase().as_str() {
        "LRCP" => Progression::Lrcp,
        "RLCP" => Progression::Rlcp,
        "RPCL" => Progression::Rpcl,
        "PCRL" => Progression::Pcrl,
        "CPRL" => Progression::Cprl,
        _ => return Err(format!("unknown progression order {name}")),
    })
}

/// Encode interleaved `pixels`, `width` by `height`, as a JP2 or JPH file or a codestream.
pub fn encode(
    pixels: Pixels<'_>,
    width: u32,
    height: u32,
    options: &EncodeOptions,
) -> Result<Vec<u8>, String> {
    let n = width as usize * height as usize;
    if n == 0 {
        return Err("an empty image".into());
    }
    let channels = match options.channels {
        Some(c) => c,
        None if pixels.len().is_multiple_of(n) => pixels.len() / n,
        None => return Err("the samples are not a whole number of pixels".into()),
    };
    if channels == 0 || pixels.len() != n * channels {
        return Err(format!(
            "{} samples for {width}x{height} pixels of {channels} channels",
            pixels.len()
        ));
    }
    let top = match pixels {
        Pixels::U8(_) => 8,
        Pixels::U16(_) => 16,
    };
    let bits = options.bit_depth.unwrap_or(top);
    if bits == 0 || bits > top {
        return Err(format!("{bits} bits a sample in {top}-bit samples"));
    }
    let kept = if !options.alpha && (channels == 2 || channels == 4) {
        channels - 1
    } else {
        channels
    };
    let planes: Vec<Vec<i32>> = (0..kept)
        .map(|c| (0..n).map(|i| pixels.get(i * channels + c)).collect())
        .collect();
    let components: Vec<EncodeComponent<'_>> = planes
        .iter()
        .map(|samples| EncodeComponent {
            samples,
            precision: bits,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let mut params = EncodeParams {
        width,
        height,
        reversible: options.lossless,
        ht: options.ht,
        mct: options.mct && kept >= 3,
        jp2: options.jp2,
        progression: options.progression,
        tile_size: options.tile_size,
        layers: options.layers.clone(),
        layer_psnr: options.psnr.clone(),
        comment: options.comment.clone(),
        threads: 1,
        ..EncodeParams::default()
    };
    // A kept opacity channel, straight or premultiplied as the caller says.
    if options.jp2 && kept == channels && options.alpha && (channels == 2 || channels == 4) {
        params.jp2_boxes.channels = if options.premultiplied {
            engine::ChannelDefinitions::PremultipliedOpacity
        } else {
            engine::ChannelDefinitions::Opacity
        };
    }
    if let Some(step) = options.step {
        params.step = step;
    }
    if let Some(levels) = options.levels {
        params.levels = levels;
    }
    if let Some(cb) = options.code_block {
        params.code_block = cb;
    }
    if let Some(names) = &options.code_block_style {
        params.code_block_style = code_block_style(names)?;
    }
    if !options.decomposition.is_empty() {
        params.levels = u8::try_from(options.decomposition.len())
            .map_err(|_| "a decomposition of more than 255 levels".to_string())?;
        params.decomposition = options.decomposition.clone();
    }
    params.sub_levels = options.sub_levels.clone();
    if let Some(name) = &options.kernel {
        params.kernel = Some(match name.to_ascii_lowercase().as_str() {
            "rev53" => engine::Kernel::reversible_53(),
            "irv53" => engine::Kernel::irreversible_53(),
            "irv97" => engine::Kernel::irreversible_97(),
            other => return Err(format!("no kernel {other} (rev53, irv53, irv97)")),
        });
    }
    if let Some((matrix, offsets)) = &options.array_mct {
        let offsets = if offsets.is_empty() {
            vec![(1_u32 << (bits - 1)) as f32; kept]
        } else {
            offsets.clone()
        };
        params.array_mct = Some(engine::ArrayMct {
            matrix: matrix.clone(),
            offsets,
        });
    }
    params.nlt = options.nlt.clone();
    params.bypass_extension = options.bypass_extension;
    params.dc_offsets = options.dc_offsets.clone();
    params.dead_zone = options.dead_zone;
    params.tcq = options.tcq;
    engine::encode(&components, &params).map_err(|e| e.to_string())
}

/// Part 1's code-block style from its names, comma-separated.
pub fn code_block_style(names: &str) -> Result<u8, String> {
    let mut bits = 0;
    for name in names.split(',').map(str::trim) {
        bits |= match name.to_ascii_lowercase().as_str() {
            "" => 0,
            "bypass" => 0x01,
            "reset" => 0x02,
            "restart" => 0x04,
            "causal" => 0x08,
            "erterm" => 0x10,
            "segmark" => 0x20,
            other => {
                return Err(format!(
                    "no code-block style {other} (bypass, reset, restart, causal, erterm, \
                     segmark)"
                ));
            }
        };
    }
    Ok(bits)
}

/// A pixel format by name (Table M.35bis): int, mantissa, exponent, fixed:<n>, float:<n>,
/// half or single.
pub fn pixel_format(name: &str) -> Result<engine::PixelFormat, String> {
    let bits = |n: &str| -> Result<u16, String> {
        n.parse()
            .ok()
            .filter(|&b: &u16| b < 0x1000)
            .ok_or_else(|| format!("`{n}` is not 0 to 4095 bits"))
    };
    Ok(match name.to_ascii_lowercase().as_str() {
        "int" | "integer" => engine::PixelFormat::Integer,
        "mantissa" => engine::PixelFormat::Mantissa,
        "exponent" => engine::PixelFormat::Exponent,
        "half" => engine::PixelFormat::Float { mantissa_bits: 10 },
        "single" => engine::PixelFormat::Float { mantissa_bits: 23 },
        other => match other.split_once(':') {
            Some(("fixed", n)) => engine::PixelFormat::Fixed {
                fraction_bits: bits(n)?,
            },
            Some(("float", n)) => engine::PixelFormat::Float {
                mantissa_bits: bits(n)?,
            },
            _ => {
                return Err(format!(
                    "pixel format {name:?} is not int, mantissa, exponent, fixed:<n>, \
                     float:<n>, half or single"
                ));
            }
        },
    })
}

/// A JPX file of `codestreams` by `params` (layers, composition, extensions).
pub fn jpx_write(codestreams: &[&[u8]], params: &engine::JpxParams) -> Result<Vec<u8>, String> {
    engine::jpx_file(codestreams, params).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32, c: usize) -> Vec<u8> {
        (0..w as usize * h as usize * c)
            .map(|i| ((i * 7 + i / 13) % 256) as u8)
            .collect()
    }

    #[test]
    fn lossless_round_trip_rgb_jp2() {
        let px = gradient(37, 21, 3);
        let file = encode(Pixels::U8(&px), 37, 21, &EncodeOptions::default()).unwrap();
        assert_eq!(kind(&file).unwrap(), Kind::Jp2);
        let image = decode(&file, &DecodeOptions::default()).unwrap();
        assert_eq!((image.width, image.height, image.channels), (37, 21, 3));
        assert_eq!(image.bit_depth(), 8);
        assert_eq!(image.samples, Samples::U8(px.clone()));
        let rgba = to_rgba8(&image);
        assert_eq!(&rgba[..4], &[px[0], px[1], px[2], 255]);
    }

    #[test]
    fn part2_options_round_trip() {
        let px = gradient(37, 21, 3);
        let lossless = [
            EncodeOptions {
                code_block_style: Some("reset,causal".into()),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                decomposition: vec![1, 2, 3],
                kernel: Some("rev53".into()),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                sub_levels: Some(engine::SubLevels {
                    most: vec![3, 1],
                    splits: vec![3, 2, 0, 3, 0, 0, 2, 0, 3],
                }),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                code_block_style: Some("bypass".into()),
                bypass_extension: 3,
                nlt: Some(engine::NonLinearity::BinaryComplement),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                dc_offsets: vec![100, 128, 90],
                ..EncodeOptions::default()
            },
        ];
        for o in &lossless {
            let file = encode(Pixels::U8(&px), 37, 21, o).unwrap();
            let image = decode(&file, &DecodeOptions::default()).unwrap();
            assert_eq!(image.samples, Samples::U8(px.clone()), "{o:?}");
        }
        // The array transform, lossy, its offsets the level shifts.
        let o = EncodeOptions {
            lossless: false,
            mct: false,
            step: Some(1.0 / 1024.0),
            array_mct: Some((
                vec![1.0, 0.0, 0.0, 0.25, 1.0, 0.0, 0.0, 0.0, 1.0],
                Vec::new(),
            )),
            ..EncodeOptions::default()
        };
        let file = encode(Pixels::U8(&px), 37, 21, &o).unwrap();
        let Samples::U8(back) = decode(&file, &DecodeOptions::default()).unwrap().samples else {
            panic!("8-bit samples");
        };
        assert!(back.iter().zip(&px).all(|(a, b)| a.abs_diff(*b) <= 3));
        // A dead-zone adjustment, lossy.
        let o = EncodeOptions {
            lossless: false,
            step: Some(1.0 / 1024.0),
            dead_zone: -0.25,
            ..EncodeOptions::default()
        };
        let file = encode(Pixels::U8(&px), 37, 21, &o).unwrap();
        let Samples::U8(back) = decode(&file, &DecodeOptions::default()).unwrap().samples else {
            panic!("8-bit samples");
        };
        assert!(back.iter().zip(&px).all(|(a, b)| a.abs_diff(*b) <= 4));
        // Trellis coded quantization, and a gamma-style NLT.
        for o in [
            EncodeOptions {
                lossless: false,
                step: Some(1.0 / 1024.0),
                tcq: true,
                ..EncodeOptions::default()
            },
            EncodeOptions {
                nlt: Some(engine::NonLinearity::Gamma {
                    e: 0.45,
                    s: 4.5,
                    t: 0.081,
                    a: 1.099,
                    b: 0.099,
                }),
                ..EncodeOptions::default()
            },
        ] {
            let file = encode(Pixels::U8(&px), 37, 21, &o).unwrap();
            let Samples::U8(back) = decode(&file, &DecodeOptions::default()).unwrap().samples
            else {
                panic!("8-bit samples");
            };
            assert!(
                back.iter().zip(&px).all(|(a, b)| a.abs_diff(*b) <= 4),
                "{o:?}"
            );
        }
        // Refused: unknown names, an extension without bypass.
        for o in [
            EncodeOptions {
                code_block_style: Some("fast".into()),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                kernel: Some("haar".into()),
                ..EncodeOptions::default()
            },
            EncodeOptions {
                bypass_extension: 1,
                ..EncodeOptions::default()
            },
        ] {
            assert!(encode(Pixels::U8(&px), 37, 21, &o).is_err(), "{o:?}");
        }
    }

    #[test]
    fn mj2_fields_are_woven() {
        let (w, h) = (12, 9);
        let px = gradient(w, h, 1);
        let rows = |parity: usize| -> Vec<u8> {
            px.chunks(w as usize)
                .skip(parity)
                .step_by(2)
                .flatten()
                .copied()
                .collect()
        };
        let options = EncodeOptions {
            jp2: false,
            ..EncodeOptions::default()
        };
        let top = encode(Pixels::U8(&rows(0)), w, 5, &options).unwrap();
        let bottom = encode(Pixels::U8(&rows(1)), w, 4, &options).unwrap();
        let track = engine::Mj2VideoTrack::interlaced(
            &[(&bottom[..], &top[..])],
            engine::Mj2Params::default(),
            false,
        );
        let file = engine::mj2_movie(&[track], &[]).unwrap();
        let image = decode(&file, &DecodeOptions::default()).unwrap();
        assert_eq!((image.width, image.height), (w, h));
        assert_eq!(image.samples, Samples::U8(px.clone()));
        let one = |field| DecodeOptions {
            field: Some(field),
            ..DecodeOptions::default()
        };
        assert_eq!(
            decode(&file, &one(1)).unwrap().samples,
            Samples::U8(rows(1))
        );
        assert_eq!(
            decode(&file, &one(2)).unwrap().samples,
            Samples::U8(rows(0))
        );
        let area = DecodeOptions {
            area: Some((0, 0, 4, 4)),
            ..DecodeOptions::default()
        };
        assert!(decode(&file, &area).is_err());
    }

    #[test]
    fn rgba_drops_or_keeps_alpha() {
        let px = gradient(16, 9, 4);
        let file = encode(Pixels::U8(&px), 16, 9, &EncodeOptions::default()).unwrap();
        assert_eq!(
            decode(&file, &DecodeOptions::default()).unwrap().channels,
            3
        );
        let options = EncodeOptions {
            alpha: true,
            jp2: false,
            ..EncodeOptions::default()
        };
        let cs = encode(Pixels::U8(&px), 16, 9, &options).unwrap();
        assert_eq!(kind(&cs).unwrap(), Kind::Codestream);
        let image = decode(&cs, &DecodeOptions::default()).unwrap();
        assert_eq!(image.alpha, Some(3));
        assert_eq!(image.samples, Samples::U8(px.clone()));
        assert_eq!(to_rgba8(&image), px);
    }

    #[test]
    fn kept_alpha_is_defined_in_the_file() {
        let px = gradient(16, 9, 4);
        for (premultiplied, kind) in [(false, 1), (true, 2)] {
            let options = EncodeOptions {
                alpha: true,
                premultiplied,
                ..EncodeOptions::default()
            };
            let file = encode(Pixels::U8(&px), 16, 9, &options).unwrap();
            let (_, info) = engine::codestream_of(&file).unwrap();
            let defs = info.unwrap().channel_definitions;
            assert_eq!(defs, vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, kind, 0)]);
            let image = decode(&file, &DecodeOptions::default()).unwrap();
            assert_eq!(image.alpha, Some(3));
        }
    }

    #[test]
    fn ht_sixteen_bit_grey_and_info() {
        let px: Vec<u16> = (0..40 * 30).map(|i| (i * 37 % 4096) as u16).collect();
        let options = EncodeOptions {
            ht: true,
            bit_depth: Some(12),
            levels: Some(3),
            ..EncodeOptions::default()
        };
        let file = encode(Pixels::U16(&px), 40, 30, &options).unwrap();
        assert_eq!(kind(&file).unwrap(), Kind::Jph);
        let image = decode(&file, &DecodeOptions::default()).unwrap();
        assert_eq!(image.precisions, vec![12]);
        assert_eq!(image.samples, Samples::U16(px));
        let info = info_json(&file, None).unwrap();
        assert!(info.starts_with("{\"kind\":\"JPH\""), "{info}");
        assert!(info.contains("\"levels\":3"), "{info}");
        assert!(info.contains("\"htj2k\":true"), "{info}");
        assert!(info.contains("\"width\":40,\"height\":30"), "{info}");
    }

    #[test]
    fn reduce_layers_and_limits() {
        let px = gradient(64, 48, 3);
        let options = EncodeOptions {
            lossless: false,
            layers: vec![0.5, 2.0],
            ..EncodeOptions::default()
        };
        let file = encode(Pixels::U8(&px), 64, 48, &options).unwrap();
        assert!(info_json(&file, None).unwrap().contains("\"layers\":2"));
        let half = DecodeOptions {
            reduce: 1,
            layers: Some(1),
            ..DecodeOptions::default()
        };
        let image = decode(&file, &half).unwrap();
        assert_eq!((image.width, image.height), (32, 24));
        let small = DecodeOptions {
            max_samples: Some(100),
            ..DecodeOptions::default()
        };
        assert!(decode(&file, &small).unwrap_err().contains("limit"));
    }

    #[test]
    fn errors_are_messages() {
        assert!(decode(b"not an image", &DecodeOptions::default()).is_err());
        let px = gradient(4, 4, 3);
        assert!(encode(Pixels::U8(&px[..47]), 4, 4, &EncodeOptions::default()).is_err());
        assert!(progression("XYZW").is_err());
    }

    #[test]
    fn subsampled_planes_are_repeated() {
        let planes = vec![
            Plane {
                component: 0,
                width: 4,
                height: 2,
                x0: 0,
                y0: 0,
                precision: 8,
                signed: false,
                data: (0..8).collect(),
            },
            Plane {
                component: 1,
                width: 2,
                height: 1,
                x0: 0,
                y0: 0,
                precision: 8,
                signed: false,
                data: vec![100, 200],
            },
        ];
        let image = interleave(&planes, &[(1, 1), (2, 2)], None, None);
        let Samples::U8(s) = image.samples else {
            panic!("8-bit samples")
        };
        let second: Vec<u8> = s.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(second, vec![100, 100, 200, 200, 100, 100, 200, 200]);
    }

    #[test]
    fn signed_to_eight_bits() {
        assert_eq!(to_8(-128, 8, true), 0);
        assert_eq!(to_8(127, 8, true), 255);
        assert_eq!(to_8(4095, 12, false), 255);
        assert_eq!(to_8(1, 1, false), 255);
    }

    #[test]
    fn jpx_files_are_written() {
        let one = |v: u8| {
            let flat = vec![v; 64];
            encode(
                Pixels::U8(&flat),
                8,
                8,
                &EncodeOptions {
                    channels: Some(1),
                    jp2: false,
                    ..EncodeOptions::default()
                },
            )
            .unwrap()
        };
        let streams = [one(1), one(10), one(11)];
        let refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
        let params = engine::JpxParams {
            layers: vec![engine::JpxLayerParams {
                pixel_formats: vec![pixel_format("fixed:4").unwrap()],
                ..Default::default()
            }],
            composition: Some(engine::Composition {
                width: 8,
                height: 8,
                loops: 0,
                sets: vec![engine::InstructionSet {
                    tick: 10,
                    instructions: vec![engine::Instruction {
                        life: Some(engine::Life {
                            ticks: 1,
                            persist: true,
                            next_use: 0,
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
            }),
            extensions: vec![engine::JpxExtensionParams {
                repeat: 2,
                codestreams: 1,
                groups: vec![engine::JpxGroupParams {
                    layers: vec![engine::JpxLayerParams::default()],
                    sets: vec![engine::InstructionSet {
                        repeat: engine::InstructionSet::FOREVER,
                        tick: 10,
                        instructions: vec![engine::Instruction {
                            life: Some(engine::Life {
                                ticks: 2,
                                persist: false,
                                next_use: 0,
                            }),
                            ..Default::default()
                        }],
                    }],
                }],
                life_start_ms: Some(10),
            }],
            multiple_codestreams: true,
            ..Default::default()
        };
        let file = jpx_write(&refs, &params).unwrap();
        assert_eq!(kind(&file).unwrap(), Kind::Jpx);
        let scene = engine::jpx_scene(&file).unwrap();
        assert_eq!(scene.layers.len(), 3);
        assert_eq!(scene.extensions[0].threads[0].layers, vec![1, 2]);
        assert!(file.windows(4).any(|w| w == b"j2cx"));
        assert!(pixel_format("octal").is_err());
        assert_eq!(
            pixel_format("half").unwrap(),
            engine::PixelFormat::Float { mantissa_bits: 10 }
        );
    }
}
