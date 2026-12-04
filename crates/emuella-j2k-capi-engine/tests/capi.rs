// SPDX-License-Identifier: Apache-2.0
//! The C API called from Rust, through its extern functions, as a C caller would.

// The extern functions take raw pointers; each call is commented.
#![allow(unsafe_code)]

use std::ffi::CStr;
use std::ptr::{null, null_mut};

use emuella_j2k_capi_engine::*;

fn last_error() -> String {
    // SAFETY: the library returns a NUL-terminated string valid until the next call.
    unsafe { CStr::from_ptr(ej2k_last_error()) }
        .to_string_lossy()
        .into_owned()
}

fn check(status: ej2k_status) {
    assert_eq!(status, EJ2K_OK, "{}", last_error());
}

fn encode_options() -> ej2k_encode_options {
    let mut o = std::mem::MaybeUninit::<ej2k_encode_options>::uninit();
    // SAFETY: room for the structure.
    check(unsafe { ej2k_encode_options_init(o.as_mut_ptr(), size_of::<ej2k_encode_options>()) });
    // SAFETY: initialized above.
    unsafe { o.assume_init() }
}

fn decode_options() -> ej2k_decode_options {
    let mut o = std::mem::MaybeUninit::<ej2k_decode_options>::uninit();
    // SAFETY: room for the structure.
    check(unsafe { ej2k_decode_options_init(o.as_mut_ptr(), size_of::<ej2k_decode_options>()) });
    // SAFETY: initialized above.
    unsafe { o.assume_init() }
}

/// An owned buffer handle.
struct Buffer(*mut ej2k_buffer);

impl Buffer {
    fn bytes(&self) -> &[u8] {
        let (mut data, mut size) = (null(), 0);
        // SAFETY: a live buffer; the bytes live as long as it.
        unsafe {
            check(ej2k_buffer_get(self.0, &mut data, &mut size));
            std::slice::from_raw_parts(data, size)
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: made by the library, freed once.
        unsafe { ej2k_buffer_free(self.0) }
    }
}

/// An owned image handle.
struct Image(*mut ej2k_image);

impl Image {
    fn count(&self) -> u32 {
        let mut n = 0;
        // SAFETY: a live image.
        check(unsafe { ej2k_image_plane_count(self.0, &mut n) });
        n
    }

    fn plane(&self, i: u32) -> (ej2k_plane, Vec<i32>) {
        let mut p = ej2k_plane {
            struct_size: size_of::<ej2k_plane>() as u32,
            ..Default::default()
        };
        // SAFETY: a live image; the samples are width * height long.
        unsafe {
            check(ej2k_image_plane(self.0, i, &mut p));
            let data = std::slice::from_raw_parts(p.data, (p.width * p.height) as usize).to_vec();
            (p, data)
        }
    }

    fn planes(&self) -> Vec<Vec<i32>> {
        (0..self.count()).map(|i| self.plane(i).1).collect()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: made by the library, freed once.
        unsafe { ej2k_image_free(self.0) }
    }
}

fn encode(planes: &[Vec<i32>], precision: u32, o: &ej2k_encode_options) -> Buffer {
    let comps: Vec<ej2k_component> = planes
        .iter()
        .map(|p| ej2k_component {
            samples: p.as_ptr(),
            stride: 0,
            precision,
            is_signed: 0,
            dx: 1,
            dy: 1,
        })
        .collect();
    let mut out = null_mut();
    // SAFETY: the components and options are live locals.
    check(unsafe { ej2k_encode(comps.as_ptr(), comps.len(), o, &mut out) });
    Buffer(out)
}

fn decode(bytes: &[u8], index: u32, o: Option<&ej2k_decode_options>) -> Result<Image, i32> {
    let mut out = null_mut();
    // SAFETY: the bytes and options are live.
    let status = unsafe {
        ej2k_decode_memory(
            bytes.as_ptr(),
            bytes.len(),
            index,
            o.map_or(null(), |o| o as *const _),
            &mut out,
        )
    };
    if status == EJ2K_OK {
        Ok(Image(out))
    } else {
        Err(status)
    }
}

/// A smooth test pattern of `n` components.
fn pattern(w: u32, h: u32, n: usize, max: i32) -> Vec<Vec<i32>> {
    (0..n)
        .map(|c| {
            (0..h)
                .flat_map(|y| {
                    (0..w).map(move |x| (x * 7 + y * 3 + c as u32 * 50) as i32 % (max + 1))
                })
                .collect()
        })
        .collect()
}

fn probe(bytes: &[u8]) -> ej2k_file_info {
    let mut info = ej2k_file_info {
        struct_size: size_of::<ej2k_file_info>() as u32,
        ..Default::default()
    };
    // SAFETY: live locals.
    check(unsafe { ej2k_probe(bytes.as_ptr(), bytes.len(), &mut info) });
    info
}

#[test]
fn version_and_status_names() {
    // SAFETY: static strings.
    let version = unsafe { CStr::from_ptr(ej2k_version()) }.to_str().unwrap();
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    assert_eq!(ej2k_abi_version(), EMUELLA_J2K_ABI_VERSION);
    for (status, name) in [
        (EJ2K_OK, "EJ2K_OK"),
        (EJ2K_ERR_CORRUPT, "EJ2K_ERR_CORRUPT"),
        (EJ2K_ERR_INTERNAL, "EJ2K_ERR_INTERNAL"),
        (99, "(unknown status)"),
    ] {
        // SAFETY: static strings.
        assert_eq!(
            unsafe { CStr::from_ptr(ej2k_status_name(status)) }.to_str(),
            Ok(name)
        );
    }
}

#[test]
fn lossless_round_trip_in_every_format() {
    let planes = pattern(37, 21, 3, 255);
    for (ht, format, kind, brand) in [
        (0, EJ2K_FORMAT_CODESTREAM, EJ2K_KIND_CODESTREAM, [0; 4]),
        (0, EJ2K_FORMAT_JP2, EJ2K_KIND_JP2, *b"jp2 "),
        (1, EJ2K_FORMAT_CODESTREAM, EJ2K_KIND_CODESTREAM, [0; 4]),
        (1, EJ2K_FORMAT_JP2, EJ2K_KIND_JP2, *b"jph "),
    ] {
        let mut o = encode_options();
        (o.width, o.height, o.ht, o.format) = (37, 21, ht, format);
        let file = encode(&planes, 8, &o);
        let info = probe(file.bytes());
        assert_eq!((info.kind, info.count, info.brand), (kind, 1, brand));
        let image = decode(file.bytes(), 0, None).unwrap();
        assert_eq!(image.planes(), planes);
        let (p, _) = image.plane(1);
        assert_eq!(
            (
                p.component,
                p.width,
                p.height,
                p.precision,
                p.is_signed,
                p.dx,
                p.dy
            ),
            (1, 37, 21, 8, 0, 1, 1)
        );
    }
}

#[test]
fn header_without_decoding() {
    let planes = pattern(100, 60, 3, 255);
    let mut o = encode_options();
    (o.width, o.height, o.x0, o.y0) = (100, 60, 3, 5);
    (o.tile_width, o.tile_height) = (32, 32);
    o.format = EJ2K_FORMAT_JP2;
    let file = encode(&planes, 8, &o);
    let mut cs = null_mut();
    // SAFETY: live locals.
    check(unsafe { ej2k_open(file.bytes().as_ptr(), file.bytes().len(), 0, 0, &mut cs) });
    let mut info = ej2k_image_info {
        struct_size: size_of::<ej2k_image_info>() as u32,
        ..Default::default()
    };
    let mut comp = ej2k_component_info {
        struct_size: size_of::<ej2k_component_info>() as u32,
        ..Default::default()
    };
    let (mut data, mut size) = (null(), 0);
    // SAFETY: a live codestream and locals.
    unsafe {
        check(ej2k_codestream_info(cs, &mut info));
        check(ej2k_codestream_component(cs, 2, &mut comp));
        assert_eq!(
            ej2k_codestream_component(cs, 3, &mut comp),
            EJ2K_ERR_REQUEST
        );
        check(ej2k_codestream_bytes(cs, &mut data, &mut size));
        assert_eq!(std::slice::from_raw_parts(data, 2), &[0xff, 0x4f]);
        ej2k_codestream_free(cs);
    }
    assert_eq!(info.struct_size as usize, size_of::<ej2k_image_info>());
    assert_eq!((info.x0, info.y0, info.x1, info.y1), (3, 5, 103, 65));
    assert_eq!((info.tile_width, info.tile_height), (32, 32));
    assert_eq!(
        (info.tiles_across, info.tiles_down, info.num_components),
        (4, 3, 3)
    );
    assert_eq!(
        (info.has_jp2_header, info.has_color_space, info.color_space),
        (1, 1, 16)
    );
    assert_eq!(
        (
            comp.precision,
            comp.is_signed,
            comp.dx,
            comp.dy,
            comp.width,
            comp.height
        ),
        (8, 0, 1, 1, 100, 60)
    );
}

#[test]
fn reduce_area_components_layers_threads() {
    let planes = pattern(64, 48, 3, 4095);
    let mut o = encode_options();
    (o.width, o.height, o.reversible) = (64, 48, 0);
    let rates = [0.5, 2.0, f64::INFINITY];
    (o.layer_rates, o.num_layer_rates) = (rates.as_ptr(), rates.len());
    (o.tile_width, o.tile_height) = (32, 32);
    let file = encode(&planes, 12, &o);

    let mut d = decode_options();
    d.reduce = 1;
    let image = decode(file.bytes(), 0, Some(&d)).unwrap();
    assert_eq!((image.plane(0).0.width, image.plane(0).0.height), (32, 24));

    let mut d = decode_options();
    (d.use_area, d.area_x0, d.area_y0, d.area_x1, d.area_y1) = (1, 10, 20, 30, 25);
    let components = [2_u32, 0];
    (d.components, d.num_components) = (components.as_ptr(), 2);
    let image = decode(file.bytes(), 0, Some(&d)).unwrap();
    assert_eq!(image.count(), 2);
    let (p, _) = image.plane(0);
    assert_eq!(
        (p.component, p.x0, p.y0, p.width, p.height),
        (2, 10, 20, 20, 5)
    );

    let all = decode(file.bytes(), 0, None).unwrap().planes();
    let mut d = decode_options();
    d.layers = 1;
    let first = decode(file.bytes(), 0, Some(&d)).unwrap().planes();
    assert_ne!(first, all);
    d.layers = 0;
    d.threads = 4;
    assert_eq!(decode(file.bytes(), 0, Some(&d)).unwrap().planes(), all);
}

#[test]
fn strides_subsampling_and_signed_samples() {
    // A 5 by 3 component in rows 8 apart, and a signed one subsampled by 2 across.
    let (w, h) = (5_usize, 3_usize);
    let wide: Vec<i32> = (0..8 * h as i32).map(|v| v * 3 % 251).collect();
    let half: Vec<i32> = (0..3 * h as i32).map(|v| v * 37 % 200 - 100).collect();
    let comps = [
        ej2k_component {
            samples: wide.as_ptr(),
            stride: 8,
            precision: 8,
            is_signed: 0,
            dx: 1,
            dy: 1,
        },
        ej2k_component {
            samples: half.as_ptr(),
            stride: 0,
            precision: 8,
            is_signed: 1,
            dx: 2,
            dy: 0,
        },
    ];
    let mut o = encode_options();
    (o.width, o.height, o.mct) = (w as u32, h as u32, 0);
    let mut out = null_mut();
    // SAFETY: live locals.
    check(unsafe { ej2k_encode(comps.as_ptr(), 2, &o, &mut out) });
    let file = Buffer(out);
    let image = decode(file.bytes(), 0, None).unwrap();
    let (p0, d0) = image.plane(0);
    let expected: Vec<i32> = (0..h)
        .flat_map(|y| wide[y * 8..y * 8 + w].to_vec())
        .collect();
    assert_eq!((p0.width, d0), (5, expected));
    let (p1, d1) = image.plane(1);
    assert_eq!(
        (p1.width, p1.height, p1.is_signed, p1.dx, p1.dy),
        (3, 3, 1, 2, 1)
    );
    assert_eq!(d1, half);
    let mut dst = [0_u8; 64];
    // SAFETY: a live image and a local buffer.
    let status =
        unsafe { ej2k_image_interleave(image.0, 1, 0, dst.as_mut_ptr().cast(), dst.len(), 0) };
    assert_eq!(status, EJ2K_ERR_REQUEST);

    // Too short a stride.
    o.width = 9;
    // SAFETY: live locals.
    assert_eq!(
        unsafe { ej2k_encode(comps.as_ptr(), 1, &o, &mut out) },
        EJ2K_ERR_ARGUMENT
    );
}

#[test]
fn interleaved_output() {
    let planes = vec![vec![0, 4095, 2048, 1], vec![10, 20, 30, 40]];
    let mut o = encode_options();
    (o.width, o.height) = (2, 2);
    let file = encode(&planes, 12, &o);
    let image = decode(file.bytes(), 0, None).unwrap();
    // Rows of four bytes, seven apart.
    let mut eight = [0_u8; 11];
    // SAFETY: a live image and a local buffer of 11 bytes.
    check(unsafe { ej2k_image_interleave(image.0, 1, 0, eight.as_mut_ptr().cast(), 11, 7) });
    let scale = |v: u64| ((v * 255 + 2047) / 4095) as u8;
    assert_eq!(&eight[..4], &[0, scale(10), 255, scale(20)]);
    assert_eq!(
        &eight[7..11],
        &[scale(2048), scale(30), scale(1), scale(40)]
    );
    let mut sixteen = [0_u16; 8];
    // SAFETY: as above.
    check(unsafe {
        ej2k_image_interleave(
            image.0,
            2,
            EJ2K_INTERLEAVE_CLAMP,
            sixteen.as_mut_ptr().cast(),
            16,
            0,
        )
    });
    assert_eq!(sixteen, [0, 10, 4095, 20, 2048, 30, 1, 40]);
    // A buffer one byte short.
    // SAFETY: as above.
    let status =
        unsafe { ej2k_image_interleave(image.0, 2, 0, sixteen.as_mut_ptr().cast(), 15, 0) };
    assert_eq!(status, EJ2K_ERR_ARGUMENT);
    assert!(last_error().contains("needed"), "{}", last_error());
}

#[test]
fn failures_report_a_status_and_a_message() {
    let mut image = null_mut();
    // SAFETY: deliberately null and wrong arguments, each checked by the library.
    unsafe {
        assert_eq!(
            ej2k_decode_memory(null(), 10, 0, null(), &mut image),
            EJ2K_ERR_ARGUMENT
        );
        assert!(last_error().contains("null"));
        let junk = [1_u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            ej2k_decode_memory(junk.as_ptr(), junk.len(), 0, null(), &mut image),
            EJ2K_ERR_CORRUPT
        );
        assert!(!last_error().is_empty());
        // A success clears the message.
        let mut stop = null_mut();
        check(ej2k_stop_new(&mut stop));
        assert_eq!(last_error(), "");
        ej2k_stop_free(stop);
        ej2k_image_free(null_mut());
        ej2k_buffer_free(null_mut());
        ej2k_codestream_free(null_mut());
        ej2k_stop_free(null_mut());
    }
    let mut o = encode_options();
    (o.width, o.height) = (8, 8);
    let file = encode(&pattern(8, 8, 1, 255), 8, &o);
    let bytes = file.bytes();
    // SAFETY: as above.
    unsafe {
        assert_eq!(
            ej2k_decode_memory(bytes.as_ptr(), bytes.len() / 2, 0, null(), &mut image),
            EJ2K_ERR_TRUNCATED
        );
        assert_eq!(
            ej2k_decode_memory(bytes.as_ptr(), bytes.len(), 1, null(), &mut image),
            EJ2K_ERR_REQUEST
        );
        let mut cs = null_mut();
        assert_eq!(
            ej2k_open(
                bytes.as_ptr(),
                bytes.len(),
                0,
                EJ2K_OPEN_SECOND_FIELD,
                &mut cs
            ),
            EJ2K_ERR_REQUEST
        );
        assert_eq!(
            ej2k_open(bytes.as_ptr(), bytes.len(), 0, 0x80, &mut cs),
            EJ2K_ERR_ARGUMENT
        );
    }
    // Options: too small a struct_size, a larger one with unknown fields set or clear.
    let mut d = decode_options();
    d.struct_size = 8;
    assert_eq!(decode(bytes, 0, Some(&d)).err(), Some(EJ2K_ERR_ARGUMENT));
    #[repr(C)]
    struct Newer {
        options: ej2k_decode_options,
        extra: u64,
    }
    let mut newer = Newer {
        options: decode_options(),
        extra: 0,
    };
    newer.options.struct_size = size_of::<Newer>() as u32;
    assert!(decode(bytes, 0, Some(&newer.options)).is_ok());
    newer.extra = 1;
    assert_eq!(
        decode(bytes, 0, Some(&newer.options)).err(),
        Some(EJ2K_ERR_ARGUMENT)
    );
    // Encode options out of range.
    let mut o = encode_options();
    (o.width, o.height, o.progression) = (8, 8, 9);
    let samples = [0_i32; 64];
    let comp = ej2k_component {
        samples: samples.as_ptr(),
        stride: 0,
        precision: 8,
        is_signed: 0,
        dx: 1,
        dy: 1,
    };
    let mut out = null_mut();
    // SAFETY: live locals.
    unsafe {
        assert_eq!(ej2k_encode(&comp, 1, &o, &mut out), EJ2K_ERR_ARGUMENT);
        o.progression = EJ2K_PROGRESSION_CPRL;
        o.levels = 40;
        assert_eq!(ej2k_encode(&comp, 1, &o, &mut out), EJ2K_ERR_REQUEST);
    }
}

#[test]
fn stop_flag_and_sample_limit() {
    let mut o = encode_options();
    (o.width, o.height) = (64, 64);
    let file = encode(&pattern(64, 64, 1, 255), 8, &o);
    let mut stop = null_mut();
    // SAFETY: live locals; the flag outlives the decode.
    unsafe {
        check(ej2k_stop_new(&mut stop));
        check(ej2k_stop_raise(stop));
    }
    let mut d = decode_options();
    d.stop = stop;
    assert_eq!(
        decode(file.bytes(), 0, Some(&d)).err(),
        Some(EJ2K_ERR_STOPPED)
    );
    // SAFETY: as above.
    unsafe { check(ej2k_stop_reset(stop)) };
    assert!(decode(file.bytes(), 0, Some(&d)).is_ok());
    // SAFETY: no decode uses it now.
    unsafe { ej2k_stop_free(stop) };
    let mut d = decode_options();
    d.max_samples = 100;
    assert_eq!(
        decode(file.bytes(), 0, Some(&d)).err(),
        Some(EJ2K_ERR_LIMIT)
    );
}

fn pointers(list: &[&Buffer]) -> (Vec<*const u8>, Vec<usize>) {
    list.iter()
        .map(|b| (b.bytes().as_ptr(), b.bytes().len()))
        .unzip()
}

#[test]
fn motion_jpeg_2000_and_jpx() {
    let frames: Vec<Vec<Vec<i32>>> = (0..3).map(|f| pattern(16, 8, 3, 200 + f)).collect();
    let mut o = encode_options();
    (o.width, o.height) = (16, 8);
    let streams: Vec<Buffer> = frames.iter().map(|f| encode(f, 8, &o)).collect();
    let (ptrs, sizes) = pointers(&streams.iter().collect::<Vec<_>>());

    let mut out = null_mut();
    // SAFETY: live locals.
    check(unsafe { ej2k_write_mj2(ptrs.as_ptr(), sizes.as_ptr(), 3, 30, 2, &mut out) });
    let movie = Buffer(out);
    let info = probe(movie.bytes());
    assert_eq!(
        (
            info.kind,
            info.count,
            info.mj2_width,
            info.mj2_height,
            info.mj2_timescale
        ),
        (EJ2K_KIND_MJ2, 3, 16, 8, 30)
    );
    let mut frame = ej2k_frame_info {
        struct_size: size_of::<ej2k_frame_info>() as u32,
        ..Default::default()
    };
    // SAFETY: live locals.
    check(unsafe {
        ej2k_mj2_frame_info(movie.bytes().as_ptr(), movie.bytes().len(), 2, &mut frame)
    });
    assert_eq!(
        (frame.time, frame.duration, frame.has_second_field),
        (4, 2, 0)
    );
    for (f, planes) in frames.iter().enumerate() {
        let image = decode(movie.bytes(), f as u32, None).unwrap();
        assert_eq!(&image.planes(), planes);
    }
    assert_eq!(decode(movie.bytes(), 3, None).err(), Some(EJ2K_ERR_REQUEST));

    let spaces = [16_u32, 18];
    for fragment in [0, 100] {
        // SAFETY: live locals.
        check(unsafe {
            ej2k_write_jpx(
                ptrs.as_ptr(),
                sizes.as_ptr(),
                3,
                spaces.as_ptr(),
                2,
                fragment,
                &mut out,
            )
        });
        let file = Buffer(out);
        let info = probe(file.bytes());
        assert_eq!(
            (info.kind, info.count, &info.brand),
            (EJ2K_KIND_JPX, 3, b"jpx ")
        );
        for (f, planes) in frames.iter().enumerate() {
            let image = decode(file.bytes(), f as u32, None).unwrap();
            assert_eq!(&image.planes(), planes);
        }
    }
}

/// `ej2k_write_jpx_with`: layers with pixel formats and opacity, a composition, and a
/// compositing layer extensions box in a multiple codestream box, read back by the engine.
#[test]
fn jpx_files_with_layers_composition_and_extensions() {
    let streams: Vec<Buffer> = (0..5)
        .map(|k| {
            let mut o = encode_options();
            (o.width, o.height) = (8, 8);
            encode(&[vec![k * 3; 64]], 8, &o)
        })
        .collect();
    let ptrs: Vec<*const u8> = streams.iter().map(|b| b.bytes().as_ptr()).collect();
    let sizes: Vec<usize> = streams.iter().map(|b| b.bytes().len()).collect();
    let reg = |codestream: u16| ej2k_jpx_registration {
        codestream,
        xr: 1,
        yr: 1,
        xo: 0,
        yo: 0,
    };
    let layer = |r: &ej2k_jpx_registration| ej2k_jpx_layer {
        codestreams: r,
        num_codestreams: 1,
        grid_x: 1,
        grid_y: 1,
        opacity: EJ2K_OPACITY_NONE,
        chroma_key: null(),
        num_chroma_key: 0,
        channel_definitions: null(),
        num_channel_definitions: 0,
        has_colour_params: 0,
        primaries: 0,
        transfer: 0,
        matrix: 0,
        full_range: 0,
        pixel_formats: null(),
        num_pixel_formats: 0,
    };
    let life = |ticks: u32, persist: u32| ej2k_jpx_instruction {
        fields: EJ2K_INSTRUCTION_LIFE,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        life: ticks,
        persist,
        next_use: 0,
        crop_x: 0,
        crop_y: 0,
        crop_width: 0,
        crop_height: 0,
        quarter_turns: 0,
        flip: 0,
    };
    let regs = [reg(0), reg(1), reg(2)];
    let formats = [0x3004_u16];
    let mut top = layer(&regs[0]);
    top.pixel_formats = formats.as_ptr();
    top.num_pixel_formats = 1;
    let top_inst = [life(1, 1)];
    let top_set = ej2k_jpx_set {
        repeat: 0,
        tick: 10,
        instructions: top_inst.as_ptr(),
        num_instructions: 1,
    };
    let thread_inst = [life(2, 0)];
    let thread_set = ej2k_jpx_set {
        repeat: 65_535,
        tick: 10,
        instructions: thread_inst.as_ptr(),
        num_instructions: 1,
    };
    let group_layers = [layer(&regs[1]), layer(&regs[2])];
    let groups = [
        ej2k_jpx_group {
            layers: &group_layers[0],
            num_layers: 1,
            sets: &thread_set,
            num_sets: 1,
        },
        ej2k_jpx_group {
            layers: &group_layers[1],
            num_layers: 1,
            sets: null(),
            num_sets: 0,
        },
    ];
    let extension = ej2k_jpx_extension {
        repeat: 2,
        codestreams: 2,
        groups: groups.as_ptr(),
        num_groups: 2,
        has_life_start: 1,
        life_start_ms: 10,
    };
    let mut o = ej2k_jpx_options::default();
    // SAFETY: a live local of its own size.
    check(unsafe { ej2k_jpx_options_init(&mut o, size_of::<ej2k_jpx_options>()) });
    o.layers = &top;
    o.num_layers = 1;
    o.has_composition = 1;
    (o.width, o.height) = (8, 8);
    o.sets = &top_set;
    o.num_sets = 1;
    o.extensions = &extension;
    o.num_extensions = 1;
    o.multiple_codestreams = 1;
    let mut out = null_mut();
    // SAFETY: live locals, each pointer valid for its count.
    check(unsafe { ej2k_write_jpx_with(ptrs.as_ptr(), sizes.as_ptr(), 5, &o, &mut out) });
    let file = Buffer(out);
    let scene = emuella_j2k_engine::jpx_scene(file.bytes()).unwrap();
    assert_eq!(scene.layers.len(), 5);
    assert_eq!(scene.extensions[0].threads[0].layers, vec![1, 3]);
    assert_eq!(
        scene.layers[0].pixel_formats,
        vec![(
            0,
            emuella_j2k_engine::PixelFormat::Fixed { fraction_bits: 4 }
        )]
    );
    assert!(file.bytes().windows(4).any(|w| w == b"j2cx"));
    // A bad opacity is refused.
    let bad = ej2k_jpx_layer { opacity: 9, ..top };
    o.layers = &bad;
    // SAFETY: as above.
    let status = unsafe { ej2k_write_jpx_with(ptrs.as_ptr(), sizes.as_ptr(), 5, &o, &mut out) };
    assert_eq!(status, EJ2K_ERR_ARGUMENT);
}

/// Every fixture of the engine's tests decodes through the C API to the engine's samples.
#[test]
fn mj2_fields_are_woven() {
    // A frame of 12x7: its top field 4 rows, its bottom 3, the bottom stored first.
    let frame = pattern(12, 7, 1, 255).remove(0);
    let rows = |parity: usize| -> Vec<i32> {
        frame
            .chunks(12)
            .skip(parity)
            .step_by(2)
            .flatten()
            .copied()
            .collect()
    };
    let mut o = encode_options();
    (o.width, o.height) = (12, 3);
    let bottom = encode(&[rows(1)], 8, &o);
    o.height = 4;
    let top = encode(&[rows(0)], 8, &o);
    let (first, first_sizes) = pointers(&[&bottom]);
    let (second, second_sizes) = pointers(&[&top]);
    let mut out = null_mut();
    // SAFETY: live locals.
    check(unsafe {
        ej2k_write_mj2_fields(
            first.as_ptr(),
            first_sizes.as_ptr(),
            second.as_ptr(),
            second_sizes.as_ptr(),
            1,
            25,
            1,
            0,
            &mut out,
        )
    });
    let movie = Buffer(out);
    let info = probe(movie.bytes());
    assert_eq!(
        (
            info.mj2_height,
            info.mj2_field_count,
            info.mj2_field_order,
            info.mj2_track_count
        ),
        (7, 2, 6, 1)
    );
    assert_eq!(
        decode(movie.bytes(), 0, None).unwrap().planes(),
        vec![frame.clone()]
    );
    for (flag, want) in [
        (EJ2K_OPEN_FIRST_FIELD, rows(1)),
        (EJ2K_OPEN_SECOND_FIELD, rows(0)),
    ] {
        let mut cs = null_mut();
        let mut image = null_mut();
        let d = decode_options();
        // SAFETY: live locals; the handles are freed once.
        unsafe {
            check(ej2k_open(
                movie.bytes().as_ptr(),
                movie.bytes().len(),
                0,
                flag,
                &mut cs,
            ));
            check(ej2k_decode(cs, &d, &mut image));
            ej2k_codestream_free(cs);
        }
        assert_eq!(Image(image).planes(), vec![want]);
    }
    // An area of a woven frame is refused.
    let mut d = decode_options();
    (d.use_area, d.area_x1, d.area_y1) = (1, 4, 4);
    assert_eq!(
        decode(movie.bytes(), 0, Some(&d)).err(),
        Some(EJ2K_ERR_REQUEST)
    );
    // The structure as it was before its MJ2 fields were appended still serves.
    let mut old = ej2k_file_info {
        struct_size: 7 * 4,
        ..Default::default()
    };
    // SAFETY: live locals; 28 bytes writable.
    check(unsafe { ej2k_probe(movie.bytes().as_ptr(), movie.bytes().len(), &mut old) });
    assert_eq!((old.struct_size, old.mj2_field_count), (28, 0));
}

#[test]
fn engine_fixtures_agree() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../emuella-j2k-engine/tests/data");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("j2k" | "j2c")
        ) {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let cs = emuella_j2k_engine::parse(&bytes).unwrap();
        let want = emuella_j2k_engine::decode(&cs, &Default::default()).unwrap();
        let image = decode(&bytes, 0, None).unwrap();
        let got = image.planes();
        assert_eq!(got.len(), want.len(), "{}", path.display());
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(g, &w.data, "{}", path.display());
        }
        seen += 1;
    }
    assert!(seen > 20, "{seen} fixtures");
}

/// The channel definitions a JP2 file's header holds.
fn channel_definitions(file: &[u8]) -> Vec<(u16, u16, u16)> {
    let (_, info) = emuella_j2k_engine::codestream_of(file).unwrap();
    info.unwrap().channel_definitions
}

#[test]
fn alpha_is_defined_as_asked() {
    let planes = pattern(9, 7, 4, 255);
    let mut o = encode_options();
    (o.width, o.height, o.format) = (9, 7, EJ2K_FORMAT_JP2);
    let straight = vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)];
    assert_eq!(
        channel_definitions(encode(&planes, 8, &o).bytes()),
        straight
    );
    o.alpha = EJ2K_ALPHA_STRAIGHT;
    assert_eq!(
        channel_definitions(encode(&planes, 8, &o).bytes()),
        straight
    );
    o.alpha = EJ2K_ALPHA_PREMULTIPLIED;
    let mut premultiplied = straight.clone();
    premultiplied[3].1 = 2;
    assert_eq!(
        channel_definitions(encode(&planes, 8, &o).bytes()),
        premultiplied
    );
    o.alpha = EJ2K_ALPHA_NONE;
    assert!(channel_definitions(encode(&planes, 8, &o).bytes()).is_empty());

    // Straight alpha of three components, or an unknown kind, is refused.
    let three = pattern(9, 7, 3, 255);
    let comps: Vec<ej2k_component> = three
        .iter()
        .map(|p| ej2k_component {
            samples: p.as_ptr(),
            stride: 0,
            precision: 8,
            is_signed: 0,
            dx: 1,
            dy: 1,
        })
        .collect();
    for alpha in [EJ2K_ALPHA_STRAIGHT, 7] {
        o.alpha = alpha;
        let mut out = null_mut();
        // SAFETY: live locals.
        let status = unsafe { ej2k_encode(comps.as_ptr(), comps.len(), &o, &mut out) };
        assert_ne!(status, EJ2K_OK);
    }

    // A caller built before `alpha` was appended passes the smaller size and gets the default.
    o.alpha = EJ2K_ALPHA_NONE;
    o.struct_size = std::mem::offset_of!(ej2k_encode_options, alpha) as u32;
    assert_eq!(
        channel_definitions(encode(&planes, 8, &o).bytes()),
        straight
    );
}

#[test]
fn plt_is_written_when_asked() {
    let planes = pattern(40, 30, 3, 255);
    let mut o = encode_options();
    (o.width, o.height) = (40, 30);
    let has_plt = |bytes: &[u8]| bytes.windows(2).any(|w| w == [0xff, 0x58]);
    assert!(!has_plt(encode(&planes, 8, &o).bytes()));
    o.plt = 1;
    let with = encode(&planes, 8, &o);
    assert!(has_plt(with.bytes()));
    assert_eq!(decode(with.bytes(), 0, None).unwrap().planes(), planes);
    // A caller built before `plt` was appended passes the smaller size and gets none.
    o.struct_size = std::mem::offset_of!(ej2k_encode_options, plt) as u32;
    assert!(!has_plt(encode(&planes, 8, &o).bytes()));
}

#[test]
fn colour_spaces_are_named_when_asked() {
    let planes = pattern(9, 7, 4, 255);
    let mut o = encode_options();
    (o.width, o.height, o.format) = (9, 7, EJ2K_FORMAT_JP2);
    let named = |o: &ej2k_encode_options| {
        let (_, info) = emuella_j2k_engine::codestream_of(encode(&planes, 8, o).bytes()).unwrap();
        let info = info.unwrap();
        (info.color_space, info.channel_definitions.len())
    };
    // RGBA by default; CMYK of four colours when asked.
    assert_eq!(named(&o), (Some(16), 4));
    o.color_space = 12;
    assert_eq!(named(&o), (Some(12), 0));
    // A space a JP2 file cannot name is refused.
    o.color_space = 14;
    let comps: Vec<ej2k_component> = planes
        .iter()
        .map(|p| ej2k_component {
            samples: p.as_ptr(),
            stride: 0,
            precision: 8,
            is_signed: 0,
            dx: 1,
            dy: 1,
        })
        .collect();
    let mut out = null_mut();
    // SAFETY: live locals.
    let status = unsafe { ej2k_encode(comps.as_ptr(), comps.len(), &o, &mut out) };
    assert_ne!(status, EJ2K_OK);
    // A caller built before `color_space` was appended gets the default.
    o.color_space = 12;
    o.struct_size = std::mem::offset_of!(ej2k_encode_options, color_space) as u32;
    assert_eq!(named(&o), (Some(16), 4));
}

#[test]
fn cinema_profiles_are_written_when_asked() {
    let planes = pattern(2048, 8, 3, 4095);
    let mut o = encode_options();
    (o.width, o.height) = (2048, 8);
    for (cinema, rsiz) in [(EJ2K_CINEMA_2K_24, 3), (EJ2K_CINEMA_2K_48, 3)] {
        o.cinema = cinema;
        let cs = encode(&planes, 12, &o);
        let bytes = cs.bytes();
        assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), rsiz);
        // Three tile-parts, one a component.
        assert_eq!(bytes.windows(2).filter(|w| *w == [0xff, 0x90]).count(), 3);
    }
    // 8-bit samples, a lossless request and an unknown profile are refused.
    let comps = |planes: &[Vec<i32>], precision: u32| -> Vec<ej2k_component> {
        planes
            .iter()
            .map(|p| ej2k_component {
                samples: p.as_ptr(),
                stride: 0,
                precision,
                is_signed: 0,
                dx: 1,
                dy: 1,
            })
            .collect()
    };
    let eight = pattern(2048, 8, 3, 255);
    for (cinema, planes, precision) in [(EJ2K_CINEMA_2K_24, &eight, 8), (9, &planes, 12)] {
        o.cinema = cinema;
        let c = comps(planes, precision);
        let mut out = null_mut();
        // SAFETY: live locals.
        let status = unsafe { ej2k_encode(c.as_ptr(), c.len(), &o, &mut out) };
        assert_ne!(status, EJ2K_OK);
    }
}

/// The Part 2 options: lossless round trips of signed 12-bit samples through each, the
/// array transform, refusals, and an older caller's options without them.
#[test]
fn part2_options_are_written_when_asked() {
    let (w, h) = (33_u32, 27_u32);
    let samples: Vec<i32> = (0..w * h)
        .map(|i| (i.wrapping_mul(2654435761) >> 20) as i32 % 4096 - 2048)
        .collect();
    let comp = ej2k_component {
        samples: samples.as_ptr(),
        stride: 0,
        precision: 12,
        is_signed: 1,
        dx: 1,
        dy: 1,
    };
    let err = |r: Result<Buffer, String>| r.err().unwrap_or_default();
    let run = |o: &ej2k_encode_options| -> Result<Buffer, String> {
        let mut out = null_mut();
        // SAFETY: the component, its samples and the options are live locals.
        let status = unsafe { ej2k_encode(&comp, 1, o, &mut out) };
        if status == EJ2K_OK {
            Ok(Buffer(out))
        } else {
            Err(last_error())
        }
    };
    let base = || {
        let mut o = encode_options();
        (o.width, o.height) = (w, h);
        o
    };
    let decomposition = [1_u8, 2, 3];
    let (most, splits) = ([3_u8, 1], [3_u8, 2, 0, 3, 0, 0, 2, 0, 3]);
    let mut cases = Vec::new();
    let mut o = base();
    o.decomposition = decomposition.as_ptr();
    o.num_decomposition = decomposition.len();
    o.kernel = EJ2K_KERNEL_REV53;
    cases.push(o);
    let mut o = base();
    o.sub_levels_most = most.as_ptr();
    o.num_sub_levels_most = most.len();
    o.sub_levels_splits = splits.as_ptr();
    o.num_sub_levels_splits = splits.len();
    cases.push(o);
    let mut o = base();
    o.nlt = EJ2K_NLT_BINARY_COMPLEMENT;
    o.code_block_style = 0x01;
    o.bypass_extension = 2;
    cases.push(o);
    let offsets = [-100_i32];
    let mut o = base();
    o.dc_offsets = offsets.as_ptr();
    o.num_dc_offsets = offsets.len();
    cases.push(o);
    for o in &cases {
        let coded = run(o).unwrap();
        assert_eq!(
            decode(coded.bytes(), 0, None).unwrap().planes(),
            vec![samples.clone()]
        );
    }
    // The NLT and the bypass extension are written: NLT, and Rsiz's Part 2 bit.
    let coded = run(&cases[2]).unwrap();
    assert!(coded.bytes().windows(2).any(|m| m == [0xff, 0x76]));
    assert_ne!(coded.bytes()[6] & 0x80, 0);
    // An older caller's options end at cinema: none of these apply.
    let mut old = cases[2];
    old.struct_size = std::mem::offset_of!(ej2k_encode_options, decomposition) as u32;
    let coded = run(&old).unwrap();
    assert!(!coded.bytes().windows(2).any(|m| m == [0xff, 0x76]));
    // Refusals: unknown kernel or NLT, an extension without bypass, splits without most.
    let mut bad = base();
    bad.kernel = 9;
    assert!(err(run(&bad)).contains("EJ2K_KERNEL_"));
    let mut bad = base();
    bad.nlt = 9;
    assert!(err(run(&bad)).contains("EJ2K_NLT_"));
    let mut bad = base();
    bad.bypass_extension = 1;
    assert!(run(&bad).is_err());
    let mut bad = base();
    bad.sub_levels_splits = splits.as_ptr();
    bad.num_sub_levels_splits = splits.len();
    assert!(err(run(&bad)).contains("sub_levels_most"));

    // The array transform, irreversible: three components, offsets by default.
    let planes = pattern(32, 24, 3, 255);
    let matrix = [1.0_f32, 0.0, 0.0, 0.25, 1.0, 0.0, 0.0, 0.0, 1.0];
    let mut o = encode_options();
    (o.width, o.height) = (32, 24);
    o.reversible = 0;
    o.mct = 0;
    o.step = 1.0 / 1024.0;
    o.array_mct = matrix.as_ptr();
    o.num_array_mct = matrix.len();
    let coded = encode(&planes, 8, &o);
    assert!(coded.bytes().windows(2).any(|m| m == [0xff, 0x74]));
    let back = decode(coded.bytes(), 0, None).unwrap().planes();
    for (b, p) in back.iter().zip(&planes) {
        assert!(b.iter().zip(p).all(|(x, y)| (x - y).abs() <= 3));
    }
    // The dead-zone adjustment, written as quantization style 4 and Rsiz 0x8002.
    o.array_mct = std::ptr::null();
    o.num_array_mct = 0;
    o.dead_zone = -0.25;
    let coded = encode(&planes, 8, &o);
    assert_eq!(coded.bytes()[6..8], [0x80, 0x02]);
    let back = decode(coded.bytes(), 0, None).unwrap().planes();
    for (b, p) in back.iter().zip(&planes) {
        assert!(b.iter().zip(p).all(|(x, y)| (x - y).abs() <= 4));
    }
    // Refused with a lossless coding.
    o.reversible = 1;
    assert!(run(&o).is_err());
    // Trellis coded quantization: style 10 and Rsiz 0x8004.
    o.reversible = 0;
    o.dead_zone = 0.0;
    o.tcq = 1;
    let coded = encode(&planes, 8, &o);
    assert_eq!(coded.bytes()[6..8], [0x80, 0x04]);
    let back = decode(coded.bytes(), 0, None).unwrap().planes();
    for (b, p) in back.iter().zip(&planes) {
        assert!(b.iter().zip(p).all(|(x, y)| (x - y).abs() <= 4));
    }
    // Gamma- and table-style NLTs, lossless: within the curves' rounding.
    let mut o = encode_options();
    (o.width, o.height) = (32, 24);
    let gamma = [0.45, 4.5, 0.081, 1.099, 0.099];
    let table = [0.0, 1.0, 0.0, 0.5, 0.75, 1.0];
    for (kind, params, within) in [
        (EJ2K_NLT_GAMMA, &gamma[..], 2),
        (EJ2K_NLT_TABLE, &table[..], 1),
    ] {
        o.nlt = kind;
        o.nlt_params = params.as_ptr();
        o.num_nlt_params = params.len();
        let coded = encode(&planes, 8, &o);
        assert!(coded.bytes().windows(2).any(|m| m == [0xff, 0x76]));
        let back = decode(coded.bytes(), 0, None).unwrap().planes();
        for (b, p) in back.iter().zip(&planes) {
            assert!(b.iter().zip(p).all(|(x, y)| (x - y).abs() <= within));
        }
    }
    o.num_nlt_params = 4;
    o.nlt = EJ2K_NLT_GAMMA;
    assert!(err(run(&o)).contains("nlt_params"));
}
