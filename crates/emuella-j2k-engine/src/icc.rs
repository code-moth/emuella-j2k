// SPDX-License-Identifier: Apache-2.0
//! ICC colour profiles, as a JP2, JPH or JPX file's `colr` box carries them (method 2, the
//! restricted profiles, and method 3, any), and a colour engine that takes decoded samples
//! through one to sRGB, linear sRGB or the profile connection space's XYZ.
//!
//! Written from the ICC's specifications, ICC.1:2001-04 for version 2 profiles and ICC.1:2010
//! (version 4.3) with ICC.1:2022 (version 4.4) for version 4: the header, the tag table, and the
//! tags a profile needs to take device colour to the connection space —
//!
//! - the matrix and tone-curve model: `rXYZ`, `gXYZ`, `bXYZ` with `rTRC`, `gTRC`, `bTRC` for
//!   RGB, `kTRC` for gray, each curve a `curv` (identity, gamma or table) or a `para` (all five
//!   function types);
//! - the lookup-table model: `A2B0`, `A2B1`, `A2B2` as `lut8` (`mft1`), `lut16` (`mft2`) or
//!   `lutAtoB` (`mAB `) with any of its A curves, colour lookup table, M curves, matrix and B
//!   curves, for any number of input channels up to 15 (gray, RGB, CMYK, Lab, n-colour);
//! - a connection space in XYZ or CIELAB (the version 2 and version 4 encodings), and `wtpt`
//!   for absolute colorimetry.
//!
//! The connection space's D50 is taken to sRGB's D65 by the Bradford transform. Rendering
//! intents pick the table the profile holds for them (`A2B0` perceptual, `A2B1` colorimetric,
//! `A2B2` saturation, `A2B0` where the one asked for is absent), and the matrix model where it
//! holds none; absolute colorimetry scales the media-relative result by the media white point.
//!
//! Black-point compensation (Adobe's, as ISO 18619 standardizes it) maps the source profile's
//! black point to sRGB's black, scaling the connection space's XYZ linearly between black and
//! the D50 white; by default for the perceptual and saturation intents, as littleCMS applies it
//! towards its version 4 sRGB, and on request for relative colorimetry. See [`Bpc`] and
//! [`black_point`].
//!
//! Not done: the version 4.4 floating-point tags (`D2Bx`, `mpet`), and output to another
//! profile (`B2Ax`); sRGB is the output's only profile.
//!
//! Hostile profiles are refused, not followed: every tag lies inside the profile, a table's
//! size is bounded by the bytes that hold it, and a lookup table has at most 2^24 entries.

use crate::{Error, Plane, Result};

/// The profile connection space's illuminant, D50, in XYZ.
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];

/// The most entries a colour lookup table may hold.
const MOST_CLUT: usize = 1 << 24;

/// The most channels a profile's colour space may have.
const MOST_CHANNELS: usize = 15;

/// A profile's data colour space (header bytes 16 to 19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IccColorSpace {
    /// `GRAY`: one channel.
    Gray,
    /// `RGB `: three channels.
    Rgb,
    /// `CMYK`: four channels.
    Cmyk,
    /// `Lab `: CIELAB.
    Lab,
    /// `XYZ `: CIEXYZ.
    Xyz,
    /// Any other: its signature and how many channels it has.
    Other {
        /// The header's signature.
        signature: [u8; 4],
        /// Its channels.
        channels: usize,
    },
}

impl IccColorSpace {
    fn from_signature(s: [u8; 4]) -> Result<Self> {
        Ok(match &s {
            b"GRAY" => Self::Gray,
            b"RGB " => Self::Rgb,
            b"CMYK" => Self::Cmyk,
            b"Lab " => Self::Lab,
            b"XYZ " => Self::Xyz,
            b"Luv " | b"YCbr" | b"Yxy " | b"HSV " | b"HLS " | b"CMY " => Self::Other {
                signature: s,
                channels: 3,
            },
            [n @ b'2'..=b'9', b'C', b'L', b'R'] => Self::Other {
                signature: s,
                channels: usize::from(n - b'0'),
            },
            [n @ b'A'..=b'F', b'C', b'L', b'R'] => Self::Other {
                signature: s,
                channels: usize::from(n - b'A') + 10,
            },
            _ => {
                return Err(Error::Unsupported(format!(
                    "ICC colour space {}",
                    String::from_utf8_lossy(&s)
                )));
            }
        })
    }

    /// Its channels.
    pub fn channels(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb | Self::Lab | Self::Xyz => 3,
            Self::Cmyk => 4,
            Self::Other { channels, .. } => channels,
        }
    }
}

/// A profile's connection space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IccPcs {
    /// CIEXYZ.
    Xyz,
    /// CIELAB.
    Lab,
}

/// A rendering intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Intent {
    /// Perceptual (0).
    Perceptual,
    /// Media-relative colorimetric (1).
    #[default]
    RelativeColorimetric,
    /// Saturation (2).
    Saturation,
    /// ICC-absolute colorimetric (3).
    AbsoluteColorimetric,
}

impl Intent {
    /// The intent a header's or a caller's number names, 0 to 3.
    pub fn from_number(n: u32) -> Option<Self> {
        Some(match n {
            0 => Self::Perceptual,
            1 => Self::RelativeColorimetric,
            2 => Self::Saturation,
            3 => Self::AbsoluteColorimetric,
            _ => return None,
        })
    }
}

/// Black-point compensation: whether a transform maps the source profile's black point (see
/// [`black_point`]) to the output's black. Never with absolute colorimetry, nor towards
/// [`IccOutput::XyzD50`], the connection space itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bpc {
    /// For the perceptual and saturation intents, not for relative colorimetry: as littleCMS
    /// does towards a version 4 sRGB.
    #[default]
    Auto,
    /// For the perceptual, saturation and relative colorimetric intents.
    On,
    /// Never.
    Off,
}

impl Bpc {
    /// Whether it applies to `intent` towards `output`.
    pub fn applies(self, intent: Intent, output: IccOutput) -> bool {
        output != IccOutput::XyzD50
            && match (self, intent) {
                (_, Intent::AbsoluteColorimetric) | (Self::Off, _) => false,
                (Self::On, _) => true,
                (Self::Auto, i) => i != Intent::RelativeColorimetric,
            }
    }
}

/// The perceptual reference medium's black (ICC.1:2010, 6.2.4.3): the black of a version 4
/// profile's perceptual and saturation tables, in D50 XYZ.
pub const PERCEPTUAL_BLACK: [f64; 3] = [0.00336, 0.003_473_1, 0.00287];

/// The black point `profile` maps device colour to for `intent`, as black-point compensation
/// takes it, in the connection space's media-relative D50 XYZ:
///
/// - a version 4 profile's perceptual or saturation table: the perceptual reference medium's
///   black, [`PERCEPTUAL_BLACK`], to which such tables are made;
/// - a version 2 profile's relative colorimetry where it states its media black point
///   (`bkpt`): a neutral of that point's media-relative lightness;
/// - otherwise its darkest colorant (black for gray and RGB, every ink full for CMYK and
///   other ink spaces) through the intent's own transform, as it comes.
///
/// A black of no lightness, or lighter than L* 50, is none.
///
/// Lab and XYZ data have a black of zero; so does absolute colorimetry, which is never
/// compensated.
pub fn black_point(profile: &IccProfile, intent: Intent) -> Result<[f64; 3]> {
    let none = [0.0; 3];
    if intent == Intent::AbsoluteColorimetric {
        return Ok(none);
    }
    let perceptual = matches!(intent, Intent::Perceptual | Intent::Saturation);
    if profile.version.0 >= 4 && perceptual && profile.a2b(intent).is_some() {
        return Ok(PERCEPTUAL_BLACK);
    }
    if matches!(profile.color_space, IccColorSpace::Lab | IccColorSpace::Xyz) {
        return Ok(none);
    }
    let black = if let (true, Some(t)) = (
        profile.version.0 < 4 && intent == Intent::RelativeColorimetric,
        profile.tag(b"bkpt"),
    ) {
        // A neutral of its media-relative lightness.
        let y = xyz(t)?[1] / profile.media_white[1];
        D50.map(|w| w * y)
    } else {
        let full = !matches!(
            profile.color_space,
            IccColorSpace::Gray | IccColorSpace::Rgb
        );
        let device = vec![if full { 1.0 } else { 0.0 }; profile.channels()];
        let t = IccTransform::with_bpc(profile, intent, IccOutput::XyzD50, Bpc::Off)?;
        let mut out = [0.0_f32; 3];
        t.transform(&device, &mut out);
        out.map(f64::from)
    };
    // Darker than the white, no lighter than L* 50 (Y 0.1842), and with some lightness: else
    // no black to compensate.
    let fits = black[1] > 0.0
        && black[1] <= 0.184_19
        && (0..3).all(|c| (0.0..D50[c] * 0.5).contains(&black[c]));
    Ok(if fits { black } else { none })
}

/// What a transform delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IccOutput {
    /// sRGB (IEC 61966-2-1), its transfer curve applied, 0 to 1: three channels, or one (gray
    /// with sRGB's curve) from a gray profile.
    #[default]
    Srgb,
    /// sRGB's primaries and white with a linear transfer, 0 to 1: three channels, or one from a
    /// gray profile.
    LinearSrgb,
    /// The connection space's CIEXYZ, D50 relative to a white of Y = 1: three channels.
    XyzD50,
}

/// A parsed ICC profile.
#[derive(Debug, Clone)]
pub struct IccProfile {
    /// The major and minor version (header byte 8, and byte 9's high nibble).
    pub version: (u8, u8),
    /// The profile/device class: `scnr`, `mntr`, `prtr`, `spac`, `abst`, ...
    pub class: [u8; 4],
    /// The data colour space.
    pub color_space: IccColorSpace,
    /// The connection space.
    pub pcs: IccPcs,
    /// The header's rendering intent.
    pub rendering_intent: u32,
    /// The media white point (`wtpt`), D50 where the profile has none.
    pub media_white: [f64; 3],
    /// The chromatic adaptation matrix (`chad`), row by row, where the profile has one.
    pub chromatic_adaptation: Option<[f64; 9]>,
    bytes: Vec<u8>,
    tags: Vec<([u8; 4], usize, usize)>,
}

fn short(what: &str) -> Error {
    Error::Corrupt(format!("ICC profile: {what} is cut short"))
}

fn get(b: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    at.checked_add(n)
        .and_then(|end| b.get(at..end))
        .ok_or_else(|| short("a tag"))
}

fn be16(b: &[u8], at: usize) -> Result<u16> {
    let s = get(b, at, 2)?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> Result<u32> {
    let s = get(b, at, 4)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// An s15Fixed16Number.
fn s15(b: &[u8], at: usize) -> Result<f64> {
    Ok(f64::from(be32(b, at)? as i32) / 65536.0)
}

fn sig(b: &[u8], at: usize) -> Result<[u8; 4]> {
    let s = get(b, at, 4)?;
    Ok([s[0], s[1], s[2], s[3]])
}

impl IccProfile {
    /// Parses `bytes`: the header and the tag table, and the tags every transform reads.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 132 {
            return Err(short("the header"));
        }
        let declared = be32(bytes, 0)? as usize;
        if declared < 132 || declared > bytes.len() {
            return Err(Error::Corrupt(format!(
                "ICC profile of {declared} bytes in {}",
                bytes.len()
            )));
        }
        let bytes = &bytes[..declared];
        if &bytes[36..40] != b"acsp" {
            return Err(Error::Corrupt("ICC profile without its signature".into()));
        }
        let color_space = IccColorSpace::from_signature(sig(bytes, 16)?)?;
        if color_space.channels() > MOST_CHANNELS {
            return Err(Error::Unsupported(
                "an ICC colour space past 15 channels".into(),
            ));
        }
        let pcs = match &sig(bytes, 20)? {
            b"XYZ " => IccPcs::Xyz,
            b"Lab " => IccPcs::Lab,
            other => {
                return Err(Error::Unsupported(format!(
                    "ICC connection space {}",
                    String::from_utf8_lossy(other)
                )));
            }
        };
        let count = be32(bytes, 128)? as usize;
        if count > (declared - 132) / 12 {
            return Err(short("the tag table"));
        }
        let mut tags = Vec::with_capacity(count);
        for k in 0..count {
            let at = 132 + 12 * k;
            let (offset, size) = (be32(bytes, at + 4)? as usize, be32(bytes, at + 8)? as usize);
            if offset.checked_add(size).is_none_or(|end| end > declared) {
                return Err(Error::Corrupt(format!(
                    "ICC tag {} lies past the profile",
                    String::from_utf8_lossy(&bytes[at..at + 4])
                )));
            }
            tags.push((sig(bytes, at)?, offset, size));
        }
        let mut profile = Self {
            version: (bytes[8], bytes[9] >> 4),
            class: sig(bytes, 12)?,
            color_space,
            pcs,
            rendering_intent: be32(bytes, 64)?,
            media_white: D50,
            chromatic_adaptation: None,
            bytes: bytes.to_vec(),
            tags,
        };
        if let Some(t) = profile.tag(b"wtpt") {
            profile.media_white = xyz(t)?;
        }
        if let Some(t) = profile.tag(b"chad") {
            if !t.starts_with(b"sf32") {
                return Err(Error::Corrupt("ICC chad is not an s15Fixed16 array".into()));
            }
            let mut m = [0.0; 9];
            for (i, v) in m.iter_mut().enumerate() {
                *v = s15(t, 8 + 4 * i)?;
            }
            profile.chromatic_adaptation = Some(m);
        }
        Ok(profile)
    }

    /// The bytes of tag `signature`, where the profile has it.
    pub fn tag(&self, signature: &[u8; 4]) -> Option<&[u8]> {
        self.tags
            .iter()
            .find(|t| &t.0 == signature)
            .map(|&(_, at, n)| &self.bytes[at..at + n])
    }

    /// The tags' signatures, in the table's order.
    pub fn tag_signatures(&self) -> impl Iterator<Item = [u8; 4]> + '_ {
        self.tags.iter().map(|t| t.0)
    }

    /// The profile's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Its colour space's channels.
    pub fn channels(&self) -> usize {
        self.color_space.channels()
    }

    /// Whether it holds the matrix and tone-curve model for its colour space.
    pub fn is_matrix_shaper(&self) -> bool {
        match self.color_space {
            IccColorSpace::Gray => self.tag(b"kTRC").is_some(),
            IccColorSpace::Rgb => [b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC"]
                .iter()
                .all(|s| self.tag(s).is_some()),
            _ => false,
        }
    }

    /// The profile description (`desc`): a version 2 text description's ASCII, or a version 4
    /// multi-localized Unicode's first record.
    pub fn description(&self) -> Option<String> {
        let t = self.tag(b"desc")?;
        match t.get(..4)? {
            b"desc" => {
                let n = be32(t, 8).ok()? as usize;
                let s = get(t, 12, n).ok()?;
                let s = s.split(|&c| c == 0).next().unwrap_or(s);
                Some(String::from_utf8_lossy(s).into_owned())
            }
            b"mluc" => {
                if be32(t, 8).ok()? == 0 {
                    return None;
                }
                let n = be32(t, 20).ok()? as usize;
                let at = be32(t, 24).ok()? as usize;
                let s = get(t, at, n & !1).ok()?;
                let units: Vec<u16> = s
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Some(
                    String::from_utf16_lossy(&units)
                        .trim_end_matches('\0')
                        .into(),
                )
            }
            b"text" => {
                let s = t.get(8..)?;
                let s = s.split(|&c| c == 0).next().unwrap_or(s);
                Some(String::from_utf8_lossy(s).into_owned())
            }
            _ => None,
        }
    }

    /// The tag holding the device-to-connection-space table for `intent`, where there is one.
    fn a2b(&self, intent: Intent) -> Option<&[u8]> {
        let first: &[u8; 4] = match intent {
            Intent::Perceptual => b"A2B0",
            Intent::RelativeColorimetric | Intent::AbsoluteColorimetric => b"A2B1",
            Intent::Saturation => b"A2B2",
        };
        self.tag(first).or_else(|| self.tag(b"A2B0"))
    }
}

fn xyz(t: &[u8]) -> Result<[f64; 3]> {
    if !t.starts_with(b"XYZ ") {
        return Err(Error::Corrupt("an ICC XYZ tag of another type".into()));
    }
    Ok([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
}

// --- Curves, tables and the pipeline ----------------------------------------------------------

/// `x` held to 0 to 1, NaN taken as 0.
fn unit(x: f32) -> f32 {
    if x > 0.0 { x.min(1.0) } else { 0.0 }
}

/// A tone curve over 0 to 1.
#[derive(Debug, Clone)]
enum Curve {
    Identity,
    Gamma(f32),
    /// Evenly spaced samples, at least two.
    Table(Vec<f32>),
    /// A parametric curve: its function type and (g, a, b, c, d, e, f).
    Para(u16, [f32; 7]),
}

fn power(base: f32, g: f32) -> f32 {
    if base > 0.0 { base.powf(g) } else { 0.0 }
}

impl Curve {
    fn eval(&self, x: f32) -> f32 {
        let x = unit(x);
        let y = match self {
            Self::Identity => x,
            Self::Gamma(g) => power(x, *g),
            Self::Table(t) => {
                let p = x * (t.len() - 1) as f32;
                let i = (p as usize).min(t.len() - 2);
                let f = p - i as f32;
                t[i] + (t[i + 1] - t[i]) * f
            }
            Self::Para(kind, [g, a, b, c, d, e, f]) => {
                let at = if *a != 0.0 { -b / a } else { f32::NEG_INFINITY };
                match kind {
                    0 => power(x, *g),
                    1 if x >= at => power(a * x + b, *g),
                    1 => 0.0,
                    2 if x >= at => power(a * x + b, *g) + c,
                    2 => *c,
                    3 if x >= *d => power(a * x + b, *g),
                    3 => c * x,
                    _ if x >= *d => power(a * x + b, *g) + e,
                    _ => c * x + f,
                }
            }
        };
        if y.is_finite() { y } else { 0.0 }
    }

    fn is_identity(&self) -> bool {
        matches!(self, Self::Identity)
    }
}

/// A `curv` or `para` at the start of `b`, and the bytes it takes.
fn curve(b: &[u8]) -> Result<(Curve, usize)> {
    match &sig(b, 0)? {
        b"curv" => {
            let n = be32(b, 8)? as usize;
            match n {
                0 => Ok((Curve::Identity, 12)),
                1 => Ok((Curve::Gamma(f32::from(be16(b, 12)?) / 256.0), 14)),
                n => {
                    let raw = get(b, 12, n.checked_mul(2).ok_or_else(|| short("a curve"))?)?;
                    let t = raw
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| f32::from(u16::from_be_bytes([c[0], c[1]])) / 65535.0)
                        .collect();
                    Ok((Curve::Table(t), 12 + 2 * n))
                }
            }
        }
        b"para" => {
            let kind = be16(b, 8)?;
            let count = match kind {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => {
                    return Err(Error::Unsupported(format!(
                        "ICC parametric curve type {kind}"
                    )));
                }
            };
            let mut p = [0.0; 7];
            for (i, v) in p.iter_mut().take(count).enumerate() {
                *v = s15(b, 12 + 4 * i)? as f32;
            }
            Ok((Curve::Para(kind, p), 12 + 4 * count))
        }
        other => Err(Error::Corrupt(format!(
            "an ICC curve of type {}",
            String::from_utf8_lossy(other)
        ))),
    }
}

/// `n` curves one after another from `at` in `b`, each starting on a four-byte boundary.
fn curves(b: &[u8], mut at: usize, n: usize) -> Result<Vec<Curve>> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let (c, len) = curve(b.get(at..).ok_or_else(|| short("a curve"))?)?;
        out.push(c);
        at = at
            .checked_add(len.next_multiple_of(4))
            .ok_or_else(|| short("a curve"))?;
    }
    Ok(out)
}

/// An affine map of `cols` channels to `rows`.
#[derive(Debug, Clone)]
struct Matrix {
    rows: usize,
    cols: usize,
    m: Vec<f32>,
    offset: Vec<f32>,
}

impl Matrix {
    fn new(rows: usize, cols: usize, m: &[f64], offset: &[f64]) -> Self {
        Self {
            rows,
            cols,
            m: m.iter().map(|&v| v as f32).collect(),
            offset: offset.iter().map(|&v| v as f32).collect(),
        }
    }

    /// `self` after `first`.
    fn after(&self, first: &Self) -> Self {
        let (rows, cols) = (self.rows, first.cols);
        let mut m = vec![0.0; rows * cols];
        let mut offset = self.offset.clone();
        for r in 0..rows {
            for k in 0..self.cols {
                let s = self.m[r * self.cols + k];
                for c in 0..cols {
                    m[r * cols + c] += s * first.m[k * cols + c];
                }
                offset[r] += s * first.offset[k];
            }
        }
        Self {
            rows,
            cols,
            m,
            offset,
        }
    }
}

/// A colour lookup table: `grid` points along each input, the first input varying slowest.
#[derive(Debug, Clone)]
struct Clut {
    outputs: usize,
    grid: Vec<usize>,
    strides: Vec<usize>,
    data: Vec<f32>,
}

impl Clut {
    /// The table in `b` of `grid` points an input, `outputs` values a point, `bytes` (1 or 2)
    /// a value.
    fn read(b: &[u8], grid: Vec<usize>, outputs: usize, bytes: usize) -> Result<Self> {
        if grid.contains(&0) {
            return Err(Error::Corrupt(
                "an ICC lookup table with no grid points".into(),
            ));
        }
        let mut strides = vec![0; grid.len()];
        let mut n = outputs;
        for (s, &g) in strides.iter_mut().zip(&grid).rev() {
            *s = n;
            n = n
                .checked_mul(g)
                .filter(|&n| n <= MOST_CLUT)
                .ok_or_else(|| Error::Limit("an ICC lookup table past 2^24 entries".into()))?;
        }
        let raw = get(b, 0, n * bytes)?;
        let data = match bytes {
            1 => raw.iter().map(|&v| f32::from(v) / 255.0).collect(),
            _ => raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(u16::from_be_bytes([c[0], c[1]])) / 65535.0)
                .collect(),
        };
        Ok(Self {
            outputs,
            grid,
            strides,
            data,
        })
    }

    fn inputs(&self) -> usize {
        self.grid.len()
    }

    /// `input`'s values, interpolated: tetrahedrally over the last three inputs and linearly
    /// over any before them, or multilinearly over fewer than three.
    fn eval(&self, input: &[f32], out: &mut [f32]) {
        let n = self.inputs();
        let mut base = 0;
        let mut frac = [0.0_f32; MOST_CHANNELS];
        let mut step = [0_usize; MOST_CHANNELS];
        for i in 0..n {
            let g = self.grid[i];
            if g < 2 {
                continue;
            }
            let p = unit(input[i]) * (g - 1) as f32;
            let k = (p as usize).min(g - 2);
            frac[i] = p - k as f32;
            base += k * self.strides[i];
            step[i] = self.strides[i];
        }
        out[..self.outputs].fill(0.0);
        let lead = n.saturating_sub(3);
        for corner in 0..1_usize << lead {
            let (mut w, mut at) = (1.0_f32, base);
            for i in 0..lead {
                if corner >> i & 1 == 1 {
                    w *= frac[i];
                    at += step[i];
                } else {
                    w *= 1.0 - frac[i];
                }
            }
            if w == 0.0 {
                continue;
            }
            if n >= 3 {
                self.tetrahedral(at, &frac[lead..n], &step[lead..n], w, out);
            } else {
                self.multilinear(at, &frac[..n], &step[..n], out);
            }
        }
    }

    fn tetrahedral(&self, at: usize, f: &[f32], s: &[usize], w: f32, out: &mut [f32]) {
        let (fx, fy, fz) = (f[0], f[1], f[2]);
        let (sx, sy, sz) = (s[0], s[1], s[2]);
        // The tetrahedron's corners after the base, and the weights of its four corners.
        let (c1, c2, w1, w2, w3) = if fx >= fy {
            if fy >= fz {
                (sx, sx + sy, fx - fy, fy - fz, fz)
            } else if fx >= fz {
                (sx, sx + sz, fx - fz, fz - fy, fy)
            } else {
                (sz, sx + sz, fz - fx, fx - fy, fy)
            }
        } else if fz >= fy {
            (sz, sy + sz, fz - fy, fy - fx, fx)
        } else if fz >= fx {
            (sy, sy + sz, fy - fz, fz - fx, fx)
        } else {
            (sy, sx + sy, fy - fx, fx - fz, fz)
        };
        let w0 = 1.0 - w1 - w2 - w3;
        let d = &self.data;
        for (o, v) in out.iter_mut().take(self.outputs).enumerate() {
            let a = at + o;
            *v += w * (w0 * d[a] + w1 * d[a + c1] + w2 * d[a + c2] + w3 * d[a + sx + sy + sz]);
        }
    }

    fn multilinear(&self, at: usize, f: &[f32], s: &[usize], out: &mut [f32]) {
        for corner in 0..1_usize << f.len() {
            let (mut w, mut a) = (1.0_f32, at);
            for i in 0..f.len() {
                if corner >> i & 1 == 1 {
                    w *= f[i];
                    a += s[i];
                } else {
                    w *= 1.0 - f[i];
                }
            }
            if w != 0.0 {
                for (o, v) in out.iter_mut().take(self.outputs).enumerate() {
                    *v += w * self.data[a + o];
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Stage {
    Curves(Vec<Curve>),
    Matrix(Matrix),
    Clut(Clut),
    /// CIELAB to XYZ under D50.
    LabToXyz,
}

/// How a table's connection-space values (0 to 1) are encoded.
#[derive(Clone, Copy)]
enum Encoding {
    /// `lut16`'s CIELAB: L* 100 at 0xFF00.
    LabLegacy,
    /// `lut8`'s and `lutAtoB`'s CIELAB: L* 100 at the top.
    Lab,
    /// u1Fixed15 XYZ: 1 at 0x8000.
    Xyz,
}

/// The stages taking a table's connection-space values to XYZ relative to a white of Y = 1.
fn decode_pcs(pcs: IccPcs, encoding: Encoding, stages: &mut Vec<Stage>) {
    match (pcs, encoding) {
        (IccPcs::Xyz, _) => {
            let k = 65535.0 / 32768.0;
            stages.push(Stage::Matrix(Matrix::new(
                3,
                3,
                &[k, 0.0, 0.0, 0.0, k, 0.0, 0.0, 0.0, k],
                &[0.0; 3],
            )));
        }
        (IccPcs::Lab, e) => {
            let (l, ab) = match e {
                Encoding::LabLegacy => (100.0 * 65535.0 / 65280.0, 65535.0 / 256.0),
                _ => (100.0, 255.0),
            };
            stages.push(Stage::Matrix(Matrix::new(
                3,
                3,
                &[l, 0.0, 0.0, 0.0, ab, 0.0, 0.0, 0.0, ab],
                &[0.0, -128.0, -128.0],
            )));
            stages.push(Stage::LabToXyz);
        }
    }
}

fn lab_to_xyz(v: &mut [f32]) {
    let f = |t: f64| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0 / 29.0) * (6.0 / 29.0) * (t - 4.0 / 29.0)
        }
    };
    let fy = (f64::from(v[0]) + 16.0) / 116.0;
    let fx = fy + f64::from(v[1]) / 500.0;
    let fz = fy - f64::from(v[2]) / 200.0;
    v[0] = (D50[0] * f(fx)) as f32;
    v[1] = (D50[1] * f(fy)) as f32;
    v[2] = (D50[2] * f(fz)) as f32;
}

/// `lut8` and `lut16`.
fn lut(t: &[u8], profile: &IccProfile, stages: &mut Vec<Stage>) -> Result<()> {
    let sixteen = t.starts_with(b"mft2");
    let (i, o, g) = (usize::from(t[8]), usize::from(t[9]), usize::from(t[10]));
    check_channels(profile, i, o)?;
    if sixteen && profile.color_space == IccColorSpace::Lab {
        // Device CIELAB taken in version 4's encoding (L* 100 at the top) to lut16's.
        let k = 65280.0 / 65535.0;
        stages.push(Stage::Matrix(Matrix::new(
            3,
            3,
            &[k, 0.0, 0.0, 0.0, k, 0.0, 0.0, 0.0, k],
            &[0.0; 3],
        )));
    }
    if profile.color_space == IccColorSpace::Xyz && i == 3 {
        let mut m = [0.0; 9];
        for (k, v) in m.iter_mut().enumerate() {
            *v = s15(t, 12 + 4 * k)?;
        }
        stages.push(Stage::Matrix(Matrix::new(3, 3, &m, &[0.0; 3])));
    }
    let (n, m, mut at, bytes) = if sixteen {
        (usize::from(be16(t, 48)?), usize::from(be16(t, 50)?), 52, 2)
    } else {
        (256, 256, 48, 1)
    };
    if !(2..=4096).contains(&n) || !(2..=4096).contains(&m) {
        return Err(Error::Corrupt(format!(
            "an ICC lut16 of {n} input and {m} output entries"
        )));
    }
    let table = |count: usize, at: &mut usize| -> Result<Curve> {
        let raw = get(t, *at, count * bytes)?;
        *at += count * bytes;
        Ok(Curve::Table(if bytes == 1 {
            raw.iter().map(|&v| f32::from(v) / 255.0).collect()
        } else {
            raw.as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(u16::from_be_bytes([c[0], c[1]])) / 65535.0)
                .collect()
        }))
    };
    let input = (0..i)
        .map(|_| table(n, &mut at))
        .collect::<Result<Vec<_>>>()?;
    let clut = Clut::read(
        t.get(at..).ok_or_else(|| short("a lut"))?,
        vec![g; i],
        o,
        bytes,
    )?;
    at += clut.data.len() * bytes;
    let output = (0..o)
        .map(|_| table(m, &mut at))
        .collect::<Result<Vec<_>>>()?;
    stages.push(Stage::Curves(input));
    stages.push(Stage::Clut(clut));
    stages.push(Stage::Curves(output));
    let encoding = if sixteen {
        Encoding::LabLegacy
    } else {
        Encoding::Lab
    };
    decode_pcs(profile.pcs, encoding, stages);
    Ok(())
}

fn check_channels(profile: &IccProfile, i: usize, o: usize) -> Result<()> {
    if i != profile.channels() || o != 3 {
        return Err(Error::Corrupt(format!(
            "an ICC table of {i} inputs and {o} outputs for {} channels",
            profile.channels()
        )));
    }
    Ok(())
}

/// `lutAtoBType`.
fn lut_a_to_b(t: &[u8], profile: &IccProfile, stages: &mut Vec<Stage>) -> Result<()> {
    let (i, o) = (usize::from(t[8]), usize::from(t[9]));
    check_channels(profile, i, o)?;
    let offset = |k: usize| be32(t, 12 + 4 * k).map(|v| v as usize);
    let (b, matrix, m, clut, a) = (offset(0)?, offset(1)?, offset(2)?, offset(3)?, offset(4)?);
    if b == 0 {
        return Err(Error::Corrupt("an ICC lutAtoB without B curves".into()));
    }
    if a != 0 {
        stages.push(Stage::Curves(curves(t, a, i)?));
    }
    if clut != 0 {
        let grid = get(t, clut, 16)?[..i]
            .iter()
            .map(|&g| usize::from(g))
            .collect();
        let bytes = usize::from(get(t, clut + 16, 1)?[0]);
        if !matches!(bytes, 1 | 2) {
            return Err(Error::Corrupt(format!(
                "an ICC lookup table of {bytes}-byte values"
            )));
        }
        stages.push(Stage::Clut(Clut::read(
            t.get(clut + 20..).ok_or_else(|| short("a lut"))?,
            grid,
            o,
            bytes,
        )?));
    } else if i != 3 {
        return Err(Error::Corrupt(
            "an ICC lutAtoB changing channels without a table".into(),
        ));
    }
    if m != 0 {
        stages.push(Stage::Curves(curves(t, m, 3)?));
    }
    if matrix != 0 {
        let mut e = [0.0; 12];
        for (k, v) in e.iter_mut().enumerate() {
            *v = s15(t, matrix + 4 * k)?;
        }
        stages.push(Stage::Matrix(Matrix::new(3, 3, &e[..9], &e[9..])));
    }
    stages.push(Stage::Curves(curves(t, b, 3)?));
    decode_pcs(profile.pcs, Encoding::Lab, stages);
    Ok(())
}

/// The stages taking the profile's device values (0 to 1) to media-relative XYZ under D50.
fn to_pcs(profile: &IccProfile, intent: Intent) -> Result<Vec<Stage>> {
    let mut stages = Vec::new();
    if let Some(t) = profile.a2b(intent) {
        match t.get(..4) {
            Some(b"mft1" | b"mft2") if t.len() >= 48 => lut(t, profile, &mut stages)?,
            Some(b"mAB ") if t.len() >= 32 => lut_a_to_b(t, profile, &mut stages)?,
            _ => {
                return Err(Error::Unsupported(format!(
                    "an ICC A2B tag of type {}",
                    String::from_utf8_lossy(&t[..4.min(t.len())])
                )));
            }
        }
        return Ok(stages);
    }
    let trc = |s: &[u8; 4]| -> Result<Curve> {
        let t = profile.tag(s).ok_or_else(|| {
            Error::Corrupt(format!(
                "an ICC profile with neither A2B0 nor {}",
                String::from_utf8_lossy(s)
            ))
        })?;
        curve(t).map(|c| c.0)
    };
    match profile.color_space {
        IccColorSpace::Gray => {
            stages.push(Stage::Curves(vec![trc(b"kTRC")?]));
            stages.push(Stage::Matrix(Matrix::new(3, 1, &D50, &[0.0; 3])));
        }
        IccColorSpace::Rgb => {
            stages.push(Stage::Curves(vec![
                trc(b"rTRC")?,
                trc(b"gTRC")?,
                trc(b"bTRC")?,
            ]));
            let mut m = [0.0; 9];
            for (c, s) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().enumerate() {
                let t = profile.tag(s).ok_or_else(|| {
                    Error::Corrupt(format!(
                        "an ICC RGB profile without {}",
                        String::from_utf8_lossy(s)
                    ))
                })?;
                let v = xyz(t)?;
                for r in 0..3 {
                    m[3 * r + c] = v[r];
                }
            }
            stages.push(Stage::Matrix(Matrix::new(3, 3, &m, &[0.0; 3])));
        }
        // Device values already in the connection space's own terms.
        IccColorSpace::Xyz => decode_pcs(IccPcs::Xyz, Encoding::Xyz, &mut stages),
        IccColorSpace::Lab => decode_pcs(IccPcs::Lab, Encoding::Lab, &mut stages),
        _ => {
            return Err(Error::Unsupported(
                "an ICC profile of this colour space without an A2B table".into(),
            ));
        }
    }
    Ok(stages)
}

// --- sRGB ------------------------------------------------------------------------------------

fn mul3(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut m = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            m[3 * r + c] = (0..3).map(|k| a[3 * r + k] * b[3 * k + c]).sum();
        }
    }
    m
}

fn invert3(m: &[f64; 9]) -> [f64; 9] {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let k = 1.0 / det;
    [
        (e * i - f * h) * k,
        (c * h - b * i) * k,
        (b * f - c * e) * k,
        (f * g - d * i) * k,
        (a * i - c * g) * k,
        (c * d - a * f) * k,
        (d * h - e * g) * k,
        (b * g - a * h) * k,
        (a * e - b * d) * k,
    ]
}

fn apply3(m: &[f64; 9], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| (0..3).map(|k| m[3 * r + k] * v[k]).sum())
}

/// XYZ from chromaticity (x, y), Y = 1.
fn from_xy(x: f64, y: f64) -> [f64; 3] {
    [x / y, 1.0, (1.0 - x - y) / y]
}

/// The matrix taking connection-space XYZ (D50) to linear sRGB: sRGB's primaries and D65
/// white (IEC 61966-2-1), adapted to D50 by the Bradford transform.
fn xyz_d50_to_linear_srgb() -> [f64; 9] {
    let [r, g, b] = [
        from_xy(0.64, 0.33),
        from_xy(0.30, 0.60),
        from_xy(0.15, 0.06),
    ];
    let primaries = [r[0], g[0], b[0], r[1], g[1], b[1], r[2], g[2], b[2]];
    let d65 = from_xy(0.3127, 0.3290);
    let s = apply3(&invert3(&primaries), d65);
    let rgb_to_xyz = mul3(
        &primaries,
        &[s[0], 0.0, 0.0, 0.0, s[1], 0.0, 0.0, 0.0, s[2]],
    );
    let bradford = [
        0.8951, 0.2664, -0.1614, -0.7502, 1.7135, 0.0367, 0.0389, -0.0685, 1.0296,
    ];
    let (to, from) = (apply3(&bradford, D50), apply3(&bradford, d65));
    let scale = [
        to[0] / from[0],
        0.0,
        0.0,
        0.0,
        to[1] / from[1],
        0.0,
        0.0,
        0.0,
        to[2] / from[2],
    ];
    let adapt = mul3(&invert3(&bradford), &mul3(&scale, &bradford));
    invert3(&mul3(&adapt, &rgb_to_xyz))
}

fn srgb_curve(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB's transfer curve sampled over 0 to 1, for linear interpolation.
const CURVE_POINTS: usize = 1 << 15;

// --- The transform ---------------------------------------------------------------------------

/// A profile's device values to sRGB (or linear sRGB, or XYZ), ready to apply.
#[derive(Debug, Clone)]
pub struct IccTransform {
    inputs: usize,
    outputs: usize,
    /// Each input's first curve.
    first: Vec<Curve>,
    stages: Vec<Stage>,
    /// sRGB's curve, sampled, where the output is sRGB.
    encode: Option<Vec<f32>>,
    /// Whether the output is held to 0 to 1.
    clamp: bool,
    threads: usize,
}

impl IccTransform {
    /// The transform from `profile`'s device values for `intent` to `output`, with
    /// black-point compensation where [`Bpc::Auto`] applies it.
    pub fn new(profile: &IccProfile, intent: Intent, output: IccOutput) -> Result<Self> {
        Self::with_bpc(profile, intent, output, Bpc::Auto)
    }

    /// The transform from `profile`'s device values for `intent` to `output`, with
    /// black-point compensation as `bpc` says.
    pub fn with_bpc(
        profile: &IccProfile,
        intent: Intent,
        output: IccOutput,
        bpc: Bpc,
    ) -> Result<Self> {
        let inputs = profile.channels();
        let mut stages = to_pcs(profile, intent)?;
        if bpc.applies(intent, output) {
            // Each of X, Y and Z scaled linearly so that the source's black goes to the
            // output's, zero, and the white stays.
            let b = black_point(profile, intent)?;
            if b.iter().any(|&v| v > 0.0) {
                let s: [f64; 3] = std::array::from_fn(|c| D50[c] / (D50[c] - b[c]));
                stages.push(Stage::Matrix(Matrix::new(
                    3,
                    3,
                    &[s[0], 0.0, 0.0, 0.0, s[1], 0.0, 0.0, 0.0, s[2]],
                    &[-b[0] * s[0], -b[1] * s[1], -b[2] * s[2]],
                )));
            }
        }
        // A display's colorimetry is relative to its own white, which it is adapted to: its
        // absolute and media-relative values are one (and sRGB's, the output's, too).
        if intent == Intent::AbsoluteColorimetric && &profile.class != b"mntr" {
            let w = profile.media_white;
            let d = [w[0] / D50[0], w[1] / D50[1], w[2] / D50[2]];
            stages.push(Stage::Matrix(Matrix::new(
                3,
                3,
                &[d[0], 0.0, 0.0, 0.0, d[1], 0.0, 0.0, 0.0, d[2]],
                &[0.0; 3],
            )));
        }
        let gray = profile.color_space == IccColorSpace::Gray;
        let outputs = match output {
            IccOutput::XyzD50 => 3,
            _ if gray => {
                // A neutral's linear sRGB values are each its Y.
                stages.push(Stage::Matrix(Matrix::new(1, 3, &[0.0, 1.0, 0.0], &[0.0])));
                1
            }
            _ => {
                stages.push(Stage::Matrix(Matrix::new(
                    3,
                    3,
                    &xyz_d50_to_linear_srgb(),
                    &[0.0; 3],
                )));
                3
            }
        };
        // Matrices one after another taken as one.
        let mut merged: Vec<Stage> = Vec::with_capacity(stages.len());
        for s in stages {
            match (merged.last_mut(), s) {
                (Some(Stage::Matrix(a)), Stage::Matrix(b)) if b.cols == a.rows => {
                    *a = b.after(a);
                }
                (Some(Stage::Curves(c)), s) if c.iter().all(Curve::is_identity) => {
                    *merged.last_mut().unwrap() = s;
                }
                (_, s) => merged.push(s),
            }
        }
        let first = match merged.first() {
            Some(Stage::Curves(c)) if c.len() == inputs => {
                let c = c.clone();
                merged.remove(0);
                c
            }
            _ => vec![Curve::Identity; inputs],
        };
        let encode = (output == IccOutput::Srgb).then(|| {
            (0..=CURVE_POINTS)
                .map(|k| srgb_curve(k as f64 / CURVE_POINTS as f64) as f32)
                .collect()
        });
        Ok(Self {
            inputs,
            outputs,
            first,
            stages: merged,
            encode,
            clamp: output != IccOutput::XyzD50,
            threads: 1,
        })
    }

    /// The transform on `threads` threads (1 by default) where it takes planes.
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads.max(1);
        self
    }

    /// The channels it takes.
    pub fn input_channels(&self) -> usize {
        self.inputs
    }

    /// The channels it delivers.
    pub fn output_channels(&self) -> usize {
        self.outputs
    }

    /// One pixel whose first curves are applied: `v` in, the output in `v[..outputs]`.
    fn rest(&self, v: &mut [f32; 16]) {
        match self.stages.as_slice() {
            // The matrix model's own: one matrix of three by three.
            [Stage::Matrix(m)] if m.rows == 3 && m.cols == 3 => {
                let (a, o) = (&m.m, &m.offset);
                let (x, y, z) = (v[0], v[1], v[2]);
                v[0] = o[0] + a[0] * x + a[1] * y + a[2] * z;
                v[1] = o[1] + a[3] * x + a[4] * y + a[5] * z;
                v[2] = o[2] + a[6] * x + a[7] * y + a[8] * z;
            }
            stages => self.stages(stages, v),
        }
        self.finish(v);
    }

    fn stages(&self, stages: &[Stage], v: &mut [f32; 16]) {
        let mut t = [0.0_f32; 16];
        for s in stages {
            match s {
                Stage::Curves(c) => {
                    for (x, c) in v.iter_mut().zip(c) {
                        *x = c.eval(*x);
                    }
                }
                Stage::Matrix(m) => {
                    for (r, out) in t.iter_mut().take(m.rows).enumerate() {
                        let row = &m.m[r * m.cols..(r + 1) * m.cols];
                        *out =
                            m.offset[r] + row.iter().zip(v.iter()).map(|(a, b)| a * b).sum::<f32>();
                    }
                    v[..m.rows].copy_from_slice(&t[..m.rows]);
                }
                Stage::Clut(c) => {
                    c.eval(&v[..c.inputs()], &mut t);
                    v[..c.outputs].copy_from_slice(&t[..c.outputs]);
                }
                Stage::LabToXyz => lab_to_xyz(&mut v[..3]),
            }
        }
    }

    /// The output's clamp and curve.
    fn finish(&self, v: &mut [f32; 16]) {
        for x in &mut v[..self.outputs] {
            *x = self.out(*x);
        }
    }

    /// One output value clamped and through the output's curve.
    #[inline]
    fn out(&self, x: f32) -> f32 {
        let y = if self.clamp {
            unit(x)
        } else if x.is_finite() {
            x
        } else {
            0.0
        };
        match &self.encode {
            Some(curve) => {
                let p = y * CURVE_POINTS as f32;
                let i = (p as usize).min(CURVE_POINTS - 1);
                let f = p - i as f32;
                curve[i] + (curve[i + 1] - curve[i]) * f
            }
            None => y,
        }
    }

    /// Pixels interleaved, `input_channels` values each from 0 to 1, into `output`,
    /// `output_channels` values each. As many pixels as both hold are taken.
    pub fn transform(&self, input: &[f32], output: &mut [f32]) {
        let mut v = [0.0_f32; 16];
        for (i, o) in input
            .chunks_exact(self.inputs)
            .zip(output.chunks_exact_mut(self.outputs))
        {
            for ((x, c), &s) in v.iter_mut().zip(&self.first).zip(i) {
                *x = c.eval(s);
            }
            self.rest(&mut v);
            o.copy_from_slice(&v[..self.outputs]);
        }
    }

    /// Checks `planes`' first `input_channels` as this transform's input, and gives each
    /// one's first curve over its codes where that is cheaper than taking it sample by sample.
    fn prepare(&self, planes: &[Plane]) -> Result<Vec<Input>> {
        let n = self.inputs;
        if planes.len() < n {
            return Err(Error::Request(format!(
                "the ICC profile describes {n} channels, the image has {}",
                planes.len()
            )));
        }
        let (w, h) = (planes[0].width, planes[0].height);
        if planes[..n].iter().any(|p| (p.width, p.height) != (w, h)) {
            return Err(Error::Unsupported(
                "ICC colour channels of different sizes".into(),
            ));
        }
        let count = w as usize * h as usize;
        planes[..n]
            .iter()
            .zip(&self.first)
            .map(|(p, c)| {
                if p.precision == 0 || p.precision > 31 || p.data.len() < count {
                    return Err(Error::Request(format!(
                        "a plane of {} bits and {} samples",
                        p.precision,
                        p.data.len()
                    )));
                }
                let max = ((1_u64 << p.precision) - 1) as i64;
                let offset = if p.signed {
                    1_i64 << (p.precision - 1)
                } else {
                    0
                };
                let table = (p.precision <= 16).then(|| {
                    (0..=max)
                        .map(|v| c.eval(v as f32 / max as f32))
                        .collect::<Vec<f32>>()
                });
                Ok(Input { max, offset, table })
            })
            .collect()
    }

    /// Whether `planes` can be this transform's input: as many planes as its input channels
    /// at least, the first of them of one size, each of 1 to 31 bits.
    pub fn check(&self, planes: &[Plane]) -> Result<()> {
        self.prepare(planes).map(|_| ())
    }

    /// Each output channel's values, 0 to 1 (unclamped XYZ for [`IccOutput::XyzD50`]), from
    /// `planes`' first `input_channels`, their samples taken from 0 to their maximum (signed
    /// ones offset by half their range).
    pub fn apply_planes_f32(&self, planes: &[Plane]) -> Result<Vec<Vec<f32>>> {
        let inputs = self.prepare(planes)?;
        let count = planes[0].width as usize * planes[0].height as usize;
        let mut out = vec![vec![0.0_f32; count]; self.outputs];
        self.run(planes, &inputs, &mut out, |v| v);
        Ok(out)
    }

    /// `planes` with their first `input_channels` replaced by the output's channels of `bits`
    /// (1 to 16; by default the widest input's, from 8 to 16) unsigned bits; any further
    /// planes (alpha, ...) are kept as they are.
    pub fn apply_planes(&self, mut planes: Vec<Plane>, bits: Option<u32>) -> Result<Vec<Plane>> {
        let inputs = self.prepare(&planes)?;
        let n = self.inputs;
        let bits = bits.unwrap_or_else(|| {
            planes[..n]
                .iter()
                .map(|p| p.precision)
                .max()
                .unwrap_or(8)
                .clamp(8, 16)
        });
        if !(1..=16).contains(&bits) {
            return Err(Error::Request(format!("ICC output of {bits} bits")));
        }
        let top = ((1_u32 << bits) - 1) as f32;
        let count = planes[0].width as usize * planes[0].height as usize;
        let mut out = vec![vec![0_i32; count]; self.outputs];
        self.run(&planes, &inputs, &mut out, |v| (v * top + 0.5) as i32);
        let rest = planes.split_off(n);
        let p0 = &planes[0];
        let mut result: Vec<Plane> = out
            .into_iter()
            .enumerate()
            .map(|(k, data)| Plane {
                component: planes.get(k).map_or(p0.component, |p| p.component),
                width: p0.width,
                height: p0.height,
                x0: p0.x0,
                y0: p0.y0,
                precision: bits,
                signed: false,
                data,
            })
            .collect();
        result.extend(rest);
        Ok(result)
    }

    fn run<T: Send + Copy>(
        &self,
        planes: &[Plane],
        inputs: &[Input],
        out: &mut [Vec<T>],
        store: impl Fn(f32) -> T + Sync,
    ) {
        let count = out.first().map_or(0, Vec::len);
        let chunk = count.div_ceil(self.threads).max(1 << 14);
        let mut parts: Vec<Vec<&mut [T]>> =
            (0..count.div_ceil(chunk)).map(|_| Vec::new()).collect();
        for o in out.iter_mut() {
            for (k, c) in o.chunks_mut(chunk).enumerate() {
                parts[k].push(c);
            }
        }
        // The matrix model's own: three tables, one matrix of three by three.
        let matrix = match (self.stages.as_slice(), inputs) {
            ([Stage::Matrix(m)], [a, b, c]) if m.rows == 3 && m.cols == 3 => {
                match (&a.table, &b.table, &c.table) {
                    (Some(ta), Some(tb), Some(tc)) => Some((m, [ta, tb, tc])),
                    _ => None,
                }
            }
            _ => None,
        };
        let work = |start: usize, mut slices: Vec<&mut [T]>| {
            let mut v = [0.0_f32; 16];
            let len = slices.first().map_or(0, |s| s.len());
            if let (Some((m, t)), [o0, o1, o2]) = (matrix, slices.as_mut_slice()) {
                let (a, o) = (&m.m, &m.offset);
                let lookup = |k: usize, v: i32| {
                    let s = i64::from(v) + inputs[k].offset;
                    t[k][s.clamp(0, inputs[k].max) as usize]
                };
                let data = |k: usize| &planes[k].data[start..start + len];
                let pixels = data(0).iter().zip(data(1)).zip(data(2));
                let outs = o0.iter_mut().zip(o1.iter_mut()).zip(o2.iter_mut());
                for (((&r, &g), &b), ((p0, p1), p2)) in pixels.zip(outs) {
                    let (x, y, z) = (lookup(0, r), lookup(1, g), lookup(2, b));
                    *p0 = store(self.out(o[0] + a[0] * x + a[1] * y + a[2] * z));
                    *p1 = store(self.out(o[1] + a[3] * x + a[4] * y + a[5] * z));
                    *p2 = store(self.out(o[2] + a[6] * x + a[7] * y + a[8] * z));
                }
                return;
            }
            for j in 0..len {
                let at = start + j;
                for ((x, p), (input, c)) in
                    v.iter_mut().zip(planes).zip(inputs.iter().zip(&self.first))
                {
                    let s = i64::from(p.data[at]) + input.offset;
                    *x = match &input.table {
                        Some(t) => t[s.clamp(0, input.max) as usize],
                        None => c.eval(s as f32 / input.max as f32),
                    };
                }
                self.rest(&mut v);
                for (s, &x) in slices.iter_mut().zip(&v) {
                    s[j] = store(x);
                }
            }
        };
        if parts.len() <= 1 {
            if let Some(p) = parts.pop() {
                work(0, p);
            }
            return;
        }
        std::thread::scope(|s| {
            for (k, p) in parts.into_iter().enumerate() {
                let work = &work;
                s.spawn(move || work(k * chunk, p));
            }
        });
    }
}

/// One input plane's normalisation.
struct Input {
    max: i64,
    offset: i64,
    /// The first curve over every code, for up to 16 bits.
    table: Option<Vec<f32>>,
}

/// How [`apply_icc`] and [`transform_to_srgb`] transform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IccOptions {
    /// The rendering intent (relative colorimetric by default).
    pub intent: Intent,
    /// What to deliver (sRGB by default).
    pub output: IccOutput,
    /// The output's bits a sample (by default the widest input's, from 8 to 16).
    pub bits: Option<u32>,
    /// Threads to transform on (1 by default).
    pub threads: usize,
    /// Black-point compensation ([`Bpc::Auto`] by default: for the perceptual and saturation
    /// intents).
    pub bpc: Bpc,
}

impl Default for IccOptions {
    fn default() -> Self {
        Self {
            intent: Intent::default(),
            output: IccOutput::default(),
            bits: None,
            threads: 1,
            bpc: Bpc::Auto,
        }
    }
}

/// `planes`' first channels, `profile`'s colour, taken to `options.output` (sRGB by default);
/// the planes after them are kept. See [`IccTransform::apply_planes`].
pub fn transform_to_srgb(
    planes: Vec<Plane>,
    profile: &IccProfile,
    options: &IccOptions,
) -> Result<Vec<Plane>> {
    IccTransform::with_bpc(profile, options.intent, options.output, options.bpc)?
        .with_threads(options.threads)
        .apply_planes(planes, options.bits)
}

/// The channels [`crate::apply_jp2`] gives, through the ICC profile of the file's `colr` box
/// where it has one, to `options.output`: colour channels first (as the channel definitions
/// put them), further channels kept. Without a profile `planes` are given back as they are.
pub fn apply_icc(
    planes: Vec<Plane>,
    info: &crate::Jp2Info,
    options: &IccOptions,
) -> Result<Vec<Plane>> {
    match &info.icc_profile {
        Some(bytes) => transform_to_srgb(planes, &IccProfile::parse(bytes)?, options),
        None => Ok(planes),
    }
}
