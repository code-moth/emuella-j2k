// SPDX-License-Identifier: Apache-2.0
//! A general JPEG 2000 decoder, and an encoder: every Part 1 (ISO/IEC 15444-1) codestream and every HTJ2K
//! (ISO/IEC 15444-15) codestream, HT alone or mixed with Part 1 code-blocks (HTMIX), bare or in a JP2 or JPH file.
//!
//! It decodes an area of the image at any reduction, a choice of components and quality
//! layers, on several threads, and stops when asked. It reads only the main header, every
//! tile-part's twelve-byte SOT marker, and the tile-parts of the tiles the area touches,
//! through a [`Source`], so a small area of a large or remote file costs a small read.
//!
//! Its arithmetic follows OpenJPEG's, so that the samples it gives are OpenJPEG's: the
//! irreversible wavelet's lifting order and its scaling of the high bands, step sizes without
//! the band gain, dequantization by half the step size, the irreversible colour transform in
//! single precision before rounding, and rounding half to even before the DC level shift.
//!
//! Part 1's code-blocks are decoded by this crate's own block decoder (Annex D, each sample's
//! context from one flag word kept as samples turn significant); HTJ2K's by its own HT block
//! decoder, over the CxtVLC table `emuella-j2k-ht` holds.
//!
//! The encoder ([`encode`]) writes Part 1 or HTJ2K codestreams, lossless or quantized, in
//! quality layers cut to rates, in any packet order and tiling, bare or in a JP2 or JPH file.
//!
//! HTJ2K codestreams mixing HT and Part 1 code-blocks (HTMIX) are decoded and written: each
//! block's first lengths tell which coder made it (T.814 B.10.7.2), and the encoder keeps the
//! smaller of the two codings of each block. Of Part 2, arbitrary decompositions (DFS) and their
//! sub-levels (ADS), wavelet kernels (ATK), array-based component transforms and the NLT binary
//! complement are decoded and written, its dependency and wavelet-based component transforms
//! decoded; its other extensions are refused by name.
//!
//! JPX files' compositing layers and composition (ISO/IEC 15444-2 Annex M) are rendered, frame
//! by frame, by [`jpx_render`] and [`JpxScene`].

#![forbid(unsafe_code)]

mod blocks;
mod compose;
mod decomp;
mod dwt;
mod encode;
mod ht;
pub mod icc;
mod jp2;
mod jpx;
mod layout;
mod markers;
mod mj2;
mod mj2_write;
mod packets;
mod rate;
mod t1;
mod tile;

use std::sync::atomic::{AtomicBool, Ordering};

pub use compose::{
    ColourConvert, ColourParams, Composition, FrameRef, Instruction, InstructionSet, JpxExtension,
    JpxFrame, JpxLayer, JpxScene, JpxThread, LayerColour, Life, MAX_STEPS, Opacity, PixelFormat,
    Registration, RenderOptions, Rendered, Rotation, Scaling, Step, jpx_render, jpx_scene,
    mantissa_exponent,
};
pub use encode::{
    ArrayMct, ChannelDefinitions, Cinema, EncodeComponent, EncodeParams, Jp2Boxes, Kernel,
    NonLinearity, PackedHeaders, Progression, ProgressionChange, Roi, SubLevels, TileParts, encode,
};
pub use jp2::{Jp2Info, Palette, apply_jp2, codestream_of};
pub use jpx::{
    Jpx, JpxCodestream, JpxExtensionParams, JpxGroupParams, JpxLayerParams, JpxParams,
    color_space_name, jpx, jpx_file,
};
pub use layout::{
    ComponentLayout, Packet, PacketKey, ResolutionLayout, TileLayout, TilePackets, main_header_bin,
    tile_layout, tile_packets,
};
pub use markers::{Component, Header};
pub use mj2::{
    Mj2, Mj2Edit, Mj2Fields, Mj2Frame, Mj2Movie, Mj2Sample, Mj2Samples, Mj2Track, Mj2TrackKind,
    is_mj2, mj2_frames, mj2_track_frames, mj2_track_samples, mj2_tracks, weave_fields,
};
pub use mj2_write::{Mj2Params, Mj2VideoTrack, mj2_file, mj2_movie};

/// Why a decode failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The data ends before what its markers say it holds.
    Truncated(String),
    /// The data breaks the standard.
    Corrupt(String),
    /// Something the standard allows that this decoder does not decode.
    Unsupported(String),
    /// The decode would pass a limit the caller set.
    Limit(String),
    /// The request itself cannot be served: an area outside the image, a component it lacks.
    Request(String),
    /// The caller's stop flag was raised.
    Stopped,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated(m) => write!(f, "truncated: {m}"),
            Self::Corrupt(m) => write!(f, "corrupt: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
            Self::Limit(m) => write!(f, "past a limit: {m}"),
            Self::Request(m) => write!(f, "request: {m}"),
            Self::Stopped => f.write_str("stopped"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) type Result<T> = std::result::Result<T, Error>;

pub(crate) fn corrupt<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(message.into()))
}

pub(crate) fn unsupported<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(message.into()))
}

/// Bytes the decoder reads from: a slice in memory, a file, or anything read by position.
///
/// `Send` as well as `Sync`, so an opened [`Codestream`] is `Send` and can be kept and moved
/// between threads rather than opened again.
pub trait Source: Send + Sync {
    /// The number of bytes.
    fn len(&self) -> u64;
    /// Whether there are none.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Fill `buf` from `offset`; fewer bytes than asked is an error.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()>;
}

impl Source for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let bytes = start
            .checked_add(buf.len())
            .and_then(|end| self.get(start..end))
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
        buf.copy_from_slice(bytes);
        Ok(())
    }
}

impl<T: Source + ?Sized> Source for &T {
    fn len(&self) -> u64 {
        (**self).len()
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        (**self).read_exact_at(buf, offset)
    }
}

/// A part of a [`Source`]: a codestream inside a JP2 file, say.
pub struct Window<'a> {
    source: &'a dyn Source,
    offset: u64,
    len: u64,
}

impl<'a> Window<'a> {
    /// `len` bytes of `source` from `offset`.
    pub fn new(source: &'a dyn Source, offset: u64, len: u64) -> Self {
        Self {
            source,
            offset,
            len,
        }
    }
}

impl Source for Window<'_> {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.len {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.source.read_exact_at(buf, self.offset + offset)
    }
}

/// `n` zeroed values, or an error where the memory cannot be had: sizes a codestream states
/// are its own, so an allocation they ask for fails as an error, never an abort.
pub(crate) fn zeroed<T: Clone + Default>(n: usize, what: &str) -> Result<Vec<T>> {
    // Reserved and let go first, then taken zeroed, which leaves fresh pages untouched.
    let mut probe: Vec<T> = Vec::new();
    probe.try_reserve_exact(n).map_err(|_| {
        Error::Limit(format!(
            "{what}: {n} values of {} bytes, more memory than can be had",
            std::mem::size_of::<T>()
        ))
    })?;
    drop(probe);
    Ok(vec![T::default(); n])
}

/// Room for `n` values, empty, or an error naming `what` where the memory cannot be had.
pub(crate) fn reserved<T>(n: usize, what: &str) -> Result<Vec<T>> {
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(n).map_err(|_| {
        Error::Limit(format!(
            "{what}: {n} values of {} bytes, more memory than can be had",
            std::mem::size_of::<T>()
        ))
    })?;
    Ok(v)
}

pub(crate) fn read_at(source: &dyn Source, offset: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = zeroed(len, "bytes read")?;
    source.read_exact_at(&mut buf, offset).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::Truncated(format!("{len} bytes at {offset} lie past the end"))
        } else {
            Error::Corrupt(format!("reading {len} bytes at {offset}: {e}"))
        }
    })?;
    Ok(buf)
}

/// A codestream's main header and where each of its tile-parts lies.
pub struct Codestream<'a> {
    /// The image and tile geometry and the components.
    pub header: Header,
    pub(crate) main: markers::MainParams,
    pub(crate) tile_parts: Vec<markers::TilePartPlace>,
    /// Where the main header ends: the first SOT, or the end.
    pub(crate) main_end: u64,
    pub(crate) source: Box<dyn Source + 'a>,
}

impl Codestream<'_> {
    /// The codestream's components, as SIZ states them. They are the image's
    /// ([`Header::components`]) unless Part 2's multiple component transform makes those from
    /// them (T.801 J.2.1), when CBD states the image's number and depths.
    pub fn codestream_components(&self) -> &[Component] {
        &self.main.codestream
    }
}

/// Read a codestream's main header and walk its tile-parts by their SOT markers.
pub fn parse(bytes: &[u8]) -> Result<Codestream<'_>> {
    markers::open(Box::new(bytes))
}

/// [`parse`] over any [`Source`]: only the main header and each tile-part's SOT marker are
/// read now, and later only the tile-parts of the tiles a decode needs.
pub fn open<'a>(source: impl Source + 'a) -> Result<Codestream<'a>> {
    markers::open(Box::new(source))
}

/// What to decode.
#[derive(Debug, Clone, Default)]
pub struct DecodeParams {
    /// The area on the reference grid, `(x0, y0, x1, y1)`, at full resolution; `None` the
    /// whole image. It is clipped to the image.
    pub area: Option<(u32, u32, u32, u32)>,
    /// Resolution levels to discard: each halves the size.
    pub reduce: u32,
    /// The components to deliver, in this order; `None` every one.
    pub components: Option<Vec<usize>>,
    /// The quality layers to decode; `None` every one.
    pub layers: Option<u16>,
    /// Threads to decode on; 0 or 1 the calling thread alone.
    pub threads: usize,
    /// The most samples the delivered planes may hold together; `None` no limit.
    pub max_samples: Option<u64>,
}

/// One delivered component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plane {
    /// Its index among the codestream's components.
    pub component: usize,
    /// Columns and rows.
    pub width: u32,
    pub height: u32,
    /// The first column and row on the component's own grid at the reduction asked.
    pub x0: u32,
    pub y0: u32,
    /// Bits a sample and whether signed, as SIZ states.
    pub precision: u32,
    pub signed: bool,
    /// The samples, row by row.
    pub data: Vec<i32>,
}

/// Decode `params` of `codestream`.
pub fn decode(codestream: &Codestream<'_>, params: &DecodeParams) -> Result<Vec<Plane>> {
    decode_stoppable(codestream, params, None)
}

/// [`decode`], stopping with [`Error::Stopped`] once `stop` is raised.
pub fn decode_stoppable(
    codestream: &Codestream<'_>,
    params: &DecodeParams,
    stop: Option<&AtomicBool>,
) -> Result<Vec<Plane>> {
    match stop {
        Some(flag) => decode_with_stop(codestream, params, &|| flag.load(Ordering::Relaxed)),
        None => tile::decode(codestream, params, &Stop(None)),
    }
}

/// [`decode`], stopping with [`Error::Stopped`] once `stop` returns true. The decode asks it
/// where [`decode_stoppable`] reads its flag, on whichever of its threads is working, so a
/// caller can stop on a deadline or a cancellation of its own without a flag to raise.
pub fn decode_with_stop(
    codestream: &Codestream<'_>,
    params: &DecodeParams,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Plane>> {
    tile::decode(codestream, params, &Stop(Some(stop)))
}

pub(crate) struct Stop<'a>(Option<&'a (dyn Fn() -> bool + Sync)>);

impl Stop<'_> {
    pub(crate) fn check(&self) -> Result<()> {
        match self.0 {
            Some(stopped) if stopped() => Err(Error::Stopped),
            _ => Ok(()),
        }
    }
}

// An opened codestream can be kept by a caller that must itself be `Send` and `Sync`.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Codestream<'static>>();
};
