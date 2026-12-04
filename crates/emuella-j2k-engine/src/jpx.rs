// SPDX-License-Identifier: Apache-2.0
//! JPX files (ISO/IEC 15444-2, Annex M): their codestreams, contiguous or in fragments within
//! the file, each with its own header information over the file's.

use std::borrow::Cow;

use crate::compose::{
    ColourParams, Composition, InstructionSet, Opacity, PixelFormat, Registration,
};
use crate::jp2::{Jp2Info, boxes, header_box, name, next_box};
use crate::{Error, Result};

/// One codestream of a JPX file, and the header information that applies to it: its
/// codestream header (`jpch`) and its compositing layer header (`jplh`, the one of the same
/// number) over the file's JP2 header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxCodestream<'a> {
    /// The codestream: a contiguous codestream box's, or its fragments joined.
    pub bytes: Cow<'a, [u8]>,
    pub info: Jp2Info,
}

/// A JPX file's codestreams, in the order the file gives them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Jpx<'a> {
    /// The file type's brand and its compatible brands.
    pub brand: [u8; 4],
    pub compatible: Vec<[u8; 4]>,
    /// The standard features its reader requirements box (`rreq`) lists.
    pub requirements: Vec<u16>,
    /// The JP2 header (`jp2h`), which every codestream's information falls back on.
    pub info: Jp2Info,
    pub codestreams: Vec<JpxCodestream<'a>>,
}

/// The name of an enumerated colour space (a `colr` box's EnumCS, Table M.25).
pub fn color_space_name(space: u32) -> Option<&'static str> {
    Some(match space {
        0 => "bi-level",
        1 => "YCbCr(1)",
        3 => "YCbCr(2)",
        4 => "YCbCr(3)",
        9 => "PhotoYCC",
        11 => "CMY",
        12 => "CMYK",
        13 => "YCCK",
        14 => "CIELab",
        15 => "bi-level(2)",
        16 => "sRGB",
        17 => "greyscale",
        18 => "sYCC",
        19 => "CIEJab",
        20 => "e-sRGB",
        21 => "ROMM-RGB",
        22 => "YPbPr(1125/60)",
        23 => "YPbPr(1250/50)",
        24 => "e-sYCC",
        _ => return None,
    })
}

fn corrupt<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(what.into()))
}

/// A fragment list's fragments joined: each (offset, length) within `input`.
fn fragments<'a>(input: &'a [u8], ftbl: &[u8]) -> Result<Cow<'a, [u8]>> {
    let flst = boxes(ftbl)?
        .into_iter()
        .find(|(k, _)| k == b"flst")
        .map(|(_, b)| b)
        .ok_or_else(|| Error::Corrupt("a fragment table without its list".into()))?;
    let Some(count) = flst
        .get(..2)
        .map(|c| usize::from(u16::from_be_bytes([c[0], c[1]])))
    else {
        return corrupt("a fragment list cut short");
    };
    let entries = &flst[2..];
    if entries.len() / 14 < count || count == 0 {
        return corrupt("a fragment list cut short or empty");
    }
    let mut out = Vec::new();
    for e in entries.as_chunks::<14>().0.iter().take(count) {
        let offset = u64::from_be_bytes(e[0..8].try_into().expect("eight bytes"));
        let len = u32::from_be_bytes(e[8..12].try_into().expect("four bytes"));
        let reference = u16::from_be_bytes([e[12], e[13]]);
        if reference != 0 {
            return Err(Error::Unsupported(
                "a codestream fragment in another file (a data reference)".into(),
            ));
        }
        let piece = usize::try_from(offset)
            .ok()
            .zip(usize::try_from(offset + u64::from(len)).ok())
            .and_then(|(a, b)| input.get(a..b))
            .ok_or_else(|| Error::Corrupt("a codestream fragment past the file's end".into()))?;
        if count == 1 {
            return Ok(Cow::Borrowed(piece));
        }
        out.extend_from_slice(piece);
    }
    Ok(Cow::Owned(out))
}

/// A reader requirements box's standard features.
fn requirements(rreq: &[u8]) -> Result<Vec<u16>> {
    let Some(&mask) = rreq.first() else {
        return corrupt("a reader requirements box cut short");
    };
    let m = usize::from(mask);
    // FUAM and DCM, then the standard features.
    let mut at = 1 + 2 * m;
    let field = |at: usize| -> Result<u16> {
        match rreq.get(at..at + 2) {
            Some(v) => Ok(u16::from_be_bytes([v[0], v[1]])),
            None => corrupt("a reader requirements box cut short"),
        }
    };
    let count = field(at)?;
    at += 2;
    let mut out = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        out.push(field(at)?);
        at += 2 + m;
    }
    Ok(out)
}

/// Most codestreams or compositing layers a file's extension boxes may bring it to: indices
/// stay within `creg`'s 16 bits.
pub(crate) const MAX_EXTENDED: u64 = 65_535;

/// A compositing group: its compositing layer headers, then its instruction sets.
pub(crate) type Group<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>);

/// A compositing layer extensions box (`jclx`, T.801 M.11.21) as read: its info box's fields,
/// its codestream headers and its compositing groups, each layer headers then instruction
/// sets.
#[derive(Debug, Clone)]
pub(crate) struct Extension<'a> {
    /// Mjclx, resolved where the info box gives 0 ([`resolve_repeats`]).
    pub(crate) repeat: u32,
    pub(crate) codestream_headers: Vec<&'a [u8]>,
    pub(crate) groups: Vec<Group<'a>>,
    /// Tjclx, Fjclx and LIFE-START.
    pub(crate) threads: u32,
    pub(crate) frames: u32,
    pub(crate) life_start_ms: Option<u32>,
}

/// Reads a `jclx` box: its first box `jlxi` (M.11.22), then Cjclx codestream headers, then
/// compositing groups (layer headers, then instruction sets), metadata boxes passed over.
pub(crate) fn extension(body: &[u8]) -> Result<Extension<'_>> {
    let all = boxes(body)?;
    let Some((b"jlxi", info)) = all.first().map(|(k, b)| (k, *b)) else {
        return corrupt("a compositing layer extensions box without its info box first");
    };
    let field = |k: usize| u32::from_be_bytes(info[4 * k..4 * k + 4].try_into().expect("4"));
    if info.len() < 20 {
        return corrupt("a compositing layer extensions info box cut short");
    }
    let (repeat, c, l, t, f) = (field(0), field(1), field(2), field(3), field(4));
    let life_start_ms = match (t, info.len()) {
        (0, 20) => None,
        (1.., 24) => Some(field(5)),
        _ => return corrupt("a compositing layer extensions info box of another length"),
    };
    let mut x = Extension {
        repeat,
        codestream_headers: Vec::new(),
        groups: Vec::new(),
        threads: t,
        frames: f,
        life_start_ms,
    };
    for (kind, b) in &all[1..] {
        match kind {
            b"jpch" if x.groups.is_empty() => x.codestream_headers.push(b),
            b"jpch" => return corrupt("a codestream header after a compositing layer header"),
            b"jplh" => match x.groups.last_mut() {
                Some((_, sets)) if sets.is_empty() => {}
                _ => x.groups.push((Vec::new(), Vec::new())),
            },
            b"inst" if x.groups.is_empty() => {
                return corrupt("an instruction set before any compositing layer header");
            }
            _ => {}
        }
        if let Some((layers, sets)) = x.groups.last_mut() {
            match kind {
                b"jplh" => layers.push(*b),
                b"inst" => sets.push(*b),
                _ => {}
            }
        }
    }
    let layers: usize = x.groups.iter().map(|g| g.0.len()).sum();
    let with_sets = x.groups.iter().filter(|g| !g.1.is_empty()).count();
    let last_bare = x.groups.last().is_some_and(|g| g.1.is_empty());
    if x.codestream_headers.len() as u64 != u64::from(c) || layers as u64 != u64::from(l) {
        return corrupt(format!(
            "a compositing layer extensions box of {} codestream and {layers} layer headers, \
             its info box saying {c} and {l}",
            x.codestream_headers.len()
        ));
    }
    if x.groups.is_empty()
        || with_sets as u64 != u64::from(t)
        || (with_sets + usize::from(last_bare) != x.groups.len())
    {
        return corrupt(format!(
            "a compositing layer extensions box of {} groups, {with_sets} with instructions, \
             for {t} threads",
            x.groups.len()
        ));
    }
    Ok(x)
}

/// Resolves each extension's Mjclx (M.11.21): the info box's, else, in the last box only and
/// where it has codestream headers, from `Ctotal = Cprev + Mjclx · Cjclx`.
pub(crate) fn resolve_repeats(
    extensions: &mut [Extension<'_>],
    top_headers: usize,
    total: usize,
) -> Result<()> {
    let (mut cprev, mut layers) = (top_headers as u64, 0_u64);
    let last = extensions.len().saturating_sub(1);
    for (k, x) in extensions.iter_mut().enumerate() {
        let c = x.codestream_headers.len() as u64;
        if x.repeat == 0 {
            if k != last || c == 0 {
                return corrupt("a repetition factor of 0 where it must be given");
            }
            let more = (total as u64).saturating_sub(cprev);
            if more == 0 || !more.is_multiple_of(c) {
                return corrupt(format!(
                    "{more} codestreams past {cprev} for extensions of {c} headers each"
                ));
            }
            x.repeat = u32::try_from(more / c).unwrap_or(u32::MAX);
        }
        let m = u64::from(x.repeat);
        cprev += m * c;
        layers += m * x.groups.iter().map(|g| g.0.len() as u64).sum::<u64>();
        if cprev > MAX_EXTENDED || layers > MAX_EXTENDED {
            return Err(Error::Limit(format!(
                "compositing layer extensions defining past {MAX_EXTENDED} headers"
            )));
        }
    }
    Ok(())
}

/// The codestreams a multiple codestream box (`j2cx`, M.11.23) holds, in order, its info box
/// (`j2ci`, M.11.24) first and its count checked; nested ones up to a depth of 8.
fn multiple<'a>(
    input: &'a [u8],
    body: &'a [u8],
    out: &mut Vec<Cow<'a, [u8]>>,
    depth: u8,
) -> Result<()> {
    if depth > 8 {
        return Err(Error::Limit(
            "multiple codestream boxes nested past 8".into(),
        ));
    }
    let all = boxes(body)?;
    let count = match all.first() {
        Some((k, b)) if k == b"j2ci" && b.len() == 8 => {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
        }
        _ => return corrupt("a multiple codestream box without its info box first"),
    };
    let before = out.len();
    for (kind, b) in &all[1..] {
        match kind {
            b"jp2c" => out.push(Cow::Borrowed(b)),
            b"ftbl" => out.push(fragments(input, b)?),
            b"j2cx" => multiple(input, b, out, depth + 1)?,
            _ => {}
        }
    }
    if out.len() - before != count {
        return corrupt(format!(
            "a multiple codestream box of {} codestreams, its info box saying {count}",
            out.len() - before
        ));
    }
    Ok(())
}

/// The boxes of `header` (a `jpch`, or a `jplh` with its `cgrp` colour group) into `info`.
fn layer(info: &mut Jp2Info, header: &[u8]) -> Result<()> {
    for (inner, body) in boxes(header)? {
        if &inner == b"cgrp" {
            for (c, b) in boxes(body)? {
                header_box(info, &c, b)?;
            }
        } else {
            info.header_boxes.push(name(&inner));
            header_box(info, &inner, body)?;
        }
    }
    Ok(())
}

/// The codestreams of a JPX file (or of a JP2 or JPH one, read as JPX is): numbered in the
/// order of its contiguous codestream boxes and fragment tables together, the n-th taking the
/// n-th codestream header and compositing layer header, over the JP2 header.
pub fn jpx(input: &[u8]) -> Result<Jpx<'_>> {
    let (kind, _, len) = next_box(input)?;
    if &kind != b"jP  " {
        return corrupt("not a JPEG 2000 family file (its signature box)");
    }
    let mut out = Jpx::default();
    let mut streams = Vec::new();
    let mut codestream_headers = Vec::new();
    let mut layer_headers = Vec::new();
    let mut extensions = Vec::new();
    let mut rest = &input[len..];
    while !rest.is_empty() {
        let (kind, body, len) = match next_box(rest) {
            Ok(b) => b,
            // Boxes past the last codestream's need not be whole.
            Err(_) if !streams.is_empty() => break,
            Err(e) => return Err(e),
        };
        match &kind {
            b"ftyp" => {
                if body.len() < 8 {
                    return corrupt("a file type box cut short");
                }
                out.brand = body[0..4].try_into().expect("four bytes");
                out.compatible = body[8..].as_chunks::<4>().0.to_vec();
            }
            b"rreq" => out.requirements = requirements(body)?,
            b"jp2h" => layer(&mut out.info, body)?,
            b"jp2c" => streams.push(Cow::Borrowed(body)),
            b"ftbl" => streams.push(fragments(input, body)?),
            b"j2cx" => multiple(input, body, &mut streams, 0)?,
            b"jpch" => codestream_headers.push(body),
            b"jplh" => layer_headers.push(body),
            b"jclx" => extensions.push(extension(body)?),
            _ => {}
        }
        rest = &rest[len..];
    }
    if streams.is_empty() {
        return corrupt("the file holds no codestream");
    }
    // The headers compositing layer extensions define, replica by replica (M.11.21).
    if !extensions.is_empty() {
        if codestream_headers.is_empty() || layer_headers.is_empty() {
            return corrupt(
                "compositing layer extensions without top-level codestream and layer headers",
            );
        }
        resolve_repeats(&mut extensions, codestream_headers.len(), streams.len())?;
        for x in &extensions {
            for _ in 0..x.repeat {
                codestream_headers.extend(&x.codestream_headers);
                layer_headers.extend(x.groups.iter().flat_map(|g| &g.0));
            }
        }
    }
    for (n, bytes) in streams.into_iter().enumerate() {
        // Its own boxes first; the file's where it has none of a kind.
        let mut own = Jp2Info::default();
        if let Some(h) = codestream_headers.get(n) {
            layer(&mut own, h)?;
        }
        if let Some(h) = layer_headers.get(n) {
            layer(&mut own, h)?;
        }
        let base = &out.info;
        if own.color_space.is_none() && !own.icc {
            own.color_space = base.color_space;
            own.icc = base.icc;
            own.icc_profile.clone_from(&base.icc_profile);
        }
        if own.palette.is_none() {
            own.palette.clone_from(&base.palette);
        }
        if own.component_mapping.is_empty() {
            own.component_mapping.clone_from(&base.component_mapping);
        }
        if own.channel_definitions.is_empty() {
            own.channel_definitions
                .clone_from(&base.channel_definitions);
        }
        let mut seen = base.header_boxes.clone();
        seen.extend(own.header_boxes.iter().copied());
        own.header_boxes = seen;
        out.codestreams.push(JpxCodestream { bytes, info: own });
    }
    Ok(out)
}

/// What a JPX file is written with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JpxParams {
    /// Each compositing layer's enumerated colour space (Table M.25), by its number; where none
    /// is given, sRGB for three colour channels or more and greyscale for fewer. Without
    /// `layers`, each layer is the codestream of its number.
    pub color_spaces: Vec<u32>,
    /// Splits each codestream into fragments of at most this many bytes, kept in one media
    /// data box at the file's end and listed by fragment tables. Such a file has no
    /// contiguous codestream, so it does not claim JP2 compatibility.
    pub fragment_size: Option<usize>,
    /// The compositing layers (`jplh`), in order; empty for one a codestream.
    pub layers: Vec<JpxLayerParams>,
    /// A composition box (`comp`, M.11.10): the render area and the instructions placing the
    /// layers on it, frame by frame. Every instruction set's instructions must carry the same
    /// fields.
    pub composition: Option<Composition>,
    /// Compositing layer extensions boxes (`jclx`, M.11.21), after the top-level headers, in
    /// order; they need a composition. The last `Σ repeat · codestreams` codestreams are
    /// theirs, the earlier ones the top level's (with `layers` empty, a layer each).
    pub extensions: Vec<JpxExtensionParams>,
    /// The extensions' codestreams in one multiple codestream box (`j2cx` with its `j2ci`,
    /// M.11.23), the top level's before it as they are. Not with `fragment_size`.
    pub multiple_codestreams: bool,
}

/// A compositing layer extensions box a JPX file is written with (M.11.21): `repeat` (Mjclx,
/// at least 1) replicas, each of `codestreams` codestreams (Cjclx) and the groups' layers.
/// The replicas' codestreams must match the first's in size and components (their headers
/// are written once).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JpxExtensionParams {
    pub repeat: u32,
    pub codestreams: usize,
    /// Its compositing groups, at least one; each but the last with instruction sets (a
    /// presentation thread).
    pub groups: Vec<JpxGroupParams>,
    /// LIFE-START (M.11.22), in milliseconds from the composition's first frame: needed where
    /// a group has instruction sets.
    pub life_start_ms: Option<u32>,
}

/// A compositing group of a [`JpxExtensionParams`]: its layers, then its instruction sets.
/// A layer's registered codestreams are numbered as the reader takes them (M.11.21's Cmap):
/// the top level's as they are, the extension's first replica's from the top level's count
/// on (whichever extension it is); the reader shifts them replica by replica. A layer of no
/// registration is the codestream of its own number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JpxGroupParams {
    pub layers: Vec<JpxLayerParams>,
    pub sets: Vec<InstructionSet>,
}

/// One compositing layer a JPX file is written with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxLayerParams {
    /// Its codestreams, written in a codestream registration box (`creg`, Annex M); empty for
    /// the codestream of the layer's own number, with no such box.
    pub codestreams: Vec<Registration>,
    /// The registration grid's size (XS, YS), with `codestreams`.
    pub grid: (u16, u16),
    /// An opacity box (`opct`, Annex M). A chroma key has one value for each of the layer's
    /// channels, written in as many bytes as its channel's bits need.
    pub opacity: Option<Opacity>,
    /// A channel definition box (`cdef`): (channel, type, association); not with `opacity`.
    pub channel_definitions: Vec<(u16, u16, u16)>,
    /// H.273 code points, written in the layer's colour group (`colr` method 5, M.11.7.3.4)
    /// before its enumerated colour space, which stays for readers without method 5.
    pub colour_params: Option<ColourParams>,
    /// A pixel format box (`pxfm`, M.11.7.8): each channel's format, in channel order; one
    /// for every channel, or empty for none. Mantissa and exponent channels are paired by
    /// their `channel_definitions` associations, which they need.
    pub pixel_formats: Vec<PixelFormat>,
}

impl Default for JpxLayerParams {
    fn default() -> Self {
        Self {
            codestreams: Vec::new(),
            grid: (1, 1),
            opacity: None,
            channel_definitions: Vec::new(),
            colour_params: None,
            pixel_formats: Vec::new(),
        }
    }
}

pub(crate) fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// The standard feature (Table M.14) of an enumerated colour space, where it has one. sRGB,
/// greyscale and sYCC have none: their features (45, 46, 70) are deprecated by Cor. 4 to
/// T.801, and JP2's spaces need no feature.
fn space_feature(space: u32) -> Option<u16> {
    Some(match space {
        0 => 47,
        15 => 48,
        1 => 49,
        3 => 50,
        4 => 51,
        9 => 52,
        13 => 53,
        11 => 54,
        12 => 55,
        14 => 56,
        19 => 58,
        20 => 60,
        21 => 61,
        _ => return None,
    })
}

/// A JPX file of `codestreams`: a JP2 header from the first, then for each a codestream header
/// (`jpch`, holding its own image header where it differs from the first's), then a
/// compositing layer header (`jplh`) for each layer (one a codestream unless
/// [`JpxParams::layers`] says otherwise, holding its colour where it differs from the first's,
/// and its opacity, channel definitions and codestream registration), the composition box
/// where there is one, a reader requirements box, then the codestreams. The file
/// claims JP2 compatibility when its first codestream is a Part 1 one in sRGB, greyscale or
/// sYCC and is contiguous.
pub fn jpx_file(codestreams: &[&[u8]], params: &JpxParams) -> Result<Vec<u8>> {
    if codestreams.is_empty() {
        return Err(Error::Request("a JPX file of no codestreams".into()));
    }
    if params.fragment_size == Some(0) {
        return Err(Error::Request("fragments of 0 bytes".into()));
    }
    // The extensions' codestreams, after the top level's.
    let mut extended = 0_usize;
    for (e, x) in params.extensions.iter().enumerate() {
        let request = |m: &str| Err(Error::Request(format!("extension {e}: {m}")));
        if x.repeat == 0 || x.groups.is_empty() {
            return request("a repetition of 0, or no compositing group");
        }
        if let Some(g) = x.groups[..x.groups.len() - 1]
            .iter()
            .position(|g| g.sets.is_empty())
        {
            return request(&format!(
                "group {g} without instruction sets, before the last (M.11.21)"
            ));
        }
        if x.groups.iter().any(|g| g.layers.is_empty()) {
            return request("a compositing group of no layer");
        }
        if x.groups.iter().any(|g| !g.sets.is_empty()) && x.life_start_ms.is_none() {
            return request("presentation threads without LIFE-START");
        }
        extended = (x.repeat as usize)
            .checked_mul(x.codestreams)
            .and_then(|n| n.checked_add(extended))
            .ok_or_else(|| Error::Request("too many extension codestreams".into()))?;
    }
    if !params.extensions.is_empty() && params.composition.is_none() {
        return Err(Error::Request(
            "compositing layer extensions without a composition".into(),
        ));
    }
    if extended >= codestreams.len() {
        return Err(Error::Request(format!(
            "{} codestreams, {extended} of them the extensions': none at the top level",
            codestreams.len()
        )));
    }
    if params.multiple_codestreams && params.fragment_size.is_some() {
        return Err(Error::Request(
            "a multiple codestream box with fragments".into(),
        ));
    }
    let top = codestreams.len() - extended;
    let defaults;
    let layers = if params.layers.is_empty() {
        defaults = vec![JpxLayerParams::default(); top];
        &defaults[..]
    } else {
        &params.layers[..]
    };
    if params.color_spaces.len() > layers.len() {
        return Err(Error::Request(
            "more colour spaces than compositing layers".into(),
        ));
    }
    if let Some(&s) = params
        .color_spaces
        .iter()
        .find(|&&s| color_space_name(s).is_none())
    {
        return Err(Error::Request(format!("an unknown colour space, {s}")));
    }
    if codestreams.len() > usize::from(u16::MAX) || layers.len() > usize::from(u16::MAX) {
        return Err(Error::Request(
            "more codestreams or layers than a file lists".into(),
        ));
    }
    let bits = |c: &crate::Component| (c.precision as u8 - 1) | if c.signed { 0x80 } else { 0 };
    let mut images = Vec::with_capacity(codestreams.len());
    let mut formats = Vec::with_capacity(codestreams.len());
    let mut parts = Vec::with_capacity(codestreams.len());
    let mut sizes = Vec::with_capacity(codestreams.len());
    for cs in codestreams {
        let header = crate::parse(cs)?.header;
        let (w, h) = (header.x1 - header.x0, header.y1 - header.y0);
        sizes.push((w, h));
        let c = header.components.len();
        let same = header
            .components
            .windows(2)
            .all(|p| bits(&p[0]) == bits(&p[1]));
        let mut ihdr = [h.to_be_bytes(), w.to_be_bytes()].concat();
        ihdr.extend_from_slice(&(c as u16).to_be_bytes());
        ihdr.extend_from_slice(&[
            if same {
                bits(&header.components[0])
            } else {
                255
            },
            7,
            0,
            0,
        ]);
        let mut image = boxed(b"ihdr", &ihdr);
        if !same {
            image.extend(boxed(
                b"bpcc",
                &header.components.iter().map(bits).collect::<Vec<u8>>(),
            ));
        }
        images.push(image);
        formats.push(
            header
                .components
                .iter()
                .map(|c| (c.precision, c.signed))
                .collect::<Vec<_>>(),
        );
        // The SIZ marker's capabilities: Part 2 in bit 15, HTJ2K in bit 14.
        parts.push(cs.get(6..8).map_or(0, |r| u16::from_be_bytes([r[0], r[1]])) >> 14);
    }
    // METH 1 (enumerated), PREC 0, APPROX 1 (accurate): APPROX 0 is illegal in a JPX file
    // (T.801 M.11.7.2).
    let colr = |space: u32| boxed(b"colr", &[&[1, 0, 1][..], &space.to_be_bytes()].concat());
    let mut spaces = Vec::with_capacity(layers.len());
    let mut layer_boxes = Vec::with_capacity(layers.len());
    let mut registered = Vec::with_capacity(layers.len());
    for (n, l) in layers.iter().enumerate() {
        let (space, body, streams) =
            layer_header(n, l, &formats, params.color_spaces.get(n).copied())?;
        registered.push(streams);
        let group = match (spaces.first(), l.colour_params) {
            // METH 5 with PREC 1 before the enumerated space with PREC 0.
            (_, Some(p)) => boxed(
                b"cgrp",
                &[
                    boxed(b"colr", &[&[5, 1, 1][..], &p.to_bytes()].concat()),
                    colr(space),
                ]
                .concat(),
            ),
            (Some(&first), None) if first != space => boxed(b"cgrp", &colr(space)),
            _ => Vec::new(),
        };
        spaces.push(space);
        layer_boxes.push(boxed(b"jplh", &[group, body].concat()));
    }
    let contiguous = params.fragment_size.is_none();
    let jp2 = contiguous && parts[0] == 0 && matches!(spaces[0], 16..=18);

    // The reader requirements: every feature in the one expression a reader must meet.
    let mut features = Vec::new();
    if parts.iter().all(|&p| p == 0) {
        features.push(5);
    } else if parts.iter().all(|&p| p & 1 == 0) {
        features.push(6);
    }
    if !contiguous {
        features.push(13);
    }
    if layers.len() > 1 {
        features.push(2);
    }
    features.extend(layer_features(
        layers,
        &registered,
        &sizes,
        params.composition.as_ref(),
    ));
    let mut distinct = spaces.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() > 1 {
        features.push(23);
    }
    features.extend(distinct.iter().filter_map(|&s| space_feature(s)));
    let mut rreq = vec![1, 0x01, 0x01];
    rreq.extend_from_slice(&(features.len() as u16).to_be_bytes());
    for f in &features {
        rreq.extend_from_slice(&f.to_be_bytes());
        rreq.push(0x01);
    }
    rreq.extend_from_slice(&0_u16.to_be_bytes());

    let mut out = boxed(b"jP  ", &[13, 10, 0x87, 10]);
    // MinV 1 (T.801 M.8, Cor. 4).
    let mut ftyp = b"jpx \0\0\0\x01jpx ".to_vec();
    if jp2 {
        ftyp.extend_from_slice(b"jp2 ");
    }
    out.extend(boxed(b"ftyp", &ftyp));
    out.extend(boxed(b"rreq", &rreq));
    out.extend(boxed(
        b"jp2h",
        &[
            images[0].clone(),
            colr(spaces[0]),
            first_layer_definitions(layers, formats[0].len()),
        ]
        .concat(),
    ));
    let jpch = |image: &Vec<u8>| {
        let own = if *image == images[0] {
            &[][..]
        } else {
            &image[..]
        };
        boxed(b"jpch", own)
    };
    for image in &images[..top] {
        out.extend(jpch(image));
    }
    for l in layer_boxes {
        out.extend(l);
    }
    if let Some(c) = &params.composition {
        out.extend(composition_box(c)?);
    }
    // A reader takes codestream registration in all layers or none (M.11.10).
    let top_registered = layers.iter().any(|l| !l.codestreams.is_empty());
    if params.extensions.iter().any(|x| {
        x.groups
            .iter()
            .flat_map(|g| &g.layers)
            .any(|l| l.codestreams.is_empty() == top_registered)
    }) {
        return Err(Error::Request(
            "codestream registration in some layers and not others".into(),
        ));
    }
    // The compositing layer extensions boxes: info, the first replica's codestream headers,
    // then each group's layer headers and instruction sets.
    let mut base = top;
    let mut next_layer = layers.len();
    for (e, x) in params.extensions.iter().enumerate() {
        let request = |m: String| Err(Error::Request(format!("extension {e}: {m}")));
        let c = x.codestreams;
        for r in 1..x.repeat as usize {
            for k in 0..c {
                if images[base + r * c + k] != images[base + k] {
                    return request(format!(
                        "replica {r}'s codestream {k} of another size or components than the \
                         first replica's"
                    ));
                }
            }
        }
        // Registered codestreams as written: the top level's, then this box's first replica's.
        let view: Vec<Vec<(u32, bool)>> = formats[..top]
            .iter()
            .chain(&formats[base..base + c])
            .cloned()
            .collect();
        let size = params
            .composition
            .as_ref()
            .map_or((0, 0), |c| (c.width, c.height));
        let mut body = Vec::new();
        let mut threads = 0_u32;
        let mut frames: Option<usize> = None;
        let mut groups = Vec::new();
        let mut layer_count = 0_u32;
        for (g, group) in x.groups.iter().enumerate() {
            for l in &group.layers {
                let n = next_layer;
                next_layer += 1;
                let (space, header, _) = if l.codestreams.is_empty() {
                    layer_header(n, l, &formats, None)?
                } else {
                    layer_header(n, l, &view, None)?
                };
                let group_box = match l.colour_params {
                    Some(p) => boxed(
                        b"cgrp",
                        &[
                            boxed(b"colr", &[&[5, 1, 1][..], &p.to_bytes()].concat()),
                            colr(space),
                        ]
                        .concat(),
                    ),
                    None if space != spaces[0] => boxed(b"cgrp", &colr(space)),
                    None => Vec::new(),
                };
                groups.extend(boxed(b"jplh", &[group_box, header].concat()));
                layer_count += 1;
            }
            for (n, set) in group.sets.iter().enumerate() {
                groups.extend(inst_box(n, set)?);
            }
            if !group.sets.is_empty() {
                threads += 1;
                let thread = Composition {
                    width: size.0,
                    height: size.1,
                    loops: 0,
                    sets: group.sets.clone(),
                };
                let made = crate::compose::unroll(&thread, x.repeat as usize * group.layers.len())
                    .frames
                    .len();
                if frames.is_some_and(|f| f != made) {
                    return request(format!(
                        "group {g}'s thread makes {made} frames, another thread {}",
                        frames.unwrap_or(0)
                    ));
                }
                frames = Some(made);
            }
        }
        // The other replicas' layers follow the first's.
        next_layer += (x.repeat as usize - 1) * layer_count as usize;
        let mut info: Vec<u8> = [
            x.repeat,
            c as u32,
            layer_count,
            threads,
            frames.unwrap_or(0) as u32,
        ]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
        if threads > 0 {
            info.extend_from_slice(&x.life_start_ms.unwrap_or(0).to_be_bytes());
        }
        body.extend(boxed(b"jlxi", &info));
        for image in &images[base..base + c] {
            body.extend(jpch(image));
        }
        body.extend(groups);
        out.extend(boxed(b"jclx", &body));
        base += x.repeat as usize * c;
    }
    if next_layer > usize::from(u16::MAX) {
        return Err(Error::Request(
            "more compositing layers than a file lists".into(),
        ));
    }
    let Some(size) = params.fragment_size else {
        for cs in &codestreams[..top] {
            out.extend(boxed(b"jp2c", cs));
        }
        if params.multiple_codestreams && top < codestreams.len() {
            let mut body = boxed(
                b"j2ci",
                &[(extended as u32).to_be_bytes(), 0_u32.to_be_bytes()].concat(),
            );
            for cs in &codestreams[top..] {
                body.extend(boxed(b"jp2c", cs));
            }
            out.extend(boxed(b"j2cx", &body));
        } else {
            for cs in &codestreams[top..] {
                out.extend(boxed(b"jp2c", cs));
            }
        }
        return Ok(out);
    };
    // Fragment tables, then the media data box their fragments lie in, in order.
    let lists: Vec<Vec<usize>> = codestreams
        .iter()
        .map(|cs| cs.chunks(size).map(<[u8]>::len).collect())
        .collect();
    if lists.iter().any(|l| l.len() > usize::from(u16::MAX)) {
        return Err(Error::Request(
            "more fragments than a fragment list holds".into(),
        ));
    }
    let tables_len: usize = lists.iter().map(|l| 8 + 8 + 2 + 14 * l.len()).sum();
    let data_len: usize = codestreams.iter().map(|cs| cs.len()).sum();
    let wide = data_len + 8 > u32::MAX as usize;
    let mut at = (out.len() + tables_len + if wide { 16 } else { 8 }) as u64;
    for l in &lists {
        let mut flst = (l.len() as u16).to_be_bytes().to_vec();
        for &len in l {
            flst.extend_from_slice(&at.to_be_bytes());
            flst.extend_from_slice(&(len as u32).to_be_bytes());
            flst.extend_from_slice(&0_u16.to_be_bytes());
            at += len as u64;
        }
        out.extend(boxed(b"ftbl", &boxed(b"flst", &flst)));
    }
    if wide {
        out.extend_from_slice(&1_u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&(data_len as u64 + 16).to_be_bytes());
    } else {
        out.extend_from_slice(&((data_len + 8) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
    }
    for cs in codestreams {
        out.extend_from_slice(cs);
    }
    Ok(out)
}

/// A channel definition box for the JP2 header, so that a JP2 reader, which reads no
/// compositing layer, sees the first layer's opacity: its channel definitions, or those its
/// opacity box's last channel implies for two or four channels. Written only where the first
/// layer is its own codestream's and every later layer has channel definitions of its own, as
/// a layer without them takes the JP2 header's. Empty otherwise.
fn first_layer_definitions(layers: &[JpxLayerParams], channels: usize) -> Vec<u8> {
    let first = &layers[0];
    let plain = first.codestreams.is_empty()
        || first.codestreams[..]
            == [Registration {
                codestream: 0,
                xr: 1,
                yr: 1,
                xo: 0,
                yo: 0,
            }];
    if !plain || layers[1..].iter().any(|l| l.channel_definitions.is_empty()) {
        return Vec::new();
    }
    let defs = if first.channel_definitions.is_empty() {
        let kind = match first.opacity {
            Some(Opacity::Last) => 1,
            Some(Opacity::LastPremultiplied) => 2,
            _ => return Vec::new(),
        };
        if channels != 2 && channels != 4 {
            return Vec::new();
        }
        let colours = channels as u16 - 1;
        (0..=colours)
            .map(|k| {
                if k < colours {
                    (k, 0, k + 1)
                } else {
                    (k, kind, 0)
                }
            })
            .collect()
    } else {
        first.channel_definitions.clone()
    };
    let mut body = (defs.len() as u16).to_be_bytes().to_vec();
    for (c, t, a) in defs {
        for v in [c, t, a] {
            body.extend_from_slice(&v.to_be_bytes());
        }
    }
    boxed(b"cdef", &body)
}

/// A compositing layer header's boxes past its colour group: `opct`, `cdef`, `creg`; and its
/// colour space.
fn layer_header(
    n: usize,
    l: &JpxLayerParams,
    formats: &[Vec<(u32, bool)>],
    space: Option<u32>,
) -> Result<(u32, Vec<u8>, Vec<Registration>)> {
    let request = |m: String| Err(Error::Request(format!("layer {n}: {m}")));
    let streams = if l.codestreams.is_empty() {
        if n >= formats.len() {
            return request("no codestream of its number; give its codestreams".into());
        }
        vec![Registration {
            codestream: n as u16,
            xr: 1,
            yr: 1,
            xo: 0,
            yo: 0,
        }]
    } else {
        l.codestreams.clone()
    };
    if let Some(r) = streams
        .iter()
        .find(|r| usize::from(r.codestream) >= formats.len() || r.xr == 0 || r.yr == 0)
    {
        return request(format!(
            "codestream {} with sampling {}x{}, of {} codestreams",
            r.codestream,
            r.xr,
            r.yr,
            formats.len()
        ));
    }
    if !l.codestreams.is_empty() && (l.grid.0 == 0 || l.grid.1 == 0) {
        return request("a registration grid of size 0".into());
    }
    if l.opacity.is_some() && !l.channel_definitions.is_empty() {
        return request("both opacity and channel definitions".into());
    }
    let channels: Vec<(u32, bool)> = streams
        .iter()
        .flat_map(|r| formats[usize::from(r.codestream)].iter().copied())
        .collect();
    let colour_channels = channels.len()
        - usize::from(matches!(
            l.opacity,
            Some(Opacity::Last | Opacity::LastPremultiplied)
        ));
    let space = space.unwrap_or(if colour_channels >= 3 { 16 } else { 17 });
    let mut out = Vec::new();
    match &l.opacity {
        None => {}
        Some(Opacity::Last) => out.extend(boxed(b"opct", &[0])),
        Some(Opacity::LastPremultiplied) => out.extend(boxed(b"opct", &[1])),
        Some(Opacity::ChromaKey(keys)) => {
            // M.11.7.6: NCH shall equal the number of channels in the layer.
            if keys.len() != channels.len() || keys.len() > 255 {
                return request(format!(
                    "a chroma key of {} values for {} channels",
                    keys.len(),
                    channels.len()
                ));
            }
            let mut body = vec![2, keys.len() as u8];
            for (&k, &(bits, signed)) in keys.iter().zip(&channels) {
                let (lo, hi) = if signed {
                    (-(1_i64 << (bits - 1)), (1_i64 << (bits - 1)) - 1)
                } else {
                    (0, (1_i64 << bits) - 1)
                };
                if !(lo..=hi).contains(&k) {
                    return request(format!("a chroma key value {k} past {bits} bits"));
                }
                let size = bits.div_ceil(8) as usize;
                body.extend_from_slice(&k.to_be_bytes()[8 - size..]);
            }
            out.extend(boxed(b"opct", &body));
        }
    }
    if !l.channel_definitions.is_empty() {
        let Ok(count) = u16::try_from(l.channel_definitions.len()) else {
            return request("too many channel definitions".into());
        };
        let mut body = count.to_be_bytes().to_vec();
        for &(c, t, a) in &l.channel_definitions {
            for v in [c, t, a] {
                body.extend_from_slice(&v.to_be_bytes());
            }
        }
        out.extend(boxed(b"cdef", &body));
    }
    if !l.pixel_formats.is_empty() {
        if l.pixel_formats.len() != channels.len() {
            return request(format!(
                "{} pixel formats for {} channels",
                l.pixel_formats.len(),
                channels.len()
            ));
        }
        let paired = l
            .pixel_formats
            .iter()
            .any(|f| matches!(f, PixelFormat::Mantissa | PixelFormat::Exponent));
        if paired && l.channel_definitions.is_empty() {
            return request("mantissa or exponent channels without channel definitions".into());
        }
        let mut body = (channels.len() as u16).to_be_bytes().to_vec();
        for (c, (&f, &(bits, _))) in l.pixel_formats.iter().zip(&channels).enumerate() {
            let fits = match f {
                PixelFormat::Float { mantissa_bits } => u32::from(mantissa_bits) + 2 <= bits,
                _ => true,
            };
            let Some(code) = f.code().filter(|_| fits) else {
                return request(format!("channel {c}: pixel format {f:?} for {bits} bits"));
            };
            body.extend_from_slice(&(c as u16).to_be_bytes());
            body.extend_from_slice(&code.to_be_bytes());
        }
        out.extend(boxed(b"pxfm", &body));
    }
    if !l.codestreams.is_empty() {
        let mut body = [l.grid.0.to_be_bytes(), l.grid.1.to_be_bytes()].concat();
        for r in &l.codestreams {
            body.extend_from_slice(&r.codestream.to_be_bytes());
            body.extend_from_slice(&[r.xr, r.yr, r.xo, r.yo]);
        }
        out.extend(boxed(b"creg", &body));
    }
    Ok((space, out, streams))
}

/// A layer's size from its codestreams' sizes, as the renderer takes it: the intersection of
/// their registered regions, rounded outwards to whole layer samples.
fn layer_size(l: &JpxLayerParams, streams: &[Registration], sizes: &[(u32, u32)]) -> (u64, u64) {
    let grid = if l.codestreams.is_empty() {
        (1, 1)
    } else {
        l.grid
    };
    let (mut w, mut h) = (u64::MAX, u64::MAX);
    for r in streams {
        let (cw, ch) = sizes[usize::from(r.codestream)];
        w = w.min(u64::from(r.xo) + u64::from(cw) * u64::from(r.xr));
        h = h.min(u64::from(r.yo) + u64::from(ch) * u64::from(r.yr));
    }
    (
        w.div_ceil(u64::from(grid.0.max(1))),
        h.div_ceil(u64::from(grid.1.max(1))),
    )
}

/// The standard features (Table M.14 as Cor. 4 to T.801 replaced it, which also forbids
/// writing its deprecated ones) the layers and composition use: opacity (9 not
/// premultiplied, 10 premultiplied, 11 chroma key), compositing (17), several codestreams in
/// a layer (21), animation (25; 26 where the first layer does not cover the render area, 28
/// where layers are reused, 30 where some frames do not persist) and scaling (32 within a
/// layer, 33 between layers).
fn layer_features(
    layers: &[JpxLayerParams],
    registered: &[Vec<Registration>],
    sizes: &[(u32, u32)],
    composition: Option<&Composition>,
) -> Vec<u16> {
    let mut out = Vec::new();
    let mut opacity: Vec<u16> = layers
        .iter()
        .flat_map(|l| {
            let own = match &l.opacity {
                Some(Opacity::Last) => Some(9),
                Some(Opacity::LastPremultiplied) => Some(10),
                Some(Opacity::ChromaKey(_)) => Some(11),
                None => None,
            };
            own.into_iter()
                .chain(l.channel_definitions.iter().filter_map(|d| match d.1 {
                    1 => Some(9),
                    2 => Some(10),
                    _ => None,
                }))
        })
        .collect();
    opacity.sort_unstable();
    opacity.dedup();
    out.extend(opacity);
    let mut formats: Vec<u16> = layers
        .iter()
        .flat_map(|l| &l.pixel_formats)
        .filter_map(|f| match f {
            PixelFormat::Integer => None,
            PixelFormat::Fixed { .. } => Some(80),
            PixelFormat::Float { .. } => Some(81),
            PixelFormat::Mantissa | PixelFormat::Exponent => Some(82),
        })
        .collect();
    formats.sort_unstable();
    formats.dedup();
    out.extend(formats);
    if composition.is_some() {
        out.push(17);
    }
    if registered.iter().any(|r| r.len() > 1) {
        out.push(21);
    }
    let within = layers.iter().zip(registered).any(|(l, rs)| {
        !l.codestreams.is_empty()
            && rs
                .iter()
                .any(|r| u16::from(r.xr) != l.grid.0 || u16::from(r.yr) != l.grid.1)
    });
    let mut between = false;
    let instructions = || {
        composition
            .into_iter()
            .flat_map(|c| &c.sets)
            .flat_map(|s| &s.instructions)
    };
    let animated = instructions().any(|i| i.life.is_some());
    if let Some(c) = composition {
        let size = |n: usize| layer_size(&layers[n], &registered[n], sizes);
        let timeline = crate::compose::unroll(c, layers.len());
        // What each step draws: its crop (clipped to the layer) and the size it is shown at.
        let shown = |step: &crate::Step| {
            let i = &c.sets[step.set].instructions[step.instruction];
            let (lw, lh) = size(step.layer);
            let (cw, ch) = i.crop.map_or((lw, lh), |(x, y, w, h)| {
                (
                    u64::from(w).min(lw.saturating_sub(u64::from(x))),
                    u64::from(h).min(lh.saturating_sub(u64::from(y))),
                )
            });
            // Turned before it is scaled (Table M.40bis).
            let (cw, ch) = i.rotation.unwrap_or_default().turned((cw, ch));
            let target = i
                .size
                .map_or((cw, ch), |(w, h)| (u64::from(w), u64::from(h)));
            (i, (cw, ch), target)
        };
        between = timeline.steps.iter().any(|s| {
            let (_, crop, target) = shown(s);
            crop != target
        });
        if animated {
            let covers = timeline.steps.first().is_some_and(|s| {
                let (i, _, (tw, th)) = shown(s);
                i.offset.is_none_or(|o| o == (0, 0))
                    && tw >= u64::from(c.width)
                    && th >= u64::from(c.height)
            });
            out.push(25);
            if !covers {
                out.push(26);
            }
            let lives = || instructions().filter_map(|i| i.life);
            if lives().any(|l| l.next_use > 0) {
                out.push(28);
            }
            if lives().any(|l| !l.persist) {
                out.push(30);
            }
        }
    }
    if within {
        out.push(32);
    }
    if between {
        out.push(33);
    }
    out
}

/// A composition box (M.11.10): its options (`copt`), then an instruction set box (`inst`) a
/// set, each typed by the fields its instructions carry.
fn composition_box(c: &Composition) -> Result<Vec<u8>> {
    if c.width == 0 || c.height == 0 {
        return Err(Error::Request("a render area of size 0".into()));
    }
    let mut body = boxed(
        b"copt",
        &[
            &c.height.to_be_bytes()[..],
            &c.width.to_be_bytes(),
            &[c.loops],
        ]
        .concat(),
    );
    for (n, set) in c.sets.iter().enumerate() {
        body.extend(inst_box(n, set)?);
    }
    Ok(boxed(b"comp", &body))
}

/// An instruction set box (`inst`, M.11.10.2), set `n` of its box.
fn inst_box(n: usize, set: &InstructionSet) -> Result<Vec<u8>> {
    {
        let kind = |i: &crate::Instruction| {
            u16::from(i.offset.is_some())
                | u16::from(i.size.is_some()) << 1
                | u16::from(i.life.is_some()) << 3
                | u16::from(i.crop.is_some()) << 5
                | u16::from(i.rotation.is_some()) << 6
        };
        let ityp = set.instructions.first().map_or(0, kind);
        if set.instructions.iter().any(|i| kind(i) != ityp) {
            return Err(Error::Request(format!(
                "instruction set {n}: instructions with different fields"
            )));
        }
        let mut inst = [ityp.to_be_bytes(), set.repeat.to_be_bytes()].concat();
        inst.extend_from_slice(&set.tick.to_be_bytes());
        for i in &set.instructions {
            let mut put = |v: u32| inst.extend_from_slice(&v.to_be_bytes());
            if let Some((x, y)) = i.offset {
                put(x);
                put(y);
            }
            if let Some((w, h)) = i.size {
                put(w);
                put(h);
            }
            if let Some(life) = i.life {
                if life.ticks > 0x7fff_ffff {
                    return Err(Error::Request(format!(
                        "instruction set {n}: a life of {} ticks, past 31 bits",
                        life.ticks
                    )));
                }
                put(life.ticks | u32::from(life.persist) << 31);
                put(life.next_use);
            }
            if let Some((x, y, w, h)) = i.crop {
                for v in [x, y, w, h] {
                    put(v);
                }
            }
            if let Some(r) = i.rotation {
                let Some(code) = r.code() else {
                    return Err(Error::Request(format!(
                        "instruction set {n}: {} quarter turns",
                        r.quarter_turns
                    )));
                };
                put(code);
            }
        }
        Ok(boxed(b"inst", &inst))
    }
}
