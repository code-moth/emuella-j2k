// SPDX-License-Identifier: Apache-2.0
//! Opening a codestream, its header, and decoding it to planes.

use emuella_j2k_engine::{
    DecodeParams, Header, Jp2Info, Plane, apply_jp2, decode_stoppable, parse, weave_fields,
};

use crate::file::{Field, input, select};
use crate::{
    Result, Versioned, argument, as_ref, ej2k_status, ej2k_stop, free_handle, guard, guard_free,
    init_versioned, into_handle, put, read_versioned, request, slice, write_versioned,
};

/// `ej2k_open` flag: an MJ2 frame's second field alone.
pub const EJ2K_OPEN_SECOND_FIELD: u32 = 0x1;
/// `ej2k_open` flag: an MJ2 frame's first field alone, where it has two (without either
/// flag, the two are decoded and woven into the frame).
pub const EJ2K_OPEN_FIRST_FIELD: u32 = 0x2;

/// `ej2k_image_interleave` flag: clamp samples to the output's range in place of scaling.
pub const EJ2K_INTERLEAVE_CLAMP: u32 = 0x1;

/// One codestream with its file's header information; it owns its bytes.
pub struct ej2k_codestream {
    bytes: Vec<u8>,
    header: Header,
    info: Option<Jp2Info>,
    /// An MJ2 frame's second field, woven with this one when decoded; whether this one is
    /// the top field.
    second: Option<(Vec<u8>, bool)>,
}

/// The image and tile geometry (`ej2k_image_info`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ej2k_image_info {
    pub struct_size: u32,
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub tile_x0: u32,
    pub tile_y0: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tiles_across: u32,
    pub tiles_down: u32,
    pub num_components: u32,
    pub has_jp2_header: u32,
    pub has_color_space: u32,
    pub color_space: u32,
    pub has_icc: u32,
    pub has_palette: u32,
    pub num_channel_definitions: u32,
}

// SAFETY: repr(C), a u32 first, every field a u32.
unsafe impl Versioned for ej2k_image_info {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

/// One component as SIZ states it (`ej2k_component_info`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ej2k_component_info {
    pub struct_size: u32,
    pub precision: u32,
    pub is_signed: u32,
    pub dx: u32,
    pub dy: u32,
    pub width: u32,
    pub height: u32,
}

// SAFETY: repr(C), a u32 first, every field a u32.
unsafe impl Versioned for ej2k_component_info {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

/// What to decode (`ej2k_decode_options`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ej2k_decode_options {
    pub struct_size: u32,
    pub reduce: u32,
    pub layers: u32,
    pub threads: u32,
    pub use_area: u32,
    pub area_x0: u32,
    pub area_y0: u32,
    pub area_x1: u32,
    pub area_y1: u32,
    pub apply_jp2: u32,
    pub components: *const u32,
    pub num_components: usize,
    pub max_samples: u64,
    pub stop: *const ej2k_stop,
}

impl Default for ej2k_decode_options {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            reduce: 0,
            layers: 0,
            threads: 0,
            use_area: 0,
            area_x0: 0,
            area_y0: 0,
            area_x1: 0,
            area_y1: 0,
            apply_jp2: 1,
            components: std::ptr::null(),
            num_components: 0,
            max_samples: 0,
            stop: std::ptr::null(),
        }
    }
}

// SAFETY: repr(C), a u32 first; integers and raw pointers, any bit pattern valid.
unsafe impl Versioned for ej2k_decode_options {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

/// A decoded image: its planes, and each plane's subsampling.
pub struct ej2k_image {
    planes: Vec<Plane>,
    sampling: Vec<(u32, u32)>,
}

/// One decoded plane (`ej2k_plane`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ej2k_plane {
    pub struct_size: u32,
    pub component: u32,
    pub width: u32,
    pub height: u32,
    pub x0: u32,
    pub y0: u32,
    pub precision: u32,
    pub is_signed: u32,
    pub dx: u32,
    pub dy: u32,
    pub data: *const i32,
}

impl Default for ej2k_plane {
    fn default() -> Self {
        Self {
            struct_size: 0,
            component: 0,
            width: 0,
            height: 0,
            x0: 0,
            y0: 0,
            precision: 0,
            is_signed: 0,
            dx: 0,
            dy: 0,
            data: std::ptr::null(),
        }
    }
}

// SAFETY: repr(C), a u32 first; integers and a raw pointer, any bit pattern valid.
unsafe impl Versioned for ej2k_plane {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

fn open(data: &[u8], index: u32, flags: u32) -> Result<ej2k_codestream> {
    let field = match flags {
        0 => Field::Both,
        EJ2K_OPEN_FIRST_FIELD => Field::First,
        EJ2K_OPEN_SECOND_FIELD => Field::Second,
        _ => return argument(format!("unknown open flags {flags:#x}")),
    };
    let selected = select(data, index, field)?;
    let header = parse(&selected.bytes)?.header;
    Ok(ej2k_codestream {
        bytes: selected.bytes,
        header,
        info: selected.info,
        second: selected.second,
    })
}

fn decode(cs: &ej2k_codestream, options: &ej2k_decode_options) -> Result<ej2k_image> {
    // SAFETY: the options' pointers are the caller's to keep valid for the call.
    let components = unsafe {
        slice(
            options.components,
            options.num_components,
            "options.components",
        )
    }?;
    // SAFETY: as above; a stop flag outlives the decode by the caller's contract.
    let stop = unsafe { options.stop.as_ref() }.map(|s| &s.flag);
    let params = DecodeParams {
        area: (options.use_area != 0).then_some((
            options.area_x0,
            options.area_y0,
            options.area_x1,
            options.area_y1,
        )),
        reduce: options.reduce,
        components: (!options.components.is_null() || options.num_components != 0)
            .then(|| components.iter().map(|&c| c as usize).collect()),
        layers: (options.layers != 0).then(|| u16::try_from(options.layers).unwrap_or(u16::MAX)),
        threads: options.threads as usize,
        max_samples: (options.max_samples != 0).then_some(options.max_samples),
    };
    let codestream = parse(&cs.bytes)?;
    if cs.second.is_some() && params.area.is_some() {
        return request(
            "an area of a frame of two fields: open one with EJ2K_OPEN_FIRST_FIELD or \
             EJ2K_OPEN_SECOND_FIELD",
        );
    }
    let mut planes = decode_stoppable(&codestream, &params, stop)?;
    if let Some((second, top_first)) = &cs.second {
        let other = decode_stoppable(&parse(second)?, &params, stop)?;
        planes = weave_fields(planes, other, *top_first)?;
    }
    if let (true, Some(info)) = (options.apply_jp2 != 0, &cs.info) {
        planes = apply_jp2(planes, info)?;
    }
    let sampling = planes
        .iter()
        .map(|p| {
            cs.header
                .components
                .get(p.component)
                .map_or((1, 1), |c| (c.dx, c.dy))
        })
        .collect();
    Ok(ej2k_image { planes, sampling })
}

/// Open codestream `index` of `data`: a bare codestream or a JP2 or JPH file (0), a JPX
/// file's codestream, or an MJ2 file's frame. A frame of two fields decodes to the two
/// woven, the top field's rows the even ones (its header and bytes are the first field's);
/// `EJ2K_OPEN_FIRST_FIELD` or `EJ2K_OPEN_SECOND_FIELD` takes one alone. Only the main
/// header and the tile-part markers are read.
///
/// # Safety
/// `data` points to `size` readable bytes; `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_open(
    data: *const u8,
    size: usize,
    index: u32,
    flags: u32,
    out: *mut *mut ej2k_codestream,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        // SAFETY: the caller's contract.
        let data = unsafe { input(data, size) }?;
        let cs = into_handle(open(data, index, flags)?);
        // SAFETY: checked non-null; writable by the caller's contract.
        unsafe { put(out, cs, "out") }
    })
}

/// Free a codestream; null is ignored.
///
/// # Safety
/// `codestream` is null or a codestream from this library, not yet freed and in no use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_codestream_free(codestream: *mut ej2k_codestream) {
    // SAFETY: the caller's contract.
    guard_free(|| unsafe { free_handle(codestream) });
}

/// The codestream's own bytes, valid until [`ej2k_codestream_free`].
///
/// # Safety
/// `codestream` is null or live; `data` and `size` are null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_codestream_bytes(
    codestream: *const ej2k_codestream,
    data: *mut *const u8,
    size: *mut usize,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let cs = unsafe { as_ref(codestream, "codestream") }?;
        if data.is_null() || size.is_null() {
            return argument("data or size is null");
        }
        // SAFETY: both checked non-null; writable by the caller's contract.
        unsafe {
            put(data, cs.bytes.as_ptr(), "data")?;
            put(size, cs.bytes.len(), "size")
        }
    })
}

/// The codestream's image and tile geometry, and its file's colour information.
///
/// # Safety
/// `codestream` is null or live; `out` is null or points to an `ej2k_image_info` whose
/// `struct_size` the caller set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_codestream_info(
    codestream: *const ej2k_codestream,
    out: *mut ej2k_image_info,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let cs = unsafe { as_ref(codestream, "codestream") }?;
        let h = &cs.header;
        let mut info = ej2k_image_info {
            struct_size: 0,
            x0: h.x0,
            y0: h.y0,
            x1: h.x1,
            y1: h.y1,
            tile_x0: h.tx0,
            tile_y0: h.ty0,
            tile_width: h.tw,
            tile_height: h.th,
            tiles_across: h.tiles_across,
            tiles_down: h.tiles_down,
            num_components: h.components.len() as u32,
            ..Default::default()
        };
        if let Some(jp2) = &cs.info {
            info.has_jp2_header = 1;
            info.has_color_space = jp2.color_space.is_some().into();
            info.color_space = jp2.color_space.unwrap_or(0);
            info.has_icc = jp2.icc.into();
            info.has_palette = jp2.palette.is_some().into();
            info.num_channel_definitions = jp2.channel_definitions.len() as u32;
        }
        // SAFETY: the caller's contract.
        unsafe { write_versioned(out, info, "out") }
    })
}

/// Component `index` of the codestream, as its SIZ marker states it, with its size at full
/// resolution.
///
/// # Safety
/// As [`ej2k_codestream_info`], with an `ej2k_component_info`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_codestream_component(
    codestream: *const ej2k_codestream,
    index: u32,
    out: *mut ej2k_component_info,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let cs = unsafe { as_ref(codestream, "codestream") }?;
        let h = &cs.header;
        let Some(c) = h.components.get(index as usize) else {
            return request(format!("component {index} of {}", h.components.len()));
        };
        let info = ej2k_component_info {
            struct_size: 0,
            precision: c.precision,
            is_signed: c.signed.into(),
            dx: c.dx,
            dy: c.dy,
            width: h.x1.div_ceil(c.dx) - h.x0.div_ceil(c.dx),
            height: h.y1.div_ceil(c.dy) - h.y0.div_ceil(c.dy),
        };
        // SAFETY: the caller's contract.
        unsafe { write_versioned(out, info, "out") }
    })
}

/// Fill decode options with the defaults; `struct_size` is `sizeof(*options)`.
///
/// # Safety
/// `options` is null or valid for writing `struct_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_decode_options_init(
    options: *mut ej2k_decode_options,
    struct_size: usize,
) -> ej2k_status {
    // SAFETY: the caller's contract.
    guard(|| unsafe { init_versioned(options, struct_size) })
}

/// The caller's options, or the defaults for null.
///
/// # Safety
/// A non-null `options` points to its own `struct_size` readable bytes.
unsafe fn decode_options(options: *const ej2k_decode_options) -> Result<ej2k_decode_options> {
    if options.is_null() {
        Ok(ej2k_decode_options::default())
    } else {
        // SAFETY: the caller's contract.
        unsafe { read_versioned(options, "options") }
    }
}

/// Decode the codestream; `options` may be null for the defaults.
///
/// # Safety
/// `codestream` is null or live; `options` is null or prepared by
/// [`ej2k_decode_options_init`], its pointers valid for the call; `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_decode(
    codestream: *const ej2k_codestream,
    options: *const ej2k_decode_options,
    out: *mut *mut ej2k_image,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let cs = unsafe { as_ref(codestream, "codestream") }?;
        // SAFETY: the caller's contract.
        let options = unsafe { decode_options(options) }?;
        if out.is_null() {
            return argument("out is null");
        }
        let image = into_handle(decode(cs, &options)?);
        // SAFETY: checked non-null; writable by the caller's contract.
        unsafe { put(out, image, "out") }
    })
}

/// [`ej2k_open`] then [`ej2k_decode`]: codestream or frame `index` of `data`.
///
/// # Safety
/// As [`ej2k_open`] and [`ej2k_decode`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_decode_memory(
    data: *const u8,
    size: usize,
    index: u32,
    options: *const ej2k_decode_options,
    out: *mut *mut ej2k_image,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let data = unsafe { input(data, size) }?;
        // SAFETY: the caller's contract.
        let options = unsafe { decode_options(options) }?;
        if out.is_null() {
            return argument("out is null");
        }
        let image = into_handle(decode(&open(data, index, 0)?, &options)?);
        // SAFETY: checked non-null; writable by the caller's contract.
        unsafe { put(out, image, "out") }
    })
}

/// Free an image; null is ignored.
///
/// # Safety
/// `image` is null or an image from this library not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_image_free(image: *mut ej2k_image) {
    // SAFETY: the caller's contract.
    guard_free(|| unsafe { free_handle(image) });
}

/// The number of planes.
///
/// # Safety
/// `image` is null or live; `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_image_plane_count(
    image: *const ej2k_image,
    out: *mut u32,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let image = unsafe { as_ref(image, "image") }?;
        // SAFETY: the caller's contract.
        unsafe { put(out, image.planes.len() as u32, "out") }
    })
}

/// Plane `index` of the image; its samples stay valid until [`ej2k_image_free`].
///
/// # Safety
/// `image` is null or live; `out` is null or points to an `ej2k_plane` whose `struct_size`
/// the caller set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_image_plane(
    image: *const ej2k_image,
    index: u32,
    out: *mut ej2k_plane,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let image = unsafe { as_ref(image, "image") }?;
        let Some(p) = image.planes.get(index as usize) else {
            return request(format!("plane {index} of {}", image.planes.len()));
        };
        let (dx, dy) = image.sampling[index as usize];
        let plane = ej2k_plane {
            struct_size: 0,
            component: p.component as u32,
            width: p.width,
            height: p.height,
            x0: p.x0,
            y0: p.y0,
            precision: p.precision,
            is_signed: p.signed.into(),
            dx,
            dy,
            data: p.data.as_ptr(),
        };
        // SAFETY: the caller's contract.
        unsafe { write_versioned(out, plane, "out") }
    })
}

/// A sample made unsigned and brought to `bits`, scaled or clamped.
fn convert(v: i32, precision: u32, signed: bool, bits: u32, clamp: bool) -> u32 {
    let out_max = (1u64 << bits) - 1;
    if clamp {
        return i64::from(v).clamp(0, out_max as i64) as u32;
    }
    let p = precision.clamp(1, 40);
    let in_max = (1u64 << p) - 1;
    let shifted = if signed {
        i64::from(v) + (1i64 << (p - 1))
    } else {
        i64::from(v)
    };
    let u = shifted.clamp(0, in_max as i64) as u64;
    if p == bits {
        u as u32
    } else {
        // u <= 2^40 and out_max <= 2^16: no overflow.
        ((u * out_max + in_max / 2) / in_max) as u32
    }
}

fn interleave(
    image: &ej2k_image,
    bytes_per_sample: u32,
    flags: u32,
    dst: &mut [u8],
    row_stride: usize,
) -> Result<()> {
    let planes = &image.planes;
    let Some(first) = planes.first() else {
        return request("an image of no planes");
    };
    let (w, h) = (first.width as usize, first.height as usize);
    if planes
        .iter()
        .any(|p| p.width as usize != w || p.height as usize != h)
    {
        return request("planes of different sizes cannot be interleaved");
    }
    let bps = bytes_per_sample as usize;
    let packed = w * planes.len() * bps;
    let stride = if row_stride == 0 { packed } else { row_stride };
    if stride < packed {
        return argument(format!(
            "a row stride of {stride} bytes where a row needs {packed}"
        ));
    }
    let need = if h == 0 { 0 } else { (h - 1) * stride + packed };
    if dst.len() < need {
        return argument(format!(
            "a buffer of {} bytes where {need} are needed",
            dst.len()
        ));
    }
    let clamp = flags & EJ2K_INTERLEAVE_CLAMP != 0;
    let bits = 8 * bytes_per_sample;
    let n = planes.len();
    for (c, p) in planes.iter().enumerate() {
        for y in 0..h {
            let row = &mut dst[y * stride..y * stride + packed];
            let src = &p.data[y * w..(y + 1) * w];
            for (x, &v) in src.iter().enumerate() {
                let value = convert(v, p.precision, p.signed, bits, clamp);
                let at = (x * n + c) * bps;
                if bps == 1 {
                    row[at] = value as u8;
                } else {
                    row[at..at + 2].copy_from_slice(&(value as u16).to_ne_bytes());
                }
            }
        }
    }
    Ok(())
}

/// Write the image's planes, which must all have one size, interleaved as unsigned 8-bit
/// (`bytes_per_sample` 1) or native-endian 16-bit (2) samples, scaled from each plane's
/// precision (signed ones offset by half their range), or with `EJ2K_INTERLEAVE_CLAMP`
/// clamped to the output's range as they are. Rows begin `row_stride` bytes apart, 0 for
/// packed rows.
///
/// # Safety
/// `image` is null or live; `dst` is null or valid for writing `dst_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_image_interleave(
    image: *const ej2k_image,
    bytes_per_sample: u32,
    flags: u32,
    dst: *mut core::ffi::c_void,
    dst_size: usize,
    row_stride: usize,
) -> ej2k_status {
    guard(|| {
        // SAFETY: the caller's contract.
        let image = unsafe { as_ref(image, "image") }?;
        if !matches!(bytes_per_sample, 1 | 2) {
            return argument(format!(
                "{bytes_per_sample} bytes a sample; 1 or 2 are made"
            ));
        }
        if flags & !EJ2K_INTERLEAVE_CLAMP != 0 {
            return argument(format!("unknown interleave flags {flags:#x}"));
        }
        if dst.is_null() {
            return argument("dst is null");
        }
        if dst_size > isize::MAX as usize {
            return argument("dst_size is more than memory holds");
        }
        // SAFETY: non-null and writable for `dst_size` bytes by the caller's contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), dst_size) };
        interleave(image, bytes_per_sample, flags, dst, row_stride)
    })
}

#[cfg(test)]
mod tests {
    use super::convert;

    #[test]
    fn conversion() {
        assert_eq!(convert(200, 8, false, 8, false), 200);
        assert_eq!(convert(4095, 12, false, 16, false), 65535);
        assert_eq!(convert(0, 12, false, 8, false), 0);
        assert_eq!(convert(4095, 12, false, 8, false), 255);
        assert_eq!(convert(-128, 8, true, 8, false), 0);
        assert_eq!(convert(127, 8, true, 8, false), 255);
        assert_eq!(convert(1, 1, false, 8, false), 255);
        assert_eq!(convert(300, 8, false, 8, false), 255);
        assert_eq!(convert(-5, 8, false, 8, true), 0);
        assert_eq!(convert(4000, 12, false, 16, true), 4000);
        assert_eq!(convert(70000, 12, false, 16, true), 65535);
    }
}
