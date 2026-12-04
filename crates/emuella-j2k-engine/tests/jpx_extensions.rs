// SPDX-License-Identifier: Apache-2.0
//! JPX instruction rotation (ROT, T.801 Table M.40bis), multiple codestream boxes (`j2cx`,
//! M.11.23) and compositing layer extensions (`jclx`, M.11.21): rotations checked against
//! layers turned by hand, and extension files built box by box here, their layers, codestream
//! remapping and presentation threads checked.

use emuella_j2k_engine::{
    Composition, EncodeComponent, EncodeParams, Error, FrameRef, Instruction, InstructionSet,
    JpxExtensionParams, JpxGroupParams, JpxLayerParams, JpxParams, Life, Registration,
    RenderOptions, Rotation, encode, jpx, jpx_file, jpx_scene,
};

/// A lossless 8-bit codestream of one `w` by `h` plane.
fn stream(w: u32, h: u32, plane: &[i32]) -> Vec<u8> {
    let input = [EncodeComponent {
        samples: plane,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let params = EncodeParams {
        width: w,
        height: h,
        levels: 1,
        reversible: true,
        ..Default::default()
    };
    encode(&input, &params).unwrap()
}

/// A flat 4 by 4 grey codestream.
fn flat(v: i32) -> Vec<u8> {
    stream(4, 4, &[v; 16])
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn opts() -> RenderOptions<'static> {
    RenderOptions {
        max_samples: Some(1 << 20),
        ..Default::default()
    }
}

#[test]
fn rotation_codes() {
    for (code, turns, flip) in [
        (0, 0, false),
        (1, 0, false),
        (2, 1, false),
        (3, 2, false),
        (4, 3, false),
        (0x10, 0, true),
        (0x13, 2, true),
    ] {
        let r = Rotation::from_code(code).unwrap();
        assert_eq!((r.quarter_turns, r.flip), (turns, flip), "{code:#x}");
    }
    for code in [5, 0x15, 0x20, 0xff, 0xffff_ffff] {
        assert!(matches!(
            Rotation::from_code(code),
            Err(Error::Unsupported(_))
        ));
    }
    assert_eq!(
        Rotation {
            quarter_turns: 3,
            flip: true
        }
        .code(),
        Some(0x14)
    );
    assert_eq!(Rotation::default().code(), Some(1));
}

/// `src` (w by h, row by row) turned clockwise `turns` times, then flipped left to right.
fn turned(src: &[i32], (w, h): (usize, usize), turns: u8, flip: bool) -> (Vec<i32>, usize) {
    let (mut img, mut w, mut h) = (src.to_vec(), w, h);
    for _ in 0..turns {
        // Clockwise: new row y is old column y read bottom up.
        let mut out = Vec::with_capacity(img.len());
        for y in 0..w {
            for x in 0..h {
                out.push(img[(h - 1 - x) * w + y]);
            }
        }
        img = out;
        (w, h) = (h, w);
    }
    if flip {
        for row in img.chunks_mut(w) {
            row.reverse();
        }
    }
    (img, w)
}

#[test]
fn rotations_render_as_turned_by_hand() {
    // A 3 by 2 layer, every sample different.
    let src: Vec<i32> = vec![10, 20, 30, 40, 50, 60];
    let cs = stream(3, 2, &src);
    for code in [1, 2, 3, 4, 0x11, 0x12, 0x13, 0x14] {
        let rotation = Rotation::from_code(code).unwrap();
        let (want, ww) = turned(&src, (3, 2), rotation.quarter_turns, rotation.flip);
        let wh = want.len() / ww;
        for scale in [1_u32, 2] {
            let params = JpxParams {
                composition: Some(Composition {
                    width: ww as u32 * scale,
                    height: wh as u32 * scale,
                    loops: 0,
                    sets: vec![InstructionSet {
                        instructions: vec![Instruction {
                            size: Some((ww as u32 * scale, wh as u32 * scale)),
                            rotation: Some(rotation),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                }),
                ..Default::default()
            };
            let file = jpx_file(&[&cs], &params).unwrap();
            // ITYP carries ROT's bit, and the code read back is the one written.
            let at = file.windows(4).position(|w| w == b"inst").unwrap();
            assert_eq!(u16::from_be_bytes([file[at + 4], file[at + 5]]), 0x0042);
            let scene = jpx_scene(&file).unwrap();
            let read = scene.composition.as_ref().unwrap().sets[0].instructions[0];
            assert_eq!(read.rotation, Some(rotation));
            let r = scene.render(0, &opts()).unwrap();
            let s = scale as usize;
            let got = &r.planes[0].data;
            for y in 0..wh * s {
                for x in 0..ww * s {
                    assert_eq!(
                        got[y * ww * s + x],
                        want[(y / s) * ww + x / s],
                        "ROT {code:#x}, scale {scale}, at {x},{y}"
                    );
                }
            }
        }
    }
    // Cropped first, then turned: the middle column of the bottom row and the row above.
    let params = JpxParams {
        composition: Some(Composition {
            width: 2,
            height: 1,
            loops: 0,
            sets: vec![InstructionSet {
                instructions: vec![Instruction {
                    crop: Some((1, 0, 1, 2)),
                    rotation: Some(Rotation::from_code(2).unwrap()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    let r = jpx_scene(&jpx_file(&[&cs], &params).unwrap())
        .unwrap()
        .render(0, &opts())
        .unwrap();
    // Column (20, 50) turned clockwise reads 50, 20.
    assert_eq!(&r.planes[0].data[..2], &[50, 20]);
}

/// A `j2cx` holding `streams`, with a `j2ci` saying `count` of them.
fn multiple(count: u32, streams: &[Vec<u8>]) -> Vec<u8> {
    let mut body = boxed(b"j2ci", &[count.to_be_bytes(), [0; 4]].concat());
    for s in streams {
        body.extend(s);
    }
    boxed(b"j2cx", &body)
}

#[test]
fn multiple_codestream_boxes() {
    let base = jpx_file(&[&flat(1)], &JpxParams::default()).unwrap();
    let inner = multiple(1, &[boxed(b"jp2c", &flat(3))]);
    let mut file = base.clone();
    file.extend(multiple(2, &[boxed(b"jp2c", &flat(2)), inner]));
    let read = jpx(&file).unwrap();
    assert_eq!(read.codestreams.len(), 3);
    assert_eq!(read.codestreams[2].bytes, flat(3));
    // A count that disagrees, or no info box first, is corrupt.
    let mut bad = base.clone();
    bad.extend(multiple(3, &[boxed(b"jp2c", &flat(2))]));
    assert!(matches!(jpx(&bad), Err(Error::Corrupt(_))));
    let mut bad = base;
    bad.extend(boxed(b"j2cx", &boxed(b"jp2c", &flat(2))));
    assert!(matches!(jpx(&bad), Err(Error::Corrupt(_))));
}

/// An instruction set of `n` instructions with LIFE (ITYP 0x0008), each `ticks` long.
fn life_set(rept: u16, ticks: u32, persist: bool) -> Vec<u8> {
    let mut b = [8_u16.to_be_bytes(), rept.to_be_bytes()].concat();
    b.extend_from_slice(&10_u32.to_be_bytes());
    b.extend_from_slice(&(ticks | u32::from(persist) << 31).to_be_bytes());
    b.extend_from_slice(&0_u32.to_be_bytes());
    boxed(b"inst", &b)
}

fn jlxi(m: u32, c: u32, l: u32, t: u32, f: u32, life_start: Option<u32>) -> Vec<u8> {
    let mut b: Vec<u8> = [m, c, l, t, f]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    if let Some(s) = life_start {
        b.extend_from_slice(&s.to_be_bytes());
    }
    boxed(b"jlxi", &b)
}

/// A file of one top-level layer (codestream 0, value 1) shown for one frame, then `jclx`,
/// then codestreams of values 10, 11, 12, ... in a multiple codestream box.
fn extended(jclx: &[u8], more: usize) -> Vec<u8> {
    let params = JpxParams {
        composition: Some(Composition {
            width: 4,
            height: 4,
            loops: 0,
            sets: vec![InstructionSet {
                instructions: vec![Instruction {
                    life: Some(Life {
                        ticks: 1,
                        persist: true,
                        next_use: 0,
                    }),
                    ..Default::default()
                }],
                tick: 10,
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    let mut file = jpx_file(&[&flat(1)], &params).unwrap();
    file.extend_from_slice(jclx);
    let streams: Vec<Vec<u8>> = (0..more)
        .map(|k| boxed(b"jp2c", &flat(10 + k as i32)))
        .collect();
    file.extend(multiple(more as u32, &streams));
    file
}

#[test]
fn compositing_layer_extensions_without_registration() {
    // Two codestream headers and two groups a replica: group 1 a layer and instructions (a
    // thread), group 2 a layer alone. Mjclx 0: from the codestreams, (7 − 1) / 2 = 3.
    let jclx = boxed(
        b"jclx",
        &[
            jlxi(0, 2, 2, 1, 3, Some(10)),
            boxed(b"jpch", &[]),
            boxed(b"jpch", &[]),
            boxed(b"jplh", &[]),
            life_set(65_535, 2, false),
            boxed(b"jplh", &[]),
        ]
        .concat(),
    );
    let file = extended(&jclx, 6);
    assert_eq!(jpx(&file).unwrap().codestreams.len(), 7);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.layers.len(), 7);
    let x = &scene.extensions[0];
    assert_eq!((x.repeat, x.codestream_headers, x.layers), (3, 2, 2));
    assert_eq!((x.frames, x.life_start_ms), (3, Some(10)));
    assert_eq!(x.threads.len(), 1);
    // Layer n is codestream n; the thread takes group 1's layer of each replica: 1, 3, 5.
    for (n, l) in scene.layers.iter().enumerate() {
        assert_eq!(l.codestreams[0].codestream as usize, n);
    }
    let t = &x.threads[0];
    assert_eq!(t.layers, vec![1, 3, 5]);
    assert_eq!(t.frames.len(), 3);
    assert_eq!(t.frames[0].duration_ms, Some(20));
    // The presentation: the composition's frame, then the thread's; codestream n holds value
    // 1 for n = 0 and 10 + n − 1 after.
    assert_eq!(scene.presentation_threads(), 1);
    let shown = scene.presentation(0);
    assert_eq!(shown.len(), 4);
    assert_eq!(scene.presentation(5), shown);
    let values: Vec<i32> = shown
        .iter()
        .map(|&f| scene.render_frame(f, &opts()).unwrap().planes[0].data[0])
        .collect();
    assert_eq!(values, vec![1, 10, 12, 14]);
    assert_eq!(
        shown[1],
        FrameRef {
            thread: Some((0, 0)),
            frame: 0
        }
    );
}

/// M.11.22: frames before an extension's LIFE-START are cut short there.
#[test]
fn life_start_cuts_earlier_frames_short() {
    let jclx = |life_start: u32| {
        boxed(
            b"jclx",
            &[
                jlxi(0, 2, 2, 1, 3, Some(life_start)),
                boxed(b"jpch", &[]),
                boxed(b"jpch", &[]),
                boxed(b"jplh", &[]),
                life_set(65_535, 2, false),
                boxed(b"jplh", &[]),
            ]
            .concat(),
        )
    };
    // The composition's frame is 10 ms long; the thread's 20 ms each.
    let durations = |life_start: u32| -> Vec<Option<u64>> {
        let file = extended(&jclx(life_start), 6);
        let scene = jpx_scene(&file).unwrap();
        scene
            .presentation(0)
            .iter()
            .map(|&f| scene.render_frame(f, &opts()).unwrap().duration_ms)
            .collect()
    };
    assert_eq!(durations(10), [Some(10), Some(20), Some(20), Some(20)]);
    assert_eq!(durations(250), [Some(10), Some(20), Some(20), Some(20)]);
    assert_eq!(durations(4), [Some(4), Some(20), Some(20), Some(20)]);
    assert_eq!(durations(0), [Some(0), Some(20), Some(20), Some(20)]);
    // `render` takes the composition's frames alike.
    let file = extended(&jclx(4), 6);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.render(0, &opts()).unwrap().duration_ms, Some(4));
}

/// A `creg` box: grid (1, 1), one codestream at sampling 1.
fn creg(codestream: u16) -> Vec<u8> {
    let mut b = [1_u16.to_be_bytes(), 1_u16.to_be_bytes()].concat();
    b.extend_from_slice(&codestream.to_be_bytes());
    b.extend_from_slice(&[1, 1, 0, 0]);
    boxed(b"creg", &b)
}

#[test]
fn compositing_layer_extensions_with_registration() {
    // Top level: layer 0 registered on codestream 0. The extension's one layer a replica
    // names codestream 1 (its own header, numbered as if it followed the top-level ones):
    // replica r takes codestream 1 + r. Twice: Mjclx 2 given.
    let params = JpxParams {
        layers: vec![JpxLayerParams {
            codestreams: vec![Registration {
                codestream: 0,
                xr: 1,
                yr: 1,
                xo: 0,
                yo: 0,
            }],
            ..Default::default()
        }],
        composition: Some(Composition {
            width: 4,
            height: 4,
            loops: 0,
            sets: vec![InstructionSet {
                // An instruction of no fields is no instruction (ITYP 0): place it.
                instructions: vec![Instruction {
                    offset: Some((0, 0)),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    let top = jpx_file(&[&flat(1)], &params).unwrap();
    let build = |c: u16, registered: bool| {
        let header = if registered { creg(c) } else { Vec::new() };
        let jclx = boxed(
            b"jclx",
            &[
                jlxi(2, 1, 1, 1, 2, Some(0)),
                boxed(b"jpch", &[]),
                boxed(b"jplh", &header),
                life_set(65_535, 1, true),
            ]
            .concat(),
        );
        let mut file = top.clone();
        file.extend(jclx);
        file.extend(multiple(
            2,
            &[boxed(b"jp2c", &flat(10)), boxed(b"jp2c", &flat(11))],
        ));
        file
    };
    let file = build(1, true);
    let scene = jpx_scene(&file).unwrap();
    let mapped: Vec<u16> = scene
        .layers
        .iter()
        .map(|l| l.codestreams[0].codestream)
        .collect();
    assert_eq!(mapped, vec![0, 1, 2]);
    let shown = scene.presentation(0);
    let values: Vec<i32> = shown
        .iter()
        .map(|&f| scene.render_frame(f, &opts()).unwrap().planes[0].data[0])
        .collect();
    assert_eq!(values, vec![1, 10, 11]);
    // A top-level codestream is used as it is.
    let file = build(0, true);
    let scene = jpx_scene(&file).unwrap();
    let mapped: Vec<u16> = scene
        .layers
        .iter()
        .map(|l| l.codestreams[0].codestream)
        .collect();
    assert_eq!(mapped, vec![0, 0, 0]);
    // Past the extension's headers, or registration in some layers only: corrupt.
    assert!(matches!(jpx_scene(&build(2, true)), Err(Error::Corrupt(_))));
    assert!(matches!(
        jpx_scene(&build(0, false)),
        Err(Error::Corrupt(_))
    ));
}

#[test]
fn malformed_extensions_are_refused() {
    let with = |jclx: Vec<u8>, more: usize| jpx_scene(&extended(&jclx, more)).map(|_| ());
    let corrupt = |r: Result<(), Error>, what: &str| {
        assert!(matches!(r, Err(Error::Corrupt(_))), "{what}: {r:?}")
    };
    let jplh = boxed(b"jplh", &[]);
    let jpch = boxed(b"jpch", &[]);
    // No info box first.
    corrupt(with(boxed(b"jclx", &jplh), 1), "no jlxi");
    // Counts that disagree with the boxes.
    corrupt(
        with(
            boxed(
                b"jclx",
                &[jlxi(1, 2, 1, 0, 0, None), jpch.clone(), jplh.clone()].concat(),
            ),
            1,
        ),
        "Cjclx",
    );
    corrupt(
        with(
            boxed(
                b"jclx",
                &[jlxi(1, 1, 1, 1, 0, Some(0)), jpch.clone(), jplh.clone()].concat(),
            ),
            1,
        ),
        "Tjclx without instructions",
    );
    // LIFE-START without threads.
    corrupt(
        with(
            boxed(
                b"jclx",
                &[jlxi(1, 1, 1, 0, 0, Some(0)), jpch.clone(), jplh.clone()].concat(),
            ),
            1,
        ),
        "LIFE-START",
    );
    // Mjclx 0 where the codestreams do not divide.
    corrupt(
        with(
            boxed(
                b"jclx",
                &[
                    jlxi(0, 2, 1, 0, 0, None),
                    jpch.clone(),
                    jpch.clone(),
                    jplh.clone(),
                ]
                .concat(),
            ),
            3,
        ),
        "Mjclx from Ctotal",
    );
    // Too many replicas: a limit, not an allocation.
    let r = with(
        boxed(
            b"jclx",
            &[jlxi(u32::MAX, 0, 1, 0, 0, None), jplh.clone()].concat(),
        ),
        0,
    );
    assert!(matches!(r, Err(Error::Limit(_))), "{r:?}");
}

/// The writer's compositing layer extensions and multiple codestream box: the files the
/// reader tests build box by box, written by `jpx_file` and read back alike.
#[test]
fn extensions_are_written_as_read() {
    let thread_set = InstructionSet {
        repeat: InstructionSet::FOREVER,
        tick: 10,
        instructions: vec![Instruction {
            life: Some(Life {
                ticks: 2,
                persist: false,
                next_use: 0,
            }),
            ..Default::default()
        }],
    };
    let composition = Composition {
        width: 4,
        height: 4,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![Instruction {
                life: Some(Life {
                    ticks: 1,
                    persist: true,
                    next_use: 0,
                }),
                ..Default::default()
            }],
            tick: 10,
            ..Default::default()
        }],
    };
    let streams: Vec<Vec<u8>> = std::iter::once(flat(1))
        .chain((0..6).map(|k| flat(10 + k)))
        .collect();
    let refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
    let layer = |codestreams: Vec<Registration>| JpxLayerParams {
        codestreams,
        ..Default::default()
    };
    let reg = |codestream: u16| Registration {
        codestream,
        xr: 1,
        yr: 1,
        xo: 0,
        yo: 0,
    };
    for (registered, multiple) in [(false, true), (false, false), (true, true)] {
        let mut params = JpxParams {
            composition: Some(composition.clone()),
            multiple_codestreams: multiple,
            extensions: vec![JpxExtensionParams {
                repeat: 3,
                codestreams: 2,
                groups: vec![
                    JpxGroupParams {
                        layers: vec![layer(if registered { vec![reg(1)] } else { vec![] })],
                        sets: vec![thread_set.clone()],
                    },
                    JpxGroupParams {
                        layers: vec![layer(if registered { vec![reg(2)] } else { vec![] })],
                        sets: Vec::new(),
                    },
                ],
                life_start_ms: Some(10),
            }],
            ..Default::default()
        };
        if registered {
            params.layers = vec![layer(vec![reg(0)])];
        }
        let file = jpx_file(&refs, &params).unwrap();
        let what = format!("registered {registered}, multiple {multiple}");
        assert_eq!(file.windows(4).any(|w| w == b"j2cx"), multiple, "{what}");
        assert_eq!(jpx(&file).unwrap().codestreams.len(), 7, "{what}");
        let scene = jpx_scene(&file).unwrap();
        assert_eq!(scene.layers.len(), 7, "{what}");
        let x = &scene.extensions[0];
        assert_eq!((x.repeat, x.codestream_headers, x.layers), (3, 2, 2));
        assert_eq!((x.frames, x.life_start_ms), (3, Some(10)));
        assert_eq!(x.threads[0].layers, vec![1, 3, 5], "{what}");
        let values: Vec<i32> = scene
            .presentation(0)
            .iter()
            .map(|&f| scene.render_frame(f, &opts()).unwrap().planes[0].data[0])
            .collect();
        assert_eq!(values, vec![1, 10, 12, 14], "{what}");
    }
    // Refused: no composition, a thread without LIFE-START, replicas of other sizes, mixed
    // registration, too many extension codestreams.
    let base = JpxParams {
        composition: Some(composition.clone()),
        extensions: vec![JpxExtensionParams {
            repeat: 3,
            codestreams: 2,
            groups: vec![JpxGroupParams {
                layers: vec![layer(vec![])],
                sets: vec![thread_set.clone()],
            }],
            life_start_ms: Some(0),
        }],
        ..Default::default()
    };
    assert!(jpx_file(&refs, &base).is_ok());
    let refused = |p: &JpxParams, streams: &[&[u8]]| {
        assert!(
            matches!(jpx_file(streams, p), Err(Error::Request(_))),
            "{p:?}"
        );
    };
    refused(
        &JpxParams {
            composition: None,
            ..base.clone()
        },
        &refs,
    );
    let mut p = base.clone();
    p.extensions[0].life_start_ms = None;
    refused(&p, &refs);
    let mut odd = refs.clone();
    let big = stream(8, 8, &[5; 64]);
    odd[4] = &big;
    refused(&base, &odd);
    let mut p = base.clone();
    p.extensions[0].groups[0].layers = vec![layer(vec![reg(1)])];
    refused(&p, &refs);
    let mut p = base;
    p.extensions[0].repeat = 4;
    refused(&p, &refs);
}
