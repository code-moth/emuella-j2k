// SPDX-License-Identifier: Apache-2.0
//! The fuzz targets' bodies, shared by the libFuzzer targets and the stable smoke run. Each
//! takes any bytes; a panic, an abort or a hang is a finding, an error is not.

use emuella_j2k_engine::icc::{
    Bpc, IccOptions, IccOutput, IccProfile, IccTransform, Intent, apply_icc,
};
use emuella_j2k_engine::{
    ArrayMct, ChannelDefinitions, DecodeParams, EncodeComponent, EncodeParams, Jp2Boxes, JpxParams,
    Kernel, Mj2Movie, Mj2Sample, NonLinearity, PackedHeaders, Plane, Progression,
    ProgressionChange, RenderOptions, Roi, TileParts, apply_jp2, codestream_of, decode, encode,
    jpx, jpx_file, jpx_scene, mj2_frames, mj2_movie, mj2_track_frames, mj2_track_samples,
    mj2_tracks, parse, weave_fields,
};

/// The most samples a decode may deliver, so a hostile size is refused, not allocated.
const MOST: u64 = 1 << 22;

/// Bytes read one at a time, zero once spent.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn byte(&mut self) -> u8 {
        let (first, rest) = self.0.split_first().map_or((0, &[][..]), |(f, r)| (*f, r));
        self.0 = rest;
        first
    }

    fn below(&mut self, n: u32) -> u32 {
        u32::from(u16::from_le_bytes([self.byte(), self.byte()])) % n.max(1)
    }
}

/// An ISO media file's tracks read, and the first few copied into a movie of their own,
/// which reads back with the same samples.
fn mj2_rewritten(data: &[u8], movie: &Mj2Movie) {
    let mut copies = Vec::new();
    for t in movie.tracks.iter().take(4) {
        let _ = mj2_track_frames(data, t.index);
        let Ok(samples) = mj2_track_samples(data, t.index) else {
            continue;
        };
        // Samples may overlap: copy no more than a megabyte's worth.
        let bytes: usize = samples.samples.iter().map(|s| s.data.len()).sum();
        if bytes <= 1 << 20 && !samples.samples.is_empty() {
            copies.push(samples);
        }
    }
    if copies.is_empty() {
        return;
    }
    let Ok(again) = mj2_movie(&[], &copies) else {
        return;
    };
    let back = mj2_tracks(&again).expect("a movie written reads back");
    assert_eq!(back.tracks.len(), copies.len());
    for (i, c) in copies.iter().enumerate() {
        let read = mj2_track_samples(&again, i).expect("a track written reads back");
        let joined = |s: &[Mj2Sample<'_>]| -> Vec<u8> {
            s.iter().flat_map(|x| x.data.iter().copied()).collect()
        };
        assert_eq!(joined(&read.samples), joined(&c.samples));
        assert_eq!(read.description, c.description);
    }
}

/// A file or codestream decoded whole, then its JP2 boxes applied.
pub fn engine_decode(data: &[u8]) {
    let params = DecodeParams {
        max_samples: Some(MOST),
        ..DecodeParams::default()
    };
    // A Motion JPEG 2000 (or ISO media) file: its first frames.
    if let Ok(mj2) = mj2_frames(data) {
        for frame in mj2.frames.iter().take(2) {
            if let Ok(stream) = parse(frame.codestream)
                && let Ok(planes) = decode(&stream, &params)
            {
                // A second field woven in, where the frame has one.
                let planes = match frame.second_field.map(parse) {
                    Some(Ok(other)) => match decode(&other, &params) {
                        Ok(more) => weave_fields(planes, more, mj2.top_stored_first()),
                        Err(e) => Err(e),
                    },
                    _ => Ok(planes),
                };
                if let Ok(planes) = planes {
                    let _ = apply_jp2(planes, &mj2.info);
                }
            }
        }
    }
    if let Ok(movie) = mj2_tracks(data) {
        mj2_rewritten(data, &movie);
        return;
    }
    // A JPX file's further codestreams, fragmented ones among them.
    if let Ok(file) = jpx(data) {
        // Written again, contiguous or in fragments, they read back the same.
        let refs: Vec<&[u8]> = file
            .codestreams
            .iter()
            .take(3)
            .map(|c| &c.bytes[..])
            .collect();
        let fragment_size = match data.last() {
            Some(&b) if b & 1 == 1 => Some(usize::from(b >> 1) + 1),
            _ => None,
        };
        let layout = JpxParams {
            fragment_size,
            ..Default::default()
        };
        if let Ok(again) = jpx_file(&refs, &layout) {
            let back = jpx(&again).expect("a JPX file written reads back");
            assert!(
                back.codestreams
                    .iter()
                    .map(|c| &c.bytes[..])
                    .eq(refs.iter().copied())
            );
        }
        // Its composition: unrolled within bounds, its first and last frames rendered within
        // the sample and work limits, and written again it reads back the same.
        if let Ok(scene) = jpx_scene(data) {
            let options = RenderOptions {
                max_samples: Some(MOST),
                max_work: Some(MOST * 4),
                ..Default::default()
            };
            let last = scene.frames.len().saturating_sub(1);
            for frame in if last > 0 { vec![0, last] } else { vec![0] } {
                let _ = scene.render(frame, &options);
            }
            if scene.composition.is_some() {
                let params = JpxParams {
                    composition: scene.composition.clone(),
                    ..Default::default()
                };
                if let Ok(again) = jpx_file(&refs, &params) {
                    let back = jpx_scene(&again).expect("a composed JPX file written reads back");
                    assert_eq!(back.composition, scene.composition);
                }
            }
        }
        for cs in file.codestreams.iter().skip(1).take(2) {
            if let Ok(stream) = parse(&cs.bytes)
                && let Ok(planes) = decode(&stream, &params)
            {
                let _ = apply_jp2(planes, &cs.info);
            }
        }
    }
    let Ok((cs, info)) = codestream_of(data) else {
        return;
    };
    let Ok(stream) = parse(cs) else { return };
    if let Ok(planes) = decode(&stream, &params)
        && let Some(info) = info
        && let Ok(planes) = apply_jp2(planes, &info)
    {
        let _ = apply_icc(planes, &info, &IccOptions::default());
    }
}

/// An ICC profile parsed and a transform from it applied: the first byte chooses the intent
/// and the output, the rest is the profile, or a JP2 file whose `colr` box holds one.
pub fn icc_transform(data: &[u8]) {
    let Some((&choice, rest)) = data.split_first() else {
        return;
    };
    let profile = match codestream_of(rest) {
        Ok((_, Some(info))) => match info.icc_profile {
            Some(p) => p,
            None => return,
        },
        _ => rest.to_vec(),
    };
    let Ok(profile) = IccProfile::parse(&profile) else {
        return;
    };
    let _ = profile.description();
    let intent = Intent::from_number(u32::from(choice & 3)).unwrap();
    let output = match choice >> 2 & 3 {
        0 => IccOutput::Srgb,
        1 => IccOutput::LinearSrgb,
        _ => IccOutput::XyzD50,
    };
    let bpc = [Bpc::Auto, Bpc::On, Bpc::Off, Bpc::On][usize::from(choice >> 4 & 3)];
    let Ok(t) = IccTransform::with_bpc(&profile, intent, output, bpc) else {
        return;
    };
    // Every corner and middle of the input's range, a little outside it, NaN and infinity.
    let n = t.input_channels();
    let values = [0.0, 0.5, 1.0, -0.25, 1.25, f32::NAN, f32::INFINITY];
    let input: Vec<f32> = (0..n * 64)
        .map(|k| values[(k * 7 + k / n) % values.len()])
        .collect();
    let mut out = vec![0.0; 64 * t.output_channels()];
    t.transform(&input, &mut out);
    assert!(out.iter().all(|v| v.is_finite()), "a value not finite");
    if output != IccOutput::XyzD50 {
        assert!(
            out.iter().all(|v| (0.0..=1.0).contains(v)),
            "a value outside 0 to 1"
        );
    }
    // Planes of every precision the choice gives, signed or not.
    let bits = u32::from(choice >> 4 & 15) * 2 + 1;
    let planes: Vec<Plane> = (0..n)
        .map(|c| Plane {
            component: c,
            width: 4,
            height: 2,
            x0: 0,
            y0: 0,
            precision: bits,
            signed: choice & 0x80 != 0,
            data: (0..8)
                .map(|k| (k * 977 + c as i32 * 31) % (1 << bits.min(30)))
                .collect(),
        })
        .collect();
    let _ = t.with_threads(2).apply_planes(planes, None);
}

fn icc_tag_table(tags: &[(&[u8; 4], Vec<u8>)], head: [&[u8; 4]; 3]) -> Vec<u8> {
    let mut entries = Vec::new();
    let mut body = Vec::new();
    let mut at = 132 + 12 * tags.len();
    for (sig, data) in tags {
        let mut data = data.clone();
        data.resize(data.len().next_multiple_of(4), 0);
        entries.extend_from_slice(&sig[..]);
        entries.extend((at as u32).to_be_bytes());
        entries.extend((data.len() as u32).to_be_bytes());
        at += data.len();
        body.extend(data);
    }
    let mut p = vec![0_u8; 128];
    p[..4].copy_from_slice(&(at as u32).to_be_bytes());
    p[8] = 4;
    for (k, s) in head.iter().enumerate() {
        p[12 + 4 * k..16 + 4 * k].copy_from_slice(&s[..]);
    }
    p[36..40].copy_from_slice(b"acsp");
    p.extend((tags.len() as u32).to_be_bytes());
    p.extend(entries);
    p.extend(body);
    p
}

/// Seeds for [`icc_transform`]: a matrix RGB profile with parametric curves, a gray one with
/// a sampled curve, a CMYK lut16 to CIELAB, an RGB lutAtoB to XYZ with every part.
pub fn icc_seeds() -> Vec<Vec<u8>> {
    let xyz = |v: [i32; 3]| {
        let mut b = b"XYZ \0\0\0\0".to_vec();
        v.iter().for_each(|x| b.extend(x.to_be_bytes()));
        b
    };
    let para = |kind: u16, n: usize| {
        let mut b = b"para\0\0\0\0".to_vec();
        b.extend(kind.to_be_bytes());
        b.extend([0, 0]);
        (0..n).for_each(|k| b.extend((0x2_0000 + k as i32 * 0x1000).to_be_bytes()));
        b
    };
    let rgb = icc_tag_table(
        &[
            (b"wtpt", xyz([0xf6d6, 0x1_0000, 0xd32d])),
            (b"rXYZ", xyz([0x6fa2, 0x38f5, 0x0390])),
            (b"gXYZ", xyz([0x6299, 0xb785, 0x18da])),
            (b"bXYZ", xyz([0x24a0, 0x0f84, 0xb6cf])),
            (b"rTRC", para(3, 5)),
            (b"gTRC", para(4, 7)),
            (b"bTRC", para(1, 3)),
        ],
        [b"mntr", b"RGB ", b"XYZ "],
    );
    let mut curve = b"curv\0\0\0\0\0\0\0\x05".to_vec();
    [0_u16, 900, 9000, 30000, 65535]
        .iter()
        .for_each(|v| curve.extend(v.to_be_bytes()));
    let gray = icc_tag_table(&[(b"kTRC", curve.clone())], [b"scnr", b"GRAY", b"Lab "]);
    let mut lut = b"mft2\0\0\0\0\x04\x03\x02\0".to_vec();
    (0..9).for_each(|k| lut.extend(if k % 4 == 0 { [0, 1, 0, 0] } else { [0; 4] }));
    lut.extend([0, 2, 0, 2]);
    (0..4).for_each(|_| lut.extend([0, 0, 0xff, 0xff]));
    (0..16 * 3).for_each(|k: u16| lut.extend((k * 1361).to_be_bytes()));
    (0..3).for_each(|_| lut.extend([0, 0, 0xff, 0xff]));
    let cmyk = icc_tag_table(&[(b"A2B0", lut)], [b"prtr", b"CMYK", b"Lab "]);
    let mut mab = b"mAB \0\0\0\0\x03\x03\0\0".to_vec();
    let id = b"curv\0\0\0\0\0\0\0\0".to_vec();
    let (b, m, a) = (32, 68, 104);
    let matrix = 140;
    let clut = 188;
    for o in [b, matrix, m, clut, a] {
        mab.extend((o as u32).to_be_bytes());
    }
    for _ in 0..9 {
        mab.extend(&id);
    }
    (0..12).for_each(|k| mab.extend((k * 0x1800_i32).to_be_bytes()));
    mab.extend([2, 3, 2]);
    mab.extend([0; 13]);
    mab.extend([2, 0, 0, 0]);
    (0..12 * 3).for_each(|k: u16| mab.extend((k * 1800).to_be_bytes()));
    let rgb_mab = icc_tag_table(
        &[(b"A2B0", mab), (b"desc", curve)],
        [b"scnr", b"RGB ", b"XYZ "],
    );
    [rgb, gray, cmyk, rgb_mab]
        .into_iter()
        .map(|mut p| {
            p.insert(0, 0);
            p
        })
        .collect()
}

/// The first eight bytes choose a reduction, layers, components, an area and threads; the
/// rest is the file.
pub fn engine_options(data: &[u8]) {
    if data.len() < 8 {
        return;
    }
    let (head, file) = data.split_at(8);
    let mut b = Bytes(head);
    let Ok((cs, _)) = codestream_of(file) else {
        return;
    };
    let Ok(stream) = parse(cs) else { return };
    let reduce = b.below(8);
    let layers = match b.byte() {
        0 => None,
        n => Some(u16::from(n % 8)),
    };
    let components = match b.byte() % 4 {
        0 => None,
        1 => Some(vec![0]),
        2 => Some(vec![1, 0]),
        _ => Some(vec![0, 0, 2]),
    };
    let area = match b.byte() % 3 {
        0 => None,
        k => {
            let (x, y) = (b.below(512), b.below(512));
            Some((
                x,
                y,
                x + 1 + b.below(300) * u32::from(k),
                y + 1 + b.below(300),
            ))
        }
    };
    let params = DecodeParams {
        reduce,
        layers,
        components,
        area,
        threads: usize::from(b.byte() % 3),
        max_samples: Some(MOST),
    };
    let _ = decode(&stream, &params);
}

/// An image and the encoder's options from the bytes, encoded, then decoded: a reversible
/// coding of every pass must give the image back.
pub fn encode_round_trip(data: &[u8]) {
    let _ = encoded(data);
}

/// [`encode_round_trip`]'s work: the parameters, where the encoder took them.
fn encoded(data: &[u8]) -> Option<EncodeParams> {
    let mut b = Bytes(data);
    let (w, h) = (1 + b.below(70), 1 + b.below(70));
    let comps = 1 + b.below(3) as usize;
    let bits = 1 + b.below(16);
    let signed = b.byte() & 1 == 1;
    let flags = b.byte();
    let more = b.byte();
    let reversible = flags & 1 == 0;
    let ht = flags & 2 != 0;
    let levels = b.below(6) as u8;
    let decomposition: Vec<u8> = if more & 1 != 0 {
        (0..levels).map(|_| 1 + b.below(3) as u8).collect()
    } else {
        Vec::new()
    };
    let kernel = match (more >> 1) % 4 {
        1 if reversible => Some(Kernel::reversible_53()),
        1 => Some(Kernel::irreversible_53()),
        2 if !reversible => Some(Kernel::irreversible_97()),
        _ => None,
    };
    let array_mct = (more & 0x10 != 0 && !reversible && comps == 3).then(|| ArrayMct {
        matrix: vec![1.0, 0.0, 1.4, 1.0, -0.34, -0.71, 1.0, 1.77, 0.0],
        offsets: vec![0.0; 3],
    });
    let layers = match (flags >> 2) % 4 {
        0 => Vec::new(),
        1 => vec![0.5],
        2 => vec![0.25, 1.0, f64::INFINITY],
        _ => vec![0.5, 2.0],
    };
    let progression = [
        Progression::Lrcp,
        Progression::Rlcp,
        Progression::Rpcl,
        Progression::Pcrl,
        Progression::Cprl,
    ][(flags >> 4) as usize % 5];
    let tile_size = (flags & 0x80 != 0).then(|| (8 + b.below(40), 8 + b.below(40)));
    let samples: Vec<Vec<i32>> = (0..comps)
        .map(|_| {
            (0..w * h)
                .map(|_| {
                    let v = b.below(1 << bits.min(16)) as i32;
                    if signed { v - (1 << (bits - 1)) } else { v }
                })
                .collect()
        })
        .collect();
    let mixed = ht && more & 0x20 != 0;
    // The options read after the samples, so that older inputs keep their meaning: past the
    // input's end every byte is 0, and each option off.
    let extra = b.byte();
    let orders = [
        Progression::Lrcp,
        Progression::Rlcp,
        Progression::Rpcl,
        Progression::Pcrl,
        Progression::Cprl,
    ];
    let roi = (extra & 1 != 0).then(|| {
        let (x0, y0) = (b.below(w), b.below(h));
        Roi {
            x0,
            y0,
            x1: x0 + 1 + b.below(w),
            y1: y0 + 1 + b.below(h),
            components: (0..comps).filter(|_| b.byte() & 1 == 1).collect(),
        }
    });
    let progression_changes: Vec<ProgressionChange> = if extra & 2 != 0 {
        (0..1 + b.below(3))
            .map(|_| {
                let (r0, c0) = (
                    b.below(u32::from(levels) + 1) as u8,
                    b.below(comps as u32) as u16,
                );
                ProgressionChange {
                    resolutions: r0..r0 + 1 + b.below(u32::from(levels) + 1 - u32::from(r0)) as u8,
                    components: c0..c0 + 1 + b.below(comps as u32 - u32::from(c0)) as u16,
                    layers: 1 + b.below(4) as u16,
                    order: orders[b.below(5) as usize],
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    // Layers by PSNR in place of rates.
    let (layers, layer_psnr) = if extra & 4 != 0 {
        let first = 15.0 + f64::from(b.below(30));
        let mut targets = vec![first, first + 1.0 + f64::from(b.below(20))];
        if b.byte() & 1 == 1 {
            targets.push(f64::INFINITY);
        }
        (Vec::new(), targets)
    } else {
        (layers, Vec::new())
    };
    let packed_headers = [
        PackedHeaders::Inline,
        PackedHeaders::Main,
        PackedHeaders::TileParts,
    ][usize::from(extra >> 3) % 3];
    let jp2_boxes = if extra & 0x20 != 0 {
        let mut icc = vec![0_u8; 128 + b.below(64) as usize];
        icc.iter_mut().for_each(|v| *v = b.byte());
        let resolution = |b: &mut Bytes| {
            (b.byte() & 1 == 1).then(|| {
                (
                    f64::from(1 + b.below(60000)) / 7.0,
                    f64::from(1 + b.below(60000)) * 3.0,
                )
            })
        };
        Jp2Boxes {
            icc_profile: (b.byte() & 1 == 1).then_some(icc),
            capture_resolution: resolution(&mut b),
            display_resolution: resolution(&mut b),
            xml: (0..b.below(3)).map(|i| format!("<x n='{i}'/>")).collect(),
            uuid: (0..b.below(3))
                .map(|i| ([i as u8; 16], vec![b.byte(); i as usize]))
                .collect(),
            channels: match b.byte() % 4 {
                0 => ChannelDefinitions::Auto,
                1 => ChannelDefinitions::None,
                2 => ChannelDefinitions::Opacity,
                _ => ChannelDefinitions::PremultipliedOpacity,
            },
            // Each space a JP2 file may name, or none; refused with an ICC profile.
            color_space: [None, Some(16), Some(17), Some(18), Some(12)][b.byte() as usize % 5],
        }
    } else {
        Jp2Boxes::default()
    };
    let mut params = EncodeParams {
        width: w,
        height: h,
        reversible,
        step: 1.0 / f32::from(1_u16 << (b.byte() % 12)),
        levels,
        decomposition,
        kernel,
        array_mct,
        ht,
        mixed,
        code_block: (2 + b.below(5) as u8, 2 + b.below(5) as u8),
        code_block_style: if mixed {
            b.byte() & 0x3a
        } else if ht {
            b.byte() & 0x08
        } else {
            b.byte() & 0x3f
        },
        precincts: match b.byte() % 3 {
            0 => Vec::new(),
            _ => vec![(4 + b.below(4) as u8, 4 + b.below(4) as u8)],
        },
        progression,
        tile_size,
        tile_parts: match (more & 0x40 != 0, progression) {
            (true, Progression::Lrcp) => TileParts::ByResolution,
            (true, Progression::Cprl) => TileParts::ByComponent,
            _ => TileParts::One,
        },
        sop: more & 0x80 != 0,
        eph: more & 0x80 != 0,
        tlm: flags & 0x40 != 0,
        plt: flags & 0x40 != 0,
        jp2: flags & 0x20 != 0 || extra & 0x20 != 0,
        layers,
        layer_psnr,
        roi,
        progression_changes,
        packed_headers,
        jp2_boxes,
        guard_bits: 2 + b.below(4) as u8,
        threads: 1 + usize::from(b.byte() % 2),
        ..EncodeParams::default()
    };
    // Read last, as `extra` is, so that older inputs keep their meaning.
    params.nlt = (b.byte() & 1 == 1).then_some(NonLinearity::BinaryComplement);
    let input: Vec<EncodeComponent<'_>> = samples
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: bits,
            signed,
            dx: 1,
            dy: 1,
        })
        .collect();
    // Options the encoder refuses are not findings.
    let Ok(bytes) = encode(&input, &params) else {
        return None;
    };
    let (cs, info) = codestream_of(&bytes).expect("the encoder's own file");
    let stream = parse(cs).expect("the encoder's own codestream parses");
    let planes = decode(&stream, &DecodeParams::default()).expect("the encoder's own decodes");
    if let Some(info) = &info {
        apply_jp2(planes.clone(), info).expect("the encoder's own channel definitions");
    }
    let targets = if params.layer_psnr.is_empty() {
        &params.layers
    } else {
        &params.layer_psnr
    };
    let lossless = params.reversible && targets.last().is_none_or(|l| l.is_infinite());
    if lossless {
        for (plane, want) in planes.iter().zip(&samples) {
            assert_eq!(&plane.data, want, "a lossless round trip: {params:?}");
        }
    }
    Some(params)
}

/// The facade's decode of any bytes.
pub fn facade_decode(data: &[u8]) {
    let _ = emuella_j2k::decode(data, &emuella_j2k::DecodeOptions::default());
}

/// A small image the JPIP targets serve: two tiles, three components, two layers, precincts.
fn jpip_image() -> &'static [u8] {
    static IMAGE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    IMAGE.get_or_init(|| {
        let samples: Vec<Vec<i32>> = (0..3)
            .map(|c| (0..40 * 24).map(|i| (i * 7 + c * 50) % 256).collect())
            .collect();
        let comps: Vec<EncodeComponent<'_>> = samples
            .iter()
            .map(|s| EncodeComponent {
                samples: s,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        encode(
            &comps,
            &EncodeParams {
                width: 40,
                height: 24,
                tile_size: Some((24, 24)),
                levels: 2,
                code_block: (3, 3),
                precincts: vec![(3, 3), (3, 3), (4, 4)],
                layers: vec![1.0, f64::INFINITY],
                eph: true,
                jp2: true,
                ..EncodeParams::default()
            },
        )
        .expect("the JPIP targets' image")
    })
}

/// A JPIP request's query: parsed, written and parsed again to the same request, then served
/// from a small image with the response read back by a client's cache.
pub fn jpip_request(data: &[u8]) {
    use emuella_j2k_jpip::{Cache, Config, Limits, Request, Server};
    let query = String::from_utf8_lossy(data);
    let Ok(req) = Request::parse(&query) else {
        return;
    };
    assert_eq!(Request::parse(&req.to_query()).ok(), Some(req.clone()));
    static SERVER: std::sync::OnceLock<Server> = std::sync::OnceLock::new();
    let server = SERVER.get_or_init(|| {
        let config = Config {
            max_sessions: 4,
            max_response: 1 << 16,
            ..Config::default()
        };
        Server::from_bytes(jpip_image(), config).expect("a server")
    });
    let reply = server.respond(&req);
    if reply.status == 200 {
        let mut cache = Cache::new(Limits::default());
        cache
            .add_stream(&reply.body)
            .expect("the server's own stream");
        let _ = cache.codestream();
    }
}

/// A JPP-stream or JPT-stream as a hostile server might send it: taken into a bounded cache,
/// rebuilt into a codestream, and that decoded.
pub fn jpip_stream(data: &[u8]) {
    use emuella_j2k_jpip::{Cache, Limits};
    let mut cache = Cache::new(Limits {
        max_total: 1 << 20,
        max_bins: 1 << 12,
        max_bin: 1 << 20,
        ..Limits::default()
    });
    let _ = cache.add_stream(data);
    assert!(cache.total() <= 1 << 20);
    if let Ok(file) = cache.file()
        && let Ok((codestream, _)) = codestream_of(&file)
        && let Ok(cs) = parse(codestream)
    {
        let _ = decode(
            &cs,
            &DecodeParams {
                max_samples: Some(MOST),
                ..DecodeParams::default()
            },
        );
    }
}

/// Seeds for the JPIP targets: queries, and the responses a server gives to them.
pub fn jpip_seeds() -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    use emuella_j2k_jpip::{Config, Server};
    let queries = [
        "target=a.jp2&fsiz=20,12&roff=2,3&rsiz=10,8&layers=1&type=jpp-stream",
        "fsiz=40,24,round-up&comps=0-1&len=300&model=Hm,H*,P3:L1,-P7,M0",
        "cnew=http&metareq=[jp2h]&type=jpt-stream,jpp-stream",
        "fsiz=64,48&roff=30,20&rsiz=4,4&model=[0]P10:5,T1&tid=0",
        "fsiz=64,48&model=[0;2-],Hm,t0c1r2p0-3:L2,-P*:L1&qid=3&handled",
        "fsiz=9,9&roff=99,0&need=r0,Hm&quality=40",
        "fsiz=5,3,closest&comps=2-&len=40",
    ];
    let server = Server::from_bytes(jpip_image(), Config::default()).expect("a server");
    let mut streams = Vec::new();
    for q in queries {
        let reply = server.respond_query(q);
        if reply.status == 200 {
            streams.push(reply.body);
        }
    }
    (
        queries.iter().map(|q| q.as_bytes().to_vec()).collect(),
        streams,
    )
}

#[cfg(test)]
mod tests {
    /// Random inputs reach every newer encoder option often, the encoder taking it.
    #[test]
    fn the_round_trip_reaches_every_option() {
        let mut seed = 5_u64;
        let mut counts = [0_u32; 6];
        for _ in 0..3000 {
            let mut data = Vec::new();
            // Small images first, so that the bytes past the samples are read.
            for i in 0..300 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let v = (seed >> 33) as u8;
                data.push(match i {
                    0 | 2 => 1 + v % 10,
                    1 | 3 => 0,
                    _ => v,
                });
            }
            if let Some(p) = super::encoded(&data) {
                counts[0] += u32::from(p.roi.is_some());
                counts[1] += u32::from(!p.progression_changes.is_empty());
                counts[2] += u32::from(!p.layer_psnr.is_empty());
                counts[3] += u32::from(p.packed_headers != super::PackedHeaders::Inline);
                counts[4] += u32::from(p.jp2_boxes != super::Jp2Boxes::default());
                counts[5] += u32::from(p.nlt.is_some());
            }
        }
        assert!(counts.iter().all(|&c| c >= 20), "{counts:?}");
    }
}

#[cfg(test)]
mod jpip_tests {
    #[test]
    fn jpip_targets_take_their_seeds() {
        let (queries, streams) = super::jpip_seeds();
        assert_eq!(streams.len(), queries.len());
        for q in &queries {
            super::jpip_request(q);
        }
        for s in &streams {
            super::jpip_stream(s);
            for cut in [1, s.len() / 3, s.len() / 2] {
                super::jpip_stream(&s[..cut]);
            }
        }
    }
}
