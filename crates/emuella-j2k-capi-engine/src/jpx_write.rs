// SPDX-License-Identifier: Apache-2.0
//! Writing JPX files with compositing layers, a composition and compositing layer extensions:
//! `ej2k_write_jpx_with` and its structures.

use emuella_j2k_engine::{
    ColourParams, Composition, Instruction, InstructionSet, JpxExtensionParams, JpxGroupParams,
    JpxLayerParams, JpxParams, Life, Opacity, PixelFormat, Registration, Rotation, jpx_file,
};

use crate::file::{codestream_list, give_buffer};
use crate::{
    Result, Versioned, argument, ej2k_buffer, ej2k_status, guard, init_versioned, read_versioned,
    slice,
};

/// No opacity box: the layer's channel definitions, if any, say.
pub const EJ2K_OPACITY_NONE: u32 = 0;
/// The last channel is opacity.
pub const EJ2K_OPACITY_LAST: u32 = 1;
/// The last channel is opacity, the colour channels premultiplied by it.
pub const EJ2K_OPACITY_LAST_PREMULTIPLIED: u32 = 2;
/// A chroma key: `chroma_key`, one value a colour channel.
pub const EJ2K_OPACITY_CHROMA_KEY: u32 = 3;

/// An instruction's fields (`ej2k_jpx_instruction.fields`), the bits of ITYP.
pub const EJ2K_INSTRUCTION_OFFSET: u32 = 0x01;
pub const EJ2K_INSTRUCTION_SIZE: u32 = 0x02;
pub const EJ2K_INSTRUCTION_LIFE: u32 = 0x08;
pub const EJ2K_INSTRUCTION_CROP: u32 = 0x20;
pub const EJ2K_INSTRUCTION_ROTATION: u32 = 0x40;

/// A layer's codestream and its place on the registration grid (`ej2k_jpx_registration`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_registration {
    pub codestream: u16,
    pub xr: u8,
    pub yr: u8,
    pub xo: u8,
    pub yo: u8,
}

/// A compositing layer (`ej2k_jpx_layer`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_layer {
    /// Its codestreams, registered; none for the codestream of the layer's number.
    pub codestreams: *const ej2k_jpx_registration,
    pub num_codestreams: usize,
    /// The registration grid (0 is taken as 1).
    pub grid_x: u16,
    pub grid_y: u16,
    /// `EJ2K_OPACITY_*`.
    pub opacity: u32,
    pub chroma_key: *const i64,
    pub num_chroma_key: usize,
    /// (channel, type, association) triples, three values each.
    pub channel_definitions: *const u16,
    pub num_channel_definitions: usize,
    /// Non-zero for H.273 code points (`colr` method 5): the next four.
    pub has_colour_params: u32,
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: u16,
    /// Each channel's pixel format, Table M.35bis codes; none for integers.
    pub pixel_formats: *const u16,
    pub num_pixel_formats: usize,
}

/// A compositing instruction (`ej2k_jpx_instruction`): the fields `fields` names.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_instruction {
    /// `EJ2K_INSTRUCTION_*`, or-ed; every instruction of a set the same.
    pub fields: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub life: u32,
    pub persist: u32,
    pub next_use: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_width: u32,
    pub crop_height: u32,
    pub quarter_turns: u32,
    pub flip: u32,
}

/// An instruction set (`ej2k_jpx_set`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_set {
    /// REPT: times repeated after the first; 65535 without end.
    pub repeat: u32,
    /// Milliseconds a tick.
    pub tick: u32,
    pub instructions: *const ej2k_jpx_instruction,
    pub num_instructions: usize,
}

/// A compositing group of an extension (`ej2k_jpx_group`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_group {
    pub layers: *const ej2k_jpx_layer,
    pub num_layers: usize,
    pub sets: *const ej2k_jpx_set,
    pub num_sets: usize,
}

/// A compositing layer extensions box (`ej2k_jpx_extension`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_extension {
    pub repeat: u32,
    /// Codestreams a replica: the last `repeat · codestreams` given, after earlier ones'.
    pub codestreams: usize,
    pub groups: *const ej2k_jpx_group,
    pub num_groups: usize,
    /// Non-zero where `life_start_ms` is given.
    pub has_life_start: u32,
    pub life_start_ms: u32,
}

/// Options of `ej2k_write_jpx_with` (`ej2k_jpx_options`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_camel_case_types)]
pub struct ej2k_jpx_options {
    pub struct_size: u32,
    pub color_spaces: *const u32,
    pub num_color_spaces: usize,
    pub fragment_size: usize,
    pub layers: *const ej2k_jpx_layer,
    pub num_layers: usize,
    /// Non-zero for a composition box of the next five.
    pub has_composition: u32,
    pub width: u32,
    pub height: u32,
    pub loops: u32,
    pub sets: *const ej2k_jpx_set,
    pub num_sets: usize,
    pub extensions: *const ej2k_jpx_extension,
    pub num_extensions: usize,
    /// Non-zero for the extensions' codestreams in a multiple codestream box.
    pub multiple_codestreams: u32,
}

impl Default for ej2k_jpx_options {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            color_spaces: std::ptr::null(),
            num_color_spaces: 0,
            fragment_size: 0,
            layers: std::ptr::null(),
            num_layers: 0,
            has_composition: 0,
            width: 0,
            height: 0,
            loops: 0,
            sets: std::ptr::null(),
            num_sets: 0,
            extensions: std::ptr::null(),
            num_extensions: 0,
            multiple_codestreams: 0,
        }
    }
}

// SAFETY: repr(C), a u32 first; integers and raw pointers, any bit pattern valid.
unsafe impl Versioned for ej2k_jpx_options {
    const V1_SIZE: usize = size_of::<Self>();
    fn defaults() -> Self {
        Self::default()
    }
}

/// A layer from its structure.
///
/// # Safety
/// Each pointer null or valid for its count.
unsafe fn layer(l: &ej2k_jpx_layer) -> Result<JpxLayerParams> {
    // SAFETY: the caller's contract, for each pointer and its count.
    let (regs, key, defs, formats) = unsafe {
        (
            slice(l.codestreams, l.num_codestreams, "codestreams")?,
            slice(l.chroma_key, l.num_chroma_key, "chroma_key")?,
            slice(
                l.channel_definitions,
                l.num_channel_definitions.saturating_mul(3),
                "channel_definitions",
            )?,
            slice(l.pixel_formats, l.num_pixel_formats, "pixel_formats")?,
        )
    };
    Ok(JpxLayerParams {
        codestreams: regs
            .iter()
            .map(|r| Registration {
                codestream: r.codestream,
                xr: r.xr,
                yr: r.yr,
                xo: r.xo,
                yo: r.yo,
            })
            .collect(),
        grid: (l.grid_x.max(1), l.grid_y.max(1)),
        opacity: match l.opacity {
            EJ2K_OPACITY_NONE => None,
            EJ2K_OPACITY_LAST => Some(Opacity::Last),
            EJ2K_OPACITY_LAST_PREMULTIPLIED => Some(Opacity::LastPremultiplied),
            EJ2K_OPACITY_CHROMA_KEY => Some(Opacity::ChromaKey(key.to_vec())),
            o => return argument(format!("opacity {o} is none of EJ2K_OPACITY_*")),
        },
        channel_definitions: defs
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[a, b, c]| (a, b, c))
            .collect(),
        colour_params: (l.has_colour_params != 0).then_some(ColourParams {
            primaries: l.primaries,
            transfer: l.transfer,
            matrix: l.matrix,
            full_range: l.full_range != 0,
        }),
        pixel_formats: formats
            .iter()
            .map(|&f| PixelFormat::from_code(f))
            .collect::<std::result::Result<_, _>>()?,
    })
}

/// Instruction sets from their structures.
///
/// # Safety
/// Each pointer null or valid for its count.
unsafe fn sets(ptr: *const ej2k_jpx_set, count: usize) -> Result<Vec<InstructionSet>> {
    // SAFETY: the caller's contract.
    let list = unsafe { slice(ptr, count, "sets") }?;
    list.iter()
        .map(|s| {
            // SAFETY: the caller's contract.
            let inst = unsafe { slice(s.instructions, s.num_instructions, "instructions") }?;
            let repeat = u16::try_from(s.repeat)
                .or_else(|_| argument(format!("a set's repeat {} past 65535", s.repeat)))?;
            Ok(InstructionSet {
                repeat,
                tick: s.tick,
                instructions: inst
                    .iter()
                    .map(|i| {
                        let has = |bit: u32| i.fields & bit != 0;
                        if i.fields & !0x6b != 0 {
                            return argument(format!(
                                "instruction fields {:#x}: none of EJ2K_INSTRUCTION_*",
                                i.fields
                            ));
                        }
                        Ok(Instruction {
                            offset: has(EJ2K_INSTRUCTION_OFFSET).then_some((i.x, i.y)),
                            size: has(EJ2K_INSTRUCTION_SIZE).then_some((i.width, i.height)),
                            life: has(EJ2K_INSTRUCTION_LIFE).then_some(Life {
                                ticks: i.life,
                                persist: i.persist != 0,
                                next_use: i.next_use,
                            }),
                            crop: has(EJ2K_INSTRUCTION_CROP).then_some((
                                i.crop_x,
                                i.crop_y,
                                i.crop_width,
                                i.crop_height,
                            )),
                            rotation: has(EJ2K_INSTRUCTION_ROTATION).then_some(Rotation {
                                quarter_turns: i.quarter_turns.min(255) as u8,
                                flip: i.flip != 0,
                            }),
                        })
                    })
                    .collect::<Result<_>>()?,
            })
        })
        .collect()
}

/// Layers from their structures.
///
/// # Safety
/// Each pointer null or valid for its count.
unsafe fn layers(ptr: *const ej2k_jpx_layer, count: usize) -> Result<Vec<JpxLayerParams>> {
    // SAFETY: the caller's contract.
    let list = unsafe { slice(ptr, count, "layers") }?;
    // SAFETY: the caller's contract.
    list.iter().map(|l| unsafe { layer(l) }).collect()
}

/// The engine's parameters from the caller's options.
///
/// # Safety
/// Each pointer null or valid for its count.
unsafe fn params(o: &ej2k_jpx_options) -> Result<JpxParams> {
    // SAFETY: the caller's contract, for every pointer below.
    unsafe {
        let extensions = slice(o.extensions, o.num_extensions, "extensions")?
            .iter()
            .map(|x| {
                let groups = slice(x.groups, x.num_groups, "groups")?
                    .iter()
                    .map(|g| {
                        Ok(JpxGroupParams {
                            layers: layers(g.layers, g.num_layers)?,
                            sets: sets(g.sets, g.num_sets)?,
                        })
                    })
                    .collect::<Result<_>>()?;
                Ok(JpxExtensionParams {
                    repeat: x.repeat,
                    codestreams: x.codestreams,
                    groups,
                    life_start_ms: (x.has_life_start != 0).then_some(x.life_start_ms),
                })
            })
            .collect::<Result<_>>()?;
        let composition = if o.has_composition == 0 {
            None
        } else {
            Some(Composition {
                width: o.width,
                height: o.height,
                loops: u8::try_from(o.loops)
                    .or_else(|_| argument(format!("loops {} past 255", o.loops)))?,
                sets: sets(o.sets, o.num_sets)?,
            })
        };
        Ok(JpxParams {
            color_spaces: slice(o.color_spaces, o.num_color_spaces, "color_spaces")?.to_vec(),
            fragment_size: (o.fragment_size != 0).then_some(o.fragment_size),
            layers: layers(o.layers, o.num_layers)?,
            composition,
            extensions,
            multiple_codestreams: o.multiple_codestreams != 0,
        })
    }
}

/// Fill JPX options with the defaults; `struct_size` is `sizeof(*options)`.
///
/// # Safety
/// `options` is null or valid for writing `struct_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_jpx_options_init(
    options: *mut ej2k_jpx_options,
    struct_size: usize,
) -> ej2k_status {
    // SAFETY: the caller's contract.
    guard(|| unsafe { init_versioned(options, struct_size) })
}

/// Write codestreams into a JPX file with layers, a composition and compositing layer
/// extensions.
///
/// # Safety
/// As `ej2k_write_jpx`; `options` points to its own `struct_size` bytes, and every pointer
/// in it, and in the structures it points to, is null or valid for its count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ej2k_write_jpx_with(
    codestreams: *const *const u8,
    sizes: *const usize,
    count: usize,
    options: *const ej2k_jpx_options,
    out: *mut *mut ej2k_buffer,
) -> ej2k_status {
    guard(|| {
        if out.is_null() {
            return argument("out is null");
        }
        // SAFETY: the caller's contract.
        let options = unsafe { read_versioned(options, "options") }?;
        // SAFETY: the caller's contract.
        let params = unsafe { params(&options) }?;
        // SAFETY: the caller's contract.
        let list = unsafe { codestream_list(codestreams, sizes, count) }?;
        give_buffer(out, jpx_file(&list, &params)?)
    })
}
