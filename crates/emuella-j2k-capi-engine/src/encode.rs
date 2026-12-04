// SPDX-License-Identifier: Apache-2.0
//! Encoding component planes into a codestream or a JP2 or JPH file.

use std::borrow::Cow;
use std::ffi::{CStr, c_char};

use emuella_j2k_engine::{
    ArrayMct, ChannelDefinitions, Cinema, EncodeComponent, EncodeParams, Jp2Boxes, Kernel,
    NonLinearity, Progression, SubLevels, TileParts, encode,
};

use crate::file::give_buffer;
use crate::{
    Result, Versioned, argument, ej2k_buffer, ej2k_status, guard, init_versioned, read_versioned,
    slice,
};

/// Layer, resolution, component, position.
pub const EJ2K_PROGRESSION_LRCP: u32 = 0;
/// Resolution, layer, component, position.
pub const EJ2K_PROGRESSION_RLCP: u32 = 1;
/// Resolution, position, component, layer.
pub const EJ2K_PROGRESSION_RPCL: u32 = 2;
/// Position, component, resolution, layer.
pub const EJ2K_PROGRESSION_PCRL: u32 = 3;
/// Component, position, resolution, layer.
pub const EJ2K_PROGRESSION_CPRL: u32 = 4;

/// A bare codestream.
pub const EJ2K_FORMAT_CODESTREAM: u32 = 0;
/// A JP2 file, or JPH with HT code-blocks.
pub const EJ2K_FORMAT_JP2: u32 = 1;

/// With a JP2 file, the last of two or four components straight alpha, the rest colour (the
/// default); no channel definitions for other counts.
pub const EJ2K_ALPHA_AUTO: u32 = 0;
/// No channel definitions: every component colour.
pub const EJ2K_ALPHA_NONE: u32 = 1;
/// The last of two or four components straight alpha.
pub const EJ2K_ALPHA_STRAIGHT: u32 = 2;
/// The last of two or four components premultiplied alpha.
pub const EJ2K_ALPHA_PREMULTIPLIED: u32 = 3;

/// No digital-cinema profile.
pub const EJ2K_CINEMA_NONE: u32 = 0;
/// The 2K digital-cinema profile at 24 frames a second.
pub const EJ2K_CINEMA_2K_24: u32 = 1;
/// The 2K digital-cinema profile at 48 frames a second.
pub const EJ2K_CINEMA_2K_48: u32 = 2;
/// The 4K digital-cinema profile at 24 frames a second.
pub const EJ2K_CINEMA_4K_24: u32 = 3;

/// The wavelet as the codestream's own, with no arbitrary kernel (ATK).
pub const EJ2K_KERNEL_NONE: u32 = 0;
/// The reversible 5-3 written as an arbitrary kernel (Part 2 ATK).
pub const EJ2K_KERNEL_REV53: u32 = 1;
/// An irreversible 5-3 written as an arbitrary kernel.
pub const EJ2K_KERNEL_IRV53: u32 = 2;
/// The 9-7 written as an arbitrary kernel.
pub const EJ2K_KERNEL_IRV97: u32 = 3;

/// No non-linear point transform.
pub const EJ2K_NLT_NONE: u32 = 0;
/// The gamma-style transform (Tnlt 1): `nlt_params` E, S, T, A and B.
pub const EJ2K_NLT_GAMMA: u32 = 1;
/// The table-style transform (Tnlt 2): `nlt_params` dmin, dmax, then the values.
pub const EJ2K_NLT_TABLE: u32 = 2;
/// Amendment 3's binary complement (Tnlt 3) of every signed component.
pub const EJ2K_NLT_BINARY_COMPLEMENT: u32 = 3;

/// One component to encode (`ej2k_component`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ej2k_component {
    pub samples: *const i32,
    pub stride: usize,
    pub precision: u32,
    pub is_signed: u32,
    pub dx: u32,
    pub dy: u32,
}

/// How to encode (`ej2k_encode_options`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ej2k_encode_options {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub x0: u32,
    pub y0: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub tile_x0: u32,
    pub tile_y0: u32,
    pub reversible: u32,
    pub step: f32,
    pub levels: u32,
    pub code_block_width_exp: u32,
    pub code_block_height_exp: u32,
    pub progression: u32,
    pub mct: u32,
    pub ht: u32,
    pub mixed: u32,
    pub code_block_style: u32,
    pub sop: u32,
    pub eph: u32,
    pub tlm: u32,
    pub tile_parts_by_resolution: u32,
    pub format: u32,
    pub guard_bits: u32,
    pub threads: u32,
    pub layer_rates: *const f64,
    pub num_layer_rates: usize,
    pub layer_psnr: *const f64,
    pub num_layer_psnr: usize,
    pub precincts: *const u8,
    pub num_precincts: usize,
    pub comment: *const c_char,
    pub icc_profile: *const u8,
    pub icc_profile_size: usize,
    /// Appended after ABI version 1: `EJ2K_ALPHA_*`, with a JP2 file.
    pub alpha: u32,
    /// Appended after ABI version 1: PLT markers listing each tile-part's packet lengths.
    pub plt: u32,
    /// Appended after ABI version 1: with a JP2 file, the enumerated colour space the file
    /// names (16 sRGB, 17 greyscale, 18 sYCC, 12 CMYK); 0 for sRGB or greyscale by colours.
    pub color_space: u32,
    /// Appended after ABI version 1: `EJ2K_CINEMA_*`, a digital-cinema profile.
    pub cinema: u32,
    /// Appended after ABI version 1: Part 2's arbitrary decomposition (DFS), each level's
    /// split, finest first (1 both ways, 2 across, 3 down); sets the levels.
    pub decomposition: *const u8,
    pub num_decomposition: usize,
    /// Appended after ABI version 1: sub-level decompositions (ADS), each level's most
    /// sub-levels (1 to 3, finest first), then each sub-band's split (0 whole, 1 both ways,
    /// 2 across, 3 down); none of `most` for no ADS.
    pub sub_levels_most: *const u8,
    pub num_sub_levels_most: usize,
    pub sub_levels_splits: *const u8,
    pub num_sub_levels_splits: usize,
    /// Appended after ABI version 1: `EJ2K_KERNEL_*`, the wavelet as an arbitrary kernel.
    pub kernel: u32,
    /// Appended after ABI version 1: `EJ2K_NLT_*`.
    pub nlt: u32,
    /// Appended after ABI version 1: an irreversible array-based component transform over
    /// every component (`reversible` 0): its decoding matrix row by row, components by
    /// components, and each component's offset (none: the level shifts).
    pub array_mct: *const f32,
    pub num_array_mct: usize,
    pub array_mct_offsets: *const f32,
    pub num_array_mct_offsets: usize,
    /// Appended after ABI version 1: with bypass in `code_block_style`, 1 to 3 starts the raw
    /// passes at an earlier bit-plane (Part 2 Annex P); 0 for Part 1's.
    pub bypass_extension: u32,
    /// Appended after ABI version 1: Part 2's variable DC offsets (DCO, Annex B), one a
    /// component, subtracted in place of the level shift; none for the level shifts.
    pub dc_offsets: *const i32,
    pub num_dc_offsets: usize,
    /// Appended after ABI version 1: the dead-zone adjustment, -1 to below 1, of every
    /// sub-band of an irreversible coding (Part 2 Annex C); 0 for Part 1's dead-zone.
    pub dead_zone: f32,
    /// Appended after ABI version 1: `EJ2K_NLT_GAMMA`'s E, S, T, A and B, or
    /// `EJ2K_NLT_TABLE`'s dmin, dmax and values (Part 2 Annex K).
    pub nlt_params: *const f64,
    pub num_nlt_params: usize,
    /// Appended after ABI version 1: non-zero for trellis coded quantization of an
    /// irreversible coding (Part 2 Annex D).
    pub tcq: u32,
}

impl Default for ej2k_encode_options {
    /// The engine's defaults: lossless, five levels, 64 by 64 code-blocks, LRCP, the colour
    /// transform, two guard bits, one thread, one layer, a bare codestream.
    fn default() -> Self {
        let e = EncodeParams::default();
        Self {
            struct_size: size_of::<Self>() as u32,
            width: 0,
            height: 0,
            x0: 0,
            y0: 0,
            tile_width: 0,
            tile_height: 0,
            tile_x0: 0,
            tile_y0: 0,
            reversible: e.reversible.into(),
            step: e.step,
            levels: e.levels.into(),
            code_block_width_exp: e.code_block.0.into(),
            code_block_height_exp: e.code_block.1.into(),
            progression: EJ2K_PROGRESSION_LRCP,
            mct: e.mct.into(),
            ht: 0,
            mixed: 0,
            code_block_style: e.code_block_style.into(),
            sop: 0,
            eph: 0,
            tlm: 0,
            tile_parts_by_resolution: 0,
            format: EJ2K_FORMAT_CODESTREAM,
            guard_bits: e.guard_bits.into(),
            threads: e.threads as u32,
            layer_rates: std::ptr::null(),
            num_layer_rates: 0,
            layer_psnr: std::ptr::null(),
            num_layer_psnr: 0,
            precincts: std::ptr::null(),
            num_precincts: 0,
            comment: std::ptr::null(),
            icc_profile: std::ptr::null(),
            icc_profile_size: 0,
            alpha: EJ2K_ALPHA_AUTO,
            plt: 0,
            color_space: 0,
            cinema: EJ2K_CINEMA_NONE,
            decomposition: std::ptr::null(),
            num_decomposition: 0,
            sub_levels_most: std::ptr::null(),
            num_sub_levels_most: 0,
            sub_levels_splits: std::ptr::null(),
            num_sub_levels_splits: 0,
            kernel: EJ2K_KERNEL_NONE,
            nlt: EJ2K_NLT_NONE,
            array_mct: std::ptr::null(),
            num_array_mct: 0,
            array_mct_offsets: std::ptr::null(),
            num_array_mct_offsets: 0,
            bypass_extension: 0,
            dc_offsets: std::ptr::null(),
            num_dc_offsets: 0,
            dead_zone: 0.0,
            nlt_params: std::ptr::null(),
            num_nlt_params: 0,
            tcq: 0,
        }
    }
}

// SAFETY: repr(C), a u32 first; integers, a float and raw pointers, any bit pattern valid.
unsafe impl Versioned for ej2k_encode_options {
    /// Up to `icc_profile_size`, before `alpha` was appended.
    const V1_SIZE: usize = std::mem::offset_of!(Self, alpha);
    fn defaults() -> Self {
        Self::default()
    }
}

fn small<T: TryFrom<u32>>(value: u32, what: &str) -> Result<T> {
    T::try_from(value).or_else(|_| argument(format!("{what} {value} is out of range")))
}

/// The engine's parameters from the caller's options.
///
/// # Safety
/// The options' pointers are valid for their counts (the comment NUL-terminated).
unsafe fn params(o: &ej2k_encode_options) -> Result<EncodeParams> {
    let progression = match o.progression {
        EJ2K_PROGRESSION_LRCP => Progression::Lrcp,
        EJ2K_PROGRESSION_RLCP => Progression::Rlcp,
        EJ2K_PROGRESSION_RPCL => Progression::Rpcl,
        EJ2K_PROGRESSION_PCRL => Progression::Pcrl,
        EJ2K_PROGRESSION_CPRL => Progression::Cprl,
        p => return argument(format!("progression {p} is none of EJ2K_PROGRESSION_*")),
    };
    let jp2 = match o.format {
        EJ2K_FORMAT_CODESTREAM => false,
        EJ2K_FORMAT_JP2 => true,
        f => return argument(format!("format {f} is none of EJ2K_FORMAT_*")),
    };
    let channels = match o.alpha {
        EJ2K_ALPHA_AUTO => ChannelDefinitions::Auto,
        EJ2K_ALPHA_NONE => ChannelDefinitions::None,
        EJ2K_ALPHA_STRAIGHT => ChannelDefinitions::Opacity,
        EJ2K_ALPHA_PREMULTIPLIED => ChannelDefinitions::PremultipliedOpacity,
        a => return argument(format!("alpha {a} is none of EJ2K_ALPHA_*")),
    };
    // SAFETY: the caller's contract, for each pointer and its count.
    let (rates, psnr, precincts, icc) = unsafe {
        (
            slice(o.layer_rates, o.num_layer_rates, "layer_rates")?,
            slice(o.layer_psnr, o.num_layer_psnr, "layer_psnr")?,
            slice(
                o.precincts,
                o.num_precincts.checked_mul(2).ok_or_else(|| crate::Fail {
                    status: crate::EJ2K_ERR_ARGUMENT,
                    message: "num_precincts is out of range".into(),
                })?,
                "precincts",
            )?,
            slice(o.icc_profile, o.icc_profile_size, "icc_profile")?,
        )
    };
    let comment = if o.comment.is_null() {
        None
    } else {
        // SAFETY: non-null and NUL-terminated by the caller's contract.
        let text = unsafe { CStr::from_ptr(o.comment) };
        Some(
            text.to_str()
                .map(str::to_owned)
                .or_else(|_| argument("the comment is not UTF-8"))?,
        )
    };
    // SAFETY: the caller's contract, for each pointer and its count.
    // SAFETY: the caller's contract, for the pointer and its count.
    let dc_offsets = unsafe { slice(o.dc_offsets, o.num_dc_offsets, "dc_offsets")? };
    // SAFETY: the caller's contract, for the pointer and its count.
    let nlt_params = unsafe { slice(o.nlt_params, o.num_nlt_params, "nlt_params")? };
    let (decomposition, most, splits, matrix, offsets) = unsafe {
        (
            slice(o.decomposition, o.num_decomposition, "decomposition")?,
            slice(o.sub_levels_most, o.num_sub_levels_most, "sub_levels_most")?,
            slice(
                o.sub_levels_splits,
                o.num_sub_levels_splits,
                "sub_levels_splits",
            )?,
            slice(o.array_mct, o.num_array_mct, "array_mct")?,
            slice(
                o.array_mct_offsets,
                o.num_array_mct_offsets,
                "array_mct_offsets",
            )?,
        )
    };
    let kernel = match o.kernel {
        EJ2K_KERNEL_NONE => None,
        EJ2K_KERNEL_REV53 => Some(Kernel::reversible_53()),
        EJ2K_KERNEL_IRV53 => Some(Kernel::irreversible_53()),
        EJ2K_KERNEL_IRV97 => Some(Kernel::irreversible_97()),
        k => return argument(format!("kernel {k} is none of EJ2K_KERNEL_*")),
    };
    let nlt = match o.nlt {
        EJ2K_NLT_NONE => None,
        EJ2K_NLT_BINARY_COMPLEMENT => Some(NonLinearity::BinaryComplement),
        EJ2K_NLT_GAMMA => match *nlt_params {
            [e, s, t, a, b] => Some(NonLinearity::Gamma { e, s, t, a, b }),
            _ => return argument("EJ2K_NLT_GAMMA takes five nlt_params: E, S, T, A, B"),
        },
        EJ2K_NLT_TABLE => match nlt_params {
            [dmin, dmax, values @ ..] => Some(NonLinearity::Lut {
                dmin: *dmin,
                dmax: *dmax,
                values: values.to_vec(),
            }),
            _ => return argument("EJ2K_NLT_TABLE takes nlt_params dmin, dmax and the values"),
        },
        n => return argument(format!("nlt {n} is none of EJ2K_NLT_*")),
    };
    if !splits.is_empty() && most.is_empty() {
        return argument("sub_levels_splits without sub_levels_most");
    }
    if !offsets.is_empty() && matrix.is_empty() {
        return argument("array_mct_offsets without array_mct");
    }
    let cinema = match o.cinema {
        EJ2K_CINEMA_NONE => None,
        EJ2K_CINEMA_2K_24 => Some(Cinema::Cinema2k24),
        EJ2K_CINEMA_2K_48 => Some(Cinema::Cinema2k48),
        EJ2K_CINEMA_4K_24 => Some(Cinema::Cinema4k24),
        c => return argument(format!("cinema {c} is none of EJ2K_CINEMA_*")),
    };
    let defaults = EncodeParams::default();
    let mut p = EncodeParams {
        width: o.width,
        height: o.height,
        x0: o.x0,
        y0: o.y0,
        tile_size: (o.tile_width != 0 || o.tile_height != 0)
            .then_some((o.tile_width, o.tile_height)),
        tile_origin: (o.tile_x0, o.tile_y0),
        reversible: o.reversible != 0,
        step: o.step,
        levels: small(o.levels, "levels")?,
        code_block: (
            small(o.code_block_width_exp, "code_block_width_exp")?,
            small(o.code_block_height_exp, "code_block_height_exp")?,
        ),
        precincts: precincts
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| (p[0], p[1]))
            .collect(),
        progression,
        mct: o.mct != 0,
        ht: o.ht != 0,
        mixed: o.mixed != 0,
        code_block_style: small(o.code_block_style, "code_block_style")?,
        sop: o.sop != 0,
        eph: o.eph != 0,
        tile_parts: if o.tile_parts_by_resolution != 0 {
            TileParts::ByResolution
        } else {
            TileParts::One
        },
        tlm: o.tlm != 0,
        plt: o.plt != 0,
        comment,
        jp2,
        jp2_boxes: Jp2Boxes {
            icc_profile: (!icc.is_empty()).then(|| icc.to_vec()),
            color_space: (o.color_space != 0).then_some(o.color_space),
            channels,
            ..Jp2Boxes::default()
        },
        guard_bits: small(o.guard_bits, "guard_bits")?,
        threads: o.threads.max(1) as usize,
        layers: rates.to_vec(),
        layer_psnr: psnr.to_vec(),
        cinema,
        decomposition: decomposition.to_vec(),
        sub_levels: (!most.is_empty()).then(|| SubLevels {
            most: most.to_vec(),
            splits: splits.to_vec(),
        }),
        kernel,
        nlt,
        array_mct: (!matrix.is_empty()).then(|| ArrayMct {
            matrix: matrix.to_vec(),
            offsets: offsets.to_vec(),
        }),
        bypass_extension: small(o.bypass_extension, "bypass_extension")?,
        dc_offsets: dc_offsets.to_vec(),
        dead_zone: o.dead_zone,
        tcq: o.tcq != 0,
        ..defaults
    };
    // A decomposition has one split a level, so it sets the levels.
    if !decomposition.is_empty() {
        p.levels = small(decomposition.len() as u32, "num_decomposition")?;
    }
    if let Some(cinema) = cinema {
        // The profile's settings where the options keep their defaults; what conflicts, the
        // encoder refuses.
        let base = EncodeParams::cinema(o.width, o.height, cinema);
        let init = ej2k_encode_options::default();
        p.reversible = false;
        if o.step.to_bits() == init.step.to_bits() {
            p.step = base.step;
        }
        if o.levels == init.levels {
            p.levels = base.levels;
        }
        if (o.code_block_width_exp, o.code_block_height_exp)
            == (init.code_block_width_exp, init.code_block_height_exp)
        {
            p.code_block = base.code_block;
        }
        if p.precincts.is_empty() {
            p.precincts = base.precincts;
        }
        if o.progression == init.progression {
            p.progression = base.progression;
        }
        if p.tile_parts == TileParts::One {
            p.tile_parts = TileParts::ByComponent;
        }
        p.tlm = true;
    }
    Ok(p)
}

/// The caller's component as the engine takes it: rows made contiguous where a stride
/// separates them.
///
/// # Safety
/// `c.samples` points to the rows the image's grid gives the component, `c.stride` apart.
unsafe fn component<'a>(
    c: &ej2k_component,
    index: usize,
    p: &EncodeParams,
) -> Result<(Cow<'a, [i32]>, u32, u32)> {
    let (dx, dy) = (c.dx.max(1), c.dy.max(1));
    let (x1, y1) = (
        u64::from(p.x0) + u64::from(p.width),
        u64::from(p.y0) + u64::from(p.height),
    );
    let w = (x1.div_ceil(dx.into()) - u64::from(p.x0.div_ceil(dx))) as usize;
    let h = (y1.div_ceil(dy.into()) - u64::from(p.y0.div_ceil(dy))) as usize;
    let stride = if c.stride == 0 { w } else { c.stride };
    if stride < w {
        return argument(format!(
            "component {index}: a stride of {stride} samples under its width of {w}"
        ));
    }
    let len = if h == 0 || w == 0 {
        0
    } else {
        (h - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(w))
            .ok_or_else(|| crate::Fail {
                status: crate::EJ2K_ERR_ARGUMENT,
                message: format!("component {index}: its rows pass the address space"),
            })?
    };
    // SAFETY: the caller's contract: `len` samples from `c.samples`.
    let all = unsafe { slice(c.samples, len, "a component's samples") }?;
    let samples = if stride == w {
        Cow::Borrowed(all)
    } else {
        Cow::Owned(
            (0..h)
                .flat_map(|y| &all[y * stride..y * stride + w])
                .copied()
                .collect(),
        )
    };
    Ok((samples, dx, dy))
}

/// Fill encode options with the defaults; `struct_size` is `sizeof(*options)`.
///
/// # Safety
/// `options` is null or valid for writing `struct_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_encode_options_init(
    options: *mut ej2k_encode_options,
    struct_size: usize,
) -> ej2k_status {
    // SAFETY: the caller's contract.
    guard(|| unsafe { init_versioned(options, struct_size) })
}

/// Encode `count` components into a codestream, or a JP2 or JPH file, as `options` say.
///
/// # Safety
/// `components` points to `count` components, each with the samples its grid needs;
/// `options` was prepared by [`ej2k_encode_options_init`], its pointers valid for their
/// counts; `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_encode(
    components: *const ej2k_component,
    count: usize,
    options: *const ej2k_encode_options,
    out: *mut *mut ej2k_buffer,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        // SAFETY: the caller's contract.
        let options = unsafe { read_versioned(options, "options") }?;
        // SAFETY: the caller's contract.
        let mut params = unsafe { params(&options) }?;
        // SAFETY: the caller's contract.
        let list = unsafe { slice(components, count, "components") }?;
        // An array transform's offsets default to the components' level shifts.
        if let Some(a) = &mut params.array_mct
            && a.offsets.is_empty()
        {
            a.offsets = list
                .iter()
                .map(|c| {
                    if c.is_signed != 0 || c.precision == 0 || c.precision > 31 {
                        0.0
                    } else {
                        (1_u64 << (c.precision - 1)) as f32
                    }
                })
                .collect();
        }
        let owned = list
            .iter()
            .enumerate()
            // SAFETY: the caller's contract, for each component.
            .map(|(i, c)| unsafe { component(c, i, &params) })
            .collect::<Result<Vec<_>>>()?;
        let comps: Vec<EncodeComponent<'_>> = owned
            .iter()
            .zip(list)
            .map(|((samples, dx, dy), c)| EncodeComponent {
                samples,
                precision: c.precision,
                signed: c.is_signed != 0,
                dx: *dx,
                dy: *dy,
            })
            .collect();
        give_buffer(out, encode(&comps, &params)?)
    })
}
