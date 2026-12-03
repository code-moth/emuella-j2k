// SPDX-License-Identifier: Apache-2.0

//! The general engine behind the facade: a request that no route of this crate admits, and
//! that asks for native components (or rendered output that is the native components, a bare
//! codestream of one or three equally sampled components), is decoded by
//! `emuella-j2k-engine`, which decodes any Part 1 codestream and any Part 15 codestream, HTMIX
//! included.

use super::*;
use emuella_j2k_engine as engine;

fn engine_error(e: engine::Error) -> J2kError {
    match e {
        engine::Error::Truncated(m) | engine::Error::Corrupt(m) => J2kError::InvalidInput {
            offset: None,
            message: m,
        },
        engine::Error::Unsupported(m) | engine::Error::Limit(m) => J2kError::Unsupported {
            feature: UnsupportedFeature::MarkerSegment,
            detail: m,
        },
        engine::Error::Request(m) => J2kError::Unsupported {
            feature: UnsupportedFeature::PartialDecodeMode,
            detail: m,
        },
        engine::Error::Stopped => J2kError::InternalInvariant {
            message: "stopped".into(),
        },
    }
}

/// How the engine's planes become rendered channels.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Rendering {
    /// The colour model the channels carry.
    color: ColorModel,
    /// The channels: the components, or the palette's columns as the component mapping
    /// takes them.
    channels: u16,
    /// Whether the file's palette is applied (`pclr` and `cmap`).
    palette: bool,
    /// Whether the colours are sYCC, converted to sRGB once in place.
    sycc: bool,
    /// Whether the colours are the file's ICC profile's, converted to sRGB (or gray with
    /// sRGB's curve) by the engine's colour engine, relative colorimetric.
    icc: bool,
}

impl Rendering {
    /// Whether the rendering is more than the native components put in place: a palette,
    /// sYCC or an ICC profile's colours converted. Such files are the engine's only where the
    /// routes refuse them, so that whatever the routes render keeps their samples.
    fn presents(&self) -> bool {
        self.palette || self.sycc || self.icc
    }
}

/// Whether channel definitions name each of `n` colours once, among `total` channels, in
/// any order, which the engine moves into place.
fn colours_in_place(j: &engine::Jp2Info, n: u16, total: u16) -> bool {
    (1..=n).all(|a| {
        j.channel_definitions
            .iter()
            .filter(|d| d.1 == 0 && d.2 == a && d.0 < total)
            .count()
            == 1
    })
}

/// Whether channel definitions for `total` channels define each once, the colours in place
/// and one straight opacity over the whole image.
fn straight_alpha(j: &engine::Jp2Info, colours: u16, total: u16) -> bool {
    j.channel_definitions.len() == usize::from(total)
        && colours_in_place(j, colours, total)
        && j.channel_definitions
            .iter()
            .any(|d| d.0 < total && d.1 == 1 && d.2 == 0)
}

/// The rendering of a JP2 or JPH file coloured by an ICC profile the colour engine takes to
/// sRGB: its components (no palette) all of one precision, the profile's colour channels
/// first as the channel definitions place them; a gray profile's one channel to gray, any
/// other's to RGB, and RGB with a straight alpha after the colours where the definitions
/// give one (8 to 16 bits, the precision of the colours' output).
fn icc_rendering(c: &[engine::Component], j: &engine::Jp2Info) -> Option<Rendering> {
    use engine::icc::{IccColorSpace, IccOutput, IccProfile, IccTransform, Intent};
    if j.header_boxes.iter().any(|b| matches!(*b, "pclr" | "cmap")) {
        return None;
    }
    let profile = IccProfile::parse(j.icc_profile.as_deref()?).ok()?;
    IccTransform::new(&profile, Intent::RelativeColorimetric, IccOutput::Srgb).ok()?;
    let precision = c[0].precision;
    if !c.iter().all(|k| k.precision == precision) {
        return None;
    }
    let colours = u16::try_from(profile.channels()).ok()?;
    let total = u16::try_from(c.len()).ok()?;
    let gray = profile.color_space == IccColorSpace::Gray;
    let defs = &j.channel_definitions;
    let (color, channels) =
        if total == colours && (defs.is_empty() || colours_in_place(j, colours, total)) {
            if gray {
                (ColorModel::Grayscale, 1)
            } else {
                (ColorModel::Rgb, 3)
            }
        } else if !gray
            && total == colours + 1
            && (8..=16).contains(&precision)
            && straight_alpha(j, colours, total)
        {
            (ColorModel::Rgba, 4)
        } else {
            return None;
        };
    Some(Rendering {
        color,
        channels,
        palette: false,
        sycc: false,
        icc: true,
    })
}

/// How rendered output is made from the native components: one or three components equally
/// sampled in a bare codestream (grayscale, RGB); in a JP2 or JPH file with no ICC profile,
/// enumerated grayscale for one channel and sRGB for three, or sRGB for four whose channel
/// definitions make the fourth straight alpha, the channels being the components or the
/// palette's columns where a component mapping takes them through a palette; or three 8-bit
/// unsigned components in sYCC, with no palette, converted to sRGB; or colours an ICC profile
/// describes, converted to sRGB (see [`icc_rendering`]).
fn rendering(cs: &engine::Codestream, container: Option<&engine::Jp2Info>) -> Option<Rendering> {
    let c = &cs.header.components;
    if !c.iter().all(|k| (k.dx, k.dy) == (c[0].dx, c[0].dy)) {
        return None;
    }
    let Some(j) = container else {
        let color = match c.len() {
            1 => ColorModel::Grayscale,
            3 => ColorModel::Rgb,
            _ => return None,
        };
        return Some(Rendering {
            color,
            channels: c.len() as u16,
            palette: false,
            sycc: false,
            icc: false,
        });
    };
    if j.icc {
        return icc_rendering(c, j);
    }
    let mapped = j.header_boxes.iter().any(|b| matches!(*b, "pclr" | "cmap"));
    // A palette is applied with its component mapping, both there: the engine passes over a
    // palette with no mapping.
    if mapped && (j.palette.is_none() || j.component_mapping.is_empty()) {
        return None;
    }
    let total = if mapped {
        u16::try_from(j.component_mapping.len()).ok()?
    } else {
        c.len() as u16
    };
    let colours_in_place = |n: u16| colours_in_place(j, n, total);
    let eight_bits = c.iter().all(|k| k.precision == 8 && !k.signed);
    let color = match (total, j.color_space) {
        (1, Some(17)) if j.channel_definitions.is_empty() || colours_in_place(1) => {
            ColorModel::Grayscale
        }
        (3, Some(16)) if j.channel_definitions.is_empty() || colours_in_place(3) => ColorModel::Rgb,
        (3, Some(18))
            if !mapped
                && eight_bits
                && (j.channel_definitions.is_empty() || colours_in_place(3)) =>
        {
            ColorModel::Rgb
        }
        (4, Some(16)) if straight_alpha(j, 3, 4) => ColorModel::Rgba,
        _ => return None,
    };
    Some(Rendering {
        color,
        channels: total,
        palette: mapped,
        sycc: j.color_space == Some(18),
        icc: false,
    })
}

/// The rendering of `cs` the engine gives, where it serves the request: one that
/// [`Rendering::presents`] only where the routes have refused the file (`fallback`).
fn rendering_served(
    cs: &engine::Codestream,
    container: Option<&engine::Jp2Info>,
    fallback: bool,
) -> Option<Rendering> {
    rendering(cs, container).filter(|r| fallback || !r.presents())
}

/// Whether the request is within the caller's output limits. A presented rendering counts
/// its channels on the first channel's grid, which the routes' count cannot resolve for a
/// file they refuse.
fn within_limits(
    input: &[u8],
    options: &DecodeOptions,
    cs: &engine::Codestream,
    rendered: Option<Rendering>,
) -> bool {
    match rendered {
        Some(r) if r.presents() => match options.limits.lowered_max_output_samples() {
            Ok(None) => true,
            Ok(Some(maximum)) => {
                let (w, h) = plane_size(cs);
                (u64::from(w) * u64::from(h))
                    .checked_mul(u64::from(r.channels))
                    .is_some_and(|n| n <= maximum)
            }
            Err(_) => false,
        },
        _ => enforce_decode_limits(input, options).is_ok(),
    }
}

/// The size of the first component's plane, which every rendered channel shares.
fn plane_size(cs: &engine::Codestream) -> (u32, u32) {
    let h = &cs.header;
    let k = &h.components[0];
    (
        h.x1.div_ceil(k.dx) - h.x0.div_ceil(k.dx),
        h.y1.div_ceil(k.dy) - h.y0.div_ceil(k.dy),
    )
}

/// Refuses palette indices outside the palette, as the routes do: such a rendered sample is
/// indeterminate, and is neither clamped nor substituted.
fn check_palette_indices(planes: &[engine::Plane], info: &engine::Jp2Info) -> Result<()> {
    let Some(palette) = &info.palette else {
        return Ok(());
    };
    for &(component, kind, column) in &info.component_mapping {
        let entries = palette.entries.get(usize::from(column)).map_or(0, Vec::len);
        let outside = planes
            .iter()
            .filter(|p| p.component == usize::from(component))
            .any(|p| p.data.iter().any(|&v| v < 0 || v as usize >= entries));
        if kind == 1 && outside {
            return Err(J2kError::InvalidInput {
                offset: None,
                message: "palette index is outside the table; rendered sample is indeterminate (no clamping or substitution)".into(),
            });
        }
    }
    Ok(())
}

/// sYCC channels (luma, blue and red chroma, 8 bits) converted to sRGB in place, as the
/// routes convert them.
fn sycc_to_rgb(planes: &mut [engine::Plane]) -> Result<()> {
    let [y, cb, cr] = planes else {
        return Err(J2kError::InternalInvariant {
            message: "sYCC rendering needs three channels".into(),
        });
    };
    if cb.data.len() != y.data.len() || cr.data.len() != y.data.len() {
        return Err(J2kError::InternalInvariant {
            message: "sYCC channels of different sizes".into(),
        });
    }
    for ((l, b), r) in y.data.iter_mut().zip(&mut cb.data).zip(&mut cr.data) {
        let rgb = sycc_to_srgb_u8(f64::from(*l), f64::from(*b) - 128.0, f64::from(*r) - 128.0);
        (*l, *b, *r) = (rgb[0].into(), rgb[1].into(), rgb[2].into());
    }
    for p in planes.iter_mut() {
        (p.precision, p.signed) = (8, false);
    }
    Ok(())
}

/// The shape of a presented rendering's output, where the engine serves the request on the
/// routes' refusal: `None` for every other request.
pub(crate) fn presented_shape(input: &[u8], options: &DecodeOptions) -> Option<DecodeShape> {
    if options.mode != DecodeMode::Rendered || options.allow_best_effort_backend_decode {
        return None;
    }
    let (bytes, jp2) = engine::codestream_of(input).ok()?;
    let cs = engine::parse(bytes).ok()?;
    let r = rendering_served(&cs, jp2.as_ref(), true).filter(Rendering::presents)?;
    if !within_limits(input, options, &cs, Some(r)) {
        return None;
    }
    let (precision, signed) = match (&jp2, r.sycc) {
        _ if r.icc => (cs.header.components[0].precision.clamp(8, 16), false),
        (_, true) => (8, false),
        (Some(j), false) => {
            let (component, kind, column) = *j.component_mapping.first()?;
            if kind == 1 {
                let (bits, signed) = *j.palette.as_ref()?.columns.get(usize::from(column))?;
                (u32::from(bits), signed)
            } else {
                let k = cs.header.components.get(usize::from(component))?;
                (k.precision, k.signed)
            }
        }
        (None, false) => return None,
    };
    let (width, height) = plane_size(&cs);
    let format = sample_format(precision, signed).ok()?;
    Some(DecodeShape {
        width,
        height,
        codestream_components: cs.header.components.len() as u16,
        colour_channels: r.channels,
        output_components: r.channels,
        sample_format: format,
        layout: options.target_layout,
        byte_order: format.byte_order,
        color_model: r.color,
        mode: DecodeMode::Rendered,
    })
}

fn sample_format(precision: u32, signed: bool) -> Result<SampleFormat> {
    let bits = precision as u8;
    let order = if bits > 8 {
        Some(SampleEndian::Little)
    } else {
        None
    };
    SampleFormat::with_byte_order(bits, signed, order)
}

/// Writes `p`'s samples into `dst`, each the `k`th of `n` in turn: little-endian, as many
/// bytes as the precision needs.
fn pack(p: &engine::Plane, dst: &mut [u8], k: usize, n: usize) {
    match (p.precision as usize).div_ceil(8) {
        1 => put::<1>(&p.data, dst, k, n),
        2 => put::<2>(&p.data, dst, k, n),
        3 => put::<3>(&p.data, dst, k, n),
        _ => put::<4>(&p.data, dst, k, n),
    }
}

fn put<const B: usize>(data: &[i32], dst: &mut [u8], k: usize, n: usize) {
    if n == 1 {
        for (&v, out) in data.iter().zip(dst.as_chunks_mut::<B>().0.iter_mut()) {
            out.copy_from_slice(&v.to_le_bytes()[..B]);
        }
        return;
    }
    for (&v, out) in data.iter().zip(dst[k * B..].chunks_mut(n * B)) {
        out[..B].copy_from_slice(&v.to_le_bytes()[..B]);
    }
}

/// How [`image_of`] describes the planes, as the routes describe theirs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Described {
    /// Rendered channels: no source component behind each, the first plane's size.
    Rendered,
    /// Every native component of the whole image: the reference grid's size.
    Native,
    /// The native components of a partial decode: the first plane's size.
    Partial,
}

fn image_of(
    planes: Vec<engine::Plane>,
    cs: &engine::Codestream,
    layout: ComponentLayout,
    color: ColorModel,
    described: Described,
) -> Result<Image> {
    let first = planes.first().ok_or_else(|| J2kError::InternalInvariant {
        message: "no planes".into(),
    })?;
    let format = sample_format(first.precision, first.signed)?;
    let h = &cs.header;
    let (width, height) = match described {
        Described::Native => (h.x1 - h.x0, h.y1 - h.y0),
        Described::Rendered | Described::Partial => (first.width, first.height),
    };
    let info = ImageInfo::new(width, height, planes.len() as u16, format, color, layout)?;
    let mut component_info = Vec::with_capacity(planes.len());
    for p in &planes {
        let h = &cs.header.components[p.component];
        component_info.push(ComponentInfo {
            source_component: (described != Described::Rendered).then_some(p.component as u16),
            width: p.width,
            height: p.height,
            x_origin: p.x0,
            y_origin: p.y0,
            horizontal_separation: h.dx as u8,
            vertical_separation: h.dy as u8,
            sample_format: sample_format(p.precision, p.signed)?,
        });
    }
    let same = planes.iter().all(|p| {
        (p.width, p.height, p.precision, p.signed)
            == (first.width, first.height, first.precision, first.signed)
    });
    let data = if layout == ComponentLayout::Interleaved && same {
        let bytes = (first.precision as usize).div_ceil(8);
        let n = planes.len();
        let mut buf = vec![0u8; first.data.len() * n * bytes];
        for (k, p) in planes.iter().enumerate() {
            pack(p, &mut buf, k, n);
        }
        ImageData::Interleaved(buf)
    } else if layout == ComponentLayout::Interleaved {
        return Err(unsupported(
            UnsupportedFeature::ComponentLayout,
            "native components of different grids or formats cannot be interleaved",
        ));
    } else {
        ImageData::Planes(
            planes
                .iter()
                .map(|p| {
                    let mut out = vec![0; p.data.len() * (p.precision as usize).div_ceil(8)];
                    pack(p, &mut out, 0, 1);
                    out
                })
                .collect(),
        )
    };
    Ok(Image {
        info,
        component_info,
        data,
    })
}

/// The colour model native components carry, as the metadata states it and the routes give
/// it; unknown where the metadata cannot be read.
fn native_color(input: &[u8]) -> ColorModel {
    let options = DecodeOptions::default().with_mode(DecodeMode::Components);
    inspect(input, &InspectOptions::default())
        .ok()
        .and_then(|m| decode_shape_from_metadata(&m, &options).ok())
        .and_then(|shape| shape.image_info().ok())
        .map_or(ColorModel::Unknown, |info| info.color_model)
}

/// The threads the engine decodes on: the machine's where the `parallel` feature asks for
/// parallel decoding, as the routes then use, else the calling thread alone.
fn threads() -> usize {
    #[cfg(feature = "parallel")]
    {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    }
    #[cfg(not(feature = "parallel"))]
    {
        1
    }
}

fn components(sel: &ComponentSelection) -> Option<Vec<usize>> {
    match sel {
        ComponentSelection::All => None,
        ComponentSelection::Indices(v) => Some(v.iter().map(|&c| usize::from(c)).collect()),
    }
}

/// Whether the engine decodes `input` ahead of the routes in part: where its wavelet is the
/// irreversible 9-7, whose routes' samples differ from OpenJPEG's (and the engine's) by one
/// in places. The routes keep the reversible codestreams, where every sample agrees.
pub(crate) fn preferred(input: &[u8]) -> bool {
    codestream_info(input).is_some_and(|c| c.transform == Some(WaveletTransform::Irreversible97))
}

/// Whether the engine decodes the whole of `input` ahead of the routes: the 9-7 as in
/// [`preferred`], and every Part 1 code-block coder, where the engine is the faster of the
/// two on one thread or on several. Reversible HTJ2K stays with its routes, as fast.
pub(crate) fn preferred_whole(input: &[u8]) -> bool {
    codestream_info(input).is_some_and(|c| {
        c.transform == Some(WaveletTransform::Irreversible97)
            || c.entropy_coder == Some(EntropyCoder::ClassicTier1)
    })
}

fn codestream_info(input: &[u8]) -> Option<CodestreamInfo> {
    inspect(input, &InspectOptions::default())
        .ok()
        .and_then(|m| m.codestream)
}

/// Whether [`decode`] would hand `input` to the engine, without decoding it.
pub(crate) fn serves(input: &[u8], options: &DecodeOptions, fallback: bool) -> bool {
    let Ok((bytes, jp2)) = engine::codestream_of(input) else {
        return false;
    };
    let Ok(cs) = engine::parse(bytes) else {
        return false;
    };
    let rendered = match options.mode {
        DecodeMode::Components => None,
        _ => match rendering_served(&cs, jp2.as_ref(), fallback) {
            Some(r) => Some(r),
            None => return false,
        },
    };
    // Past the caller's limits [`decode`] leaves the answer, an error, to the routes.
    !options.allow_best_effort_backend_decode && within_limits(input, options, &cs, rendered)
}

/// `decode` by the engine, where the request is one it serves. With `fallback`, where the
/// routes have refused the request, a palette or sYCC is rendered too.
pub(crate) fn decode(
    input: &[u8],
    options: &DecodeOptions,
    fallback: bool,
) -> Option<Result<Image>> {
    let (bytes, jp2) = engine::codestream_of(input).ok()?;
    let cs = engine::parse(bytes).ok()?;
    let (color, rendered) = match options.mode {
        // Native components carry the colour model the metadata states, as the routes give.
        DecodeMode::Components => (native_color(input), None),
        _ => {
            let r = rendering_served(&cs, jp2.as_ref(), fallback)?;
            (r.color, Some(r))
        }
    };
    // The caller's limits first: past them the routes answer, with their error.
    if options.allow_best_effort_backend_decode || !within_limits(input, options, &cs, rendered) {
        return None;
    }
    let params = engine::DecodeParams {
        components: components(&options.requested_components),
        layers: options.max_quality_layers,
        max_samples: Some(options.limits.max_output_samples),
        threads: threads(),
        ..Default::default()
    };
    let decoded = engine::decode(&cs, &params).map_err(engine_error);
    let presented = match (&jp2, rendered) {
        // The palette, then each colour channel where its definition places it, then sYCC
        // or the ICC profile's colours to sRGB.
        (Some(info), Some(r)) => decoded.and_then(|planes| {
            if r.palette {
                check_palette_indices(&planes, info)?;
            }
            let mut planes = engine::apply_jp2(planes, info).map_err(engine_error)?;
            if r.sycc {
                sycc_to_rgb(&mut planes)?;
            }
            if r.icc {
                let icc = engine::icc::IccOptions {
                    threads: threads(),
                    ..Default::default()
                };
                planes = engine::icc::apply_icc(planes, info, &icc).map_err(engine_error)?;
            }
            Ok(planes)
        }),
        _ => decoded,
    };
    let described = if rendered.is_some() {
        Described::Rendered
    } else {
        Described::Native
    };
    Some(
        presented.and_then(|planes| image_of(planes, &cs, options.target_layout, color, described)),
    )
}

/// `decode_partial` by the engine.
pub(crate) fn decode_partial(
    input: &[u8],
    options: &PartialDecodeOptions,
) -> Option<Result<Image>> {
    enforce_partial_decode_limits(input, options, DecodeMode::Components).ok()?;
    let (bytes, _) = engine::codestream_of(input).ok()?;
    let cs = engine::parse(bytes).ok()?;
    let h = &cs.header;
    let area = match (options.region, options.tile) {
        (Some(_), Some(_)) => return None,
        (Some(r), None) => {
            let x0 = h.x0.checked_add(r.x)?;
            let y0 = h.y0.checked_add(r.y)?;
            Some((x0, y0, x0.checked_add(r.width)?, y0.checked_add(r.height)?))
        }
        (None, Some(t)) => {
            if t.tile_x >= h.tiles_across || t.tile_y >= h.tiles_down {
                return None;
            }
            Some(h.tile_rect(t.tile_y * h.tiles_across + t.tile_x))
        }
        (None, None) => None,
    };
    let reduce = match options.resolution {
        ResolutionLevel::Full => 0,
        ResolutionLevel::Reduced { discard_levels } => u32::from(discard_levels),
    };
    let params = engine::DecodeParams {
        area,
        reduce,
        components: components(&options.components),
        layers: options.max_quality_layers,
        max_samples: Some(options.limits.max_output_samples),
        threads: threads(),
    };
    Some(
        engine::decode(&cs, &params)
            .map_err(engine_error)
            .and_then(|planes| {
                image_of(
                    planes,
                    &cs,
                    options.target_layout,
                    native_color(input),
                    Described::Partial,
                )
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every codestream and file of the fixtures in `tests/data/general` decodes through the facade, whether
    /// its own routes admit it or the engine decodes it.
    #[test]
    fn every_fixture_decodes_through_the_facade() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/general");
        for name in [
            "gray8.j2k",
            "gray8.jp2",
            "gray16.j2k",
            "rgb8.j2k",
            "signed12.j2k",
            "ht_gray8.j2c",
            "ht_gray8.jph",
            "ht_lossy8.j2c",
            "ht_rgb8.jph",
            "ht_signed12.j2c",
        ] {
            let bytes = std::fs::read(format!("{dir}/{name}")).unwrap();
            let image = crate::decode(&bytes, &DecodeOptions::default())
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let (c, _) = engine::codestream_of(&bytes).unwrap();
            let cs = engine::parse(c).unwrap();
            assert_eq!(
                image.component_info.len(),
                cs.header.components.len(),
                "{name}"
            );
        }
    }

    /// Where the engine serves a request, `decode_into` fills the caller's buffers as `decode`
    /// returns them, and `decode_shape` gives the size `decode` delivers.
    #[test]
    fn the_engine_serves_decode_into_and_decode_shape_too() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/general");
        for name in [
            "gray16.j2k",
            "rgb8.j2k",
            "signed12.j2k",
            "ht_rgb8.jph",
            "ht_signed12.j2c",
        ] {
            let bytes = std::fs::read(format!("{dir}/{name}")).unwrap();
            let options = DecodeOptions::default();
            let image = crate::decode(&bytes, &options).unwrap();
            let shape =
                crate::decode_shape(&bytes, &options).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(
                (shape.width, shape.height),
                (image.info.width, image.info.height),
                "{name}"
            );
            match &image.data {
                ImageData::Interleaved(samples) => {
                    let mut out = vec![0xa5_u8; samples.len()];
                    let stride = samples.len() / image.info.height as usize;
                    let mut target = ImageViewMut::Interleaved {
                        info: &image.info,
                        samples: &mut out,
                        stride_bytes: stride,
                    };
                    crate::decode_into(&bytes, &mut target, &options)
                        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
                    assert_eq!(&out, samples, "{name}");
                }
                ImageData::Planes(planes) => {
                    let mut stores: Vec<Vec<u8>> =
                        planes.iter().map(|p| vec![0xa5; p.len()]).collect();
                    {
                        let mut views: Vec<PlaneMut<'_>> = stores
                            .iter_mut()
                            .zip(&image.component_info)
                            .map(|(s, c)| {
                                let stride = s.len() / c.height as usize;
                                PlaneMut::new(s, c.width, c.height, stride, c.sample_format)
                                    .unwrap()
                            })
                            .collect();
                        let mut target = ImageViewMut::Planar {
                            info: &image.info,
                            planes: &mut views,
                        };
                        crate::decode_into(&bytes, &mut target, &options)
                            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
                    }
                    assert_eq!(&stores, planes, "{name}");
                }
            }
        }
    }

    /// The engine decodes the whole of every Part 1 codestream, reversible too, where it is the
    /// faster; reversible HTJ2K stays with its routes, and partial decodes of the reversible
    /// wavelet with theirs.
    #[test]
    fn the_engine_decodes_whole_part1_images_first() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/general");
        let read = |name: &str| std::fs::read(format!("{dir}/{name}")).unwrap();
        for name in ["gray8.j2k", "gray8.jp2", "gray16.j2k", "rgb8.j2k"] {
            assert!(preferred_whole(&read(name)), "{name}");
            assert!(!preferred(&read(name)), "{name}");
        }
        for name in ["ht_gray8.j2c", "ht_gray8.jph"] {
            assert!(!preferred_whole(&read(name)), "{name}");
        }
        assert!(preferred_whole(&read("ht_lossy8.j2c")));
    }

    /// The engine describes what it decodes as the routes do: rendered channels without a
    /// source component, and native components of the whole image on the reference grid,
    /// the size `decode_shape` gives, where the components are subsampled.
    #[test]
    fn the_engine_describes_its_images_as_the_routes_do() {
        let samples: Vec<i32> = (0..10 * 7).map(|i| (i * 37) % 256).collect();
        let component = engine::EncodeComponent {
            samples: &samples,
            precision: 8,
            signed: false,
            dx: 2,
            dy: 2,
        };
        let params = engine::EncodeParams {
            width: 20,
            height: 14,
            levels: 2,
            ..Default::default()
        };
        let bytes = engine::encode(&[component], &params).unwrap();
        assert!(preferred_whole(&bytes));
        let native = DecodeOptions::default()
            .with_mode(DecodeMode::Components)
            .with_target_layout(ComponentLayout::Planar);
        let image = crate::decode(&bytes, &native).unwrap();
        let shape = crate::decode_shape(&bytes, &native).unwrap();
        assert_eq!((image.info.width, image.info.height), (20, 14));
        assert_eq!((shape.width, shape.height), (20, 14));
        let c = &image.component_info[0];
        assert_eq!((c.source_component, c.width, c.height), (Some(0), 10, 7));
        let ImageData::Planes(planes) = &image.data else {
            panic!("planes asked for");
        };
        let want: Vec<u8> = samples.iter().map(|&v| v as u8).collect();
        assert_eq!(planes[0], want);

        let rendered = crate::decode(&bytes, &DecodeOptions::default()).unwrap();
        assert!(
            rendered
                .component_info
                .iter()
                .all(|c| c.source_component.is_none())
        );
    }

    /// Channel definitions that place the colours in another order than the components': the
    /// engine moves each colour into its place, red, green and blue.
    #[test]
    fn colours_are_moved_where_their_definitions_place_them() {
        let (w, h) = (23_u32, 17_u32);
        let planes: Vec<Vec<i32>> = (0..3)
            .map(|c| (0..w * h).map(|i| ((i * (c + 3)) % 251) as i32).collect())
            .collect();
        let comps: Vec<engine::EncodeComponent<'_>> = planes
            .iter()
            .map(|p| engine::EncodeComponent {
                samples: p,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        let cs = engine::encode(
            &comps,
            &engine::EncodeParams {
                width: w,
                height: h,
                ..Default::default()
            },
        )
        .unwrap();
        let boxed = |kind: &[u8; 4], body: &[u8]| -> Vec<u8> {
            let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            b.extend_from_slice(kind);
            b.extend_from_slice(body);
            b
        };
        let mut ihdr = h.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&[0, 3, 7, 7, 0, 0]);
        let mut header = boxed(b"ihdr", &ihdr);
        header.extend(boxed(b"colr", &[1, 0, 0, 0, 0, 0, 16]));
        // Component 0 is blue, 1 red, 2 green.
        header.extend(boxed(
            b"cdef",
            &[0, 3, 0, 0, 0, 0, 0, 3, 0, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 2],
        ));
        let mut file = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];
        file.extend(boxed(b"ftyp", b"jp2 \0\0\0\0jp2 "));
        file.extend(boxed(b"jp2h", &header));
        file.extend(boxed(b"jp2c", &cs));
        let image = crate::decode(&file, &DecodeOptions::default()).unwrap();
        assert_eq!(image.info.color_model, ColorModel::Rgb);
        let channels: Vec<Vec<u8>> = match &image.data {
            ImageData::Interleaved(samples) => (0..3)
                .map(|k| samples.iter().skip(k).step_by(3).copied().collect())
                .collect(),
            ImageData::Planes(p) => p.clone(),
        };
        for (k, from) in [1, 2, 0].into_iter().enumerate() {
            let want: Vec<u8> = planes[from].iter().map(|&v| v as u8).collect();
            assert_eq!(channels[k], want, "channel {k}");
        }
    }

    /// The caller's output limits hold where the engine serves the request too.
    #[test]
    fn the_engine_keeps_to_the_callers_limits() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/general");
        let bytes = std::fs::read(format!("{dir}/ht_lossy8.j2c")).unwrap();
        assert!(preferred(&bytes));
        let image = crate::decode(&bytes, &DecodeOptions::default()).unwrap();
        let samples = u64::from(image.info.width) * u64::from(image.info.height);
        let limited = DecodeOptions {
            limits: DecodeLimits::default().with_max_output_samples(samples - 1),
            ..DecodeOptions::default()
        };
        assert!(matches!(
            crate::decode(&bytes, &limited),
            Err(J2kError::LimitExceeded { .. })
        ));
    }

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }

    /// A JP2 file of `planes` (8-bit unsigned, `w` by `h`) coded with five levels, whose header
    /// holds `ihdr` for `planes.len()` components, then `boxes`.
    fn jp2_of(planes: &[Vec<i32>], w: u32, h: u32, boxes: &[Vec<u8>]) -> Vec<u8> {
        let comps: Vec<engine::EncodeComponent<'_>> = planes
            .iter()
            .map(|p| engine::EncodeComponent {
                samples: p,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        let params = engine::EncodeParams {
            width: w,
            height: h,
            ..Default::default()
        };
        let cs = engine::encode(&comps, &params).unwrap();
        let mut ihdr = h.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&[0, planes.len() as u8, 7, 7, 0, 0]);
        let mut header = boxed(b"ihdr", &ihdr);
        for b in boxes {
            header.extend_from_slice(b);
        }
        let mut file = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];
        file.extend(boxed(b"ftyp", b"jp2 \0\0\0\0jp2 "));
        file.extend(boxed(b"jp2h", &header));
        file.extend(boxed(b"jp2c", &cs));
        file
    }

    /// The channels of `image`, each a plane of bytes.
    fn channels(image: &Image) -> Vec<Vec<u8>> {
        let n = image.component_info.len();
        match &image.data {
            ImageData::Interleaved(samples) => (0..n)
                .map(|k| samples.iter().skip(k).step_by(n).copied().collect())
                .collect(),
            ImageData::Planes(p) => p.clone(),
        }
    }

    /// `decode_shape` and `decode_into` agree with `decode`'s image.
    fn assert_shape_and_into(bytes: &[u8], options: &DecodeOptions, image: &Image) {
        let shape = crate::decode_shape(bytes, options).unwrap();
        assert_eq!(
            (shape.width, shape.height, shape.output_components),
            (image.info.width, image.info.height, image.info.components)
        );
        assert_eq!(
            (shape.sample_format, shape.color_model),
            (image.info.sample_format, image.info.color_model)
        );
        let ImageData::Interleaved(samples) = &image.data else {
            panic!("interleaved asked for");
        };
        let mut out = vec![0xa5_u8; samples.len()];
        let stride = samples.len() / image.info.height as usize;
        let mut target = ImageViewMut::Interleaved {
            info: &image.info,
            samples: &mut out,
            stride_bytes: stride,
        };
        crate::decode_into(bytes, &mut target, options).unwrap();
        assert_eq!(&out, samples);
    }

    /// A palette the routes refuse (its indices are coded with five levels): the engine
    /// renders each index through the palette's columns, sRGB, where the facade refused the
    /// file before; an index past the palette is refused still.
    #[test]
    fn the_engine_renders_a_palette_the_routes_refuse() {
        let (w, h) = (19_u32, 13_u32);
        let indices: Vec<i32> = (0..w * h).map(|i| ((i * 7) % 40) as i32).collect();
        let entries = 40_usize;
        let colour = |e: usize, c: usize| ((e * (c + 2) * 13 + c * 50) % 256) as u8;
        let palette = |entries: usize| {
            let mut pclr = (entries as u16).to_be_bytes().to_vec();
            pclr.extend_from_slice(&[3, 7, 7, 7]);
            for e in 0..entries {
                pclr.extend((0..3).map(|c| colour(e, c)));
            }
            boxed(b"pclr", &pclr)
        };
        let cmap = boxed(b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2]);
        let colr = boxed(b"colr", &[1, 0, 0, 0, 0, 0, 16]);
        let file = jp2_of(
            std::slice::from_ref(&indices),
            w,
            h,
            &[palette(entries), cmap.clone(), colr.clone()],
        );
        let options = DecodeOptions::default().with_target_layout(ComponentLayout::Interleaved);
        let image = crate::decode(&file, &options).unwrap();
        assert_eq!(image.info.color_model, ColorModel::Rgb);
        assert_eq!(image.info.sample_format, SampleFormat::U8);
        assert!(
            image
                .component_info
                .iter()
                .all(|c| c.source_component.is_none())
        );
        for (c, channel) in channels(&image).iter().enumerate() {
            let want: Vec<u8> = indices.iter().map(|&i| colour(i as usize, c)).collect();
            assert_eq!(channel, &want, "channel {c}");
        }
        assert_shape_and_into(&file, &options, &image);

        let short = jp2_of(
            std::slice::from_ref(&indices),
            w,
            h,
            &[palette(entries - 1), cmap, colr],
        );
        assert!(crate::decode(&short, &options).is_err());
    }

    /// A version 4 ICC profile of one tag, `trc` (a `curv`), for gray (`kTRC`) or RGB (each
    /// of `rTRC`, `gTRC`, `bTRC`, with primaries).
    fn icc_profile(rgb: bool, trc: &[u8]) -> Vec<u8> {
        let s15 = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
        let xyz = |v: [f64; 3]| {
            let mut b = b"XYZ \0\0\0\0".to_vec();
            for x in v {
                b.extend(s15(x));
            }
            b
        };
        let mut tags: Vec<([u8; 4], Vec<u8>)> = vec![(*b"wtpt", xyz([0.9642, 1.0, 0.8249]))];
        if rgb {
            for (sig, v) in [
                (b"rXYZ", [0.4361, 0.2225, 0.0139]),
                (b"gXYZ", [0.3851, 0.7169, 0.0971]),
                (b"bXYZ", [0.1431, 0.0606, 0.7139]),
            ] {
                tags.push((*sig, xyz(v)));
            }
            for sig in [b"rTRC", b"gTRC", b"bTRC"] {
                tags.push((*sig, trc.to_vec()));
            }
        } else {
            tags.push((*b"kTRC", trc.to_vec()));
        }
        let mut data = Vec::new();
        let mut table = (tags.len() as u32).to_be_bytes().to_vec();
        let mut at = 132 + 12 * tags.len();
        for (sig, body) in &tags {
            let mut body = body.clone();
            body.resize(body.len().next_multiple_of(4), 0);
            table.extend_from_slice(sig);
            table.extend((at as u32).to_be_bytes());
            table.extend((body.len() as u32).to_be_bytes());
            at += body.len();
            data.extend(body);
        }
        let mut p = vec![0_u8; 128];
        p[..4].copy_from_slice(&(at as u32).to_be_bytes());
        p[8] = 4;
        p[12..16].copy_from_slice(b"mntr");
        p[16..20].copy_from_slice(if rgb { b"RGB " } else { b"GRAY" });
        p[20..24].copy_from_slice(b"XYZ ");
        p[36..40].copy_from_slice(b"acsp");
        p.extend(table);
        p.extend(data);
        p
    }

    /// ICC-coloured files, which the routes refuse: the engine renders them through the
    /// colour engine to sRGB (relative colorimetric), gray to gray, RGB to RGB, RGB with a
    /// straight alpha to RGBA (the alpha as it is); exactly the engine's own conversion. A
    /// profile the components do not fit is refused still.
    #[test]
    fn the_engine_renders_icc_profiles_the_routes_refuse() {
        let (w, h) = (17_u32, 11_u32);
        let planes: Vec<Vec<i32>> = (0..4)
            .map(|c| {
                (0..w * h)
                    .map(|i| ((i * (c + 3) + c * 40) % 256) as i32)
                    .collect()
            })
            .collect();
        // A gamma of 1.8.
        let trc = b"curv\0\0\0\0\0\0\0\x01\x01\xcd\0\0";
        let colr = |rgb: bool| {
            let mut b = vec![2, 0, 0];
            b.extend(icc_profile(rgb, trc));
            boxed(b"colr", &b)
        };
        let alpha = boxed(
            b"cdef",
            &[
                0, 4, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 2, 0, 2, 0, 0, 0, 3, 0, 3, 0, 1, 0, 0,
            ],
        );
        let options = DecodeOptions::default().with_target_layout(ComponentLayout::Interleaved);
        for (comps, rgb, defs, color) in [
            (1, false, None, ColorModel::Grayscale),
            (3, true, None, ColorModel::Rgb),
            (4, true, Some(alpha), ColorModel::Rgba),
        ] {
            let mut boxes = vec![colr(rgb)];
            boxes.extend(defs);
            let file = jp2_of(&planes[..comps], w, h, &boxes);
            let image = crate::decode(&file, &options).unwrap();
            assert_eq!(image.info.color_model, color);
            assert_eq!(image.info.sample_format, SampleFormat::U8);
            // The engine's own conversion, sample for sample.
            let (cs, info) = engine::codestream_of(&file).unwrap();
            let info = info.unwrap();
            let decoded = engine::decode(&engine::parse(cs).unwrap(), &Default::default()).unwrap();
            let decoded = engine::apply_jp2(decoded, &info).unwrap();
            let want = engine::icc::apply_icc(decoded, &info, &Default::default()).unwrap();
            let got = channels(&image);
            assert_eq!(got.len(), want.len());
            for (g, p) in got.iter().zip(&want) {
                let p: Vec<u8> = p.data.iter().map(|&v| v as u8).collect();
                assert_eq!(g, &p, "{color:?}");
            }
            if comps == 4 {
                let a: Vec<u8> = planes[3].iter().map(|&v| v as u8).collect();
                assert_eq!(got[3], a);
            }
            assert_shape_and_into(&file, &options, &image);
        }
        // A gray profile over three components: refused.
        let file = jp2_of(&planes[..3], w, h, &[colr(false)]);
        assert!(crate::decode(&file, &options).is_err());
    }

    /// sYCC whose channel definitions place the colours in another order than the
    /// components' (as T.803's file2.jp2 does), which the routes refuse: the engine puts each
    /// in place and converts them to sRGB as the routes convert sYCC.
    #[test]
    fn the_engine_renders_sycc_with_channel_definitions() {
        let (w, h) = (21_u32, 11_u32);
        let planes: Vec<Vec<i32>> = (0..3)
            .map(|c| {
                (0..w * h)
                    .map(|i| ((i * (c + 5) + c * 90) % 256) as i32)
                    .collect()
            })
            .collect();
        // Component 0 is red chroma, 1 blue chroma, 2 luma.
        let cdef = boxed(
            b"cdef",
            &[0, 3, 0, 0, 0, 0, 0, 3, 0, 1, 0, 0, 0, 2, 0, 2, 0, 0, 0, 1],
        );
        let colr = boxed(b"colr", &[1, 0, 0, 0, 0, 0, 18]);
        let file = jp2_of(&planes, w, h, &[colr, cdef]);
        let options = DecodeOptions::default().with_target_layout(ComponentLayout::Interleaved);
        let image = crate::decode(&file, &options).unwrap();
        assert_eq!(image.info.color_model, ColorModel::Rgb);
        let got = channels(&image);
        for i in 0..(w * h) as usize {
            let want = sycc_to_srgb_u8(
                f64::from(planes[2][i]),
                f64::from(planes[1][i]) - 128.0,
                f64::from(planes[0][i]) - 128.0,
            );
            assert_eq!([got[0][i], got[1][i], got[2][i]], want, "sample {i}");
        }
        assert_shape_and_into(&file, &options, &image);
        // The native components stay as they are coded.
        let native = DecodeOptions::default()
            .with_mode(DecodeMode::Components)
            .with_target_layout(ComponentLayout::Planar);
        let image = crate::decode(&file, &native).unwrap();
        for (c, plane) in channels(&image).iter().enumerate() {
            let want: Vec<u8> = planes[c].iter().map(|&v| v as u8).collect();
            assert_eq!(plane, &want, "component {c}");
        }
    }
}
