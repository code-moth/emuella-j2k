// SPDX-License-Identifier: Apache-2.0
//! JPX compositing (ISO/IEC 15444-2, Annex M): a file's compositing layers, each made of one
//! or more codestreams' channels (the compositing layer header box of Annex M, with its colour
//! group, opacity and codestream registration boxes), and the composition box (M.11.10) that
//! places, crops and scales them on a render area, frame by frame.
//!
//! What the text leaves to the reader is settled here as follows, and documented on the items:
//! - a layer's size where it registers several codestreams is the intersection of the regions
//!   they cover on the registration grid, rounded outwards to whole layer samples;
//! - each layer sample takes the codestream sample whose cell holds the sample's grid point
//!   (nearest), and a subsampled component's sample is repeated over its cells;
//! - scaling to an instruction's WIDTH and HEIGHT is nearest-neighbour by default, bilinear on
//!   request ([`Scaling`]);
//! - the render area starts transparent black; layers go "over" it in instruction order;
//! - the instructions take compositing layers in order, except where an earlier instruction's
//!   NEXT-USE names the instruction that uses its layer again.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use crate::jp2::{Jp2Info, apply_jp2, boxes, header_box, next_box};
use crate::jpx::{Jpx, jpx};
use crate::{DecodeParams, Error, Plane, Result, zeroed};

/// The most instructions a composition is unrolled into (its instruction sets each repeated):
/// past it the timeline is cut short and [`JpxScene::truncated`] says so.
pub const MAX_STEPS: usize = 1 << 16;

/// One codestream of a compositing layer, as its codestream registration box (`creg`, Annex M)
/// places it: its samples lie `xr` (and `yr`) registration grid points apart, the first `xo`
/// (and `yo`) points from the layer's origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Registration {
    /// The codestream's number in the file.
    pub codestream: u16,
    pub xr: u8,
    pub yr: u8,
    pub xo: u8,
    pub yo: u8,
}

/// How a compositing layer is made transparent: its opacity box (`opct`, Annex M).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opacity {
    /// OTyp 0: the last channel is opacity, the colour channels not multiplied by it.
    Last,
    /// OTyp 1: the last channel is opacity and the colour channels are premultiplied by it.
    LastPremultiplied,
    /// OTyp 2: a chroma key, one value a colour channel; samples matching it in every colour
    /// channel are transparent, all others opaque.
    ChromaKey(Vec<i64>),
}

/// A parameterized colour space (`colr` method 5, T.801 M.11.7.3.4): code points of
/// Rec. ITU-T H.273 | ISO/IEC 23001-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColourParams {
    /// ColourPrimaries (COLPRIMS).
    pub primaries: u16,
    /// TransferCharacteristics (TRANSFC).
    pub transfer: u16,
    /// MatrixCoefficients (MATCOEFFS).
    pub matrix: u16,
    /// VideoFullRangeFlag (VIDFRNG).
    pub full_range: bool,
}

impl ColourParams {
    /// Reads METHDAT: three 16-bit code points, then VIDFRNG in the top bit of a byte.
    pub fn parse(methdat: &[u8]) -> Result<Self> {
        let [p0, p1, t0, t1, m0, m1, flags, ..] = *methdat else {
            return corrupt("a parameterized colour specification cut short");
        };
        Ok(Self {
            primaries: u16::from_be_bytes([p0, p1]),
            transfer: u16::from_be_bytes([t0, t1]),
            matrix: u16::from_be_bytes([m0, m1]),
            full_range: flags & 0x80 != 0,
        })
    }

    /// METHDAT as written: the reserved bits zero.
    pub fn to_bytes(self) -> [u8; 7] {
        let [p0, p1] = self.primaries.to_be_bytes();
        let [t0, t1] = self.transfer.to_be_bytes();
        let [m0, m1] = self.matrix.to_be_bytes();
        [p0, p1, t0, t1, m0, m1, u8::from(self.full_range) << 7]
    }

    /// The enumerated space (Table M.25) these code points describe, where the renderer has
    /// one: BT.709 primaries with the sRGB transfer at full range are sRGB (16) with the
    /// identity matrix and sYCC (18) with BT.601's (H.273 MatrixCoefficients 5 and 6).
    pub fn enumerated(self) -> Option<u32> {
        match (self.primaries, self.transfer, self.matrix, self.full_range) {
            (1, 13, 0, true) => Some(16),
            (1, 13, 5 | 6, true) => Some(18),
            _ => None,
        }
    }
}

/// How a channel's reconstructed integers are read (the pixel format box, `pxfm`, T.801
/// M.11.7.8, Table M.35bis): the integer's two's complement bit pattern, reinterpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// 0x0000: integers, as decoded.
    Integer,
    /// 0x1000: the mantissa of a floating point number whose exponent another channel of the
    /// same colour (or of the whole image) holds: `mantissa · 2^(exponent − 136)`.
    Mantissa,
    /// 0x2000: that exponent.
    Exponent,
    /// 0x3fff-masked 0x3000: a fixed point number with this many fractional bits.
    Fixed { fraction_bits: u16 },
    /// 0x4000-masked: an ISO/IEC/IEEE 60559 floating point number with a sign bit, this many
    /// mantissa bits, and the rest of the channel's bits for the exponent.
    Float { mantissa_bits: u16 },
}

impl PixelFormat {
    /// The format of a Table M.35bis code; reserved codes are refused as unsupported.
    pub fn from_code(code: u16) -> Result<Self> {
        let low = code & 0x0fff;
        match code >> 12 {
            0 if low == 0 => Ok(Self::Integer),
            1 if low == 0 => Ok(Self::Mantissa),
            2 if low == 0 => Ok(Self::Exponent),
            3 => Ok(Self::Fixed { fraction_bits: low }),
            4 => Ok(Self::Float { mantissa_bits: low }),
            _ => Err(Error::Unsupported(format!(
                "pixel format {code:#06x}, a reserved value"
            ))),
        }
    }

    /// Its Table M.35bis code; `None` where a field is past 12 bits.
    pub fn code(self) -> Option<u16> {
        match self {
            Self::Integer => Some(0),
            Self::Mantissa => Some(0x1000),
            Self::Exponent => Some(0x2000),
            Self::Fixed { fraction_bits: f } if f < 0x1000 => Some(0x3000 | f),
            Self::Float { mantissa_bits: m } if m < 0x1000 => Some(0x4000 | m),
            _ => None,
        }
    }

    /// A decoded sample's value: `sample` is the integer the codestream gives a channel of
    /// `bits` bits, signed or not. Mantissas and exponents are read as integers here; join
    /// them with [`mantissa_exponent`]. A float needs at least one exponent bit.
    pub fn value(self, sample: i64, bits: u32, signed: bool) -> Result<f64> {
        if !(1..=38).contains(&bits) {
            return Err(Error::Request(format!("a channel of {bits} bits")));
        }
        let pattern = (sample as u64) & ((1_u64 << bits) - 1);
        let integer = if signed && pattern >> (bits - 1) & 1 == 1 {
            pattern as i64 - (1_i64 << bits)
        } else {
            pattern as i64
        };
        match self {
            Self::Integer | Self::Mantissa | Self::Exponent => Ok(integer as f64),
            Self::Fixed { fraction_bits } => {
                Ok(integer as f64 / 2_f64.powi(i32::from(fraction_bits)))
            }
            Self::Float { mantissa_bits } => {
                let m = u32::from(mantissa_bits);
                if m + 2 > bits {
                    return Err(Error::Unsupported(format!(
                        "a float of {bits} bits with {m} mantissa bits"
                    )));
                }
                let e = bits - 1 - m;
                let negative = pattern >> (bits - 1) & 1 == 1;
                let exponent = (pattern >> m) & ((1 << e) - 1);
                let fraction = pattern & ((1 << m) - 1);
                let bias = (1_i64 << (e - 1)) - 1;
                let scale = 2_f64.powi(m as i32);
                let magnitude = if exponent == (1 << e) - 1 {
                    if fraction == 0 {
                        f64::INFINITY
                    } else {
                        f64::NAN
                    }
                } else if exponent == 0 {
                    fraction as f64 / scale * 2_f64.powi((1 - bias) as i32)
                } else {
                    (1.0 + fraction as f64 / scale) * 2_f64.powi((exponent as i64 - bias) as i32)
                };
                Ok(if negative { -magnitude } else { magnitude })
            }
        }
    }
}

/// A sample stored as a mantissa channel and an exponent channel (pixel formats 0x1000 and
/// 0x2000), as their [`PixelFormat::value`]s: `mantissa · 2^(exponent − 136)`.
pub fn mantissa_exponent(mantissa: f64, exponent: f64) -> f64 {
    mantissa * 2_f64.powf(exponent - 136.0)
}

/// A pixel format box's body: (channel, format) pairs.
pub(crate) fn pixel_formats(body: &[u8]) -> Result<Vec<(u16, PixelFormat)>> {
    let [n0, n1, ..] = *body else {
        return corrupt("a pixel format box cut short");
    };
    let n = usize::from(u16::from_be_bytes([n0, n1]));
    if body.len() != 2 + 4 * n {
        return corrupt(format!(
            "a pixel format box of {n} channels and {} bytes",
            body.len()
        ));
    }
    body[2..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            Ok((
                u16::from_be_bytes([c[0], c[1]]),
                PixelFormat::from_code(u16::from_be_bytes([c[2], c[3]]))?,
            ))
        })
        .collect()
}

/// A compositing layer (`jplh`): the codestreams its channels come from, in order, and what its
/// header says of colour and opacity, over the JP2 header's where it says nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxLayer<'a> {
    /// Its codestreams; without a `creg` box, the codestream of the layer's own number.
    pub codestreams: Vec<Registration>,
    /// The registration grid's size (XS, YS): grid points a layer sample; (1, 1) without `creg`.
    pub grid: (u16, u16),
    /// Whether the layer has a codestream registration box.
    pub registered: bool,
    /// Its colour specification boxes' contents (`colr`, from its colour group or else the JP2
    /// header), in order: alternatives, the first the reader can use taken.
    pub colours: Vec<&'a [u8]>,
    /// Its channel definitions (`cdef`): (channel, type, association).
    pub channel_definitions: Vec<(u16, u16, u16)>,
    pub opacity: Option<Opacity>,
    /// Its pixel format box (`pxfm`, M.11.7.8), else the JP2 header's: (channel, format);
    /// empty where neither has one, every channel then an integer.
    pub pixel_formats: Vec<(u16, PixelFormat)>,
    /// Its capture and display resolutions (`res ` box's `resc` and `resd`): vertical then
    /// horizontal, each as (numerator, denominator, exponent), in samples a metre.
    pub capture_resolution: Option<[(u16, u16, i8); 2]>,
    pub display_resolution: Option<[(u16, u16, i8); 2]>,
}

/// The colour a layer is given in, as this renderer takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerColour {
    /// An enumerated colour space (Table M.25).
    Enumerated(u32),
    /// An ICC profile (`colr` method 2 or 3).
    Icc,
    /// H.273 code points (`colr` method 5) naming no space the renderer has; those that do are
    /// given as [`LayerColour::Enumerated`].
    Parameterized(ColourParams),
    /// No colour specification, or only vendor ones.
    Unknown,
}

impl JpxLayer<'_> {
    /// The colour the renderer uses: the first enumerated space it converts (sRGB, greyscale,
    /// sYCC) among the alternatives, H.273 code points describing sRGB or sYCC included, else
    /// the first alternative.
    pub fn colour(&self) -> LayerColour {
        let of = |c: &[u8]| match c.first() {
            Some(1) if c.len() >= 7 => {
                LayerColour::Enumerated(u32::from_be_bytes([c[3], c[4], c[5], c[6]]))
            }
            Some(2 | 3) => LayerColour::Icc,
            Some(5) => match c.get(3..).map(ColourParams::parse) {
                Some(Ok(p)) => p
                    .enumerated()
                    .map_or(LayerColour::Parameterized(p), LayerColour::Enumerated),
                _ => LayerColour::Unknown,
            },
            _ => LayerColour::Unknown,
        };
        self.colours
            .iter()
            .map(|c| of(c))
            .find(|c| matches!(c, LayerColour::Enumerated(16..=18)))
            .or_else(|| self.colours.first().map(|c| of(c)))
            .unwrap_or(LayerColour::Unknown)
    }

    /// The ICC profile of its first `colr` box that has one.
    pub fn icc_profile(&self) -> Option<&[u8]> {
        self.colours
            .iter()
            .find(|c| matches!(c.first(), Some(2 | 3)))
            .and_then(|c| c.get(3..))
    }
}

/// One instruction (M.11.10.2): each field present where its instruction set's type says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Instruction {
    /// XO, YO: where the layer's top left goes on the render area (ITYP bit 0); else (0, 0).
    pub offset: Option<(u32, u32)>,
    /// WIDTH, HEIGHT: the size it is scaled to (ITYP bit 1); else the cropped size.
    pub size: Option<(u32, u32)>,
    /// LIFE, PERSIST and NEXT-USE (ITYP bit 3, 0x0008; Table M.38): without them the instruction belongs to the
    /// frame the next completes, and persists.
    pub life: Option<Life>,
    /// XC, YC, WC, HC: the part of the layer used (ITYP bit 5); else all of it.
    pub crop: Option<(u32, u32, u32, u32)>,
    /// ROT (ITYP bit 6, 0x0040; Table M.40bis): turned and flipped after cropping, before
    /// scaling.
    pub rotation: Option<Rotation>,
}

/// An instruction's rotation (ROT, T.801 Table M.40bis): quarter turns clockwise, then a flip
/// left to right.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rotation {
    /// Quarter turns clockwise, 0 to 3.
    pub quarter_turns: u8,
    /// Whether the turned image is then flipped left to right.
    pub flip: bool,
}

impl Rotation {
    /// Reads ROT: 0 (orientation unspecified, as JPEG 2000 codestreams have none, unturned),
    /// 1 to 4 for 0°, 90°, 180° and 270°, with 0x10 for the flip; 0x10 alone flips unturned.
    pub fn from_code(code: u32) -> Result<Self> {
        let flip = code & 0x10 != 0;
        match code & !0x10 {
            0 => Ok(Self {
                quarter_turns: 0,
                flip,
            }),
            n @ 1..=4 => Ok(Self {
                quarter_turns: (n - 1) as u8,
                flip,
            }),
            _ => Err(Error::Unsupported(format!(
                "instruction rotation {code:#x}, a reserved value"
            ))),
        }
    }

    /// ROT as written: the turn always stated (1 to 4).
    pub fn code(self) -> Option<u32> {
        (self.quarter_turns < 4)
            .then(|| (u32::from(self.quarter_turns) + 1) | (u32::from(self.flip) << 4))
    }

    /// A `w` by `h` image's size once turned.
    pub fn turned(self, (w, h): (u64, u64)) -> (u64, u64) {
        if self.quarter_turns % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Where sample (i, j) of the turned and flipped image comes from in the `w` by `h` image.
    pub fn source(self, (i, j): (u64, u64), (w, h): (u64, u64)) -> (u64, u64) {
        let (rw, _) = self.turned((w, h));
        let i = if self.flip { rw - 1 - i } else { i };
        match self.quarter_turns % 4 {
            0 => (i, j),
            1 => (j, h - 1 - i),
            2 => (w - 1 - i, h - 1 - j),
            _ => (w - 1 - j, i),
        }
    }
}

/// An instruction's timing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Life {
    /// Ticks from this instruction's completion to the next's (LIFE's low 31 bits): 0 composes
    /// this instruction into the same frame as the next; [`Life::FOREVER`] shows its frame
    /// without end (its duration `None`), and nothing after it.
    pub ticks: u32,
    /// Whether what it draws stays in the background after its frame (LIFE's bit 31).
    pub persist: bool,
    /// Instructions until its layer is used again (NEXT-USE); 0 not again.
    pub next_use: u32,
}

impl Life {
    /// LIFE 0x7FFFFFFF (its persistence bit aside): an infinite life.
    pub const FOREVER: u32 = 0x7fff_ffff;
}

/// An instruction set (`inst`, M.11.10.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionSet {
    /// REPT: times the set is repeated after its first time; [`InstructionSet::FOREVER`]
    /// without end.
    pub repeat: u16,
    /// TICK: milliseconds a tick.
    pub tick: u32,
    /// Its instructions, each with the same fields present.
    pub instructions: Vec<Instruction>,
}

impl InstructionSet {
    /// REPT 65535: the set repeated without end.
    pub const FOREVER: u16 = u16::MAX;
}

/// A composition box (`comp`, M.11.10): its options (`copt`) and instruction sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Composition {
    /// The render area.
    pub width: u32,
    pub height: u32,
    /// GREPT (`copt`, as Cor. 3 to T.801 redefines LOOP): times the whole sequence is shown
    /// again after its first showing, each time from a cleared render area; 255 without end.
    /// See [`Composition::repeats`].
    pub loops: u8,
    pub sets: Vec<InstructionSet>,
}

impl Composition {
    /// GREPT 255: the whole sequence shown over and over without end.
    pub const LOOP_FOREVER: u8 = 255;

    /// Whether the whole sequence loops without end.
    pub fn loops_forever(&self) -> bool {
        self.loops == Self::LOOP_FOREVER
    }

    /// How many more times the whole sequence is shown after its first showing: `None`
    /// without end (GREPT 255), else GREPT (0: shown once). Each showing starts from a
    /// cleared render area, as [`JpxScene::render`]'s first frame does.
    pub fn repeats(&self) -> Option<u32> {
        (!self.loops_forever()).then_some(u32::from(self.loops))
    }
}

/// One instruction as it is carried out: the layer it draws, and where in the sets it came
/// from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub layer: usize,
    pub set: usize,
    pub instruction: usize,
    /// Whether it stays in the background after its frame.
    pub persist: bool,
}

/// A frame shown: the steps composed for it after the background earlier frames left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxFrame {
    /// Its steps, as a range of [`JpxScene::steps`].
    pub steps: std::ops::Range<usize>,
    /// Milliseconds it is shown; `None` without end (the last frame of a still composition).
    pub duration_ms: Option<u64>,
}

/// A JPX file read for rendering: its codestreams, compositing layers, composition and the
/// frames it unrolls into.
#[derive(Debug, Clone)]
pub struct JpxScene<'a> {
    pub file: Jpx<'a>,
    pub layers: Vec<JpxLayer<'a>>,
    /// The composition box; without one the first layer alone is shown (Annex M).
    pub composition: Option<Composition>,
    /// Compositing layer extensions boxes, in file order: their layers follow the top-level
    /// ones in `layers`; their threads extend the composition ([`JpxScene::presentation`]).
    pub extensions: Vec<JpxExtension>,
    pub steps: Vec<Step>,
    pub frames: Vec<JpxFrame>,
    /// Whether the instructions unrolled past [`MAX_STEPS`] and were cut there.
    pub truncated: bool,
    /// Where an instruction set repeated without end ([`InstructionSet::FOREVER`]) settles
    /// into a cycle: the frames, as a range of [`JpxScene::frames`], that repeat forever after
    /// the last of them. One turn is kept. Apart from this, and from
    /// [`Composition::repeats`] (the whole sequence shown again from a cleared area), the
    /// frames are shown once.
    pub endless: Option<std::ops::Range<usize>>,
}

/// Milliseconds `frames` take, those without end counted as none.
fn elapsed(frames: &[JpxFrame]) -> u64 {
    frames
        .iter()
        .map(|f| f.duration_ms.unwrap_or(0))
        .fold(0, u64::saturating_add)
}

/// A frame starting at `start` ms shown no later than `end` (M.11.22: frames before a later
/// extension's LIFE-START are truncated so they are not presented beyond it); one starting
/// at or after it is shown for 0 ms.
fn cut_short(start: u64, duration: Option<u64>, end: Option<u64>) -> Option<u64> {
    match end {
        None => duration,
        Some(end) => {
            let left = end.saturating_sub(start);
            Some(duration.map_or(left, |d| d.min(left)))
        }
    }
}

/// A compositing layer extensions box (`jclx`, T.801 M.11.21) as the scene takes it.
#[derive(Debug, Clone)]
pub struct JpxExtension {
    /// Mjclx: how many times its headers are replicated.
    pub repeat: u32,
    /// Cjclx and Ljclx: its codestream and compositing layer headers, each replica's.
    pub codestream_headers: usize,
    pub layers: usize,
    /// Fjclx: frames in each of its threads, as its info box says (0 where not given).
    pub frames: u32,
    /// LIFE-START: where its threads begin, in milliseconds from the composition's first
    /// frame; earlier frames are cut short there.
    pub life_start_ms: Option<u32>,
    /// Its presentation threads, one a compositing group with instructions.
    pub threads: Vec<JpxThread>,
}

/// A presentation thread: a compositing group's instruction sets carried out over its layers,
/// replica after replica (M.11.21), as the composition box's are over the top-level layers.
#[derive(Debug, Clone)]
pub struct JpxThread {
    /// Its layers in the order its instructions take them, as indices of [`JpxScene::layers`].
    pub layers: Vec<usize>,
    pub sets: Vec<InstructionSet>,
    /// Its steps, their layers indices of [`JpxScene::layers`] and their sets of `sets`.
    pub steps: Vec<Step>,
    pub frames: Vec<JpxFrame>,
    pub truncated: bool,
    pub endless: Option<std::ops::Range<usize>>,
}

/// A frame of a presentation: the composition box's (`thread` `None`) or an extension's
/// thread's, (extension, thread), each counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRef {
    pub thread: Option<(usize, usize)>,
    pub frame: usize,
}

/// How a layer is scaled to an instruction's size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Scaling {
    /// Each target sample takes the source sample under its centre.
    #[default]
    Nearest,
    /// Each target sample's centre interpolated between the four nearest source samples'
    /// centres, edges repeated, in premultiplied values.
    Bilinear,
}

/// Converts a layer's colour to sRGB where the renderer cannot: an ICC profile, or an
/// enumerated space other than sRGB, greyscale and sYCC. The hook for a colour management
/// engine.
pub trait ColourConvert: Sync {
    /// `colour` holds the layer's colour channels, each a sample a pixel in 0 to 1. Replace them
    /// with three (sRGB, 0 to 1) or one (greyscale) and return true, or return false to decline.
    fn to_srgb(&self, layer: &JpxLayer<'_>, colour: &mut Vec<Vec<f32>>) -> Result<bool>;
}

/// How to render.
#[derive(Clone, Copy, Default)]
pub struct RenderOptions<'a> {
    /// Threads each codestream is decoded on.
    pub threads: usize,
    /// The most samples any one decode, layer or the render area may hold; `None` no limit.
    pub max_samples: Option<u64>,
    /// The most samples compositing may write over every instruction a frame needs; `None` no
    /// limit.
    pub max_work: Option<u64>,
    pub scaling: Scaling,
    /// Colour conversion for spaces the renderer does not convert itself.
    pub colour: Option<&'a dyn ColourConvert>,
}

impl std::fmt::Debug for RenderOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderOptions")
            .field("threads", &self.threads)
            .field("max_samples", &self.max_samples)
            .field("max_work", &self.max_work)
            .field("scaling", &self.scaling)
            .field("colour", &self.colour.is_some())
            .finish()
    }
}

/// A rendered frame: grey and alpha, or red, green, blue and alpha, with straight (not
/// premultiplied) alpha, every plane of one precision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    /// Whether the colour is one grey plane (every layer drawn greyscale).
    pub grey: bool,
    /// The colour planes, then alpha, at the widest precision of the layers drawn (at most 16).
    pub planes: Vec<Plane>,
    /// How long the frame is shown; `None` without end.
    pub duration_ms: Option<u64>,
}

impl Rendered {
    /// Whether every sample is opaque, so the alpha plane can be left out.
    pub fn opaque(&self) -> bool {
        let a = self.planes.last().expect("an alpha plane");
        let max = (1_i64 << a.precision) - 1;
        a.data.iter().all(|&v| i64::from(v) == max)
    }
}

fn corrupt<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(what.into()))
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

/// A codestream registration box (Annex M): XS, YS, then CDN, XR, YR, XO, YO a codestream.
fn registration(body: &[u8]) -> Result<((u16, u16), Vec<Registration>)> {
    if body.len() < 4 || !(body.len() - 4).is_multiple_of(6) || body.len() == 4 {
        return corrupt("a codestream registration box of the wrong length");
    }
    let grid = (be16(body, 0), be16(body, 2));
    if grid.0 == 0 || grid.1 == 0 {
        return corrupt("a registration grid of size 0");
    }
    let list: Vec<Registration> = body[4..]
        .as_chunks::<6>()
        .0
        .iter()
        .map(|c| Registration {
            codestream: be16(c, 0),
            xr: c[2],
            yr: c[3],
            xo: c[4],
            yo: c[5],
        })
        .collect();
    if list.iter().any(|r| r.xr == 0 || r.yr == 0) {
        return corrupt("a codestream registered with sampling 0");
    }
    Ok((grid, list))
}

/// A resolution box's `resc` or `resd` (Part 1 I.5.3.7): VR_N, VR_D, HR_N, HR_D, VR_E, HR_E.
fn resolution(body: &[u8]) -> Option<[(u16, u16, i8); 2]> {
    (body.len() >= 10).then(|| {
        [
            (be16(body, 0), be16(body, 2), body[8] as i8),
            (be16(body, 4), be16(body, 6), body[9] as i8),
        ]
    })
}

/// The bits and sign of each channel a codestream gives a layer: its components', or through
/// its palette where its component mapping says so.
fn channel_formats(file: &Jpx<'_>, codestream: usize) -> Result<Vec<(u32, bool)>> {
    let cs = file
        .codestreams
        .get(codestream)
        .ok_or_else(|| Error::Corrupt(format!("a layer names codestream {codestream}")))?;
    let header = crate::parse(&cs.bytes)?.header;
    let comps: Vec<(u32, bool)> = header
        .components
        .iter()
        .map(|c| (c.precision, c.signed))
        .collect();
    match &cs.info.palette {
        Some(p) if !cs.info.component_mapping.is_empty() => cs
            .info
            .component_mapping
            .iter()
            .map(|&(c, kind, col)| match kind {
                1 => p
                    .columns
                    .get(usize::from(col))
                    .map(|&(b, s)| (u32::from(b), s))
                    .ok_or_else(|| Error::Corrupt("cmap names a missing palette column".into())),
                _ => comps
                    .get(usize::from(c))
                    .copied()
                    .ok_or_else(|| Error::Corrupt("cmap names a missing component".into())),
            })
            .collect(),
        _ => Ok(comps),
    }
}

/// The opacity box (Annex M); chroma key values sized by their channels' bits.
fn opacity(body: &[u8], formats: impl FnOnce() -> Result<Vec<(u32, bool)>>) -> Result<Opacity> {
    match body.first() {
        Some(0) => Ok(Opacity::Last),
        Some(1) => Ok(Opacity::LastPremultiplied),
        Some(2) => {
            let Some(&n) = body.get(1) else {
                return corrupt("an opacity box cut short");
            };
            let formats = formats()?;
            if usize::from(n) > formats.len() || n == 0 {
                return corrupt(format!(
                    "a chroma key of {n} channels for a layer of {}",
                    formats.len()
                ));
            }
            let mut at = 2;
            let mut keys = Vec::with_capacity(usize::from(n));
            for &(bits, signed) in &formats[..usize::from(n)] {
                let size = bits.div_ceil(8) as usize;
                let Some(raw) = body.get(at..at + size) else {
                    return corrupt("a chroma key cut short");
                };
                at += size;
                let mut v = raw.iter().fold(0_i64, |a, &b| (a << 8) | i64::from(b));
                v &= (1_i64 << bits) - 1;
                if signed && v >> (bits - 1) & 1 == 1 {
                    v -= 1_i64 << bits;
                }
                keys.push(v);
            }
            Ok(Opacity::ChromaKey(keys))
        }
        Some(t) => Err(Error::Unsupported(format!("opacity type {t}"))),
        None => corrupt("an empty opacity box"),
    }
}

/// The instruction set box (M.11.10.2): ITYP, REPT, TICK, then the instructions.
fn instruction_set(body: &[u8]) -> Result<InstructionSet> {
    if body.len() < 8 {
        return corrupt("an instruction set box cut short");
    }
    let kind = be16(body, 0);
    // Table M.38: XO/YO 0x0001, WIDTH/HEIGHT 0x0002, LIFE/PERSIST/NEXT-USE 0x0008, crop
    // 0x0020, ROT 0x0040; 0x0004 and the rest are reserved.
    if kind & !(1 | 2 | 8 | 32 | 64) != 0 {
        return Err(Error::Unsupported(format!("instruction type {kind:#06x}")));
    }
    let has = |bit: u16| kind & bit != 0;
    let size = 8 * (usize::from(has(1)) + usize::from(has(2)) + usize::from(has(8)))
        + 16 * usize::from(has(32))
        + 4 * usize::from(has(64));
    let rest = &body[8..];
    let mut set = InstructionSet {
        repeat: be16(body, 2),
        tick: be32(body, 4),
        instructions: Vec::new(),
    };
    if size == 0 {
        return Ok(set);
    }
    if !rest.len().is_multiple_of(size) {
        return corrupt("an instruction set with an instruction cut short");
    }
    for c in rest.chunks_exact(size) {
        let mut at = 0;
        let mut field = || {
            at += 4;
            be32(c, at - 4)
        };
        let mut i = Instruction::default();
        if has(1) {
            i.offset = Some((field(), field()));
        }
        if has(2) {
            i.size = Some((field(), field()));
        }
        if has(8) {
            let life = field();
            i.life = Some(Life {
                ticks: life & 0x7fff_ffff,
                persist: life >> 31 == 1,
                next_use: field(),
            });
        }
        if has(32) {
            i.crop = Some((field(), field(), field(), field()));
        }
        if has(64) {
            i.rotation = Some(Rotation::from_code(field())?);
        }
        set.instructions.push(i);
    }
    Ok(set)
}

/// The composition box (M.11.10).
fn composition(body: &[u8]) -> Result<Composition> {
    let mut out = None;
    let mut sets = Vec::new();
    for (kind, b) in boxes(body)? {
        match &kind {
            b"copt" if out.is_none() => {
                if b.len() < 9 {
                    return corrupt("a composition options box cut short");
                }
                out = Some(Composition {
                    height: be32(b, 0),
                    width: be32(b, 4),
                    loops: b[8],
                    sets: Vec::new(),
                });
            }
            b"inst" => sets.push(instruction_set(b)?),
            _ => {}
        }
    }
    let Some(mut out) = out else {
        return corrupt("a composition box without its options");
    };
    if out.width == 0 || out.height == 0 {
        return corrupt("a render area of size 0");
    }
    out.sets = sets;
    Ok(out)
}

/// A composition unrolled: the instructions carried out and the frames they make.
pub(crate) struct Timeline {
    pub(crate) steps: Vec<Step>,
    pub(crate) frames: Vec<JpxFrame>,
    pub(crate) truncated: bool,
    pub(crate) endless: Option<std::ops::Range<usize>>,
}

/// The instructions carried out in order and the frames they make: the sets in order, each
/// repeated REPT times (without end for [`InstructionSet::FOREVER`]); each instruction draws
/// the next layer not yet drawn, or the one an earlier instruction's NEXT-USE gave it. It
/// stops where the layers run out, after an instruction of infinite life, where an endlessly
/// repeated set settles into a cycle of whole frames (one turn of it kept), or at
/// [`MAX_STEPS`].
pub(crate) fn unroll(c: &Composition, layers: usize) -> Timeline {
    let (mut steps, mut frames) = (Vec::new(), Vec::new());
    let mut reuse: BTreeMap<usize, usize> = BTreeMap::new();
    let (mut fresh, mut start, mut truncated, mut endless) = (0, 0, false, None);
    // The layers still to be reused, by instructions from now on.
    let pending = |reuse: &BTreeMap<usize, usize>, k: usize| -> Vec<(usize, usize)> {
        reuse.iter().map(|(&at, &l)| (at - k, l)).collect()
    };
    'sets: for (si, set) in c.sets.iter().enumerate() {
        if set.instructions.is_empty() {
            continue;
        }
        let forever = set.repeat == InstructionSet::FOREVER;
        let mut turn = 0_u32;
        while forever || turn <= u32::from(set.repeat) {
            turn += 1;
            let (fresh_before, frames_before) = (fresh, frames.len());
            // Looked for only while few layers wait to be reused, which keeps the search cheap.
            let before = (forever && reuse.len() <= 1024).then(|| pending(&reuse, steps.len()));
            for (ii, ins) in set.instructions.iter().enumerate() {
                let k = steps.len();
                if k >= MAX_STEPS {
                    truncated = true;
                    break 'sets;
                }
                let layer = match reuse.remove(&k) {
                    Some(l) => l,
                    None if fresh < layers => {
                        fresh += 1;
                        fresh - 1
                    }
                    None => break 'sets,
                };
                let life = ins.life;
                if let Some(l) = life
                    && l.next_use > 0
                {
                    reuse.insert(k + l.next_use as usize, layer);
                }
                steps.push(Step {
                    layer,
                    set: si,
                    instruction: ii,
                    persist: life.is_none_or(|l| l.persist),
                });
                if let Some(l) = life
                    && l.ticks > 0
                {
                    let forever = l.ticks == Life::FOREVER;
                    frames.push(JpxFrame {
                        steps: start..k + 1,
                        duration_ms: (!forever).then(|| u64::from(l.ticks) * u64::from(set.tick)),
                    });
                    start = k + 1;
                    if forever {
                        // The frame never ends: nothing after it is shown.
                        break 'sets;
                    }
                }
            }
            // A turn that took no new layer, ended on a frame's end and left the same layers
            // to reuse is the next turn too, and every one after it.
            if let Some(before) = before
                && fresh == fresh_before
                && start == steps.len()
                && frames.len() > frames_before
                && pending(&reuse, steps.len()) == before
            {
                endless = Some(frames_before..frames.len());
                break 'sets;
            }
        }
    }
    if start < steps.len() {
        frames.push(JpxFrame {
            steps: start..steps.len(),
            duration_ms: None,
        });
    }
    Timeline {
        steps,
        frames,
        truncated,
        endless,
    }
}

/// A JPX file (or a JP2 or JPH one, read as JPX is) read for rendering: its compositing
/// layers (one a `jplh` box, or one of codestream 0 where it has none), its composition and
/// the frames that unrolls into; without a composition, one frame of the first layer.
pub fn jpx_scene<'a>(input: &'a [u8]) -> Result<JpxScene<'a>> {
    let file = jpx(input)?;
    let (_, _, len) = next_box(input)?;
    let mut rest = &input[len..];
    let (mut jp2h, mut jplh, mut comp) = (None, Vec::new(), None);
    let (mut top_headers, mut jclx) = (0, Vec::new());
    while !rest.is_empty() {
        let Ok((kind, body, len)) = next_box(rest) else {
            break;
        };
        match &kind {
            b"jp2h" if jp2h.is_none() => jp2h = Some(body),
            b"jplh" => jplh.push(body),
            b"jpch" => top_headers += 1,
            b"jclx" => jclx.push(crate::jpx::extension(body)?),
            b"comp" if comp.is_none() => comp = Some(body),
            _ => {}
        }
        rest = &rest[len..];
    }
    let base: Vec<([u8; 4], &[u8])> = match jp2h {
        Some(b) => boxes(b)?,
        None => Vec::new(),
    };
    let base_colours: Vec<&[u8]> = base
        .iter()
        .filter(|(k, _)| k == b"colr")
        .map(|(_, b)| *b)
        .collect();
    let base_formats = match base.iter().find(|(k, _)| k == b"pxfm") {
        Some((_, b)) => pixel_formats(b)?,
        None => Vec::new(),
    };
    let mut base_defs = Jp2Info::default();
    for (k, b) in base.iter().filter(|(k, _)| k == b"cdef") {
        header_box(&mut base_defs, k, b)?;
    }
    let jplh_count = jplh.len();
    let headers: Vec<Option<&[u8]>> = if jplh.is_empty() {
        vec![None]
    } else {
        jplh.into_iter().map(Some).collect()
    };
    let mut layers = Vec::with_capacity(headers.len());
    // Layer `n` from its header; `remap` maps the codestream numbers its `creg` gives.
    let make = |n: usize,
                header: Option<&'a [u8]>,
                remap: &dyn Fn(u16) -> Result<u16>|
     -> Result<JpxLayer<'a>> {
        let mut layer = JpxLayer {
            codestreams: vec![Registration {
                codestream: u16::try_from(n).unwrap_or(u16::MAX),
                xr: 1,
                yr: 1,
                xo: 0,
                yo: 0,
            }],
            grid: (1, 1),
            registered: false,
            colours: Vec::new(),
            channel_definitions: Vec::new(),
            opacity: None,
            pixel_formats: Vec::new(),
            capture_resolution: None,
            display_resolution: None,
        };
        let mut defs = Jp2Info::default();
        let mut opct = None;
        let mut pxfm = None;
        for (kind, body) in boxes(header.unwrap_or_default())? {
            match &kind {
                b"cgrp" => {
                    for (k, b) in boxes(body)? {
                        if &k == b"colr" {
                            layer.colours.push(b);
                        }
                    }
                }
                b"opct" if opct.is_none() => opct = Some(body),
                b"pxfm" if pxfm.is_none() => pxfm = Some(body),
                b"cdef" => header_box(&mut defs, &kind, body)?,
                b"creg" if !layer.registered => {
                    (layer.grid, layer.codestreams) = registration(body)?;
                    for r in &mut layer.codestreams {
                        r.codestream = remap(r.codestream)?;
                    }
                    layer.registered = true;
                }
                b"res " => {
                    for (k, b) in boxes(body)? {
                        match &k {
                            b"resc" => layer.capture_resolution = resolution(b),
                            b"resd" => layer.display_resolution = resolution(b),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if layer.colours.is_empty() {
            layer.colours.clone_from(&base_colours);
        }
        layer.pixel_formats = match pxfm {
            Some(b) => pixel_formats(b)?,
            None => base_formats.clone(),
        };
        layer.channel_definitions = if defs.channel_definitions.is_empty() {
            base_defs.channel_definitions.clone()
        } else {
            defs.channel_definitions
        };
        if let Some(body) = opct {
            let streams = layer.codestreams.clone();
            let file = &file;
            layer.opacity = Some(opacity(body, || {
                let mut all = Vec::new();
                for r in &streams {
                    all.extend(channel_formats(file, usize::from(r.codestream))?);
                }
                Ok(all)
            })?);
        }
        Ok(layer)
    };
    for (n, header) in headers.into_iter().enumerate() {
        layers.push(make(n, header, &Ok)?);
    }
    let composition = comp.map(composition).transpose()?;
    // The composition box's instructions take top-level layers only (M.5.3).
    let top_layers = layers.len();
    // Compositing layer extensions (M.11.21): their layers numbered after those before, each
    // replica's registered codestreams remapped, and their presentation threads.
    let mut extensions = Vec::with_capacity(jclx.len());
    if !jclx.is_empty() {
        if top_headers == 0 || jplh_count == 0 || composition.is_none() {
            return corrupt(
                "compositing layer extensions without a composition and top-level codestream \
                 and layer headers",
            );
        }
        crate::jpx::resolve_repeats(&mut jclx, top_headers, file.codestreams.len())?;
    }
    let mut cprev = top_headers;
    let registered = layers.iter().any(|l| l.registered);
    for x in &jclx {
        let c = x.codestream_headers.len();
        let mut threads: Vec<Vec<usize>> = vec![Vec::new(); x.threads as usize];
        for r in 0..x.repeat as usize {
            let base = cprev + r * c;
            for (g, (headers, _)) in x.groups.iter().enumerate() {
                for header in headers {
                    let n = layers.len();
                    // Cmap(r, c): top-level codestreams as they are, the box's own from its
                    // first replica's numbers as written, read as following the top-level ones.
                    let remap = |k: u16| -> Result<u16> {
                        let k = usize::from(k);
                        let mapped = if k < top_headers {
                            k
                        } else if k < top_headers + c {
                            base + k - top_headers
                        } else {
                            return corrupt(format!(
                                "layer {n}: codestream {k} past the {top_headers} top-level and \
                                 {c} extension headers"
                            ));
                        };
                        u16::try_from(mapped).or_else(|_| corrupt("a codestream past 65535"))
                    };
                    let layer = make(n, Some(header), &remap)?;
                    if registered != layer.registered {
                        return corrupt(format!(
                            "layer {n}: codestream registration in some layers and not others"
                        ));
                    }
                    layers.push(layer);
                    if let Some(t) = threads.get_mut(g) {
                        t.push(n);
                    }
                }
            }
        }
        cprev += x.repeat as usize * c;
        let size = composition.as_ref().map_or((0, 0), |c| (c.width, c.height));
        let threads = threads
            .into_iter()
            .zip(&x.groups)
            .map(|(order, (_, sets))| {
                let sets = sets
                    .iter()
                    .map(|b| instruction_set(b))
                    .collect::<Result<Vec<_>>>()?;
                let c = Composition {
                    width: size.0,
                    height: size.1,
                    loops: 0,
                    sets,
                };
                let mut t = unroll(&c, order.len());
                for step in &mut t.steps {
                    step.layer = order[step.layer];
                }
                Ok(JpxThread {
                    layers: order,
                    sets: c.sets,
                    steps: t.steps,
                    frames: t.frames,
                    truncated: t.truncated,
                    endless: t.endless,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        extensions.push(JpxExtension {
            repeat: x.repeat,
            codestream_headers: c,
            layers: x.groups.iter().map(|g| g.0.len()).sum::<usize>(),
            frames: x.frames,
            life_start_ms: x.life_start_ms,
            threads,
        });
    }
    let t = match &composition {
        Some(c) => unroll(c, top_layers),
        None => Timeline {
            steps: vec![Step {
                layer: 0,
                set: 0,
                instruction: 0,
                persist: true,
            }],
            frames: vec![JpxFrame {
                steps: 0..1,
                duration_ms: None,
            }],
            truncated: false,
            endless: None,
        },
    };
    Ok(JpxScene {
        file,
        layers,
        composition,
        extensions,
        steps: t.steps,
        frames: t.frames,
        truncated: t.truncated,
        endless: t.endless,
    })
}

/// Frame `frame` of a JPX file's composition (the first layer alone where it has none).
pub fn jpx_render(input: &[u8], frame: usize, options: &RenderOptions<'_>) -> Result<Rendered> {
    jpx_scene(input)?.render(frame, options)
}

/// One channel of a layer: a decoded plane and how layer samples find theirs.
struct Source {
    plane: Plane,
    /// The codestream's image origin and size on its reference grid.
    origin: (u32, u32),
    size: (u32, u32),
    /// The component's subsampling.
    sampling: (u32, u32),
    registration: Registration,
}

impl Source {
    /// Each layer column's (or row's) index into the plane.
    fn indices(&self, n: u32, grid: u16, across: bool) -> Vec<usize> {
        let r = &self.registration;
        let (step, off, origin, size, d, p0, plen) = if across {
            (
                r.xr,
                r.xo,
                self.origin.0,
                self.size.0,
                self.sampling.0,
                self.plane.x0,
                self.plane.width,
            )
        } else {
            (
                r.yr,
                r.yo,
                self.origin.1,
                self.size.1,
                self.sampling.1,
                self.plane.y0,
                self.plane.height,
            )
        };
        (0..u64::from(n))
            .map(|x| {
                // The layer sample's grid point, the codestream sample whose cell holds it,
                // that sample's reference grid position, then the component's sample there.
                let g = x * u64::from(grid);
                let c = (g.saturating_sub(u64::from(off)) / u64::from(step))
                    .min(u64::from(size.max(1) - 1));
                let at = (u64::from(origin) + c) / u64::from(d.max(1));
                at.saturating_sub(u64::from(p0))
                    .min(u64::from(plen.max(1) - 1)) as usize
            })
            .collect()
    }
}

/// A layer ready to draw: its colour channels (one or three) and alpha, premultiplied, each
/// in 0 to 1.
struct LayerImage {
    width: u32,
    height: u32,
    colour: Vec<Vec<f32>>,
    alpha: Option<Vec<f32>>,
    precision: u32,
}

fn check(what: &str, n: u64, limit: Option<u64>) -> Result<()> {
    match limit {
        Some(m) if n > m => Err(Error::Limit(format!(
            "{what}: {n} samples, past the {m} allowed"
        ))),
        _ => Ok(()),
    }
}

impl<'a> JpxScene<'a> {
    /// The render area: the composition's, or the first layer's.
    pub fn size(&self) -> Result<(u32, u32)> {
        match &self.composition {
            Some(c) => Ok((c.width, c.height)),
            None => self.layer_size(0),
        }
    }

    /// A layer's size: with registered codestreams, the intersection of their regions on the
    /// registration grid, rounded outwards to whole layer samples.
    pub fn layer_size(&self, layer: usize) -> Result<(u32, u32)> {
        let l = self
            .layers
            .get(layer)
            .ok_or_else(|| Error::Request(format!("layer {layer} of {}", self.layers.len())))?;
        let (mut w, mut h) = (u64::MAX, u64::MAX);
        for r in &l.codestreams {
            let cs = self
                .file
                .codestreams
                .get(usize::from(r.codestream))
                .ok_or_else(|| {
                    Error::Corrupt(format!(
                        "layer {layer} names codestream {}, of {}",
                        r.codestream,
                        self.file.codestreams.len()
                    ))
                })?;
            let hd = crate::parse(&cs.bytes)?.header;
            let (cw, ch) = (u64::from(hd.x1 - hd.x0), u64::from(hd.y1 - hd.y0));
            w = w.min(u64::from(r.xo) + cw * u64::from(r.xr));
            h = h.min(u64::from(r.yo) + ch * u64::from(r.yr));
        }
        let w = w.div_ceil(u64::from(l.grid.0));
        let h = h.div_ceil(u64::from(l.grid.1));
        match (u32::try_from(w), u32::try_from(h)) {
            (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
            _ => corrupt(format!("layer {layer} of size {w}x{h}")),
        }
    }

    /// Whether the renderer takes a layer as greyscale.
    fn grey(&self, layer: usize) -> bool {
        self.layers[layer].colour() == LayerColour::Enumerated(17)
    }

    /// Decode a layer and bring it to sRGB (or grey), premultiplied.
    fn layer_image(&self, n: usize, o: &RenderOptions<'_>, work: &mut u64) -> Result<LayerImage> {
        let layer = &self.layers[n];
        let (w, h) = self.layer_size(n)?;
        let params = DecodeParams {
            threads: o.threads,
            max_samples: o.max_samples,
            ..DecodeParams::default()
        };
        let mut channels: Vec<Source> = Vec::new();
        for r in &layer.codestreams {
            let cs = &self.file.codestreams[usize::from(r.codestream)];
            let stream = crate::parse(&cs.bytes)?;
            let hd = &stream.header;
            let planes = crate::decode(&stream, &params)?;
            let palette_only = Jp2Info {
                palette: cs.info.palette.clone(),
                component_mapping: cs.info.component_mapping.clone(),
                ..Jp2Info::default()
            };
            for plane in apply_jp2(planes, &palette_only)? {
                if plane.data.is_empty()
                    || plane.data.len() as u64 != u64::from(plane.width) * u64::from(plane.height)
                {
                    return corrupt(format!(
                        "layer {n}: codestream {} gives a channel of no samples",
                        r.codestream
                    ));
                }
                let c = &hd.components[plane.component];
                channels.push(Source {
                    origin: (hd.x0, hd.y0),
                    size: (hd.x1 - hd.x0, hd.y1 - hd.y0),
                    sampling: (c.dx, c.dy),
                    registration: *r,
                    plane,
                });
            }
        }
        let colour = layer.colour();
        let mut nc = match colour {
            LayerColour::Enumerated(16 | 18) => 3,
            LayerColour::Enumerated(17) => 1,
            _ => 0,
        };
        // The colour channels and the opacity channel, by the opacity box, else the channel
        // definitions, else the first channels in order.
        let defs = &layer.channel_definitions;
        let (colour_at, alpha_at, premultiplied): (Vec<usize>, Option<usize>, bool) =
            match &layer.opacity {
                Some(Opacity::Last | Opacity::LastPremultiplied) => {
                    let last = channels.len().checked_sub(1);
                    if nc == 0 {
                        nc = last.unwrap_or(0).min(3);
                    }
                    if last.is_none_or(|l| l < nc) {
                        return corrupt(format!(
                            "layer {n}: an opacity channel past {nc} colour channels, of {}",
                            channels.len()
                        ));
                    }
                    (
                        (0..nc).collect(),
                        last,
                        layer.opacity == Some(Opacity::LastPremultiplied),
                    )
                }
                _ if !defs.is_empty() => {
                    if nc == 0 {
                        nc = defs.iter().filter(|d| d.1 == 0).count().min(3);
                    }
                    let mut at = Vec::with_capacity(nc);
                    for i in 1..=nc as u16 {
                        match defs.iter().find(|d| d.1 == 0 && d.2 == i) {
                            Some(d) => at.push(usize::from(d.0)),
                            None => {
                                return corrupt(format!("layer {n}: no channel is colour {i}"));
                            }
                        }
                    }
                    let opacity: Vec<_> = defs.iter().filter(|d| matches!(d.1, 1 | 2)).collect();
                    if opacity.iter().any(|d| d.2 != 0) {
                        return Err(Error::Unsupported(format!(
                            "layer {n}: opacity for single colour channels"
                        )));
                    }
                    let alpha = opacity.first();
                    (
                        at,
                        alpha.map(|d| usize::from(d.0)),
                        alpha.is_some_and(|d| d.1 == 2),
                    )
                }
                _ => {
                    if nc == 0 {
                        nc = channels.len().min(3);
                    }
                    ((0..nc).collect(), None, false)
                }
            };
        if let Some(&c) = colour_at
            .iter()
            .chain(&alpha_at)
            .find(|&&c| c >= channels.len())
        {
            return corrupt(format!(
                "layer {n}: channel {c} of {} decoded",
                channels.len()
            ));
        }
        let key = match &layer.opacity {
            Some(Opacity::ChromaKey(k)) => {
                if k.len() != colour_at.len() {
                    return corrupt(format!(
                        "layer {n}: a chroma key of {} values for {} colour channels",
                        k.len(),
                        colour_at.len()
                    ));
                }
                Some(k)
            }
            _ => None,
        };
        let samples = u64::from(w) * u64::from(h);
        let planes = (nc + 1) as u64;
        check("a layer", samples * planes, o.max_samples)?;
        *work = work.saturating_add(samples * planes);
        check("compositing", *work, o.max_work)?;
        let total = usize::try_from(samples)
            .map_err(|_| Error::Limit("a layer larger than memory".into()))?;

        // Each wanted channel sampled onto the layer's grid, in 0 to 1.
        let normal = |s: &Source| {
            let p = s.plane.precision.clamp(1, 38);
            let max = ((1_u64 << p) - 1) as f64;
            let shift = if s.plane.signed {
                (1_u64 << (p - 1)) as f64
            } else {
                0.0
            };
            (max, shift)
        };
        // A channel's pixel format (pxfm, M.11.7.8), and a mantissa channel's exponent channel:
        // the exponent channel associated with the same colour, else with the whole image.
        let format = |c: usize| {
            layer
                .pixel_formats
                .iter()
                .find(|(k, _)| usize::from(*k) == c)
                .map_or(PixelFormat::Integer, |&(_, f)| f)
        };
        let association = |c: usize| defs.iter().find(|d| usize::from(d.0) == c).map(|d| d.2);
        let exponent_of = |c: usize| -> Result<usize> {
            let own = association(c);
            let exponents: Vec<usize> = layer
                .pixel_formats
                .iter()
                .filter(|(_, f)| *f == PixelFormat::Exponent)
                .map(|&(k, _)| usize::from(k))
                .collect();
            exponents
                .iter()
                .find(|&&e| own.is_some() && association(e) == own)
                .or_else(|| exponents.iter().find(|&&e| association(e) == Some(0)))
                .copied()
                .filter(|&e| e < channels.len())
                .ok_or_else(|| {
                    Error::Corrupt(format!(
                        "layer {n}: mantissa channel {c} with no exponent channel of its colour \
                         or the whole image"
                    ))
                })
        };
        let sample = |c: usize| -> Result<Vec<f32>> {
            let s = &channels[c];
            let (max, shift) = normal(s);
            let cols = s.indices(w, layer.grid.0, true);
            let rows = s.indices(h, layer.grid.1, false);
            let mut out = zeroed::<f32>(total, "a layer")?;
            let pw = s.plane.width as usize;
            let bits = s.plane.precision;
            let f = format(c);
            // Non-integer formats are colour intensities, 1.0 the full one (M.11.7.8: the
            // bit patterns cast to numbers taken relative to the colour space), clamped to 0
            // to 1; NaN is 0.
            let exponent = match f {
                PixelFormat::Mantissa => Some(&channels[exponent_of(c)?]),
                _ => None,
            };
            if let Some(e) = exponent
                && (e.plane.width, e.plane.height) != (s.plane.width, s.plane.height)
            {
                return Err(Error::Unsupported(format!(
                    "layer {n}: mantissa channel {c} and its exponent channel of other sizes"
                )));
            }
            for (j, &r) in rows.iter().enumerate() {
                let line = &s.plane.data[r * pw..];
                for (i, &k) in cols.iter().enumerate() {
                    let v = match f {
                        PixelFormat::Integer | PixelFormat::Exponent => {
                            (f64::from(line[k]) + shift) / max
                        }
                        PixelFormat::Mantissa => {
                            let e = exponent.expect("an exponent channel");
                            let ev = PixelFormat::Integer.value(
                                i64::from(e.plane.data[r * pw + k]),
                                e.plane.precision,
                                e.plane.signed,
                            )?;
                            let m = f.value(i64::from(line[k]), bits, s.plane.signed)?;
                            mantissa_exponent(m, ev)
                        }
                        _ => f.value(i64::from(line[k]), bits, s.plane.signed)?,
                    };
                    out[j * w as usize + i] = if v.is_nan() {
                        0.0
                    } else {
                        v.clamp(0.0, 1.0) as f32
                    };
                }
            }
            Ok(out)
        };
        let mut colour_planes = colour_at
            .iter()
            .map(|&c| sample(c))
            .collect::<Result<Vec<_>>>()?;
        let mut alpha = alpha_at.map(sample).transpose()?;
        if let Some(key) = key {
            // Matched on the samples as decoded, before any conversion.
            let mut a = zeroed::<f32>(total, "a layer")?;
            let maps: Vec<(Vec<usize>, Vec<usize>)> = colour_at
                .iter()
                .map(|&c| {
                    let s = &channels[c];
                    (
                        s.indices(w, layer.grid.0, true),
                        s.indices(h, layer.grid.1, false),
                    )
                })
                .collect();
            for j in 0..h as usize {
                for i in 0..w as usize {
                    let hit = colour_at.iter().zip(&maps).zip(key).all(|((&c, m), &k)| {
                        let s = &channels[c];
                        i64::from(s.plane.data[m.1[j] * s.plane.width as usize + m.0[i]]) == k
                    });
                    a[j * w as usize + i] = if hit { 0.0 } else { 1.0 };
                }
            }
            alpha = Some(a);
        }
        let precision = colour_at
            .iter()
            .map(|&c| channels[c].plane.precision)
            .max()
            .unwrap_or(8)
            .clamp(1, 16);
        drop(channels);

        // To sRGB (or grey).
        match colour {
            LayerColour::Enumerated(16 | 17) => {}
            LayerColour::Enumerated(18) => sycc(&mut colour_planes, precision),
            _ => {
                let converted = match o.colour {
                    Some(hook) => hook.to_srgb(layer, &mut colour_planes)?,
                    None => false,
                };
                if !converted {
                    return Err(Error::Unsupported(format!(
                        "layer {n}: colour {}",
                        match colour {
                            LayerColour::Enumerated(s) => format!(
                                "space {s} ({})",
                                crate::color_space_name(s).unwrap_or("unknown")
                            ),
                            LayerColour::Icc => "by an ICC profile, with no colour hook".into(),
                            LayerColour::Parameterized(p) => format!(
                                "by H.273 code points (primaries {}, transfer {}, matrix {}, \
                                 full range {}), with no colour hook",
                                p.primaries, p.transfer, p.matrix, p.full_range
                            ),
                            LayerColour::Unknown => "unspecified".into(),
                        }
                    )));
                }
                if !matches!(colour_planes.len(), 1 | 3)
                    || colour_planes.iter().any(|p| p.len() != total)
                {
                    return Err(Error::Request(
                        "the colour hook gave other than one or three planes".into(),
                    ));
                }
            }
        }
        if let Some(a) = &alpha
            && !premultiplied
        {
            for p in &mut colour_planes {
                for (v, &a) in p.iter_mut().zip(a) {
                    *v *= a;
                }
            }
        }
        Ok(LayerImage {
            width: w,
            height: h,
            colour: colour_planes,
            alpha,
            precision,
        })
    }

    /// Frame `frame`: the render area cleared to transparent black, every persisting step of
    /// the frames before it drawn, then every step of its own, each layer cropped, scaled and
    /// placed by its instruction and composited over what is there (the "over" rule: result =
    /// layer + area × (1 − layer opacity), in premultiplied values).
    pub fn render(&self, frame: usize, o: &RenderOptions<'_>) -> Result<Rendered> {
        let f = self
            .frames
            .get(frame)
            .ok_or_else(|| Error::Request(format!("frame {frame} of {}", self.frames.len())))?;
        let sets = self.composition.as_ref().map(|c| &c.sets[..]);
        let mut todo = drawn(sets, &self.steps, &self.frames[..frame], true);
        todo.extend(drawn(sets, &self.steps, std::slice::from_ref(f), false));
        let start = elapsed(&self.frames[..frame]);
        let duration = cut_short(start, f.duration_ms, self.life_start_after(None));
        self.compose(&todo, duration, o)
    }

    /// The LIFE-START of the first compositing layer extensions box with threads after
    /// extension `after` (all of them for `None`): where earlier frames end (M.11.22).
    fn life_start_after(&self, after: Option<usize>) -> Option<u64> {
        let first = after.map_or(0, |e| e + 1);
        self.extensions
            .iter()
            .skip(first)
            .find(|x| !x.threads.is_empty())
            .and_then(|x| x.life_start_ms)
            .map(u64::from)
    }

    /// The frames a global presentation thread shows (M.5.3), `thread` counted from 0: the
    /// composition box's, then those of each compositing layer extensions box with threads,
    /// its thread `min(thread, threads − 1)`. Without extension threads, the composition's.
    pub fn presentation(&self, thread: usize) -> Vec<FrameRef> {
        let mut out: Vec<FrameRef> = (0..self.frames.len())
            .map(|frame| FrameRef {
                thread: None,
                frame,
            })
            .collect();
        for (e, x) in self.extensions.iter().enumerate() {
            let Some(last) = x.threads.len().checked_sub(1) else {
                continue;
            };
            let t = thread.min(last);
            out.extend((0..x.threads[t].frames.len()).map(|frame| FrameRef {
                thread: Some((e, t)),
                frame,
            }));
        }
        out
    }

    /// The number of global presentation threads (T, M.11.21): the most any compositing layer
    /// extensions box defines, at least 1.
    pub fn presentation_threads(&self) -> usize {
        self.extensions
            .iter()
            .map(|x| x.threads.len())
            .max()
            .unwrap_or(0)
            .max(1)
    }

    /// Renders a frame of [`JpxScene::presentation`]. A thread's frame is drawn over what the
    /// composition box's frames leave in the background and its own earlier frames' (those of
    /// other threads do not persist into it, M.11.21).
    pub fn render_frame(&self, at: FrameRef, o: &RenderOptions<'_>) -> Result<Rendered> {
        let Some((e, t)) = at.thread else {
            return self.render(at.frame, o);
        };
        let thread = self
            .extensions
            .get(e)
            .and_then(|x| x.threads.get(t))
            .ok_or_else(|| Error::Request(format!("thread {t} of extension {e}")))?;
        let f = thread.frames.get(at.frame).ok_or_else(|| {
            Error::Request(format!("frame {} of {}", at.frame, thread.frames.len()))
        })?;
        let sets = self.composition.as_ref().map(|c| &c.sets[..]);
        let mut todo = drawn(sets, &self.steps, &self.frames, true);
        let own = Some(&thread.sets[..]);
        todo.extend(drawn(own, &thread.steps, &thread.frames[..at.frame], true));
        todo.extend(drawn(own, &thread.steps, std::slice::from_ref(f), false));
        let begin = self.extensions[e].life_start_ms.map_or(0, u64::from);
        let start = begin.saturating_add(elapsed(&thread.frames[..at.frame]));
        let duration = cut_short(start, f.duration_ms, self.life_start_after(Some(e)));
        self.compose(&todo, duration, o)
    }

    /// Draws `todo`'s layers by their instructions, in order, on a cleared render area.
    fn compose(
        &self,
        todo: &[(usize, Instruction)],
        duration_ms: Option<u64>,
        o: &RenderOptions<'_>,
    ) -> Result<Rendered> {
        let (width, height) = self.size()?;
        let grey = todo.iter().all(|s| self.grey(s.0));
        let nc = if grey { 1 } else { 3 };
        let area = u64::from(width) * u64::from(height);
        check(
            "the render area",
            area.saturating_mul(nc as u64 + 1),
            o.max_samples,
        )?;
        let total = usize::try_from(area)
            .map_err(|_| Error::Limit("a render area larger than memory".into()))?;
        let mut canvas: Vec<Vec<f32>> = (0..=nc)
            .map(|_| zeroed::<f32>(total, "the render area"))
            .collect::<Result<_>>()?;
        let mut work = 0_u64;
        let mut precision = 1;
        // Layers decoded once, kept while they fit in the sample budget.
        let budget = o.max_samples.unwrap_or(1 << 24);
        let mut cache: HashMap<usize, Rc<LayerImage>> = HashMap::new();
        let mut cached = 0_u64;
        for &(layer, ins) in todo {
            let image = match cache.get(&layer) {
                Some(i) => Rc::clone(i),
                None => {
                    let i = Rc::new(self.layer_image(layer, o, &mut work)?);
                    let n = u64::from(i.width)
                        .saturating_mul(u64::from(i.height))
                        .saturating_mul(i.colour.len() as u64 + 1);
                    if cached + n > budget {
                        cache.clear();
                        cached = 0;
                    }
                    if n <= budget {
                        cache.insert(layer, Rc::clone(&i));
                        cached += n;
                    }
                    i
                }
            };
            precision = precision.max(image.precision);
            draw(&mut canvas, (width, height), &image, &ins, o, &mut work)?;
        }
        // Back to straight alpha at the precision of the widest layer drawn.
        let max = ((1_u32 << precision) - 1) as f32;
        let (colour, alpha) = canvas.split_at_mut(nc);
        let alpha = &alpha[0];
        let planes = colour
            .iter()
            .map(|p| {
                p.iter()
                    .zip(alpha)
                    .map(|(&v, &a)| {
                        if a > 0.0 {
                            ((v / a).clamp(0.0, 1.0) * max).round() as i32
                        } else {
                            0
                        }
                    })
                    .collect::<Vec<i32>>()
            })
            .chain(std::iter::once(
                alpha
                    .iter()
                    .map(|&a| (a.clamp(0.0, 1.0) * max).round() as i32)
                    .collect(),
            ))
            .enumerate()
            .map(|(component, data)| Plane {
                component,
                width,
                height,
                x0: 0,
                y0: 0,
                precision,
                signed: false,
                data,
            })
            .collect();
        Ok(Rendered {
            width,
            height,
            grey,
            planes,
            duration_ms,
        })
    }
}

/// The steps of `frames` as (layer, instruction), only those that persist where `persisting`.
fn drawn(
    sets: Option<&[InstructionSet]>,
    steps: &[Step],
    frames: &[JpxFrame],
    persisting: bool,
) -> Vec<(usize, Instruction)> {
    frames
        .iter()
        .flat_map(|f| &steps[f.steps.clone()])
        .filter(|s| !persisting || s.persist)
        .map(|s| {
            let ins = sets.map_or(Instruction::default(), |sets| {
                sets[s.set].instructions[s.instruction]
            });
            (s.layer, ins)
        })
        .collect()
}

/// sYCC to sRGB (IEC 61966-2-1 Amendment 1), each channel in 0 to 1, chroma about its middle
/// code value.
fn sycc(planes: &mut [Vec<f32>], precision: u32) {
    let max = ((1_u64 << precision) - 1) as f32;
    let half = (1_u64 << (precision - 1)) as f32 / max;
    let [y, cb, cr] = planes else { return };
    for ((y, cb), cr) in y.iter_mut().zip(cb.iter_mut()).zip(cr.iter_mut()) {
        let (l, b, r) = (*y, *cb - half, *cr - half);
        *y = (l + 1.402 * r).clamp(0.0, 1.0);
        *cb = (l - 0.344_136 * b - 0.714_136 * r).clamp(0.0, 1.0);
        *cr = (l + 1.772 * b).clamp(0.0, 1.0);
    }
}

/// One instruction: the layer's crop (clipped to the layer) scaled to its size and placed at
/// its offset, composited over the render area where they meet.
fn draw(
    canvas: &mut [Vec<f32>],
    (cw, ch): (u32, u32),
    image: &LayerImage,
    ins: &Instruction,
    o: &RenderOptions<'_>,
    work: &mut u64,
) -> Result<()> {
    let (lw, lh) = (u64::from(image.width), u64::from(image.height));
    let (xc, yc, wc, hc) = ins.crop.map_or((0, 0, lw, lh), |(x, y, w, h)| {
        let (x, y) = (u64::from(x).min(lw), u64::from(y).min(lh));
        (x, y, u64::from(w).min(lw - x), u64::from(h).min(lh - y))
    });
    let rot = ins.rotation.unwrap_or_default();
    // The cropped part turned: (rw, rh), each of its samples found back in the layer.
    let (rw, rh) = rot.turned((wc, hc));
    let (tw, th) = ins
        .size
        .map_or((rw, rh), |(w, h)| (u64::from(w), u64::from(h)));
    let (xo, yo) = ins
        .offset
        .map_or((0, 0), |(x, y)| (u64::from(x), u64::from(y)));
    if wc == 0 || hc == 0 || tw == 0 || th == 0 {
        return Ok(());
    }
    let (x1, y1) = ((xo + tw).min(u64::from(cw)), (yo + th).min(u64::from(ch)));
    if xo >= x1 || yo >= y1 {
        return Ok(());
    }
    let nc = canvas.len() - 1;
    *work = work.saturating_add((x1 - xo) * (y1 - yo) * (nc as u64 + 1));
    check("compositing", *work, o.max_work)?;
    let lw = lw as usize;
    let index = |i: u64, j: u64| {
        let (x, y) = rot.source((i, j), (wc, hc));
        (yc + y) as usize * lw + (xc + x) as usize
    };
    // A source channel (colour c, or alpha where c is nc), at a layer index.
    let get = |c: usize, k: usize| -> f32 {
        if c == nc {
            image.alpha.as_ref().map_or(1.0, |a| a[k])
        } else {
            // Grey drawn on a colour area: its one channel for each.
            image.colour[c.min(image.colour.len() - 1)][k]
        }
    };
    let mut px = vec![0.0_f32; nc + 1];
    for y in yo..y1 {
        let v = y - yo;
        for x in xo..x1 {
            let u = x - xo;
            match o.scaling {
                Scaling::Nearest => {
                    let k = index((2 * u + 1) * rw / (2 * tw), (2 * v + 1) * rh / (2 * th));
                    for (c, p) in px.iter_mut().enumerate() {
                        *p = get(c, k);
                    }
                }
                Scaling::Bilinear => {
                    let at = |t: u64, scaled: u64, src: u64| {
                        let f = ((t as f64 + 0.5) * src as f64 / scaled as f64 - 0.5)
                            .clamp(0.0, (src - 1) as f64);
                        let i = f.floor() as u64;
                        (i, (i + 1).min(src - 1), (f - i as f64) as f32)
                    };
                    let (sx0, sx1, fx) = at(u, tw, rw);
                    let (sy0, sy1, fy) = at(v, th, rh);
                    for (c, p) in px.iter_mut().enumerate() {
                        let top =
                            get(c, index(sx0, sy0)) * (1.0 - fx) + get(c, index(sx1, sy0)) * fx;
                        let bot =
                            get(c, index(sx0, sy1)) * (1.0 - fx) + get(c, index(sx1, sy1)) * fx;
                        *p = top * (1.0 - fy) + bot * fy;
                    }
                }
            }
            let a = px[nc];
            let at = (y * u64::from(cw) + x) as usize;
            for (c, plane) in canvas.iter_mut().enumerate() {
                plane[at] = px[c] + plane[at] * (1.0 - a);
            }
        }
    }
    Ok(())
}
