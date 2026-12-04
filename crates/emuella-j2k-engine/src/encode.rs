// SPDX-License-Identifier: Apache-2.0
//! The encoder: Part 1 or HTJ2K codestreams, reversible (lossless, 5-3) or irreversible (9-7
//! with a quantization step), quality layers to a rate in bits per pixel, any number of levels, code-block and precinct
//! sizes, packet order and tiling, colour transforms for RGB, tile-parts split by resolution,
//! TLM, and a JP2 file around it where asked.
//!
//! Part 1 code-blocks are coded by `emuella-j2k-tier1`, HT code-blocks (cleanup pass) by
//! `emuella-j2k-ht`.

use emuella_j2k_ht as ht;
use emuella_j2k_tier1 as tier1;

use crate::markers::{Header, Quant, Style};
use crate::packets::{self, CompGrid};
use crate::tile::{TileComp, make_comp};
use crate::{Component, Error, Result, dwt, rate};

/// A whole-sample symmetric wavelet kernel for ATK: each lifting step in reconstruction order,
/// the first on the even samples (the odd where `odd_first`), its coefficients for the
/// neighbour pairs nearest out; reversible ones with an offset and a shift and integral
/// coefficients, irreversible ones with a scaling factor `k`.
#[derive(Debug, Clone, PartialEq)]
pub struct Kernel {
    pub reversible: bool,
    pub odd_first: bool,
    pub k: f32,
    /// (coefficients, offset, shift) for each step; offset and shift for reversible kernels.
    pub steps: Vec<(Vec<f32>, i32, u32)>,
}

impl Kernel {
    /// The 5-3 as an irreversible ATK kernel.
    pub fn irreversible_53() -> Self {
        Self {
            reversible: false,
            odd_first: false,
            k: 1.0,
            steps: vec![(vec![0.25], 0, 0), (vec![-0.5], 0, 0)],
        }
    }

    /// The 5-3 as a reversible ATK kernel.
    pub fn reversible_53() -> Self {
        Self {
            reversible: true,
            odd_first: false,
            k: 1.0,
            steps: vec![(vec![1.0], 2, 2), (vec![-1.0], 1, 1)],
        }
    }

    /// The 9-7 as an ATK kernel.
    pub fn irreversible_97() -> Self {
        Self {
            reversible: false,
            odd_first: false,
            k: 1.230_174_1,
            steps: vec![
                (vec![0.443_506_87], 0, 0),
                (vec![0.882_911_1], 0, 0),
                (vec![-0.052_980_118], 0, 0),
                (vec![-1.586_134_3], 0, 0),
            ],
        }
    }

    fn internal(&self) -> crate::markers::Kernel {
        crate::markers::Kernel {
            index: 2,
            reversible: self.reversible,
            odd_first: self.odd_first,
            k: self.k,
            steps: self.steps.clone(),
        }
    }

    /// The ATK marker segment's body: index 2, whole-sample symmetric over symmetric
    /// extension, coefficients as 16-bit integers where reversible, else as floats.
    fn body(&self) -> Vec<u8> {
        let ctype: u16 = if self.reversible { 1 } else { 2 };
        let satk = 2
            | (ctype << 8)
            | 0x0800
            | if self.reversible { 0x1000 } else { 0 }
            | if self.odd_first { 0x2000 } else { 0 }
            | 0x4000;
        let mut b = satk.to_be_bytes().to_vec();
        let put = |b: &mut Vec<u8>, v: f32| {
            if self.reversible {
                b.extend_from_slice(&(v as i16).to_be_bytes());
            } else {
                b.extend_from_slice(&v.to_bits().to_be_bytes());
            }
        };
        if !self.reversible {
            put(&mut b, self.k);
        }
        b.push(self.steps.len() as u8);
        for (a, offset, shift) in &self.steps {
            if self.reversible {
                b.push(*shift as u8);
                b.extend_from_slice(&(*offset as i16).to_be_bytes());
            }
            b.push(a.len() as u8);
            for &c in a {
                put(&mut b, c);
            }
        }
        b
    }
}

/// Part 2's sub-level decompositions (ADS; T.801 A.3.4, F.2.5): sub-bands of a level other
/// than the next resolution split again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubLevels {
    /// Each level's most sub-levels, 1 to 3, the finest level first; the last stands for the
    /// levels past it (dθ).
    pub most: Vec<u8>,
    /// Each sub-band's split as F.2.5's LEV_S reads them, level by level from the finest, each
    /// split's sub-bands from the last (HH, LH, HL): 0 whole, 1 across and down, 2 across
    /// alone, 3 down alone (dS). Read again for later levels once used up; empty for every
    /// sub-band split both ways to its level's most.
    pub splits: Vec<u8>,
}

/// Part 2's array-based multiple component transform: the decoder makes each component the
/// matrix row's sum over the decoded components, then adds its offset in place of the level
/// shift (MCT, MCC, MCO; one stage, one collection of every component).
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayMct {
    /// The decoding matrix, components by components, row by row.
    pub matrix: Vec<f32>,
    /// Each component's offset, a whole number.
    pub offsets: Vec<f32>,
}

/// Part 2's non-linear point transform (NLT, Annex K), which the decoder applies to the
/// samples last.
#[derive(Debug, Clone, PartialEq)]
pub enum NonLinearity {
    /// Amendment 3's binary complement (Tnlt 3): the decoder reads each signed component's
    /// two's complement samples as sign and magnitude, each negative `z` of a `b`-bit
    /// component becoming `min(-2^(b-1) - z - 1, -1)`. The encoder maps the samples it is
    /// given the same way first (the map is its own inverse); unsigned components are left
    /// be.
    BinaryComplement,
    /// The gamma-style transform (Tnlt 1, K.2.1.2): the decoder takes each sample y,
    /// normalized so the component's largest value is 1, to z = y / S where |y| <= T, else
    /// sign(y) ((|y| + B) / A)^(1/E) (K-2). The encoder maps the samples it is given by the
    /// inverse, rounded. Each parameter is written to 16 fractional bits, 0 to below 256;
    /// E, S and A not 0. The decoded samples keep their component's depth and sign.
    Gamma {
        e: f64,
        s: f64,
        t: f64,
        a: f64,
        b: f64,
    },
    /// The table-style transform (Tnlt 2, K.2.2): the decoder clips each normalized sample
    /// (signed ones shifted to 0 to 1) to `dmin` to `dmax`, 0 to 1, and interpolates between
    /// `values` (0 to 1, 2 to 8,192 of them) spread evenly over that span (K-7 to K-9). The
    /// encoder maps the samples it is given by the inverse, so the values must run one way
    /// (rising or falling). Written to 32 bits (`dmin`, `dmax`) and 16 bits (`values`).
    Lut {
        dmin: f64,
        dmax: f64,
        values: Vec<f64>,
    },
}

/// A non-linear point transform's parameters as written: the gamma style's five in units of
/// 2^-16, or the table's span in units of 1 / (2^32 - 1) and values of 1 / (2^16 - 1).
enum WrittenNlt {
    Complement,
    Gamma([u32; 5]),
    Lut(u32, u32, Vec<u16>),
}

impl WrittenNlt {
    fn of(nlt: &NonLinearity) -> Result<Self> {
        Ok(match nlt {
            NonLinearity::BinaryComplement => Self::Complement,
            &NonLinearity::Gamma { e, s, t, a, b } => {
                let mut out = [0; 5];
                for (o, v) in out.iter_mut().zip([e, s, t, a, b]) {
                    let n = (v * 65536.0).round();
                    if !(0.0..16_777_216.0).contains(&n) {
                        return request(format!("a gamma-style NLT parameter of {v}"));
                    }
                    *o = n as u32;
                }
                if out[0] == 0 || out[1] == 0 || out[3] == 0 {
                    return request("a gamma-style NLT with E, S or A 0 (Table A.45)");
                }
                Self::Gamma(out)
            }
            NonLinearity::Lut { dmin, dmax, values } => {
                let unit = |v: f64, max: f64| -> Option<f64> {
                    (0.0..=1.0).contains(&v).then(|| (v * max).round())
                };
                let (Some(lo), Some(hi)) = (
                    unit(*dmin, f64::from(u32::MAX)),
                    unit(*dmax, f64::from(u32::MAX)),
                ) else {
                    return request("a table-style NLT's span outside 0 to 1");
                };
                if hi <= lo || !(2..=8192).contains(&values.len()) {
                    return request("a table-style NLT needs Dmax past Dmin and 2 to 8,192 values");
                }
                let points = values
                    .iter()
                    .map(|&v| unit(v, 65535.0).map(|n| n as u16))
                    .collect::<Option<Vec<u16>>>()
                    .ok_or_else(|| {
                        Error::Request("a table-style NLT value outside 0 to 1".into())
                    })?;
                let rising = points.windows(2).all(|w| w[0] <= w[1]);
                let falling = points.windows(2).all(|w| w[0] >= w[1]);
                if !(rising || falling) || points[0] == points[points.len() - 1] {
                    return request(
                        "a table-style NLT whose values do not run one way, which the encoder \
                         cannot invert",
                    );
                }
                Self::Lut(lo as u32, hi as u32, points)
            }
        })
    }

    /// Tnlt and its parameters (Tables A.45, A.46).
    fn body(&self) -> Vec<u8> {
        match self {
            Self::Complement => vec![3],
            Self::Gamma(p) => {
                let mut b = vec![1];
                for v in p {
                    b.extend_from_slice(&v.to_be_bytes()[1..]);
                }
                b
            }
            Self::Lut(lo, hi, points) => {
                let mut b = vec![2];
                b.extend_from_slice(&((points.len() - 1) as u16).to_be_bytes());
                b.extend_from_slice(&lo.to_be_bytes());
                b.extend_from_slice(&hi.to_be_bytes());
                b.push(16);
                for p in points {
                    b.extend_from_slice(&p.to_be_bytes());
                }
                b
            }
        }
    }

    /// The sample the encoder codes for `z`, one the decoder takes (about) to `z`: the inverse
    /// of the decoder's map (tile.rs's `apply_nlt`, its depth that of the input), rounded and
    /// clamped to the component's range.
    fn forward(&self, z: i64, precision: u32, signed: bool) -> i64 {
        let (lo, hi) = if signed {
            (-(1_i64 << (precision - 1)), (1_i64 << (precision - 1)) - 1)
        } else {
            (0, (1_i64 << precision) - 1)
        };
        let y = match self {
            Self::Complement => {
                return if signed && z < 0 { lo - z - 1 } else { z };
            }
            Self::Gamma(p) => {
                let [e, s, t, a, b] = p.map(|v| f64::from(v) / 65536.0);
                // K-4 with the depth kept: f_y = f_z = f, A_S = f^(1-E) A.
                let f = if signed {
                    ((1_u64 << (precision - 1)) - 1) as f64
                } else {
                    ((1_u64 << precision) - 1) as f64
                };
                let (ts, ss, as_, bs) = (f * t, s, f.powf(1.0 - e) * a, f * b);
                let z = z as f64;
                let linear = z * ss;
                if linear.abs() <= ts {
                    linear
                } else {
                    z.signum() * (as_ * z.abs().powf(e) - bs)
                }
            }
            Self::Lut(dlo, dhi, points) => {
                let unit = f64::from(u32::MAX);
                let (dmin, dmax) = (f64::from(*dlo) / unit, f64::from(*dhi) / unit);
                let values: Vec<f64> = points.iter().map(|&v| f64::from(v) / 65535.0).collect();
                let scale = ((1_u64 << precision) - 1) as f64;
                let shift = if signed {
                    (1_u64 << (precision - 1)) as f64
                } else {
                    0.0
                };
                let zn = (z as f64 + shift) / scale;
                let delta = (dmax - dmin) / (values.len() - 1) as f64;
                // The segment holding zn, else the nearer end.
                let k = values
                    .windows(2)
                    .position(|w| (w[0] <= zn && zn <= w[1]) || (w[1] <= zn && zn <= w[0]));
                let at = match k {
                    Some(k) if values[k + 1] != values[k] => {
                        k as f64 + (zn - values[k]) / (values[k + 1] - values[k])
                    }
                    Some(k) => k as f64,
                    None => {
                        let last = values.len() - 1;
                        if (zn - values[0]).abs() <= (zn - values[last]).abs() {
                            0.0
                        } else {
                            last as f64
                        }
                    }
                };
                (dmin + at * delta) * scale - shift
            }
        };
        (y.round() as i64).clamp(lo, hi)
    }
}

/// `m` (n by n) inverted in double precision, or `None` where it is singular.
fn invert(m: &[f32], n: usize) -> Option<Vec<f64>> {
    let mut a: Vec<f64> = m.iter().map(|&v| f64::from(v)).collect();
    let mut inv = vec![0.0; n * n];
    for i in 0..n {
        inv[i * n + i] = 1.0;
    }
    for col in 0..n {
        let pivot =
            (col..n).max_by(|&x, &y| a[x * n + col].abs().total_cmp(&a[y * n + col].abs()))?;
        if a[pivot * n + col].abs() < 1e-12 {
            return None;
        }
        for k in 0..n {
            a.swap(col * n + k, pivot * n + k);
            inv.swap(col * n + k, pivot * n + k);
        }
        let d = a[col * n + col];
        for k in 0..n {
            a[col * n + k] /= d;
            inv[col * n + k] /= d;
        }
        for r in 0..n {
            if r != col {
                let f = a[r * n + col];
                for k in 0..n {
                    a[r * n + k] -= f * a[col * n + k];
                    inv[r * n + k] -= f * inv[col * n + k];
                }
            }
        }
    }
    Some(inv)
}

/// The order packets are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Progression {
    /// Layer, resolution, component, position.
    #[default]
    Lrcp,
    /// Resolution, layer, component, position.
    Rlcp,
    /// Resolution, position, component, layer.
    Rpcl,
    /// Position, component, resolution, layer.
    Pcrl,
    /// Component, position, resolution, layer.
    Cprl,
}

/// A progression order change (POC): from these resolutions, components and the layers below
/// `layers`, the packets not yet written, in `order`. The changes are written in turn, then
/// every packet left in the main progression, so a list need not cover them all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressionChange {
    /// Resolutions from `.start` (0 the lowest) to before `.end`.
    pub resolutions: std::ops::Range<u8>,
    /// Components from `.start` to before `.end`.
    pub components: std::ops::Range<u16>,
    /// Layers from the first to before this.
    pub layers: u16,
    pub order: Progression,
}

/// A digital-cinema profile (ISO/IEC 15444-1 Annex A.10, Rsiz 3 and 4) and frame rate, as
/// Pillow's `cinema_mode` names them.
///
/// The codestream holds three 12-bit unsigned components, unsubsampled, in one tile at the
/// origin, at most 2048 by 1080 (2K) or 4096 by 2160 (4K) and filling one of the two; the
/// 9-7 wavelet, at most 5 levels for 2K and 1 to 6 for 4K; 32 by 32 code-blocks with no mode
/// switches; precincts of 128 by 128 at the lowest resolution and 256 by 256 above; CPRL; one
/// quality layer; one tile-part a component (4K: one a component for the 2K resolutions, then
/// one a component for the last); no region of interest and no packed headers. The whole
/// codestream is at most 1,302,083 bytes at 24 frames a second and 651,041 at 48, each
/// component's tile-parts at most 1,041,666 and 520,833.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cinema {
    /// 2K at 24 frames a second.
    Cinema2k24,
    /// 2K at 48 frames a second.
    Cinema2k48,
    /// 4K at 24 frames a second.
    Cinema4k24,
}

impl Cinema {
    /// The largest image, across and down.
    pub fn size(self) -> (u32, u32) {
        match self {
            Self::Cinema2k24 | Self::Cinema2k48 => (2048, 1080),
            Self::Cinema4k24 => (4096, 2160),
        }
    }

    /// The most bytes of the codestream, and of each component's tile-parts.
    pub fn caps(self) -> (usize, usize) {
        match self {
            Self::Cinema2k24 | Self::Cinema4k24 => (1_302_083, 1_041_666),
            Self::Cinema2k48 => (651_041, 520_833),
        }
    }

    /// The SIZ profile (Rsiz).
    fn rsiz(self) -> u16 {
        match self {
            Self::Cinema2k24 | Self::Cinema2k48 => 3,
            Self::Cinema4k24 => 4,
        }
    }

    /// Whether the 4K profile.
    fn four_k(self) -> bool {
        self == Self::Cinema4k24
    }
}

impl EncodeParams {
    /// Settings a digital-cinema profile admits for an image `width` by `height`: the 9-7
    /// wavelet quantized finely (1/4096 of the range) and cut to the profile's caps, 5 levels
    /// (6 for 4K), 32 by 32 code-blocks, the profile's precincts, CPRL, the colour
    /// transform, tile-parts by component and a TLM marker. Change what the profile allows
    /// (`levels`, `step`, `mct`, `layers` for a lower rate, `threads`, ...).
    pub fn cinema(width: u32, height: u32, cinema: Cinema) -> Self {
        Self {
            width,
            height,
            reversible: false,
            step: 1.0 / 4096.0,
            levels: if cinema.four_k() { 6 } else { 5 },
            code_block: (5, 5),
            precincts: vec![(7, 7), (8, 8)],
            progression: Progression::Cprl,
            tile_parts: TileParts::ByComponent,
            tlm: true,
            cinema: Some(cinema),
            ..Self::default()
        }
    }
}

/// Why `params` and `components` are outside the digital-cinema profile, if they are.
fn cinema_refusal(
    cinema: Cinema,
    components: &[EncodeComponent<'_>],
    params: &EncodeParams,
) -> Option<String> {
    let (most_w, most_h) = cinema.size();
    let levels = params.levels;
    let resolutions = usize::from(levels) + 1;
    // The precincts each resolution gets, lowest first.
    let precinct = |r: usize| -> (u8, u8) {
        if params.precincts.is_empty() {
            (15, 15)
        } else {
            params.precincts[r.min(params.precincts.len() - 1)]
        }
    };
    let checks: [(bool, &str); 18] = [
        (
            components.len() == 3
                && components
                    .iter()
                    .all(|c| c.precision == 12 && !c.signed && c.dx == 1 && c.dy == 1),
            "three 12-bit unsigned components, unsubsampled",
        ),
        (
            params.width <= most_w
                && params.height <= most_h
                && (params.width == most_w || params.height == most_h),
            "an image at most the profile's size, and as wide or as high",
        ),
        (
            params.x0 == 0 && params.y0 == 0 && params.tile_origin == (0, 0),
            "the image and tile grid at the origin",
        ),
        (
            params
                .tile_size
                .is_none_or(|(w, h)| w >= params.width && h >= params.height),
            "one tile",
        ),
        (!params.reversible, "the 9-7 wavelet"),
        (
            if cinema.four_k() {
                (1..=6).contains(&levels)
            } else {
                levels <= 5
            },
            "at most 5 levels (2K), or 1 to 6 (4K)",
        ),
        (params.code_block == (5, 5), "32 by 32 code-blocks"),
        (params.code_block_style == 0, "no code-block mode switches"),
        (
            (0..resolutions).all(|r| precinct(r) == if r == 0 { (7, 7) } else { (8, 8) }),
            "precincts of 128 at the lowest resolution and 256 above",
        ),
        (params.progression == Progression::Cprl, "CPRL"),
        (
            params.progression_changes.is_empty(),
            "no progression changes but the 4K profile's own",
        ),
        (
            params.layers.len() <= 1 && params.layer_psnr.is_empty(),
            "one quality layer, by rate",
        ),
        (
            matches!(params.tile_parts, TileParts::One | TileParts::ByComponent),
            "tile-parts by component",
        ),
        (params.roi.is_none(), "no region of interest"),
        (
            params.packed_headers == PackedHeaders::Inline,
            "no packed headers",
        ),
        (!params.ht && !params.mixed, "Part 1 code-blocks"),
        (
            params.decomposition.is_empty()
                && params.sub_levels.is_none()
                && params.kernel.is_none()
                && params.array_mct.is_none()
                && params.nlt.is_none()
                && params.dc_offsets.is_empty()
                && dead_zone_units(params) == 0
                && !params.tcq,
            "no Part 2 extensions",
        ),
        (params.guard_bits <= 7, "guard bits"),
    ];
    checks
        .iter()
        .find(|(ok, _)| !ok)
        .map(|(_, need)| format!("the digital-cinema profile needs {need}"))
}

/// How a tile's packets are split into tile-parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TileParts {
    /// One tile-part a tile.
    #[default]
    One,
    /// One for each resolution, lowest first, so a reader can stop at the resolution it needs.
    /// Needs an order with resolution outermost: LRCP, RLCP or RPCL.
    ByResolution,
    /// A new one wherever the packets' component changes: one a component in CPRL, as digital
    /// cinema has them. At most 255 a tile.
    ByComponent,
}

/// Boxes a JP2 or JPH file carries beyond the image's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Jp2Boxes {
    /// An ICC profile (a restricted one, as JP2 allows), in place of the enumerated colour
    /// space.
    pub icc_profile: Option<Vec<u8>>,
    /// The enumerated colour space the `colr` box names, in place of greyscale or sRGB by the
    /// number of colours: 16 sRGB, 17 greyscale or 18 sYCC (the three JP2 defines), or 12
    /// CMYK (from JPX's list, as OpenJPEG 2.5.3 and later write it). The colours must be the
    /// space's: three, one, three or four, and with `channels` left at `Auto`, one more
    /// component is taken for straight opacity. The samples are written as given: sYCC's are
    /// Y, Cb and Cr. Not with `icc_profile`.
    pub color_space: Option<u32>,
    /// The capture and the display resolution, in pixels per metre across then down.
    pub capture_resolution: Option<(f64, f64)>,
    pub display_resolution: Option<(f64, f64)>,
    /// XML boxes, each a document.
    pub xml: Vec<String>,
    /// UUID boxes: an identifier and its data (XMP, say, under its UUID).
    pub uuid: Vec<([u8; 16], Vec<u8>)>,
    /// What the channel definition box (`cdef`) says each channel is.
    pub channels: ChannelDefinitions,
}

/// What a JP2 or JPH file's channel definition box (`cdef`, I.5.3.6) says of its channels:
/// which are colour and which opacity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChannelDefinitions {
    /// Of two or four components, the last straight opacity over the whole image and the rest
    /// colour in order (grey and alpha, RGB and alpha); of any other count, no box.
    #[default]
    Auto,
    /// No box: every channel colour, in order (an RGBA source's alpha then reads as a fourth,
    /// unnamed channel).
    None,
    /// The last of two or four components opacity over the whole image (type 1), the colours
    /// not multiplied by it.
    Opacity,
    /// The last of two or four components premultiplied opacity over the whole image (type
    /// 2), the colours already multiplied by it.
    PremultipliedOpacity,
    /// The box as given: (channel, type, association) for every channel once. Types are 0
    /// (colour), 1 (opacity), 2 (premultiplied opacity) or 65535 (unspecified); a colour's
    /// association is its colour's number from 1, an opacity's 0 (the whole image) or the
    /// colour it applies to, 65535 for none.
    Explicit(Vec<(u16, u16, u16)>),
}

/// A channel definition: (channel, type, association).
type Definition = (u16, u16, u16);

impl ChannelDefinitions {
    /// The (channel, type, association) entries written for `channels` channels, empty where
    /// no box is; as a JPX layer's [`crate::JpxLayerParams::channel_definitions`] takes them.
    pub fn definitions(&self, channels: usize) -> Result<Vec<(u16, u16, u16)>> {
        self.resolve(channels, None)
            .map(|(defs, _)| defs)
            .map_err(Error::Request)
    }

    /// The entries written for `channels` channels of the enumerated colour space `space`:
    /// with `Auto`, opacity only where one channel follows the space's colours (four for
    /// CMYK, say), where the space is one a JP2 file may name; as
    /// [`definitions`](Self::definitions) otherwise.
    pub fn definitions_in(&self, channels: usize, space: u32) -> Result<Vec<(u16, u16, u16)>> {
        self.resolve(channels, enumerated_colours(space))
            .map(|(defs, _)| defs)
            .map_err(Error::Request)
    }

    /// The definitions written for `n` channels, and how many colours they name; an error for
    /// definitions that do not fit `n`. Where the colour space is known to have `space`
    /// colours, opacity follows that many; else one or three.
    pub(crate) fn resolve(
        &self,
        n: usize,
        space: Option<usize>,
    ) -> std::result::Result<(Vec<Definition>, usize), String> {
        let with_opacity = match space {
            Some(k) => n == k + 1,
            None => n == 2 || n == 4,
        };
        let last = |kind: u16| -> std::result::Result<_, String> {
            if !with_opacity {
                return Err(match space {
                    Some(k) => format!("opacity as the last of {n} channels; it needs {}", k + 1),
                    None => format!("opacity as the last of {n} channels; it needs 2 or 4"),
                });
            }
            let colours = n as u16 - 1;
            let defs = (0..n as u16)
                .map(|k| {
                    if k < colours {
                        (k, 0, k + 1)
                    } else {
                        (k, kind, 0)
                    }
                })
                .collect();
            Ok((defs, n - 1))
        };
        match self {
            Self::Auto if with_opacity => last(1),
            Self::Auto | Self::None => Ok((Vec::new(), n)),
            Self::Opacity => last(1),
            Self::PremultipliedOpacity => last(2),
            Self::Explicit(defs) => {
                if defs.len() != n {
                    return Err(format!(
                        "{} channel definitions for {n} channels",
                        defs.len()
                    ));
                }
                let mut seen = vec![false; n];
                for &(c, _, _) in defs {
                    match seen.get_mut(usize::from(c)) {
                        Some(s) if !*s => *s = true,
                        _ => return Err(format!("channel {c} defined twice or past {n}")),
                    }
                }
                let mut colours: Vec<u16> = defs.iter().filter(|d| d.1 == 0).map(|d| d.2).collect();
                colours.sort_unstable();
                let count = colours.len();
                if count == 0
                    || colours.windows(2).any(|w| w[0] == w[1])
                    || colours
                        .iter()
                        .enumerate()
                        .any(|(i, &a)| usize::from(a) != i + 1)
                    || space.map_or(count != 1 && count != 3, |k| count != k)
                {
                    return Err(match space {
                        Some(k) => format!("colour channels that are not {k} colours, each once"),
                        None => {
                            "colour channels that are not one or three colours, each once".into()
                        }
                    });
                }
                for &(c, t, a) in defs {
                    let fits = match t {
                        0 => true,
                        1 | 2 => a == 65535 || usize::from(a) <= count,
                        65535 => a == 65535 || usize::from(a) <= count,
                        _ => false,
                    };
                    if !fits {
                        return Err(format!(
                            "channel {c}'s definition: type {t}, association {a}"
                        ));
                    }
                }
                Ok((defs.clone(), count))
            }
        }
    }
}

/// Where the packet headers go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PackedHeaders {
    /// Before each packet's body.
    #[default]
    Inline,
    /// All of them in PPM marker segments in the main header, tile-part by tile-part.
    Main,
    /// Each tile-part's in PPT marker segments in its header.
    TileParts,
}

/// A region of interest coded by max-shift (Annex H): its coefficients are shifted above
/// every other coefficient of its components, so each layer and each pass carries the region
/// first, and a decoder needs nothing but the shift to undo it. The shift is the component's
/// most magnitude bit-planes, so its blocks are coded to twice that, at most 30: a fine 9-7
/// step can be too fine for it. Part 1 code-blocks only, with layers by rate, not by PSNR.
/// With the bypass style OpenJPEG (2.5.4) misreads such files, starting a shifted block's raw
/// passes as though the shift were not there; the engine reads them as Annex D counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roi {
    /// The region on the reference grid: `x0..x1` across, `y0..y1` down.
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    /// The components it applies to; empty for all.
    pub components: Vec<usize>,
}

/// One component to encode, its samples row by row.
#[derive(Debug, Clone, Copy)]
pub struct EncodeComponent<'a> {
    pub samples: &'a [i32],
    /// Bits a sample, 1 to 31, and whether signed.
    pub precision: u32,
    pub signed: bool,
    /// Subsampling on the reference grid; 1 for none.
    pub dx: u32,
    pub dy: u32,
}

/// How to encode.
#[derive(Debug, Clone)]
pub struct EncodeParams {
    /// The image's size and origin on the reference grid.
    pub width: u32,
    pub height: u32,
    pub x0: u32,
    pub y0: u32,
    /// The tile size and the tile grid's origin; `None` one tile.
    pub tile_size: Option<(u32, u32)>,
    pub tile_origin: (u32, u32),
    /// Lossless (5-3) where true; else 9-7 quantized by `step`.
    pub reversible: bool,
    /// The irreversible quantization step as a fraction of each component's range (2^precision):
    /// 1/256 is about one grey level of an 8-bit image. Each subband's step is this divided by
    /// its synthesis gain.
    pub step: f32,
    /// Wavelet decomposition levels.
    pub levels: u8,
    /// Code-block width and height exponents (64 is 6); their sum at most 12.
    pub code_block: (u8, u8),
    /// Precinct exponents for each resolution, lowest first; empty for the largest.
    pub precincts: Vec<(u8, u8)>,
    pub progression: Progression,
    /// Progression order changes, written in a POC marker in the main header.
    pub progression_changes: Vec<ProgressionChange>,
    /// The colour transform over the first three components (RCT or ICT), where they are
    /// alike.
    pub mct: bool,
    /// HTJ2K code-blocks in place of Part 1's.
    pub ht: bool,
    /// With `ht`, HTMIX: each code-block coded both ways and kept as whichever is smaller,
    /// HT or Part 1 by `code_block_style` (which may not bypass or terminate each pass).
    pub mixed: bool,
    /// Part 2's arbitrary decomposition (DFS): each level's split, the finest first, 1 both
    /// ways, 2 across alone, 3 down alone. Empty for both ways at every level.
    pub decomposition: Vec<u8>,
    /// Part 2's sub-level decompositions (ADS), written with a DFS (of `decomposition`, or
    /// both ways at every level).
    pub sub_levels: Option<SubLevels>,
    /// Part 2's array-based multiple component transform over every component, irreversible:
    /// its decoding matrix and offsets, which stand for the components' level shifts.
    pub array_mct: Option<ArrayMct>,
    /// Part 2's arbitrary wavelet kernel (ATK), in place of the 5-3 or the 9-7: its
    /// reversibility must be `reversible`'s.
    pub kernel: Option<Kernel>,
    /// Part 2's non-linear point transform (NLT) of every component.
    pub nlt: Option<NonLinearity>,
    /// Part 2's variable DC offsets (DCO, T.801 Annex B), one a component, subtracted from
    /// its samples in place of the level shift: empty for the level shift. Written as 16-bit
    /// integers where all fit, else 32-bit floats (up to 2^24). Not with `array_mct`, whose
    /// offsets stand for the shifts. An offset far from the middle of a component's range
    /// may need another guard bit (B.3).
    pub dc_offsets: Vec<i32>,
    /// Part 2's variable scalar quantization (T.801 Annex C): the dead-zone adjustment nz,
    /// -1 to below 1, for every sub-band of an irreversible coding; 0 is Part 1's dead-zone.
    /// Read to 15 fractional bits, and written with one adjustment for every band
    /// (quantization style 4).
    pub dead_zone: f32,
    /// Part 2's trellis coded quantization (T.801 Annex D) of an irreversible coding: each
    /// code-block's indices chosen by the Viterbi search of D.3 over the eight-state trellis,
    /// written as quantization style 10 with Rsiz 0x0004. Part 1 code-blocks only, with no
    /// region of interest and no dead-zone adjustment (as the decoder reads it).
    pub tcq: bool,
    /// Part 1's code-block style (bypass 0x01, reset 0x02, terminate each pass 0x04, causal
    /// 0x08, predictable termination 0x10, segmentation symbols 0x20).
    pub code_block_style: u8,
    /// Part 2's block coder extension (T.801 (06/2021) Annex P, from Amendment 4), with
    /// bypass in `code_block_style`: the raw passes start at the 2nd (1), 3rd (2) or 4th (3)
    /// significant bit-plane instead of Part 1's 5th (0, the default). Written as Scod bit
    /// 5 and SXcod, with Rsiz 0xC000 and a CAP marker (Ccap2 bit 15). Not with HT.
    pub bypass_extension: u8,
    /// SOP before each packet, EPH after each packet header.
    pub sop: bool,
    pub eph: bool,
    pub tile_parts: TileParts,
    /// Where the packet headers go: inline, or packed into PPM or PPT marker segments (with
    /// their EPH markers; SOP markers stay before the bodies).
    pub packed_headers: PackedHeaders,
    /// A TLM marker listing every tile-part's length.
    pub tlm: bool,
    /// PLT markers in each tile-part header listing the length of each of its packets: the
    /// packet's bytes in the tile-part, its SOP marker included and, where the headers are
    /// packed, its header not.
    pub plt: bool,
    /// A COM marker.
    pub comment: Option<String>,
    /// A region of interest, coded by max-shift (Part 1 code-blocks only).
    pub roi: Option<Roi>,
    /// A digital-cinema profile: the codestream is checked against it and marked with it, its
    /// tile-parts split by component, the 4K profile's progression changes written, and its
    /// size kept within the profile's caps. [`EncodeParams::cinema`] gives settings it
    /// admits.
    pub cinema: Option<Cinema>,
    /// A JP2 file (or JPH for HTJ2K) around the codestream.
    pub jp2: bool,
    /// Further boxes for that file.
    pub jp2_boxes: Jp2Boxes,
    /// Guard bits, 0 to 7.
    pub guard_bits: u8,
    /// Threads to code code-blocks on.
    pub threads: usize,
    /// Quality layers, each the bits per pixel of the image the codestream holds up to and
    /// including it, rising; `f64::INFINITY` for every pass the blocks hold. Empty for one
    /// layer holding every pass. Part 1 blocks are cut at any pass on their convex hull. HT
    /// blocks go wholly into one layer: where every layer has a rate, coded to the depth on
    /// their hull that layer's rate chooses (their cleanup pass at a coarser bit-plane), which
    /// later layers cannot refine; with a lossless last layer, at their full depth.
    pub layers: Vec<f64>,
    /// Quality layers by PSNR in place of `layers`: each the decibels of the image the
    /// codestream holds up to and including it, rising; `f64::INFINITY` for every pass the
    /// blocks hold. The PSNR is estimated, as the rate control sees it, over every component's
    /// samples together against the largest component's peak, the colour transform's gains
    /// counted; each layer takes the fewest passes that reach it. Decoded, layers land within
    /// about a decibel of their targets. HT blocks, as with `layers`, are cut by depth in the
    /// first layer that takes them.
    pub layer_psnr: Vec<f64>,
    /// HT only, for testing decoders: code each block's last bit-plane in SigProp and MagRef
    /// passes rather than in the cleanup pass.
    #[doc(hidden)]
    pub ht_refinement: bool,
    /// With `mixed`, for testing decoders: HT and Part 1 blocks in a checkerboard of blocks,
    /// in place of the smaller.
    #[doc(hidden)]
    pub mixed_alternate: bool,
}

impl Default for EncodeParams {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            x0: 0,
            y0: 0,
            tile_size: None,
            tile_origin: (0, 0),
            reversible: true,
            step: 1.0 / 256.0,
            levels: 5,
            code_block: (6, 6),
            precincts: Vec::new(),
            progression: Progression::Lrcp,
            progression_changes: Vec::new(),
            mct: true,
            ht: false,
            mixed: false,
            decomposition: Vec::new(),
            sub_levels: None,
            kernel: None,
            nlt: None,
            dc_offsets: Vec::new(),
            dead_zone: 0.0,
            tcq: false,
            array_mct: None,
            code_block_style: 0,
            bypass_extension: 0,
            sop: false,
            eph: false,
            tile_parts: TileParts::One,
            packed_headers: PackedHeaders::Inline,
            tlm: false,
            plt: false,
            comment: None,
            roi: None,
            cinema: None,
            jp2: false,
            jp2_boxes: Jp2Boxes::default(),
            guard_bits: 2,
            threads: 1,
            layers: Vec::new(),
            layer_psnr: Vec::new(),
            ht_refinement: false,
            mixed_alternate: false,
        }
    }
}

fn request<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Request(m.into()))
}

/// A bit writer for packet headers, a byte of 0xFF followed by one holding seven bits.
struct BitWriter {
    out: Vec<u8>,
    buf: u32,
    ct: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            buf: 0,
            ct: 8,
        }
    }

    fn byte_out(&mut self) {
        self.buf = (self.buf << 8) & 0xffff;
        self.ct = if self.buf == 0xff00 { 7 } else { 8 };
        self.out.push((self.buf >> 8) as u8);
    }

    fn bit(&mut self, b: u32) {
        if self.ct == 0 {
            self.byte_out();
        }
        self.ct -= 1;
        self.buf |= b << self.ct;
    }

    fn write(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.bit((v >> i) & 1);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.byte_out();
        if self.ct == 7 {
            self.byte_out();
        }
        self.out
    }
}

/// A tag tree's encoder (B.10.2).
struct TagEncoder {
    parent: Vec<usize>,
    value: Vec<i32>,
    low: Vec<i32>,
    known: Vec<bool>,
}

impl TagEncoder {
    fn new(w: usize, h: usize, leaves: &[i32]) -> Self {
        let mut levels = vec![(w, h)];
        let (mut lw, mut lh) = (w, h);
        while lw * lh > 1 {
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
            levels.push((lw, lh));
        }
        let total: usize = levels.iter().map(|(a, b)| a * b).sum();
        let mut parent = vec![usize::MAX; total];
        let mut value = vec![i32::MAX; total];
        value[..leaves.len()].copy_from_slice(leaves);
        let mut start = 0;
        for l in 0..levels.len() - 1 {
            let (aw, ah) = levels[l];
            let next = start + aw * ah;
            let pw = levels[l + 1].0;
            for y in 0..ah {
                for x in 0..aw {
                    let p = next + (y / 2) * pw + x / 2;
                    parent[start + y * aw + x] = p;
                    value[p] = value[p].min(value[start + y * aw + x]);
                }
            }
            start = next;
        }
        Self {
            parent,
            value,
            low: vec![0; total],
            known: vec![false; total],
        }
    }

    fn encode(&mut self, bits: &mut BitWriter, leaf: usize, threshold: i32) {
        let mut path = vec![leaf];
        while self.parent[*path.last().expect("a node")] != usize::MAX {
            let p = self.parent[*path.last().expect("a node")];
            path.push(p);
        }
        let mut low = 0;
        for &node in path.iter().rev() {
            if low > self.low[node] {
                self.low[node] = low;
            } else {
                low = self.low[node];
            }
            while low < threshold {
                if low >= self.value[node] {
                    if !self.known[node] {
                        bits.bit(1);
                        self.known[node] = true;
                    }
                    break;
                }
                bits.bit(0);
                low += 1;
            }
            self.low[node] = low;
        }
    }
}

/// One code-block to code: its component, place in the tile-component's coefficients, size,
/// subband, bit-planes and step, and the precinct it belongs to.
struct Job {
    c: usize,
    precinct: (usize, usize, usize, usize),
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    kind: u8,
    mb: u8,
    delta: f64,
    stride: usize,
    /// The squared synthesis norm of the block's subband times its step squared: what one
    /// squared quantization step of error there costs the image.
    weight: f64,
    /// The region of interest's coefficients in the block, `x0..x1` by `y0..y1` from its
    /// corner, and the component's shift (0 for none).
    roi: Option<(usize, usize, usize, usize)>,
    shift: u8,
}

/// One coded code-block.
#[derive(Default, Clone)]
struct Coded {
    /// Coded by the HT block coder.
    ht: bool,
    zero_planes: u8,
    /// Each terminated segment's bytes and passes.
    segments: Vec<(usize, u16)>,
    data: Vec<u8>,
    /// The truncation points on the block's convex hull, (passes, slope), slopes falling.
    hull: Vec<(u16, f64)>,
    /// Each pass's truncation point in bytes from the block's start.
    pass_ends: Vec<usize>,
    /// An HT block's coarser codings, its cleanup pass at bit-plane 1, 2 and up, the coarsest
    /// first: with them its hull counts choices, not passes, choice `v` the `v`th of these and
    /// the last the block itself.
    depths: Vec<Coded>,
    /// The weighted distortion the block holds left out, and what a cut of `v` (passes, or
    /// choices with depths) removes of it, at `v - 1`.
    energy: f64,
    removed: Vec<f64>,
}

impl Coded {
    fn passes(&self) -> u16 {
        self.segments.iter().map(|s| s.1).sum()
    }

    /// The most a cut may give the block: its passes, or with depths its choices.
    fn top(&self) -> u16 {
        if self.depths.is_empty() {
            self.passes()
        } else {
            self.depths.len() as u16 + 1
        }
    }

    /// The weighted distortion left after a cut of `v`.
    fn left(&self, v: u16) -> f64 {
        let gone = match usize::from(v).min(self.removed.len()) {
            0 => 0.0,
            v => self.removed[v - 1],
        };
        (self.energy - gone).max(0.0)
    }

    /// The coding a cut of `v` writes.
    fn chosen(&self, v: u16) -> &Coded {
        match usize::from(v) {
            0 => self,
            v if v <= self.depths.len() => &self.depths[v - 1],
            _ => self,
        }
    }
}

/// An HT block coded at every depth from its cleanup at bit-plane `planes - 1` to its own,
/// each kept or left out whole: the block with its depths and its hull over them.
fn ht_depths(
    full: Coded,
    q: &[i32],
    w: usize,
    h: usize,
    mb: u8,
    weight: f64,
    lossy: bool,
) -> Result<Coded> {
    let most = q.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let planes = 32 - most.leading_zeros();
    if full.passes() == 0 || planes < 2 {
        return Ok(whole(full, q, weight, lossy));
    }
    let half = if lossy { 0.5 } else { 0.0 };
    // The distortion a coding at depth `k` removes: each sample's error before less after,
    // the decoder taking a truncated magnitude to the middle of its interval.
    let gain = |k: u32| -> f64 {
        q.iter()
            .filter(|v| **v != 0)
            .map(|v| {
                let m = f64::from(v.unsigned_abs()) + half;
                let t = v.unsigned_abs() >> k;
                let r = if t == 0 {
                    0.0
                } else if k == 0 {
                    f64::from(t) + half
                } else {
                    (f64::from(t) + 0.5) * f64::from(1_u32 << k)
                };
                m * m - (m - r) * (m - r)
            })
            .sum::<f64>()
            * weight
    };
    let mut depths = Vec::new();
    for k in (1..planes).rev() {
        let shifted: Vec<i32> = q
            .iter()
            .map(|&v| if v < 0 { -((-v) >> k) } else { v >> k })
            .collect();
        let block = ht::encode_ht_cleanup_block(&shifted, w as u16, h as u16, w, mb - k as u8)
            .map_err(|e| Error::Request(format!("HT code-block: {e}")))?
            .expect("a block with a sample at this depth");
        let mut coded = whole(
            Coded {
                zero_planes: block.missing_most_significant_bitplanes,
                segments: vec![(block.segment.len(), 1)],
                data: block.segment,
                ht: true,
                ..Coded::default()
            },
            &shifted,
            1.0,
            false,
        );
        coded.hull.clear();
        depths.push((coded, gain(k)));
    }
    let mut full = whole(full, q, weight, lossy);
    let ends: Vec<usize> = depths
        .iter()
        .map(|(c, _)| c.data.len())
        .chain([full.data.len()])
        .collect();
    let gains: Vec<f64> = depths.iter().map(|d| d.1).chain([gain(0)]).collect();
    full.hull = rate::hull(&ends, &gains);
    full.removed = gains;
    full.depths = depths.into_iter().map(|d| d.0).collect();
    Ok(full)
}

/// An HT block, kept or left out whole: its passes end with their segments, its one hull
/// point the distortion its every pass removes.
fn whole(mut coded: Coded, q: &[i32], weight: f64, lossy: bool) -> Coded {
    let passes = coded.passes();
    if passes == 0 {
        return coded;
    }
    let mut end = 0;
    coded.pass_ends.clear();
    for &(len, n) in &coded.segments {
        end += len;
        coded
            .pass_ends
            .extend(std::iter::repeat_n(end, usize::from(n)));
    }
    let half = if lossy { 0.5 } else { 0.0 };
    let gain: f64 = q
        .iter()
        .filter(|v| **v != 0)
        .map(|v| {
            let t = f64::from(v.unsigned_abs()) + half;
            t * t
        })
        .sum::<f64>()
        * weight;
    coded.hull = vec![(passes, gain / end.max(1) as f64)];
    coded.energy = gain;
    coded.removed = vec![gain; usize::from(passes)];
    coded
}

fn floor_log2(n: u32) -> u32 {
    31 - n.max(1).leading_zeros()
}

/// The passes of each segment a code-block style terminates (B.10.7).
/// A code-block's passes in each codeword segment, by `style` (the style byte, with SXcod in
/// bits 8 and 9: where bypass's raw passes start, Annex P of T.801).
pub(crate) fn segment_passes(style: u16, passes: u16) -> Vec<u16> {
    if style & 0x04 != 0 {
        return vec![1; usize::from(passes)];
    }
    if style & 0x01 != 0 {
        let first = bypass_start(style);
        let mut out = vec![passes.min(first)];
        let mut left = passes.saturating_sub(first);
        let mut raw = true;
        while left > 0 {
            let take = left.min(if raw { 2 } else { 1 });
            out.push(take);
            left -= take;
            raw = !raw;
        }
        return out;
    }
    vec![passes]
}

/// The first coding pass selective arithmetic bypass leaves raw: Part 1's 10, or with
/// T.801 Annex P's SXcod (bits 8 and 9 of `style`) 1, 4 or 7, the 2nd, 3rd or 4th
/// significant bit-plane's significance pass.
pub(crate) fn bypass_start(style: u16) -> u16 {
    [10, 1, 4, 7][usize::from((style >> 8) & 3)]
}

/// The passes for packet headers' Table B.4.
fn write_passes(bits: &mut BitWriter, n: u32) {
    match n {
        1 => bits.write(0, 1),
        2 => bits.write(2, 2),
        3..=5 => bits.write(0xc | (n - 3), 4),
        6..=36 => bits.write(0x1e0 | (n - 6), 9),
        _ => bits.write(0xff80 | (n - 37), 16),
    }
}

/// The 1-D synthesis gain of an impulse in a subband reached by `path`'s splits, the first
/// first, each into its high half where set.
fn synthesis_gain(path: &[bool]) -> f64 {
    let levels = path.len() as u32;
    let n = 1_usize << (levels + 6);
    let mut cur = vec![0.0; n >> levels];
    let mid = (n >> levels) / 2;
    cur[mid] = 1.0;
    for level in (0..levels).rev() {
        let len = n >> level;
        let mut x = vec![0.0; len];
        let odd = usize::from(path[level as usize]);
        for (i, &v) in cur.iter().enumerate().take(len / 2) {
            x[2 * i + odd] = v;
        }
        dwt::standard_inverse_line_97(&mut x);
        cur = x;
    }
    cur.iter().map(|v| v * v).sum::<f64>().sqrt()
}

/// A subband of a decomposition: the high halves on its level's splits (Part 1's gain
/// exponent), and its splits across and down from the image, the first first.
struct BandInfo {
    highs: i32,
    path_x: Vec<bool>,
    path_y: Vec<bool>,
}

/// Each subband of a decomposition in codestream order, LL first.
fn band_list(params: &EncodeParams) -> Result<Vec<BandInfo>> {
    let levels = u32::from(params.levels);
    let ads = params.sub_levels.as_ref().map(|s| crate::markers::Ads {
        index: 1,
        theta: s.most.clone(),
        structure: s.splits.clone(),
    });
    let plan = crate::decomp::plan(params.levels, &params.decomposition, ads.as_ref())
        .map_err(|e| Error::Request(format!("sub-levels the decomposition cannot take: {e}")))?;
    let mut out = Vec::new();
    for (r, bands) in plan.bands.iter().enumerate() {
        let (nx, ny) = crate::tile::splits(&params.decomposition, levels, levels - r as u32);
        for b in bands {
            let mut path_x = vec![false; nx as usize];
            let mut path_y = vec![false; ny as usize];
            let mut highs = 0;
            for st in &b.steps {
                if st.across() {
                    path_x.push(st.high_x);
                    highs += i32::from(st.high_x);
                }
                if st.down() {
                    path_y.push(st.high_y);
                    highs += i32::from(st.high_y);
                }
            }
            out.push(BandInfo {
                highs,
                path_x,
                path_y,
            });
        }
    }
    Ok(out)
}

/// Annex D's eight-state trellis: A1 (rather than A0) in states 2, 3, 6 and 7 (Table D.4),
/// and the next state by the index's parity (Table D.5), as the decoder walks it.
const TCQ_A1: [bool; 8] = [false, false, true, true, false, false, true, true];
const TCQ_NEXT: [[usize; 2]; 8] = [
    [0, 4],
    [4, 0],
    [1, 5],
    [5, 1],
    [6, 2],
    [2, 6],
    [7, 3],
    [3, 7],
];

/// The decoder's reconstruction (D.4.1, Figure D.2, r = 1/8) of union index `q` (after A1's
/// negation) in half steps.
fn tcq_level(a1: bool, q: i32) -> f64 {
    let r = match (a1, q.signum()) {
        (_, 0) => 0,
        (false, 1) => 2 * q - 1,
        (false, _) => 2 * q,
        (true, 1) => 2 * q,
        (true, _) => 2 * q + 1,
    };
    let pull = if q.abs() <= 2 { 0.125 } else { 0.0 };
    f64::from(r) - f64::from(r.signum()) * pull
}

/// D.3's forward TCQ of one code-block sequence `x` (coefficients in half steps, scan order):
/// the indices, as written, whose trellis path the decoder reconstructs nearest `x` in
/// squared error, from state 0.
fn tcq_indices(x: &[f64]) -> Vec<i32> {
    let n = x.len();
    let mut cost = [f64::INFINITY; 8];
    cost[0] = 0.0;
    // For each sample and state: the state before and the index written.
    let mut back = vec![[(0_u8, 0_i32); 8]; n];
    for (k, &v) in x.iter().enumerate() {
        // The best index of each parity under each union quantizer (SQ of Table D.2).
        let centre = (v / 2.0).round() as i32;
        let mut best = [[(f64::INFINITY, 0_i32); 2]; 2];
        for (a, row) in best.iter_mut().enumerate() {
            for q in centre - 3..=centre + 3 {
                let e = v - tcq_level(a == 1, q);
                let slot = &mut row[(q.unsigned_abs() % 2) as usize];
                if e * e < slot.0 {
                    *slot = (e * e, q);
                }
            }
        }
        let mut next = [f64::INFINITY; 8];
        for s in 0..8 {
            if !cost[s].is_finite() {
                continue;
            }
            let a1 = TCQ_A1[s];
            for p in 0..2 {
                let (d, q) = best[usize::from(a1)][p];
                let ns = TCQ_NEXT[s][p];
                if cost[s] + d < next[ns] {
                    next[ns] = cost[s] + d;
                    // A1 negates the indices ±1 (the decoder negates them back).
                    let written = if a1 && q.abs() == 1 { -q } else { q };
                    back[k][ns] = (s as u8, written);
                }
            }
        }
        cost = next;
    }
    // Trace back from the cheapest last state.
    let mut s = (0..8)
        .min_by(|&a, &b| cost[a].total_cmp(&cost[b]))
        .unwrap_or(0);
    let mut out = vec![0; n];
    for k in (0..n).rev() {
        let (prev, q) = back[k][s];
        out[k] = q;
        s = usize::from(prev);
    }
    out
}

/// The dead-zone adjustment written (C-1): nz in units of 2^-15.
fn dead_zone_units(params: &EncodeParams) -> i16 {
    (f64::from(params.dead_zone) * 32768.0).round() as i16
}

fn quantization(params: &EncodeParams, precision: u32, extra_bit: bool) -> Result<Quant> {
    let range = precision + u32::from(extra_bit);
    let mut steps = Vec::new();
    for band in band_list(params)? {
        let r = range as i32 + band.highs;
        if params.reversible {
            if !(0..32).contains(&r) {
                return request(format!("a dynamic range of {r} bits"));
            }
            steps.push((r as u8, 0));
        } else {
            let g = synthesis_gain(&band.path_x) * synthesis_gain(&band.path_y);
            let delta = f64::from(params.step) * 2_f64.powi(precision as i32) / g;
            if !(delta > 0.0 && delta.is_finite()) {
                return request(format!("a quantization step of {}", params.step));
            }
            let mut e = r - delta.log2().floor() as i32;
            let mut m = ((delta / 2_f64.powi(r - e) - 1.0) * 2048.0).round() as i32;
            if m >= 2048 {
                m = 0;
                e -= 1;
            }
            if !(0..32).contains(&e) {
                return request(format!(
                    "a quantization step of {} the exponent cannot state",
                    params.step
                ));
            }
            steps.push((e as u8, m.clamp(0, 2047) as u16));
        }
    }
    let nz = dead_zone_units(params);
    Ok(Quant {
        style: match (params.reversible, nz) {
            (true, _) => 0,
            (false, _) if params.tcq => 10,
            (false, 0) => 2,
            (false, _) => 4,
        },
        guard: params.guard_bits,
        steps,
        nz: if nz == 0 { Vec::new() } else { vec![nz] },
    })
}

/// Rsiz's Part 2 bits for what the encoder writes (T.801 Table A.2): 0x8000 for any of them,
/// with 0x0020 for an arbitrary decomposition (DFS), 0x0040 for an ATK kernel and 0x0080 as
/// well because ours are whole-sample symmetric, 0x0100 for a multiple component transform
/// and 0x0200 for a non-linear point transform.
fn part2_capabilities(params: &EncodeParams) -> u16 {
    let bits = if params.decomposition.is_empty() {
        0
    } else {
        0x0020
    } | if params.kernel.is_some() { 0x00c0 } else { 0 }
        | if params.array_mct.is_some() {
            0x0100
        } else {
            0
        }
        | if params.nlt.is_some() { 0x0200 } else { 0 }
        | if params.dc_offsets.is_empty() {
            0
        } else {
            0x0001
        }
        | if dead_zone_units(params) != 0 {
            0x0002
        } else {
            0
        }
        | if params.tcq { 0x0004 } else { 0 };
    if bits == 0 { 0 } else { 0x8000 | bits }
}

fn marker(out: &mut Vec<u8>, code: u16, body: &[u8]) {
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
}

fn quant_body(q: &Quant) -> Vec<u8> {
    let mut b = vec![(q.guard << 5) | q.style];
    // Style 4 (Table A.13): one dead-zone adjustment, then a step a band.
    if q.style == 4 {
        b.extend_from_slice(&q.nz[0].to_be_bytes());
    }
    for &(e, m) in &q.steps {
        if q.style == 0 {
            b.push(e << 3);
        } else {
            b.extend_from_slice(&((u16::from(e) << 11) | m).to_be_bytes());
        }
    }
    b
}

/// Encode `components` by `params` into a codestream, or a JP2 or JPH file.
pub fn encode(components: &[EncodeComponent<'_>], params: &EncodeParams) -> Result<Vec<u8>> {
    if let Some(cinema) = params.cinema {
        if let Some(why) = cinema_refusal(cinema, components, params) {
            return request(why);
        }
        // One layer within the cap; the 4K profile's resolutions to 2K, then the last.
        let pixels = f64::from(params.width) * f64::from(params.height);
        let cap = cinema.caps().0 as f64 * 8.0 / pixels;
        let mut p = params.clone();
        p.layers = vec![params.layers.first().map_or(cap, |&l| l.min(cap))];
        p.tile_parts = TileParts::ByComponent;
        if cinema.four_k() {
            let top = params.levels;
            p.progression_changes = vec![
                ProgressionChange {
                    resolutions: 0..top,
                    components: 0..3,
                    layers: 1,
                    order: Progression::Cprl,
                },
                ProgressionChange {
                    resolutions: top..top + 1,
                    components: 0..3,
                    layers: 1,
                    order: Progression::Cprl,
                },
            ];
        }
        return encode_mapped(components, &p);
    }
    let Some(nlt) = &params.nlt else {
        return encode_mapped(components, params);
    };
    // The decoder's map undone first on each component: the binary complement (its own
    // inverse) on signed ones only, the gamma and table styles on all.
    let written = WrittenNlt::of(nlt)?;
    let mut mapped = Vec::with_capacity(components.len());
    for c in components {
        let complement = matches!(written, WrittenNlt::Complement);
        if !complement && c.precision > 31 {
            return request("a gamma- or table-style NLT of a component of more than 31 bits");
        }
        if (complement && !c.signed) || !(1..=32).contains(&c.precision) {
            mapped.push(None);
            continue;
        }
        let (low, high) = if c.signed {
            (
                -(1_i64 << (c.precision - 1)),
                (1_i64 << (c.precision - 1)) - 1,
            )
        } else {
            (0, (1_i64 << c.precision) - 1)
        };
        let mut v = Vec::with_capacity(c.samples.len());
        for &s in c.samples {
            let s = i64::from(s);
            if s < low || s > high {
                return request("a sample outside its component's range, for the NLT");
            }
            v.push(written.forward(s, c.precision, c.signed) as i32);
        }
        mapped.push(Some(v));
    }
    let components: Vec<EncodeComponent<'_>> = components
        .iter()
        .zip(&mapped)
        .map(|(c, m)| EncodeComponent {
            samples: m.as_deref().unwrap_or(c.samples),
            ..*c
        })
        .collect();
    encode_mapped(&components, params)
}

/// [`encode`] once any non-linear point transform is made.
fn encode_mapped(components: &[EncodeComponent<'_>], params: &EncodeParams) -> Result<Vec<u8>> {
    // Sub-levels need a DFS to name them: both ways at every level where none is given.
    let both_ways;
    let params = if params.sub_levels.is_some() && params.decomposition.is_empty() {
        both_ways = EncodeParams {
            decomposition: vec![1; usize::from(params.levels)],
            ..params.clone()
        };
        &both_ways
    } else {
        params
    };
    let n = components.len();
    if n == 0 || n > 16384 {
        return request("no components, or more than 16,384");
    }
    if params.width == 0 || params.height == 0 {
        return request("an empty image");
    }
    let (x1, y1) = (
        params
            .x0
            .checked_add(params.width)
            .ok_or(Error::Request("the image's extent".into()))?,
        params
            .y0
            .checked_add(params.height)
            .ok_or(Error::Request("the image's extent".into()))?,
    );
    let (tw, th) = params
        .tile_size
        .unwrap_or((x1 - params.tile_origin.0, y1 - params.tile_origin.1));
    let (tx0, ty0) = params.tile_origin;
    if tw == 0
        || th == 0
        || tx0 > params.x0
        || ty0 > params.y0
        || u64::from(tx0) + u64::from(tw) <= u64::from(params.x0)
        || u64::from(ty0) + u64::from(th) <= u64::from(params.y0)
    {
        return request("a tile grid that does not cover the image from its first tile");
    }
    if params.levels > 32
        || params.code_block.0 < 2
        || params.code_block.1 < 2
        || params.code_block.0 > 10
        || params.code_block.1 > 10
        || params.code_block.0 + params.code_block.1 > 12
    {
        return request(
            "decomposition levels past 32, or a code-block the standard does not allow",
        );
    }
    if params.guard_bits > 7 {
        return request("more than seven guard bits");
    }
    let boxes = &params.jp2_boxes;
    if *boxes != Jp2Boxes::default() && !params.jp2 {
        return request("JP2 boxes without a JP2 file");
    }
    for (across, down) in [boxes.capture_resolution, boxes.display_resolution]
        .into_iter()
        .flatten()
    {
        if resolution_fields(across).is_none() || resolution_fields(down).is_none() {
            return request("a resolution that is not a positive number a box can state");
        }
    }
    if boxes.icc_profile.as_ref().is_some_and(|p| p.len() < 128) {
        return request("an ICC profile shorter than its own header");
    }
    let space_colours = match boxes.color_space {
        None => None,
        Some(_) if boxes.icc_profile.is_some() => {
            return request("an enumerated colour space and an ICC profile both");
        }
        Some(space) => match enumerated_colours(space) {
            Some(k) => Some(k),
            None => {
                return request(format!(
                    "enumerated colour space {space}; a JP2 or JPH file takes 16 (sRGB), 17 \
                     (greyscale), 18 (sYCC) or 12 (CMYK)"
                ));
            }
        },
    };
    match boxes.channels.resolve(n, space_colours) {
        Err(e) => return request(e),
        Ok((_, colours)) => {
            if let Some(k) = space_colours
                && colours != k
            {
                return request(format!(
                    "{colours} colour channels for {}, which has {k}",
                    crate::color_space_name(boxes.color_space.unwrap_or(0)).unwrap_or("?")
                ));
            }
        }
    }
    let mut comps = Vec::with_capacity(n);
    for (c, e) in components.iter().enumerate() {
        if !(1..=31).contains(&e.precision) || e.dx == 0 || e.dy == 0 || e.dx > 255 || e.dy > 255 {
            return request(format!("component {c}'s precision or sampling"));
        }
        let w = x1.div_ceil(e.dx) - params.x0.div_ceil(e.dx);
        let h = y1.div_ceil(e.dy) - params.y0.div_ceil(e.dy);
        if e.samples.len() != (w as usize) * (h as usize) {
            return request(format!(
                "component {c} holds {} samples where its grid holds {}",
                e.samples.len(),
                w * h
            ));
        }
        comps.push(Component {
            precision: e.precision,
            signed: e.signed,
            dx: e.dx,
            dy: e.dy,
        });
    }
    let header = Header {
        x0: params.x0,
        y0: params.y0,
        x1,
        y1,
        tx0,
        ty0,
        tw,
        th,
        tiles_across: (x1 - tx0).div_ceil(tw),
        tiles_down: (y1 - ty0).div_ceil(th),
        components: comps.clone(),
    };
    if u64::from(header.tiles_across) * u64::from(header.tiles_down) > 65535 {
        return request("more than 65,535 tiles");
    }
    let mct = params.mct
        && params.array_mct.is_none()
        && n >= 3
        && (0..3).all(|c| {
            (
                comps[c].dx,
                comps[c].dy,
                comps[c].precision,
                comps[c].signed,
            ) == (
                comps[0].dx,
                comps[0].dy,
                comps[0].precision,
                comps[0].signed,
            )
        });
    let mut precincts = params.precincts.clone();
    if !precincts.is_empty() {
        if precincts.len() < usize::from(params.levels) + 1 {
            let last = *precincts.last().expect("one");
            precincts.resize(usize::from(params.levels) + 1, last);
        }
        if precincts.iter().skip(1).any(|&(x, y)| x == 0 || y == 0)
            || precincts.iter().any(|&(x, y)| x > 15 || y > 15)
        {
            return request("a precinct of size 1 above the lowest resolution, or past 2^15");
        }
    }
    let style = Style {
        levels: params.levels,
        cbw: params.code_block.0,
        cbh: params.code_block.1,
        cb_style: u16::from(params.bypass_extension) << 8
            | u16::from(if params.ht && params.mixed {
                0xc0 | (params.code_block_style & 0x3f)
            } else if params.ht {
                0x40 | (params.code_block_style & 0x08)
            } else {
                params.code_block_style & 0x3f
            }),
        reversible: params.reversible,
        precincts: if precincts.is_empty() {
            vec![(15, 15); usize::from(params.levels) + 1]
        } else {
            precincts.clone()
        },
        decomposition: params.decomposition.clone(),
        ads: params.sub_levels.as_ref().map(|s| crate::markers::Ads {
            index: 1,
            theta: s.most.clone(),
            structure: s.splits.clone(),
        }),
        kernel: params.kernel.as_ref().map(Kernel::internal),
    };
    let quants = (0..n)
        .map(|c| {
            quantization(
                params,
                comps[c].precision,
                mct && c < 3 && params.reversible,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut magb = 0_u32;
    for q in &quants {
        for &(e, _) in &q.steps {
            let mb = u32::from(e) + u32::from(q.guard) - 1;
            if mb > 30 {
                return request(format!(
                    "{mb} magnitude bit-planes, past the 30 this coder holds"
                ));
            }
            magb = magb.max(mb);
        }
    }
    // Each component's region-of-interest shift: its most magnitude bit-planes, so every
    // coefficient outside the region lies below it.
    let mut shifts = vec![0_u8; n];
    if let Some(roi) = &params.roi {
        if params.ht {
            return request("a region of interest needs Part 1 code-blocks");
        }
        if !params.layer_psnr.is_empty() {
            // Shifted coefficients' distortion is no estimate of the image's.
            return request("a region of interest with layers by rate, not by PSNR");
        }
        if roi.x0 >= roi.x1 || roi.y0 >= roi.y1 || roi.components.iter().any(|&c| c >= n) {
            return request("an empty region of interest, or one naming no component");
        }
        for (c, q) in quants.iter().enumerate() {
            if roi.components.is_empty() || roi.components.contains(&c) {
                let most = q
                    .steps
                    .iter()
                    .map(|&(e, _)| u32::from(e) + u32::from(q.guard) - 1)
                    .max()
                    .unwrap_or(0);
                if 2 * most > 30 {
                    return request(format!(
                        "component {c}'s region of interest needs {} bit-planes, past 30",
                        2 * most
                    ));
                }
                shifts[c] = most as u8;
            }
        }
    }
    let code_of = |p: Progression| match p {
        Progression::Lrcp => 0,
        Progression::Rlcp => 1,
        Progression::Rpcl => 2,
        Progression::Pcrl => 3,
        Progression::Cprl => 4,
    };
    let order = code_of(params.progression);
    let layer_count = params.layers.len().max(params.layer_psnr.len()).max(1);
    // The changes, then everything in the main order; the sequencer writes each packet once.
    let changes: Vec<crate::markers::Poc> = if params.progression_changes.is_empty() {
        Vec::new()
    } else {
        let resolutions = params.levels + 1;
        if params.progression_changes.len() > 9000
            || params.progression_changes.iter().any(|c| {
                c.resolutions.start >= c.resolutions.end
                    || c.resolutions.end > resolutions
                    || c.components.start >= c.components.end
                    || usize::from(c.components.end) > n
                    || c.layers == 0
                    || usize::from(c.layers) > layer_count
            })
        {
            return request(
                "a progression change past the resolutions, components or layers, or empty",
            );
        }
        params
            .progression_changes
            .iter()
            .map(|c| crate::markers::Poc {
                rs: c.resolutions.start,
                cs: c.components.start,
                lye: c.layers,
                re: c.resolutions.end,
                ce: c.components.end,
                order: code_of(c.order),
            })
            // The 4K cinema profile's two changes cover every packet, and it has no more.
            .chain(params.cinema.is_none().then_some(crate::markers::Poc {
                rs: 0,
                cs: 0,
                lye: layer_count as u16,
                re: resolutions,
                ce: n as u16,
                order,
            }))
            .collect()
    };
    if params.tile_parts == TileParts::ByResolution
        && (order > 2 || !params.progression_changes.is_empty())
    {
        // Changes could return to a resolution, and a tile holds at most 255 tile-parts.
        return request(
            "tile-parts by resolution need LRCP, RLCP or RPCL, without progression changes",
        );
    }

    if params.mixed && (!params.ht || params.code_block_style & 0x05 != 0) {
        return request("HTMIX needs HT, and Part 1 blocks that neither bypass nor end each pass");
    }
    if !params.dc_offsets.is_empty()
        && (params.dc_offsets.len() != components.len() || params.array_mct.is_some())
    {
        return request(
            "DC offsets need one a component, and not a multiple component transform (A.3.1)",
        );
    }
    if params.dc_offsets.iter().any(|o| o.unsigned_abs() > 1 << 24) {
        return request("a DC offset past 2^24");
    }
    if !(-1.0..1.0).contains(&params.dead_zone)
        || (params.reversible && dead_zone_units(params) != 0)
    {
        return request(
            "a dead-zone adjustment needs -1 to below 1, and an irreversible coding (Annex C)",
        );
    }
    if params.tcq
        && (params.reversible
            || params.ht
            || params.mixed
            || params.roi.is_some()
            || dead_zone_units(params) != 0)
    {
        return request(
            "trellis coded quantization needs an irreversible coding, Part 1 code-blocks, no \
             region of interest and no dead-zone adjustment (Annex D)",
        );
    }
    if params.bypass_extension != 0
        && (params.bypass_extension > 3 || params.ht || params.code_block_style & 0x05 != 0x01)
    {
        return request(
            "the block coder extension needs 1 to 3, Part 1 blocks, and bypass without \
             terminating each pass",
        );
    }
    if !params.decomposition.is_empty()
        && (params.decomposition.len() != usize::from(params.levels)
            || params.decomposition.iter().any(|t| !(1..=3).contains(t)))
    {
        return request("a decomposition of another number of levels, or a split not 1 to 3");
    }
    if let Some(sub) = &params.sub_levels {
        if sub.most.is_empty()
            || sub.most.len() > 255
            || sub.splits.len() > 255
            || sub.most.iter().any(|m| !(1..=3).contains(m))
            || sub.splits.iter().any(|&t| t > 3)
        {
            return request(
                "sub-levels of 1 to 3 a level and splits of 0 to 3, at most 255 of each",
            );
        }
        let ads = style.ads.as_ref().expect("sub-levels");
        let plan =
            crate::decomp::plan(params.levels, &params.decomposition, Some(ads)).map_err(|e| {
                Error::Request(format!("sub-levels the decomposition cannot take: {e}"))
            })?;
        for (r, bands) in plan.bands.iter().enumerate().skip(1) {
            let (ppx, ppy) = style.precincts[r];
            for b in bands {
                let dx = b.steps.iter().filter(|s| s.across()).count();
                let dy = b.steps.iter().filter(|s| s.down()).count();
                if dx > usize::from(ppx) || dy > usize::from(ppy) {
                    return request(format!(
                        "precincts at resolution {r} smaller than its sub-bands' splits need"
                    ));
                }
            }
        }
    }
    if let Some(k) = &params.kernel
        && (k.reversible != params.reversible
            || k.steps.is_empty()
            || k.steps.len() > 255
            || k.steps
                .iter()
                .any(|(a, _, e)| a.is_empty() || a.len() > 255 || *e > 31)
            || (k.reversible
                && k.steps
                    .iter()
                    .flat_map(|s| &s.0)
                    .any(|c| c.fract() != 0.0 || c.abs() > 32767.0))
            || !(k.k.is_finite() && k.k != 0.0))
    {
        return request("an ATK kernel unlike `reversible`, or with steps it cannot state");
    }
    let mct_inverse = match &params.array_mct {
        None => None,
        Some(a) => {
            if params.reversible
                || a.matrix.len() != components.len() * components.len()
                || a.offsets.len() != components.len()
                || a.offsets.iter().any(|o| o.fract() != 0.0)
                || components
                    .iter()
                    .any(|c| (c.dx, c.dy) != (components[0].dx, components[0].dy))
            {
                return request(
                    "an array-based transform needs the irreversible wavelet, equally sampled \
                     components, a square matrix and whole offsets",
                );
            }
            Some(
                invert(&a.matrix, components.len())
                    .ok_or_else(|| Error::Request("a singular component transform".into()))?,
            )
        }
    };
    if !params.layers.is_empty() && !params.layer_psnr.is_empty() {
        return request("layers by rate or by PSNR, not both");
    }
    // The layers' targets: bits per pixel, or decibels.
    let by_psnr = !params.layer_psnr.is_empty();
    let targets = if by_psnr {
        &params.layer_psnr
    } else {
        &params.layers
    };
    let layered = !targets.is_empty();
    // HT blocks are cut by depth where every layer has a target, since a block a layer takes
    // whole cannot be refined by a later one; with a lossless last layer they are kept whole.
    let depths = layered && params.ht && !params.mixed && targets.iter().all(|l| l.is_finite());
    if targets.windows(2).any(|w| w[1] < w[0] || w[1].is_nan())
        || targets.iter().any(|r| r.is_nan() || *r <= 0.0)
        || targets.len() > 65535
    {
        return request("layers' targets must be positive and rising, at most 65,535");
    }
    // What a unit of each component's distortion costs the image: its colour transform's
    // synthesis gain, the sum of its column's squares.
    let norms: Vec<f64> = (0..n)
        .map(|c| match (&params.array_mct, mct && c < 3) {
            (Some(a), _) => (0..n).map(|j| f64::from(a.matrix[j * n + c]).powi(2)).sum(),
            (None, true) if params.reversible => [3.0, 11.0 / 16.0, 11.0 / 16.0][c],
            (None, true) => [
                3.0,
                0.344_13_f64.powi(2) + 1.772_f64.powi(2),
                1.402_f64.powi(2) + 0.714_14_f64.powi(2),
            ][c],
            _ => 1.0,
        })
        .collect();
    let mut gain_memo = std::collections::HashMap::new();
    let mut gains = |path: &[bool]| {
        *gain_memo
            .entry(path.to_vec())
            .or_insert_with(|| synthesis_gain(path))
    };
    // Each tile's tile-parts.
    let mut works: Vec<TileWork> = Vec::new();
    for t in 0..header.tile_count() {
        let rect = header.tile_rect(t);
        let mut tcs: Vec<TileComp> = (0..n)
            .map(|c| make_comp(comps[c], &style, &quants[c], &[], rect))
            .collect::<Result<_>>()?;
        // Samples, DC shift, colour transform, wavelet, quantization: each component's
        // coefficients in place.
        let mut ints: Vec<Vec<i32>> = Vec::with_capacity(n);
        let mut floats: Vec<Vec<f32>> = Vec::with_capacity(n);
        for (c, e) in components.iter().enumerate() {
            let top = tcs[c].res.last().expect("a resolution");
            let (w, h) = ((top.x1 - top.x0) as usize, (top.y1 - top.y0) as usize);
            let cw = (x1.div_ceil(e.dx) - params.x0.div_ceil(e.dx)) as usize;
            let (ox, oy) = (
                (top.x0 - params.x0.div_ceil(e.dx)) as usize,
                (top.y0 - params.y0.div_ceil(e.dy)) as usize,
            );
            // Part 2's DC offset in place of the level shift (B-3).
            let shift = match params.dc_offsets.get(c) {
                Some(&o) => o,
                None if e.signed => 0,
                None => 1_i32 << (e.precision - 1),
            };
            let mut plane = Vec::with_capacity(w * h);
            for y in 0..h {
                let row = &e.samples[(oy + y) * cw + ox..(oy + y) * cw + ox + w];
                plane.extend(row.iter().map(|&v| v.wrapping_sub(shift)));
            }
            ints.push(plane);
        }
        if let (Some(inv), Some(a)) = (&mct_inverse, &params.array_mct) {
            // The decoder's transform undone: its offsets for the level shifts.
            let shifts: Vec<f64> = components
                .iter()
                .zip(&a.offsets)
                .map(|(e, &o)| {
                    let shift = if e.signed {
                        0.0
                    } else {
                        f64::from(1_u32 << (e.precision - 1))
                    };
                    shift - f64::from(o)
                })
                .collect();
            let len = ints[0].len();
            let mut out = vec![vec![0.0_f32; len]; n];
            let mut x = vec![0.0_f64; n];
            for i in 0..len {
                for c in 0..n {
                    x[c] = f64::from(ints[c][i]) + shifts[c];
                }
                for (j, row) in out.iter_mut().enumerate() {
                    row[i] = (0..n).map(|k| inv[j * n + k] * x[k]).sum::<f64>() as f32;
                }
            }
            floats = out;
        }
        if mct {
            let same = (1..3).all(|c| ints[c].len() == ints[0].len());
            if same {
                let (a, rest) = ints.split_at_mut(1);
                let (b, rest) = rest.split_at_mut(1);
                if params.reversible {
                    for ((r, g), bl) in a[0].iter_mut().zip(b[0].iter_mut()).zip(rest[0].iter_mut())
                    {
                        let (rr, gg, bb) = (*r, *g, *bl);
                        *r = (rr + 2 * gg + bb) >> 2;
                        *g = bb - gg;
                        *bl = rr - gg;
                    }
                } else {
                    let mut f: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                    for i in 0..a[0].len() {
                        let (r, g, bl) = (a[0][i] as f32, b[0][i] as f32, rest[0][i] as f32);
                        f[0].push(0.299 * r + 0.587 * g + 0.114 * bl);
                        f[1].push(-0.168_75 * r - 0.331_26 * g + 0.5 * bl);
                        f[2].push(0.5 * r - 0.418_69 * g - 0.081_31 * bl);
                    }
                    floats.extend(f);
                }
            }
        }
        if !params.reversible {
            let have = floats.len();
            floats.extend(
                ints[have..n]
                    .iter()
                    .map(|p| p.iter().map(|&v| v as f32).collect()),
            );
        }
        // Each component's transform, on threads of their own where asked.
        let general = style.kernel.is_some() || !style.decomposition.is_empty();
        let kernel = &style.kernel;
        let forward_int = |plane: &mut Vec<i32>, res: &[crate::tile::Res]| {
            let w = (res.last().expect("a resolution").x1 - res.last().expect("a resolution").x0)
                as usize;
            match kernel {
                Some(k) => {
                    dwt::forward_general(plane, w, res, |x, cas| dwt::atk_forward_i32(x, cas, k))
                }
                None if general => dwt::forward_general(plane, w, res, dwt::forward_53_slice),
                None => dwt::forward_53(plane, w, res),
            }
        };
        let forward_float = |plane: &mut Vec<f32>, res: &[crate::tile::Res]| {
            let w = (res.last().expect("a resolution").x1 - res.last().expect("a resolution").x0)
                as usize;
            match kernel {
                Some(k) => {
                    dwt::forward_general(plane, w, res, |x, cas| dwt::atk_forward_f32(x, cas, k))
                }
                None if general => dwt::forward_general(plane, w, res, dwt::forward_97_slice),
                None => dwt::forward_97(plane, w, res),
            }
        };
        let parallel = params.threads > 1 && n > 1;
        if params.reversible {
            if parallel {
                std::thread::scope(|sc| {
                    for (plane, tc) in ints.iter_mut().zip(&tcs) {
                        sc.spawn(move || forward_int(plane, &tc.res));
                    }
                });
            } else {
                for (plane, tc) in ints.iter_mut().zip(&tcs) {
                    forward_int(plane, &tc.res);
                }
            }
        } else if parallel {
            std::thread::scope(|sc| {
                for (plane, tc) in floats.iter_mut().zip(&tcs) {
                    sc.spawn(move || forward_float(plane, &tc.res));
                }
            });
        } else {
            for (plane, tc) in floats.iter_mut().zip(&tcs) {
                forward_float(plane, &tc.res);
            }
        }
        // Code-blocks, coded.
        let mut jobs = Vec::new();
        for (c, tc) in tcs.iter().enumerate() {
            let mut qi = 0_usize;
            let w = (tc.res.last().expect("a resolution").x1
                - tc.res.last().expect("a resolution").x0) as usize;
            for (r, res) in tc.res.iter().enumerate() {
                for (bi, band) in res.bands.iter().enumerate() {
                    let (ox, oy) = (band.ox as usize, band.oy as usize);
                    let index = qi;
                    qi += 1;
                    let (e, m) = quants[c].steps[index];
                    let mb = band.mb;
                    let delta = if params.reversible {
                        1.0
                    } else {
                        let rb = comps[c].precision as i32 + i32::from(band.highs);
                        2_f64.powi(rb - i32::from(e)) * (1.0 + f64::from(m) / 2048.0)
                    };
                    let weight = if layered {
                        let g = gains(&band.path_x) * gains(&band.path_y);
                        g * g * delta * delta
                    } else {
                        0.0
                    };
                    // The region in the band's coordinates: each split halves it, a high half
                    // offset by one, and two coefficients more each way for the filters' reach.
                    let region = params.roi.as_ref().filter(|_| shifts[c] > 0).map(|roi| {
                        let e = &components[c];
                        let span = |a: u32, b: u32, d: u32, path: &[bool]| {
                            let (mut a, mut b) =
                                (i64::from(a.div_ceil(d)), i64::from(b.div_ceil(d)));
                            if path.is_empty() {
                                return (a, b);
                            }
                            for &high in path {
                                let h = i64::from(high);
                                (a, b) = ((a - h).div_euclid(2), (b - h + 1).div_euclid(2));
                            }
                            (a - 2, b + 2)
                        };
                        let (ax, bx) = span(roi.x0, roi.x1, e.dx, &band.path_x);
                        let (ay, by) = span(roi.y0, roi.y1, e.dy, &band.path_y);
                        (ax, bx, ay, by)
                    });
                    for (pi, prc) in band.precincts.iter().enumerate() {
                        for block in &prc.blocks {
                            let roi = region.and_then(|(ax, bx, ay, by)| {
                                let clip = |lo: i64, hi: i64, a: u32, b: u32| {
                                    let (lo, hi) = (lo.max(i64::from(a)), hi.min(i64::from(b)));
                                    (lo < hi).then(|| {
                                        ((lo - i64::from(a)) as usize, (hi - i64::from(a)) as usize)
                                    })
                                };
                                let (x0, x1) = clip(ax, bx, block.x0, block.x1)?;
                                let (y0, y1) = clip(ay, by, block.y0, block.y1)?;
                                Some((x0, x1, y0, y1))
                            });
                            jobs.push(Job {
                                c,
                                precinct: (c, r, bi, pi),
                                x: block.x0 as usize - band.x0 as usize + ox,
                                y: block.y0 as usize - band.y0 as usize + oy,
                                w: (block.x1 - block.x0) as usize,
                                h: (block.y1 - block.y0) as usize,
                                kind: band.kind,
                                mb,
                                delta,
                                stride: w,
                                weight,
                                roi,
                                shift: shifts[c],
                            });
                        }
                    }
                }
            }
        }
        let code = |job: &Job, scratch: &mut tier1::CodeBlockEncodeScratch| -> Result<Coded> {
            let &Job {
                c,
                x,
                y,
                w: bw,
                h: bh,
                kind,
                mb,
                delta,
                stride,
                weight,
                roi,
                shift,
                ..
            } = job;
            // Every block of a component with a region is coded to the shifted depth.
            let mb = mb + shift;
            let nz = f64::from(dead_zone_units(params)) / 32768.0;
            let mut q = Vec::with_capacity(bw * bh);
            for row in 0..bh {
                let at = (y + row) * stride + x;
                if params.reversible {
                    q.extend_from_slice(&ints[c][at..at + bw]);
                } else {
                    q.extend(floats[c][at..at + bw].iter().map(|&v| {
                        // The floor without a call: the quotient truncated, one lower where
                        // that is above it (a negative fraction), saturating as the cast does.
                        // C-4: nz_b of the step added before the floor, zero below it.
                        let x = (f64::from(v).abs() / delta + nz).max(0.0);
                        let t = x as i32;
                        let m = if f64::from(t) > x {
                            t.saturating_sub(1)
                        } else {
                            t
                        };
                        if v < 0.0 { -m } else { m }
                    }));
                }
            }
            if params.tcq {
                // Annex D: the indices over the block's scan order (stripes of four rows,
                // column by column; D.2), the coefficients in half steps (D-1).
                let mut order = Vec::with_capacity(bw * bh);
                for top in (0..bh).step_by(4) {
                    for col in 0..bw {
                        for row in top..(top + 4).min(bh) {
                            order.push(row * bw + col);
                        }
                    }
                }
                let half = delta / 2.0;
                let xs: Vec<f64> = order
                    .iter()
                    .map(|&k| f64::from(floats[c][(y + k / bw) * stride + x + k % bw]) / half)
                    .collect();
                for (&k, v) in order.iter().zip(tcq_indices(&xs)) {
                    q[k] = v;
                }
            }
            if q.iter().all(|&v| v == 0) {
                return Ok(Coded::default());
            }
            if let Some((x0, x1, y0, y1)) = roi {
                for row in y0..y1 {
                    for v in &mut q[row * bw + x0..row * bw + x1] {
                        *v = if *v < 0 { -(-*v << shift) } else { *v << shift };
                    }
                }
            }
            if q.iter().any(|v| v.unsigned_abs() >> mb != 0) {
                return request(
                    "a coefficient past the subband's bit-planes: raise the guard bits",
                );
            }
            let ht_coded = if !params.ht {
                None
            } else if params.ht_refinement
                && mb > 1
                && q.iter().any(|v| v.unsigned_abs() > 1)
                && let Some(coded) = ht_with_refinement(&q, bw, bh, mb, style.cb_style & 0x08 != 0)?
            {
                Some(whole(coded, &q, weight, !params.reversible))
            } else {
                let block = ht::encode_ht_cleanup_block(&q, bw as u16, bh as u16, bw, mb)
                    .map_err(|e| Error::Request(format!("HT code-block: {e}")))?;
                let coded = match block {
                    None => Coded::default(),
                    Some(b) => Coded {
                        zero_planes: b.missing_most_significant_bitplanes,
                        segments: vec![(b.segment.len(), 1)],
                        data: b.segment,
                        ht: true,
                        ..Coded::default()
                    },
                };
                Some(if depths {
                    ht_depths(coded, &q, bw, bh, mb, weight, !params.reversible)?
                } else {
                    whole(coded, &q, weight, !params.reversible)
                })
            };
            if let Some(coded) = &ht_coded
                && !params.mixed
            {
                return Ok(Coded {
                    ht: true,
                    ..coded.clone()
                });
            }
            let subband = match kind {
                0 => tier1::Subband::LowLow,
                1 => tier1::Subband::HighLow,
                2 => tier1::Subband::LowHigh,
                _ => tier1::Subband::HighHigh,
            };
            let spec = tier1::CodeBlockEncodeSpec {
                dimensions: tier1::CodeBlockDimensions::new(bw as u16, bh as u16)
                    .map_err(|e| Error::Request(format!("a code-block: {e:?}")))?,
                subband,
                available_bitplanes: mb,
                code_block_style: (style.cb_style & 0x3f) as u8,
                bypass_extension: (style.cb_style >> 8) as u8,
            };
            let mut data = Vec::new();
            let mut lens = Vec::new();
            let mut pass_ends = Vec::new();
            let r = tier1::encode_baseline_code_block_passes_with_scratch(
                &q,
                spec,
                &mut data,
                &mut lens,
                &mut pass_ends,
                scratch,
            )
            .map_err(|e| Error::Request(format!("a code-block: {e:?}")))?;
            if !r.included || r.pass_count == 0 {
                return Ok(Coded::default());
            }
            let counts = segment_passes(style.cb_style, r.pass_count);
            if counts.len() != lens.len() {
                return Err(Error::Request(
                    "the block coder's segments are not the style's".into(),
                ));
            }
            let (hull, removed) = if layered {
                let planes = mb - r.missing_bitplanes;
                let gains: Vec<f64> = rate::pass_distortions(
                    &q,
                    bw,
                    bh,
                    planes,
                    style.cb_style & 0x08 != 0,
                    !params.reversible,
                )
                .into_iter()
                .map(|d| d * weight)
                .collect();
                (rate::hull(&pass_ends, &gains), gains)
            } else {
                (Vec::new(), Vec::new())
            };
            let half = if params.reversible { 0.0 } else { 0.5 };
            let energy = q
                .iter()
                .filter(|v| **v != 0)
                .map(|v| (f64::from(v.unsigned_abs()) + half).powi(2))
                .sum::<f64>()
                * weight;
            let part1 = Coded {
                zero_planes: r.missing_bitplanes,
                segments: lens.into_iter().zip(counts).collect(),
                data,
                hull,
                pass_ends,
                ht: false,
                depths: Vec::new(),
                energy,
                removed,
            };
            // HTMIX: the smaller of the two.
            let take_ht = if params.mixed_alternate {
                (x / bw.max(1) + y / bh.max(1)) % 2 == 0
            } else {
                ht_coded
                    .as_ref()
                    .is_some_and(|h| h.data.len() <= part1.data.len())
            };
            Ok(match ht_coded {
                Some(h) if take_ht => Coded { ht: true, ..h },
                _ => part1,
            })
        };
        let threads = params.threads.max(1);
        let coded: Vec<Coded> = if threads == 1 || jobs.len() < 2 * threads {
            let mut s = tier1::CodeBlockEncodeScratch::new();
            jobs.iter()
                .map(|j| code(j, &mut s))
                .collect::<Result<_>>()?
        } else {
            // Each thread takes the next block not yet taken, so uneven blocks even out.
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|sc| {
                let handles: Vec<_> = (0..threads)
                    .map(|_| {
                        let (code, next, jobs) = (&code, &next, &jobs);
                        sc.spawn(move || {
                            let mut s = tier1::CodeBlockEncodeScratch::new();
                            let mut done = Vec::new();
                            loop {
                                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(j) = jobs.get(k) else { break };
                                done.push((k, code(j, &mut s)?));
                            }
                            Ok::<_, Error>(done)
                        })
                    })
                    .collect();
                let mut out: Vec<Option<Coded>> = (0..jobs.len()).map(|_| None).collect();
                for h in handles {
                    for (k, c) in h
                        .join()
                        .map_err(|_| Error::Request("an encoding thread panicked".into()))??
                    {
                        out[k] = Some(c);
                    }
                }
                Ok::<_, Error>(
                    out.into_iter()
                        .map(|c| c.expect("every block coded"))
                        .collect(),
                )
            })?
        };
        // The coded blocks by (component, resolution, band, precinct) in block order.
        let mut members: std::collections::HashMap<(usize, usize, usize, usize), Vec<usize>> =
            std::collections::HashMap::new();
        for (k, job) in jobs.iter().enumerate() {
            members.entry(job.precinct).or_default().push(k);
        }
        let grids: Vec<CompGrid> = tcs
            .iter_mut()
            .map(|tc| {
                std::mem::replace(
                    &mut tc.grid,
                    CompGrid {
                        dx: 1,
                        dy: 1,
                        res: Vec::new(),
                    },
                )
            })
            .collect();
        // Quantization's error, a twelfth of a step squared for each coefficient, past which
        // no layer reaches.
        let floor = if params.reversible {
            0.0
        } else {
            jobs.iter()
                .map(|j| (j.w * j.h) as f64 * j.weight * norms[j.c] / 12.0)
                .sum()
        };
        let comps = jobs.iter().map(|j| j.c).collect();
        works.push(TileWork {
            t,
            rect,
            tcs,
            grids,
            members,
            coded,
            comps,
            floor,
        });
    }

    // The main header, then the tile-parts.
    let written_nlt = params.nlt.as_ref().map(WrittenNlt::of).transpose()?;
    let assemble = |parts: &[TilePart], layers: usize| -> Vec<u8> {
        let mut out = vec![0xff, 0x4f];
        let mut siz = Vec::new();
        // T.801 Table A.2: Part 2 capabilities extended by CAP set both top bits.
        let rsiz = params.cinema.map_or(0, Cinema::rsiz)
            | if params.ht { 0x4000_u16 } else { 0 }
            | if params.bypass_extension != 0 {
                0xc000
            } else {
                0
            }
            | part2_capabilities(params);
        siz.extend_from_slice(&rsiz.to_be_bytes());
        for v in [x1, y1, params.x0, params.y0, tw, th, tx0, ty0] {
            siz.extend_from_slice(&v.to_be_bytes());
        }
        siz.extend_from_slice(&(n as u16).to_be_bytes());
        for c in &comps {
            siz.push((c.precision - 1) as u8 | if c.signed { 0x80 } else { 0 });
            siz.push(c.dx as u8);
            siz.push(c.dy as u8);
        }
        marker(&mut out, 0xff51, &siz);
        if params.ht {
            let magb = if magb <= 8 {
                0
            } else if magb < 28 {
                magb - 8
            } else {
                13 + (magb >> 2)
            };
            let mut cap = 0x0002_0000_u32.to_be_bytes().to_vec();
            // Ccap15: HTMIX sets bits 14 and 15.
            let mixed = if params.mixed { 0xc000 } else { 0 };
            cap.extend_from_slice(&(mixed | 0x0020_u16 | magb as u16).to_be_bytes());
            marker(&mut out, 0xff50, &cap);
        } else if params.bypass_extension != 0 {
            // Pcap bit 30 (Part 2), Ccap2 bit 15: block coder extensions (Table A.49).
            let mut cap = 0x4000_0000_u32.to_be_bytes().to_vec();
            cap.extend_from_slice(&0x8000_u16.to_be_bytes());
            marker(&mut out, 0xff50, &cap);
        }
        let transform = if params.kernel.is_some() {
            2
        } else {
            u8::from(params.reversible)
        };
        let mut cod = vec![
            u8::from(!precincts.is_empty())
                | if params.sop { 2 } else { 0 }
                | if params.eph { 4 } else { 0 }
                | if params.bypass_extension != 0 {
                    0x20
                } else {
                    0
                },
            order,
        ];
        cod.extend_from_slice(&(layers as u16).to_be_bytes());
        cod.push(if params.array_mct.is_some() {
            2
        } else {
            u8::from(mct)
        });
        cod.extend_from_slice(&[
            params.levels,
            params.code_block.0 - 2,
            params.code_block.1 - 2,
            style.cb_style as u8,
            transform,
        ]);
        if !precincts.is_empty() {
            cod.extend(precincts.iter().map(|&(x, y)| (y << 4) | x));
        }
        // SXcod after SPcod (T.801 (06/2021) Figure A.1bis).
        if params.bypass_extension != 0 {
            cod.extend_from_slice(&u16::from(params.bypass_extension).to_be_bytes());
        }
        if let Some(k) = &params.kernel {
            marker(&mut out, 0xff79, &k.body());
        }
        if let Some(a) = &params.array_mct {
            // MCT 1 the decorrelation matrix and MCT 2 the offsets, both single precision;
            // MCC 3 one irreversible collection of every component; MCO the one stage.
            for (index, kind, values) in [(1_u16, 1_u16, &a.matrix), (2, 2, &a.offsets)] {
                let mut b = vec![0, 0];
                b.extend_from_slice(&(index | (kind << 8) | (2 << 10)).to_be_bytes());
                b.extend_from_slice(&[0, 0]);
                for v in values.iter() {
                    b.extend_from_slice(&v.to_bits().to_be_bytes());
                }
                marker(&mut out, 0xff74, &b);
            }
            let wide = n > 256;
            let list = |b: &mut Vec<u8>| {
                b.extend_from_slice(&((n as u16) | if wide { 0x8000 } else { 0 }).to_be_bytes());
                for c in 0..n {
                    if wide {
                        b.extend_from_slice(&(c as u16).to_be_bytes());
                    } else {
                        b.push(c as u8);
                    }
                }
            };
            let mut mcc = vec![0, 0, 3, 0, 0, 0, 1, 1];
            list(&mut mcc);
            list(&mut mcc);
            mcc.extend_from_slice(&[0, 2, 1]);
            marker(&mut out, 0xff75, &mcc);
            marker(&mut out, 0xff77, &[1, 3]);
        }
        marker(&mut out, 0xff52, &cod);
        // Two-bit elements packed big-endian, the last byte padded.
        let packed = |v: &[u8]| -> Vec<u8> {
            v.chunks(4)
                .map(|chunk| {
                    chunk
                        .iter()
                        .enumerate()
                        .fold(0_u8, |b, (i, &t)| b | (t << (6 - 2 * i)))
                })
                .collect()
        };
        // Each component's COC naming decomposition style 1, which each tile's first
        // tile-part header repeats where there are sub-levels: T.801 assigns an ADS from a
        // tile-part header's COC (A.3.4, Table A.9).
        let mut cocs: Vec<Vec<u8>> = Vec::new();
        if !params.decomposition.is_empty() {
            // DFS 1, named by a COC for each component (as Kakadu writes it, which OpenJPH
            // reads): the COD's own levels count stays plain.
            let mut dfs = vec![0, 1, params.levels];
            dfs.extend(packed(&params.decomposition));
            marker(&mut out, 0xff72, &dfs);
            // ADS 1: dθ, then dS, each string padded to a byte.
            if let Some(sub) = &params.sub_levels {
                let mut ads = vec![1, sub.most.len() as u8];
                ads.extend(packed(&sub.most));
                ads.push(sub.splits.len() as u8);
                ads.extend(packed(&sub.splits));
                marker(&mut out, 0xff73, &ads);
            }
            for c in 0..n {
                let mut coc = if n > 256 {
                    (c as u16).to_be_bytes().to_vec()
                } else {
                    vec![c as u8]
                };
                coc.push(u8::from(!precincts.is_empty()));
                coc.extend_from_slice(&[
                    0x81,
                    params.code_block.0 - 2,
                    params.code_block.1 - 2,
                    style.cb_style as u8,
                    transform,
                ]);
                if !precincts.is_empty() {
                    coc.extend(precincts.iter().map(|&(x, y)| (y << 4) | x));
                }
                marker(&mut out, 0xff53, &coc);
                cocs.push(coc);
            }
        }
        if params.sub_levels.is_none() {
            cocs.clear();
        }
        let qcd = quant_body(&quants[0]);
        marker(&mut out, 0xff5c, &qcd);
        for (c, q) in quants.iter().enumerate().skip(1) {
            let body = quant_body(q);
            if body != qcd {
                let mut qcc = if n > 256 {
                    (c as u16).to_be_bytes().to_vec()
                } else {
                    vec![c as u8]
                };
                qcc.extend_from_slice(&body);
                marker(&mut out, 0xff5d, &qcc);
            }
        }
        if !changes.is_empty() {
            let wide = n > 256;
            let mut poc = Vec::new();
            for c in &changes {
                poc.push(c.rs);
                if wide {
                    poc.extend_from_slice(&c.cs.to_be_bytes());
                } else {
                    poc.push(c.cs as u8);
                }
                poc.extend_from_slice(&c.lye.to_be_bytes());
                poc.push(c.re);
                // CEpoc 0 stands for 256 components where the field is a byte.
                if wide {
                    poc.extend_from_slice(&c.ce.to_be_bytes());
                } else {
                    poc.push(c.ce as u8);
                }
                poc.push(c.order);
            }
            marker(&mut out, 0xff5f, &poc);
        }
        for (c, &shift) in shifts.iter().enumerate() {
            if shift > 0 {
                // Max-shift (Srgn 0) by the component's shift.
                let mut rgn = if n > 256 {
                    (c as u16).to_be_bytes().to_vec()
                } else {
                    vec![c as u8]
                };
                rgn.extend_from_slice(&[0, shift]);
                marker(&mut out, 0xff5e, &rgn);
            }
        }
        if !params.dc_offsets.is_empty() {
            // DCO (A.3.1): 16-bit integers where all fit, else 32-bit floats.
            let small = params.dc_offsets.iter().all(|&o| i16::try_from(o).is_ok());
            let mut dco = vec![if small { 1 } else { 2 }];
            for &o in &params.dc_offsets {
                if small {
                    dco.extend_from_slice(&(o as i16).to_be_bytes());
                } else {
                    dco.extend_from_slice(&(o as f32).to_be_bytes());
                }
            }
            marker(&mut out, 0xff70, &dco);
        }
        if let Some(nlt) = &written_nlt {
            // One NLT for every component where they share a depth and sign, else one each;
            // BDnlt each component's own (the decoded samples keep it).
            let bd =
                |c: &EncodeComponent<'_>| (c.precision - 1) as u8 | if c.signed { 0x80 } else { 0 };
            let first = bd(&components[0]);
            let body = nlt.body();
            if components.iter().all(|c| bd(c) == first) {
                let mut seg = vec![0xff, 0xff, first];
                seg.extend_from_slice(&body);
                marker(&mut out, 0xff76, &seg);
            } else {
                for (c, comp) in components.iter().enumerate() {
                    let mut seg = (c as u16).to_be_bytes().to_vec();
                    seg.push(bd(comp));
                    seg.extend_from_slice(&body);
                    marker(&mut out, 0xff76, &seg);
                }
            }
        }
        if let Some(text) = &params.comment {
            let mut com = vec![0, 1];
            com.extend_from_slice(text.as_bytes());
            marker(&mut out, 0xff64, &com);
        }
        // Packed headers: PPM's runs, each tile-part's Nppm and headers in codestream order;
        // or each tile-part's PPT segments.
        // Segments numbered from `first`.
        let segments = |data: &[u8], first: usize| -> Vec<Vec<u8>> {
            data.chunks(PACKED_CHUNK)
                .enumerate()
                .map(|(z, chunk)| {
                    let mut seg = vec![(first + z) as u8];
                    seg.extend_from_slice(chunk);
                    seg
                })
                .collect()
        };
        if params.packed_headers == PackedHeaders::Main {
            let mut runs = Vec::new();
            for p in parts {
                runs.extend_from_slice(&(p.heads.len() as u32).to_be_bytes());
                runs.extend_from_slice(&p.heads);
            }
            for seg in segments(&runs, 0) {
                marker(&mut out, 0xff60, &seg);
            }
        }
        // Zppt counts on through a tile's tile-parts, as OpenJPEG reads it.
        let mut zppt: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        let ppts: Vec<Vec<Vec<u8>>> = parts
            .iter()
            .map(|p| {
                if params.packed_headers == PackedHeaders::TileParts {
                    let first = zppt.entry(p.tile).or_insert(0);
                    let segs = segments(&p.heads, *first);
                    *first += segs.len();
                    segs
                } else {
                    Vec::new()
                }
            })
            .collect();
        let plts: Vec<Vec<Vec<u8>>> = parts
            .iter()
            .map(|p| {
                if params.plt {
                    plt_segments(&p.packets)
                } else {
                    Vec::new()
                }
            })
            .collect();
        // Each tile's first tile-part, which carries the tile's COC segments.
        let mut opened = std::collections::HashSet::new();
        let firsts: Vec<bool> = parts.iter().map(|p| opened.insert(p.tile)).collect();
        let lengths: Vec<u32> = parts
            .iter()
            .zip(&ppts)
            .zip(&plts)
            .zip(&firsts)
            .map(|(((p, ppt), plt), &first)| {
                let tile_cocs = if first { &cocs[..] } else { &[] };
                let segments: Vec<Vec<u8>> =
                    tile_cocs.iter().chain(ppt).chain(plt).cloned().collect();
                p.length(&segments) as u32
            })
            .collect();
        if params.tlm {
            for (z, chunk) in parts.chunks(10920).zip(lengths.chunks(10920)).enumerate() {
                let mut tlm = vec![z as u8, 0x60];
                for (p, len) in chunk.0.iter().zip(chunk.1) {
                    tlm.extend_from_slice(&(p.tile as u16).to_be_bytes());
                    tlm.extend_from_slice(&len.to_be_bytes());
                }
                marker(&mut out, 0xff55, &tlm);
            }
        }
        let mut seen: std::collections::HashMap<u32, u8> = std::collections::HashMap::new();
        let total: std::collections::HashMap<u32, u8> =
            parts
                .iter()
                .fold(std::collections::HashMap::new(), |mut m, p| {
                    *m.entry(p.tile).or_insert(0) += 1;
                    m
                });
        for ((((p, len), ppt), plt), &first) in parts
            .iter()
            .zip(&lengths)
            .zip(&ppts)
            .zip(&plts)
            .zip(&firsts)
        {
            let index = seen.entry(p.tile).or_insert(0);
            let mut sot = (p.tile as u16).to_be_bytes().to_vec();
            sot.extend_from_slice(&len.to_be_bytes());
            sot.push(*index);
            sot.push(total[&p.tile]);
            marker(&mut out, 0xff90, &sot);
            if first {
                for coc in &cocs {
                    marker(&mut out, 0xff53, coc);
                }
            }
            for seg in plt {
                marker(&mut out, 0xff58, seg);
            }
            for seg in ppt {
                marker(&mut out, 0xff61, seg);
            }
            out.extend_from_slice(&[0xff, 0x93]);
            out.extend_from_slice(&p.data);
            *index += 1;
        }
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    };
    // The passes each block gives each layer.
    let full: Vec<Vec<u16>> = works
        .iter()
        .map(|w| w.coded.iter().map(Coded::top).collect())
        .collect();
    let mut cuts: Vec<Vec<Vec<u16>>> = Vec::with_capacity(layer_count);
    if !layered {
        cuts.push(full);
    } else {
        let mut slopes: Vec<f64> = works
            .iter()
            .flat_map(|w| w.coded.iter().flat_map(|k| k.hull.iter().map(|p| p.1)))
            .collect();
        slopes.sort_by(|a, b| b.total_cmp(a));
        slopes.dedup();
        let pixels = f64::from(params.width) * f64::from(params.height);
        // The PSNR a cut gives, estimated: the weighted distortion left in every block, each
        // component's by its gain, over every sample against the largest peak.
        let samples: f64 = components.iter().map(|e| e.samples.len() as f64).sum();
        let peak = comps
            .iter()
            .map(|c| f64::from(((1_u64 << c.precision) - 1) as u32))
            .fold(0.0, f64::max);
        let psnr = |cut: &Vec<Vec<u16>>| -> f64 {
            let left: f64 = works
                .iter()
                .zip(cut)
                .map(|(w, cut)| {
                    w.floor
                        + w.coded
                            .iter()
                            .zip(cut)
                            .zip(&w.comps)
                            .map(|((k, &v), &c)| k.left(v) * norms[c])
                            .sum::<f64>()
                })
                .sum();
            if left <= 0.0 {
                f64::INFINITY
            } else {
                10.0 * (peak * peak * samples / left).log10()
            }
        };
        for &target in targets {
            let bpp = target;
            let previous = cuts.last();
            let at = |threshold: f64| -> Vec<Vec<u16>> {
                works
                    .iter()
                    .enumerate()
                    .map(|(t, w)| {
                        w.coded
                            .iter()
                            .enumerate()
                            .map(|(k, c)| {
                                let pick = rate::pick(&c.hull, threshold);
                                // A block with depths keeps the one its first layer chose.
                                previous.map_or(pick, |p| match p[t][k] {
                                    0 => pick,
                                    v if !c.depths.is_empty() => v,
                                    v => pick.max(v),
                                })
                            })
                            .collect()
                    })
                    .collect()
            };
            if bpp.is_infinite() {
                cuts.push(full.clone());
                continue;
            }
            if by_psnr {
                // The fewest slopes whose cut reaches the target: the PSNR rises with them.
                let (mut lo, mut hi) = (0_usize, slopes.len());
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if psnr(&at(slopes[mid])) >= target {
                        hi = mid;
                    } else {
                        lo = mid + 1;
                    }
                }
                cuts.push(if lo < slopes.len() {
                    at(slopes[lo])
                } else {
                    at(f64::NEG_INFINITY)
                });
                continue;
            }
            let budget = bpp * pixels / 8.0;
            let size = |cut: &Vec<Vec<u16>>| -> Result<usize> {
                let mut trial: Vec<&Vec<Vec<u16>>> = cuts.iter().collect();
                trial.push(cut);
                // Packet bodies are counted, not copied: the codestream's length is the rest's
                // and theirs.
                let (parts, bodies) = write_parts(&works, &trial, params, order, &changes, true)?;
                Ok(assemble(&parts, trial.len()).len() + bodies)
            };
            // The most slopes kept within the budget: sizes fall as the threshold rises.
            let (mut lo, mut hi) = (0_usize, slopes.len());
            let mut best = at(f64::INFINITY);
            let mut best_at = None;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let cut = at(slopes[mid]);
                if (size(&cut)? as f64) <= budget {
                    best = cut;
                    best_at = Some(mid);
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if let (Some(cinema), true) = (params.cinema, cuts.is_empty()) {
                // Each component's tile-parts within the profile's cap: a component over it
                // takes fewer of its own passes; the others keep theirs.
                let cap = cinema.caps().1;
                let mut index: Vec<Option<usize>> = vec![best_at; n];
                let by = |index: &[Option<usize>]| -> Vec<Vec<u16>> {
                    works
                        .iter()
                        .map(|w| {
                            w.coded
                                .iter()
                                .zip(&w.comps)
                                .map(|(k, &c)| {
                                    rate::pick(
                                        &k.hull,
                                        index[c].map_or(f64::INFINITY, |i| slopes[i]),
                                    )
                                })
                                .collect()
                        })
                        .collect()
                };
                let component_size = |index: &[Option<usize>], c: usize| -> Result<usize> {
                    let cut = by(index);
                    let (parts, _) = write_parts(&works, &[&cut], params, order, &changes, true)?;
                    Ok(parts
                        .iter()
                        .filter(|p| p.component == Some(c))
                        .map(|p| {
                            let plt = if params.plt {
                                plt_segments(&p.packets)
                            } else {
                                Vec::new()
                            };
                            p.length(&plt)
                        })
                        .sum())
                };
                for c in 0..n {
                    if component_size(&index, c)? <= cap {
                        continue;
                    }
                    // The most slopes the component keeps within the cap.
                    let (mut lo, mut hi) = (0_usize, best_at.map_or(0, |b| b + 1));
                    index[c] = None;
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        let mut trial = index.clone();
                        trial[c] = Some(mid);
                        if component_size(&trial, c)? <= cap {
                            index[c] = Some(mid);
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                }
                best = by(&index);
            }
            cuts.push(best);
        }
    }
    let refs: Vec<&Vec<Vec<u16>>> = cuts.iter().collect();
    let (parts, _) = write_parts(&works, &refs, params, order, &changes, false)?;
    // Zppm counts 256 segments, and Zppt 256 a tile.
    let most = 256 * PACKED_CHUNK;
    if match params.packed_headers {
        PackedHeaders::Inline => false,
        PackedHeaders::Main => parts.iter().map(|p| p.heads.len() + 4).sum::<usize>() > most,
        PackedHeaders::TileParts => {
            let mut per_tile: std::collections::HashMap<u32, usize> =
                std::collections::HashMap::new();
            for p in &parts {
                *per_tile.entry(p.tile).or_insert(0) += p.heads.len().div_ceil(PACKED_CHUNK);
            }
            per_tile.values().any(|&n| n > 256)
        }
    } {
        return request("more packet headers than 256 PPM or PPT segments hold");
    }
    if params.plt && parts.iter().any(|p| plt_segments(&p.packets).len() > 256) {
        // Zplt counts 256 segments a tile-part.
        return request("a tile-part with more packet lengths than 256 PLT segments hold");
    }
    let out = assemble(&parts, layer_count);
    if params.jp2 {
        return Ok(jp2_file(&out, &comps, params));
    }
    Ok(out)
}

/// A tile's code-blocks, coded, and what writing its packets needs.
struct TileWork {
    t: u32,
    rect: (u32, u32, u32, u32),
    tcs: Vec<TileComp>,
    grids: Vec<CompGrid>,
    members: std::collections::HashMap<(usize, usize, usize, usize), Vec<usize>>,
    coded: Vec<Coded>,
    /// Each coded block's component, and the tile's quantization error.
    comps: Vec<usize>,
    floor: f64,
}

/// One of a tile's tile-parts.
struct TilePart {
    /// The tile's index.
    tile: u32,
    /// The packets (without their bodies where only measured).
    data: Vec<u8>,
    /// Its packet headers, where they are packed.
    heads: Vec<u8>,
    /// The length of each of its packets in the tile-part, bodies included.
    packets: Vec<u32>,
    /// The component of every packet in it, where they share one.
    component: Option<usize>,
}

impl TilePart {
    /// The tile-part's bytes from SOT on, bodies included, with these PLT and PPT segments.
    fn length(&self, segments: &[Vec<u8>]) -> usize {
        14 + self.packets.iter().map(|&p| p as usize).sum::<usize>()
            + segments.iter().map(|s| s.len() + 4).sum::<usize>()
    }
}

/// A tile-part's PLT segments (from Zplt on): its packets' lengths, seven bits a byte, most
/// significant first, no length split between segments.
fn plt_segments(packets: &[u32]) -> Vec<Vec<u8>> {
    let mut segs: Vec<Vec<u8>> = Vec::new();
    for &len in packets {
        let mut bytes = vec![(len & 0x7f) as u8];
        let mut rest = len >> 7;
        while rest > 0 {
            bytes.push((rest & 0x7f) as u8 | 0x80);
            rest >>= 7;
        }
        bytes.reverse();
        match segs.last_mut() {
            // Lplt counts itself, Zplt and the lengths: at most 65535.
            Some(seg) if seg.len() + bytes.len() <= 65533 => seg.extend_from_slice(&bytes),
            _ => {
                let mut seg = vec![segs.len() as u8];
                seg.extend_from_slice(&bytes);
                segs.push(seg);
            }
        }
    }
    segs
}

/// The most packed headers one PPM or PPT segment holds.
const PACKED_CHUNK: usize = 65532;

/// Every tile's tile-parts, given the passes each block holds after each layer; where
/// `measure`, without the packets' bodies, whose bytes are counted in the second result.
fn write_parts(
    works: &[TileWork],
    cuts: &[&Vec<Vec<u16>>],
    params: &EncodeParams,
    order: u8,
    changes: &[crate::markers::Poc],
    measure: bool,
) -> Result<(Vec<TilePart>, usize)> {
    let mut parts = Vec::new();
    let mut bodies = 0;
    for (ti, work) in works.iter().enumerate() {
        let t = work.t;
        let tcs = &work.tcs;
        let sequence = packets::order(&work.grids, work.rect, cuts.len() as u16, order, changes);
        let mut lblock: std::collections::HashMap<(usize, usize, usize, usize, usize), u32> =
            std::collections::HashMap::new();
        let mut trees: std::collections::HashMap<
            (usize, usize, usize, usize),
            (TagEncoder, TagEncoder),
        > = std::collections::HashMap::new();
        let mut current_res = None;
        let mut current_comp = None;
        // The component of every packet in the tile-part so far, where they share one.
        let mut part_comp = None;
        let mut part = Vec::new();
        let mut heads = Vec::new();
        let mut lengths = Vec::new();
        let packed = params.packed_headers != PackedHeaders::Inline;
        let mut nsop = 0_u16;
        let empty = Vec::new();
        for id in sequence {
            let (l, c, r, p) = (
                usize::from(id.layer),
                usize::from(id.comp),
                usize::from(id.res),
                id.precinct as usize,
            );
            let split = match params.tile_parts {
                TileParts::One => false,
                TileParts::ByResolution => current_res.is_some_and(|cur| cur != r),
                TileParts::ByComponent => current_comp.is_some_and(|cur| cur != c),
            };
            if split && !lengths.is_empty() {
                parts.push(TilePart {
                    tile: t,
                    data: std::mem::take(&mut part),
                    heads: std::mem::take(&mut heads),
                    packets: std::mem::take(&mut lengths),
                    component: part_comp.take(),
                });
            }
            current_res = Some(r);
            current_comp = Some(c);
            part_comp = match part_comp {
                None if lengths.is_empty() => Some(c),
                Some(pc) if pc == c => Some(c),
                _ => None,
            };
            let before = |k: usize| if l == 0 { 0 } else { cuts[l - 1][ti][k] };
            let now = |k: usize| cuts[l][ti][k];
            let res = &tcs[c].res[r];
            let mut bits = BitWriter::new();
            let mut body = Vec::new();
            let mut body_len = 0;
            let any = (0..res.bands.len()).any(|b| {
                work.members
                    .get(&(c, r, b, p))
                    .unwrap_or(&empty)
                    .iter()
                    .any(|&k| now(k) > before(k))
            });
            bits.bit(u32::from(any));
            if any {
                for (b, band) in res.bands.iter().enumerate() {
                    let blocks = work.members.get(&(c, r, b, p)).unwrap_or(&empty);
                    let prc = &band.precincts[p];
                    if prc.blocks.is_empty() {
                        continue;
                    }
                    let (incl, zbp) = trees.entry((c, r, b, p)).or_insert_with(|| {
                        let xs: std::collections::BTreeSet<u32> =
                            prc.blocks.iter().map(|k| k.x0).collect();
                        let cw = xs.len();
                        let ch = prc.blocks.len() / cw;
                        // The layer each block is first in.
                        let first: Vec<i32> = blocks
                            .iter()
                            .map(|&k| {
                                cuts.iter()
                                    .position(|cut| cut[ti][k] > 0)
                                    .map_or(i32::MAX, |x| x as i32)
                            })
                            .collect();
                        let zeros: Vec<i32> = blocks
                            .iter()
                            .map(|&k| {
                                let last = cuts.last().map_or(0, |cut| cut[ti][k]);
                                i32::from(work.coded[k].chosen(last).zero_planes)
                            })
                            .collect();
                        (
                            TagEncoder::new(cw, ch, &first),
                            TagEncoder::new(cw, ch, &zeros),
                        )
                    });
                    for (i, &k) in blocks.iter().enumerate() {
                        let (mut block, mut from, mut to) = (&work.coded[k], before(k), now(k));
                        if !block.depths.is_empty() && to > 0 {
                            // The depth its first layer chose, in that layer alone.
                            block = block.chosen(to);
                            (from, to) = if from > 0 {
                                (block.passes(), block.passes())
                            } else {
                                (0, block.passes())
                            };
                        }
                        if from == 0 {
                            incl.encode(&mut bits, i, l as i32 + 1);
                        } else {
                            bits.bit(u32::from(to > from));
                        }
                        if to == from {
                            continue;
                        }
                        if from == 0 {
                            zbp.encode(&mut bits, i, 999);
                        }
                        write_passes(&mut bits, u32::from(to - from));
                        // The new passes in pieces, split where segments end.
                        let end = |x: u16| {
                            if x == 0 {
                                0
                            } else if block.pass_ends.is_empty() {
                                block.data.len()
                            } else {
                                block.pass_ends[usize::from(x) - 1]
                            }
                        };
                        let mut pieces = Vec::new();
                        let mut seg_end = 0_u16;
                        for &(_, n) in &block.segments {
                            let (a, z) = (seg_end, seg_end + n);
                            seg_end = z;
                            let (lo, hi) = (a.max(from), z.min(to));
                            if lo < hi {
                                pieces.push((end(hi) - end(lo), hi - lo));
                            }
                        }
                        let lb = lblock.entry((c, r, b, p, i)).or_insert(3);
                        let mut need = pieces
                            .iter()
                            .map(|&(len, passes)| {
                                (32 - (len as u32).leading_zeros())
                                    .saturating_sub(*lb + floor_log2(u32::from(passes)))
                            })
                            .max()
                            .unwrap_or(0);
                        if params.mixed && block.ht && from == 0 {
                            // HTMIX tells an HT block by its first cleanup length: Lblock past
                            // 3 and the field's first bit clear (T.814 B.10.7.2).
                            let cleanup = 32 - (pieces[0].0 as u32).leading_zeros();
                            need = need.max(4_u32.max(cleanup + 1).saturating_sub(*lb));
                        }
                        for _ in 0..need {
                            bits.bit(1);
                        }
                        bits.bit(0);
                        *lb += need;
                        for &(len, passes) in &pieces {
                            bits.write(len as u32, *lb + floor_log2(u32::from(passes)));
                        }
                        body_len += end(to) - end(from);
                        if measure {
                            bodies += end(to) - end(from);
                        } else {
                            body.extend_from_slice(&block.data[end(from)..end(to)]);
                        }
                    }
                }
            }
            let mut head = bits.finish();
            if params.eph {
                head.extend_from_slice(&[0xff, 0x92]);
            }
            if params.sop {
                part.extend_from_slice(&[0xff, 0x91, 0, 4]);
                part.extend_from_slice(&nsop.to_be_bytes());
                nsop = nsop.wrapping_add(1);
            }
            let mut length = if params.sop { 6 } else { 0 } + body_len;
            if packed {
                heads.extend_from_slice(&head);
            } else {
                length += head.len();
                part.extend_from_slice(&head);
            }
            part.extend_from_slice(&body);
            lengths.push(length as u32);
        }
        if !lengths.is_empty() || !parts.iter().any(|p: &TilePart| p.tile == t) {
            parts.push(TilePart {
                tile: t,
                data: part,
                heads,
                packets: lengths,
                component: part_comp,
            });
        }
        if parts.iter().filter(|p| p.tile == t).count() > 255 {
            return request("more than 255 tile-parts in a tile");
        }
    }
    Ok((parts, bodies))
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

/// A JP2 file (a JPH file for HTJ2K) around `codestream`: greyscale or sRGB by the colour
/// count, the channels as [`Jp2Boxes::channels`] defines them.
fn jp2_file(codestream: &[u8], comps: &[Component], params: &EncodeParams) -> Vec<u8> {
    let n = comps.len();
    let mut out = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];
    let brand: &[u8; 4] = if params.ht { b"jph " } else { b"jp2 " };
    let mut ftyp = brand.to_vec();
    ftyp.extend_from_slice(&0_u32.to_be_bytes());
    ftyp.extend_from_slice(brand);
    out.extend(boxed(b"ftyp", &ftyp));
    let mut ihdr = params.height.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&params.width.to_be_bytes());
    ihdr.extend_from_slice(&(n as u16).to_be_bytes());
    let alike = comps
        .iter()
        .all(|c| (c.precision, c.signed) == (comps[0].precision, comps[0].signed));
    ihdr.push(if alike {
        (comps[0].precision - 1) as u8 | if comps[0].signed { 0x80 } else { 0 }
    } else {
        255
    });
    ihdr.extend_from_slice(&[7, 0, 0]);
    let mut header = boxed(b"ihdr", &ihdr);
    if !alike {
        header.extend(boxed(
            b"bpcc",
            &comps
                .iter()
                .map(|c| (c.precision - 1) as u8 | if c.signed { 0x80 } else { 0 })
                .collect::<Vec<_>>(),
        ));
    }
    let boxes = &params.jp2_boxes;
    let space_colours = boxes.color_space.and_then(enumerated_colours);
    let (defs, colours) = boxes.channels.resolve(n, space_colours).expect("checked");
    let colr = match &boxes.icc_profile {
        // Method 2, a restricted ICC profile; no precedence or approximation.
        Some(profile) => {
            let mut colr = vec![2, 0, 0];
            colr.extend_from_slice(profile);
            colr
        }
        None => {
            let space = boxes
                .color_space
                .unwrap_or(if colours >= 3 { 16 } else { 17 });
            let mut colr = vec![1, 0, 0];
            colr.extend_from_slice(&space.to_be_bytes());
            colr
        }
    };
    header.extend(boxed(b"colr", &colr));
    if !defs.is_empty() {
        let mut cdef = (defs.len() as u16).to_be_bytes().to_vec();
        for &(c, t, a) in &defs {
            for v in [c, t, a] {
                cdef.extend_from_slice(&v.to_be_bytes());
            }
        }
        header.extend(boxed(b"cdef", &cdef));
    }
    if boxes.capture_resolution.is_some() || boxes.display_resolution.is_some() {
        let mut res = Vec::new();
        for (kind, value) in [
            (b"resc", boxes.capture_resolution),
            (b"resd", boxes.display_resolution),
        ] {
            if let Some((across, down)) = value {
                // Down first: VR's numerator, denominator, then HR's, then the exponents.
                let (vn, vd, ve) = resolution_fields(down).expect("checked");
                let (hn, hd, he) = resolution_fields(across).expect("checked");
                let mut b = Vec::new();
                for v in [vn, vd, hn, hd] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
                b.extend_from_slice(&[ve as u8, he as u8]);
                res.extend(boxed(kind, &b));
            }
        }
        header.extend(boxed(b"res ", &res));
    }
    out.extend(boxed(b"jp2h", &header));
    for text in &boxes.xml {
        out.extend(boxed(b"xml ", text.as_bytes()));
    }
    for (id, data) in &boxes.uuid {
        let mut b = id.to_vec();
        b.extend_from_slice(data);
        out.extend(boxed(b"uuid", &b));
    }
    out.extend(boxed(b"jp2c", codestream));
    out
}

/// The colours of an enumerated colour space a JP2 or JPH file may name: JP2's three (I.5.3.3)
/// and CMYK.
fn enumerated_colours(space: u32) -> Option<usize> {
    match space {
        16 | 18 => Some(3),
        17 => Some(1),
        12 => Some(4),
        _ => None,
    }
}

/// A resolution as a res box states it, numerator, denominator and exponent: below 65,536 as
/// a fraction with the largest denominator the numerator allows and no exponent, since some
/// readers take a negative exponent for a large one; above, over 1 times a power of ten.
fn resolution_fields(v: f64) -> Option<(u16, u16, i8)> {
    if !(v.is_finite() && v > 0.0) {
        return None;
    }
    if v <= 65535.0 {
        let d = (65535.0 / v).floor().min(65535.0);
        let n = (v * d).round().min(65535.0);
        return (n >= 1.0).then_some((n as u16, d as u16, 0));
    }
    let mut e = 0;
    while (v / 10_f64.powi(e)).round() > 65535.0 {
        e += 1;
    }
    (e <= 127).then(|| ((v / 10_f64.powi(e)).round() as u16, 1, e as i8))
}

/// HT bits written least significant first, forward with a byte after 0xFF holding seven, or
/// backward (read from the segment's end) with a byte holding seven where the byte read
/// before it exceeds 0x8F and its own low seven bits are all ones.
struct HtBitWriter {
    bytes: Vec<u8>,
    acc: u32,
    count: u32,
    backward: bool,
    previous: Option<u8>,
}

impl HtBitWriter {
    fn new(backward: bool) -> Self {
        Self {
            bytes: Vec::new(),
            acc: 0,
            count: 0,
            backward,
            previous: None,
        }
    }

    fn room(&self) -> u32 {
        if self.backward {
            8
        } else if self.previous == Some(0xff) {
            7
        } else {
            8
        }
    }

    fn bit(&mut self, b: u32) {
        self.acc |= b << self.count;
        self.count += 1;
        if self.backward
            && self.count == 7
            && self.acc == 0x7f
            && self.previous.is_none_or(|p| p > 0x8f)
        {
            // Seven ones after a byte past 0x8F: the eighth bit is a stuffed zero.
            self.push(0x7f);
            return;
        }
        if self.count == self.room() {
            self.push(self.acc as u8);
        }
    }

    fn push(&mut self, byte: u8) {
        self.bytes.push(byte);
        self.previous = Some(byte);
        self.acc = 0;
        self.count = 0;
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            let byte = self.acc as u8;
            self.push(byte);
        }
        if self.backward {
            self.bytes.reverse();
        }
        self.bytes
    }
}

/// An HT block whose cleanup pass codes every bit-plane but the last, and whose SigProp and
/// MagRef passes code the last.
/// `None` where a sample SigProp cannot reach would be lost, or the refinement segment would be
/// too long: the block is then coded by its cleanup pass alone.
fn ht_with_refinement(
    q: &[i32],
    w: usize,
    h: usize,
    mb: u8,
    causal: bool,
) -> Result<Option<Coded>> {
    let upper: Vec<i32> = q
        .iter()
        .map(|&v| if v < 0 { -((-v) >> 1) } else { v >> 1 })
        .collect();
    let Some(cleanup) = ht::encode_ht_cleanup_block(&upper, w as u16, h as u16, w, mb - 1)
        .map_err(|e| Error::Request(format!("HT code-block: {e}")))?
    else {
        return Ok(None);
    };
    let significant: Vec<bool> = upper.iter().map(|&v| v != 0).collect();
    let mut sig = significant.clone();
    let s = |x: isize, y: isize, sig: &[bool]| -> bool {
        x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && sig[y as usize * w + x as usize]
    };
    let mut sigprop = HtBitWriter::new(false);
    for y0 in (0..h).step_by(4) {
        let y1 = (y0 + 4).min(h);
        for x0 in (0..w).step_by(4) {
            let mut order = Vec::new();
            for x in x0..(x0 + 4).min(w) {
                for y in y0..y1 {
                    let i = y * w + x;
                    if sig[i] {
                        continue;
                    }
                    let mut any = false;
                    for dy in -1_isize..=1 {
                        let ny = y as isize + dy;
                        if causal && ny >= (y0 + 4) as isize {
                            continue;
                        }
                        for dx in -1_isize..=1 {
                            if (dx != 0 || dy != 0) && s(x as isize + dx, ny, &sig) {
                                any = true;
                            }
                        }
                    }
                    if any {
                        let one = q[i].unsigned_abs() == 1;
                        sigprop.bit(u32::from(one));
                        if one {
                            sig[i] = true;
                            order.push(i);
                        }
                    }
                }
            }
            for i in order {
                sigprop.bit(u32::from(q[i] < 0));
            }
        }
    }
    let mut magref = HtBitWriter::new(true);
    for y0 in (0..h).step_by(4) {
        for x in 0..w {
            for y in y0..(y0 + 4).min(h) {
                let i = y * w + x;
                if significant[i] {
                    magref.bit(q[i].unsigned_abs() & 1);
                }
            }
        }
    }
    if q.iter().zip(&sig).any(|(v, &k)| *v != 0 && !k) {
        return Ok(None);
    }
    let mut refinement = sigprop.finish();
    refinement.extend(magref.finish());
    if refinement.len() >= 2047 {
        return Ok(None);
    }
    let mut data = cleanup.segment;
    let lcup = data.len();
    data.extend_from_slice(&refinement);
    Ok(Some(Coded {
        zero_planes: cleanup.missing_most_significant_bitplanes,
        segments: vec![(lcup, 1), (refinement.len(), 2)],
        data,
        ht: true,
        ..Coded::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::plt_segments;

    /// PLT lengths come back as written, numbered segments of at most 65535 bytes (Lplt
    /// included), no length split between two.
    #[test]
    fn plt_segments_split_between_lengths() {
        let lengths: Vec<u32> = (0..40_000_u32)
            .map(|i| [0, 1, 127, 128, 300, 16_383, 16_384, 1 << 28][i as usize % 8] + i % 3)
            .collect();
        let segs = plt_segments(&lengths);
        assert!(segs.len() > 1);
        let mut back = Vec::new();
        for (z, seg) in segs.iter().enumerate() {
            assert_eq!(usize::from(seg[0]), z);
            assert!(seg.len() + 2 <= 65535);
            assert_eq!(seg.last().unwrap() & 0x80, 0, "a length split");
            let mut v = 0_u32;
            for &b in &seg[1..] {
                v = (v << 7) | u32::from(b & 0x7f);
                if b & 0x80 == 0 {
                    back.push(v);
                    v = 0;
                }
            }
        }
        assert_eq!(back, lengths);
        // A segment is only closed where the next length would not fit.
        for pair in segs.windows(2) {
            assert!(pair[0].len() + 5 > 65533);
        }
    }
}
