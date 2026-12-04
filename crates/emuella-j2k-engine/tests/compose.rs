// SPDX-License-Identifier: Apache-2.0
//! JPX compositing: files written with layers, registrations, opacity and a composition box,
//! rendered and compared with pixels worked out here, step by step, apart from the renderer.
//! With `EMUELLA_JPX_SEEDS` set to a folder, the files are kept there (the fuzz seeds
//! `tests/data/compose_*.jpx` were made so).

use emuella_j2k_engine::{
    ColourConvert, Composition, EncodeComponent, EncodeParams, Error, Instruction, InstructionSet,
    JpxLayer, JpxLayerParams, JpxParams, Life, MAX_STEPS, Opacity, Registration, RenderOptions,
    Rendered, Scaling, encode, jpx, jpx_file, jpx_render, jpx_scene,
};

/// A lossless codestream of `planes`, each `w` by `h`, 8 bits.
fn stream(w: u32, h: u32, planes: &[Vec<i32>]) -> Vec<u8> {
    let input: Vec<EncodeComponent<'_>> = planes
        .iter()
        .map(|p| EncodeComponent {
            samples: p,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let params = EncodeParams {
        width: w,
        height: h,
        levels: 1,
        reversible: true,
        ..Default::default()
    };
    encode(&input, &params).unwrap()
}

/// Keeps a file written by a test where `EMUELLA_JPX_SEEDS` says.
fn keep(name: &str, file: &[u8]) {
    if let Ok(dir) = std::env::var("EMUELLA_JPX_SEEDS") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("compose_{name}.jpx")),
            file,
        )
        .unwrap();
    }
}

fn plane(w: u32, h: u32, f: impl Fn(u32, u32) -> i32) -> Vec<i32> {
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| f(x, y))
        .collect()
}

/// A render area kept here as straight RGBA in 0 to 1.
struct Area {
    w: u32,
    px: Vec<[f64; 4]>,
}

impl Area {
    fn new(w: u32, h: u32) -> Self {
        Area {
            w,
            px: vec![[0.0; 4]; (w * h) as usize],
        }
    }

    /// Porter-Duff "over" with straight alpha.
    fn over(&mut self, x: u32, y: u32, c: [f64; 3], a: f64) {
        let d = &mut self.px[(y * self.w + x) as usize];
        let out_a = a + d[3] * (1.0 - a);
        let da = d[3];
        for (dk, ck) in d.iter_mut().zip(c) {
            *dk = if out_a > 0.0 {
                (ck * a + *dk * da * (1.0 - a)) / out_a
            } else {
                0.0
            };
        }
        d[3] = out_a;
    }

    fn check(&self, r: &Rendered, tolerance: i32) {
        assert_eq!((r.width, self.w), (self.w, r.width));
        assert!(!r.grey);
        let max = f64::from((1 << r.planes[0].precision) - 1);
        for (i, p) in self.px.iter().enumerate() {
            for (k, v) in p.iter().enumerate() {
                let want = (v * max).round() as i32;
                let got = r.planes[k].data[i];
                assert!(
                    (got - want).abs() <= tolerance,
                    "pixel {i} ({}, {}) channel {k}: {got}, expected {want}",
                    i as u32 % self.w,
                    i as u32 / self.w
                );
            }
        }
    }
}

fn opts() -> RenderOptions<'static> {
    RenderOptions {
        max_samples: Some(1 << 24),
        ..Default::default()
    }
}

fn place(x: u32, y: u32) -> Instruction {
    Instruction {
        offset: Some((x, y)),
        ..Default::default()
    }
}

#[test]
fn crop_offset_scale_and_straight_opacity() {
    // Layer 0: RGB 8x6, opaque. Layer 1: RGBA 4x4, opacity the last channel.
    let bg = [
        plane(8, 6, |x, y| (x * 30 + y) as i32),
        plane(8, 6, |_, y| (y * 40) as i32),
        plane(8, 6, |x, _| 255 - (x * 20) as i32),
    ];
    let alpha = |x: u32, y: u32| [0, 255, 128, 64][((x + y) % 4) as usize];
    let fg = [
        plane(4, 4, |x, y| (200 - x * 10 - y) as i32),
        plane(4, 4, |x, _| (x * 50) as i32),
        plane(4, 4, |_, y| (y * 60) as i32),
        plane(4, 4, alpha),
    ];
    let streams = [stream(8, 6, &bg), stream(4, 4, &fg)];
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let crop_set = |scaling| {
        let comp = Composition {
            width: 14,
            height: 11,
            loops: 0,
            sets: vec![
                InstructionSet {
                    instructions: vec![place(1, 2)],
                    ..Default::default()
                },
                InstructionSet {
                    instructions: vec![Instruction {
                        offset: Some((5, 3)),
                        size: Some((4, 6)),
                        crop: Some((1, 1, 2, 3)),
                        rotation: None,
                        life: None,
                    }],
                    ..Default::default()
                },
            ],
        };
        let params = JpxParams {
            layers: vec![
                JpxLayerParams::default(),
                JpxLayerParams {
                    opacity: Some(Opacity::Last),
                    ..Default::default()
                },
            ],
            composition: Some(comp),
            ..Default::default()
        };
        let file = jpx_file(&refs, &params).unwrap();
        keep("crop", &file);
        let o = RenderOptions { scaling, ..opts() };
        (jpx_render(&file, 0, &o).unwrap(), file)
    };
    let (r, file) = crop_set(Scaling::Nearest);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.layers.len(), 2);
    assert_eq!(scene.frames.len(), 1);
    assert_eq!(scene.frames[0].duration_ms, None);
    assert_eq!(scene.layers[1].opacity, Some(Opacity::Last));

    let mut want = Area::new(14, 11);
    for y in 0..6 {
        for x in 0..8 {
            let k = (y * 8 + x) as usize;
            let c = [0, 1, 2].map(|i| f64::from(bg[i][k]) / 255.0);
            want.over(x + 1, y + 2, c, 1.0);
        }
    }
    // The crop (1,1)-(3,4), 2x3, scaled to 4x6: each sample doubled both ways.
    for v in 0..6 {
        for u in 0..4 {
            let (sx, sy) = (1 + u / 2, 1 + v / 2);
            let k = (sy * 4 + sx) as usize;
            let c = [0, 1, 2].map(|i| f64::from(fg[i][k]) / 255.0);
            want.over(5 + u, 3 + v, c, f64::from(fg[3][k]) / 255.0);
        }
    }
    want.check(&r, 1);
    assert!(!r.opaque());

    // Bilinear scaling of the same crop agrees where the source samples repeat exactly: the
    // outer target samples, whose centres clamp to the crop's edge samples' centres.
    let (b, _) = crop_set(Scaling::Bilinear);
    for (x, y) in [(5, 3), (8, 3), (5, 8), (8, 8), (2, 2)] {
        let k = (y * 14 + x) as usize;
        for p in 0..4 {
            assert!((b.planes[p].data[k] - r.planes[p].data[k]).abs() <= 1);
        }
    }
}

#[test]
fn bilinear_interpolates_between_sample_centres() {
    let s = stream(2, 1, &[plane(2, 1, |x, _| [0, 255][x as usize])]);
    let comp = Composition {
        width: 4,
        height: 1,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![Instruction {
                size: Some((4, 1)),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let file = jpx_file(
        &[&s],
        &JpxParams {
            composition: Some(comp),
            ..Default::default()
        },
    )
    .unwrap();
    let o = RenderOptions {
        scaling: Scaling::Bilinear,
        ..opts()
    };
    let r = jpx_render(&file, 0, &o).unwrap();
    assert!(r.grey);
    // Target centres 0.5, 1.5, 2.5, 3.5 at source positions -0.25 (clamped), 0.25, 0.75, 1.25
    // (clamped): 0, 63.75, 191.25, 255.
    assert_eq!(r.planes[0].data, vec![0, 64, 191, 255]);
    let r = jpx_render(&file, 0, &opts()).unwrap();
    assert_eq!(r.planes[0].data, vec![0, 0, 255, 255]);
    assert!(r.opaque());
}

#[test]
fn premultiplied_and_chroma_key() {
    let bg = [
        plane(4, 4, |_, _| 40),
        plane(4, 4, |_, _| 80),
        plane(4, 4, |_, _| 120),
    ];
    // Premultiplied: colour already times opacity.
    let a = |x: u32, _| [255, 128, 0, 51][x as usize];
    let straight = [200, 100, 50];
    let pm: Vec<Vec<i32>> = (0..3)
        .map(|c| plane(4, 4, |x, y| (straight[c] * a(x, y) + 127) / 255))
        .chain(std::iter::once(plane(4, 4, a)))
        .collect();
    // Chroma keyed: (10, 20, 30) transparent.
    let key = |x: u32, y: u32| (x + y).is_multiple_of(2);
    let ck: Vec<Vec<i32>> = (0..3)
        .map(|c| {
            plane(4, 4, |x, y| {
                if key(x, y) {
                    [10, 20, 30][c]
                } else {
                    [250, 5, 99][c]
                }
            })
        })
        .collect();
    let streams = [stream(4, 4, &bg), stream(4, 4, &pm), stream(4, 4, &ck)];
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let comp = Composition {
        width: 4,
        height: 8,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![place(0, 0), place(0, 0), place(0, 4)],
            ..Default::default()
        }],
    };
    let params = JpxParams {
        layers: vec![
            JpxLayerParams::default(),
            JpxLayerParams {
                opacity: Some(Opacity::LastPremultiplied),
                ..Default::default()
            },
            JpxLayerParams {
                opacity: Some(Opacity::ChromaKey(vec![10, 20, 30])),
                ..Default::default()
            },
        ],
        composition: Some(comp),
        ..Default::default()
    };
    let file = jpx_file(&refs, &params).unwrap();
    keep("opacity", &file);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(
        scene.layers[2].opacity,
        Some(Opacity::ChromaKey(vec![10, 20, 30]))
    );
    let r = jpx_render(&file, 0, &opts()).unwrap();
    let mut want = Area::new(4, 8);
    for y in 0..4 {
        for x in 0..4 {
            want.over(x, y, [40.0, 80.0, 120.0].map(|v| v / 255.0), 1.0);
            // The premultiplied layer as straight colour.
            let al = f64::from(a(x, y)) / 255.0;
            let k = (y * 4 + x) as usize;
            if al > 0.0 {
                let c = [0, 1, 2].map(|i| f64::from(pm[i][k]) / 255.0 / al);
                want.over(x, y, c, al);
            }
            // The keyed layer on an empty area below.
            let c = [0, 1, 2].map(|i| f64::from(ck[i][k]) / 255.0);
            want.over(x, y + 4, c, if key(x, y) { 0.0 } else { 1.0 });
        }
    }
    want.check(&r, 1);
}

#[test]
fn several_codestreams_registered_in_one_layer() {
    // Red and green at 8x6; blue at 4x3 on every other grid point; alpha at 8x6 one grid point
    // to the right (XO 1). The regions [0,8), [0,8) and [1,9) meet in [1,8), rounded outwards
    // to the layer's samples 0 to 8.
    let rg = [
        plane(8, 6, |x, y| (x * 31 + y) as i32),
        plane(8, 6, |x, y| (y * 41 + x) as i32),
    ];
    let b = [plane(4, 3, |x, y| (x * 60 + y * 7) as i32)];
    let al = [plane(8, 6, |x, _| if x % 3 == 0 { 255 } else { 100 })];
    let streams = [stream(8, 6, &rg), stream(4, 3, &b), stream(8, 6, &al)];
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let reg = |codestream, xr, xo| Registration {
        codestream,
        xr,
        yr: xr,
        xo,
        yo: 0,
    };
    let layer = JpxLayerParams {
        codestreams: vec![reg(0, 1, 0), reg(1, 2, 0), reg(2, 1, 1)],
        grid: (1, 1),
        opacity: Some(Opacity::Last),
        ..Default::default()
    };
    // A second layer: codestream 0 on a grid of 2, so half its size.
    let half = JpxLayerParams {
        codestreams: vec![reg(0, 1, 0)],
        grid: (2, 2),
        ..Default::default()
    };
    let comp = Composition {
        width: 8,
        height: 10,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![place(0, 0), place(0, 7)],
            ..Default::default()
        }],
    };
    let params = JpxParams {
        layers: vec![layer, half],
        composition: Some(comp),
        // The second layer's two channels (codestream 0's) as greyscale: the first is grey.
        color_spaces: vec![16, 17],
        ..Default::default()
    };
    let file = jpx_file(&refs, &params).unwrap();
    keep("creg", &file);
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.layers[0].registered);
    assert_eq!(scene.layers[0].codestreams.len(), 3);
    assert_eq!(scene.layer_size(0).unwrap(), (8, 6));
    assert_eq!(scene.layer_size(1).unwrap(), (4, 3));
    let r = jpx_render(&file, 0, &opts()).unwrap();
    let mut want = Area::new(8, 10);
    for y in 0..6 {
        for x in 0..8_u32 {
            let k = (y * 8 + x) as usize;
            let red = rg[0][k];
            let green = rg[1][k];
            let blue = b[0][(y / 2 * 4 + x / 2) as usize];
            // Grid point x lies in alpha's sample (x - 1), the first point clamped to 0.
            let ax = x.saturating_sub(1_u32);
            let alpha = al[0][(y * 8 + ax) as usize];
            want.over(
                x,
                y,
                [red, green, blue].map(|v| f64::from(v) / 255.0),
                f64::from(alpha) / 255.0,
            );
        }
    }
    for y in 0..3 {
        for x in 0..4 {
            // Layer sample x at grid point 2x: codestream 0's sample 2x, its first channel.
            let v = f64::from(rg[0][(2 * y * 8 + 2 * x) as usize]) / 255.0;
            want.over(x, y + 7, [v; 3], 1.0);
        }
    }
    want.check(&r, 1);
}

/// Each layer a flat colour, 4x4, so frames are told apart by what shows.
fn flat_layers(colours: &[[i32; 3]]) -> Vec<Vec<u8>> {
    colours
        .iter()
        .map(|c| stream(4, 4, &c.map(|v| plane(4, 4, |_, _| v))))
        .collect()
}

#[test]
fn animation_timing_and_persistence() {
    let streams = flat_layers(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let at = |x, ticks, persist| Instruction {
        offset: Some((x, 0)),
        life: Some(Life {
            ticks,
            persist,
            next_use: 0,
        }),
        ..Default::default()
    };
    let comp = Composition {
        width: 8,
        height: 4,
        loops: 255,
        sets: vec![InstructionSet {
            repeat: 0,
            tick: 40,
            // Red persists; green does not; blue is drawn in the right half.
            instructions: vec![at(0, 2, true), at(2, 3, false), at(4, 1, false)],
        }],
    };
    let file = jpx_file(
        &refs,
        &JpxParams {
            composition: Some(comp),
            ..Default::default()
        },
    )
    .unwrap();
    keep("animation", &file);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.composition.as_ref().unwrap().loops, 255);
    let durations: Vec<_> = scene.frames.iter().map(|f| f.duration_ms).collect();
    assert_eq!(durations, vec![Some(80), Some(120), Some(40)]);
    let pixel =
        |r: &Rendered, x: u32| -> [i32; 4] { [0, 1, 2, 3].map(|p| r.planes[p].data[x as usize]) };
    let frames: Vec<Rendered> = (0..3)
        .map(|f| jpx_render(&file, f, &opts()).unwrap())
        .collect();
    assert_eq!(frames[1].duration_ms, Some(120));
    // Frame 0: red on the left half.
    assert_eq!(pixel(&frames[0], 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&frames[0], 5), [0, 0, 0, 0]);
    // Frame 1: red under green, green from x 2.
    assert_eq!(pixel(&frames[1], 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&frames[1], 3), [0, 255, 0, 255]);
    assert_eq!(pixel(&frames[1], 5), [0, 255, 0, 255]);
    // Frame 2: green has gone (it did not persist); red stays; blue from x 4.
    assert_eq!(pixel(&frames[2], 3), [255, 0, 0, 255]);
    assert_eq!(pixel(&frames[2], 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&frames[2], 4), [0, 0, 255, 255]);
    assert!(jpx_render(&file, 3, &opts()).is_err());
}

#[test]
fn life_zero_joins_frames_repeats_and_reuse() {
    let streams = flat_layers(&[[255, 0, 0], [0, 255, 0], [0, 0, 255], [9, 9, 9]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let ins = |ticks, next_use| Instruction {
        life: Some(Life {
            ticks,
            persist: false,
            next_use,
        }),
        ..Default::default()
    };
    let comp = Composition {
        width: 4,
        height: 4,
        loops: 1,
        sets: vec![
            // Layer 0 then layer 1 in one frame (LIFE 0 joins them), layer 0 named again three
            // instructions on.
            InstructionSet {
                repeat: 0,
                tick: 10,
                instructions: vec![ins(0, 3), ins(5, 0)],
            },
            // Repeated once: layer 2 (fresh), then layer 0 (reused), then layer 3, then none
            // left: the timeline ends.
            InstructionSet {
                repeat: 5,
                tick: 0,
                instructions: vec![ins(1, 0)],
            },
        ],
    };
    let file = jpx_file(
        &refs,
        &JpxParams {
            composition: Some(comp),
            ..Default::default()
        },
    )
    .unwrap();
    let scene = jpx_scene(&file).unwrap();
    let layers: Vec<usize> = scene.steps.iter().map(|s| s.layer).collect();
    assert_eq!(layers, vec![0, 1, 2, 0, 3]);
    assert!(!scene.truncated);
    let frames: Vec<_> = scene
        .frames
        .iter()
        .map(|f| (f.steps.clone(), f.duration_ms))
        .collect();
    assert_eq!(
        frames,
        vec![
            (0..2, Some(50)),
            (2..3, Some(0)),
            (3..4, Some(0)),
            (4..5, Some(0))
        ]
    );
    let r = jpx_render(&file, 0, &opts()).unwrap();
    assert_eq!([r.planes[0].data[0], r.planes[1].data[0]], [0, 255]);
    let r = jpx_render(&file, 2, &opts()).unwrap();
    assert_eq!([r.planes[0].data[0], r.planes[1].data[0]], [255, 0]);
}

#[test]
fn without_a_composition_the_first_layer_shows() {
    let streams = flat_layers(&[[1, 2, 3], [4, 5, 6]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let file = jpx_file(&refs, &JpxParams::default()).unwrap();
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.composition.is_none());
    assert_eq!(scene.layers.len(), 2);
    assert_eq!(scene.frames.len(), 1);
    let r = jpx_render(&file, 0, &opts()).unwrap();
    assert_eq!((r.width, r.height), (4, 4));
    assert!(r.opaque());
    assert_eq!([0, 1, 2].map(|p| r.planes[p].data[7]), [1, 2, 3]);
    // A JP2 file reads as one layer too.
    let jp2 = stream(4, 4, &[plane(4, 4, |x, _| x as i32 * 9)]);
    let r = jpx_render(&jp2_of(&jp2), 0, &opts()).unwrap();
    assert!(r.grey);
    assert_eq!(&r.planes[0].data[..4], &[0, 9, 18, 27]);
}

/// A minimal JP2 file of one greyscale codestream.
fn jp2_of(cs: &[u8]) -> Vec<u8> {
    let b = |k: &[u8; 4], body: &[u8]| {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(k);
        v.extend_from_slice(body);
        v
    };
    let ihdr = b(b"ihdr", &[0, 0, 0, 4, 0, 0, 0, 4, 0, 1, 7, 7, 0, 0]);
    let colr = b(b"colr", &[1, 0, 0, 0, 0, 0, 17]);
    [
        b(b"jP  ", &[13, 10, 0x87, 10]),
        b(b"ftyp", b"jp2 \0\0\0\0jp2 "),
        b(b"jp2h", &[ihdr, colr].concat()),
        b(b"jp2c", cs),
    ]
    .concat()
}

#[test]
fn colour_spaces_and_the_hook() {
    // sYCC: Y 128, Cb 128, Cr 200 -> R = 128 + 1.402 * 72 = 228.9, G = 128 - 0.714136 * 72
    // = 76.6, B = 128.
    let ycc = stream(2, 2, &[128, 128, 200].map(|v| plane(2, 2, |_, _| v)));
    let grey = stream(2, 2, &[plane(2, 2, |_, _| 77)]);
    let other = stream(2, 2, &[10, 20, 30].map(|v| plane(2, 2, |_, _| v)));
    let comp = Composition {
        width: 6,
        height: 2,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![place(0, 0), place(2, 0), place(4, 0)],
            ..Default::default()
        }],
    };
    let file = jpx_file(
        &[&ycc, &grey, &other],
        &JpxParams {
            color_spaces: vec![18, 17, 21],
            composition: Some(comp),
            ..Default::default()
        },
    )
    .unwrap();
    // ROMM-RGB is left to the hook.
    let e = jpx_render(&file, 0, &opts()).unwrap_err();
    assert!(matches!(e, Error::Unsupported(_)), "{e}");
    struct Swap;
    impl ColourConvert for Swap {
        fn to_srgb(&self, layer: &JpxLayer<'_>, colour: &mut Vec<Vec<f32>>) -> Result<bool, Error> {
            assert_eq!(
                layer.colour(),
                emuella_j2k_engine::LayerColour::Enumerated(21)
            );
            colour.reverse();
            Ok(true)
        }
    }
    let o = RenderOptions {
        colour: Some(&Swap),
        ..opts()
    };
    let r = jpx_render(&file, 0, &o).unwrap();
    let px = |x: usize| [0, 1, 2, 3].map(|p| r.planes[p].data[x]);
    assert_eq!(px(0), [229, 77, 128, 255]);
    assert_eq!(px(2), [77, 77, 77, 255]);
    assert_eq!(px(4), [30, 20, 10, 255]);
}

#[test]
fn hostile_compositions_fail_cleanly() {
    let s = stream(4, 4, &[plane(4, 4, |_, _| 1)]);
    // Two layers, so two instructions each draw one.
    let write = |comp: Composition| {
        jpx_file(
            &[&s, &s],
            &JpxParams {
                composition: Some(comp),
                ..Default::default()
            },
        )
        .unwrap()
    };
    // A huge render area against the sample limit.
    let file = write(Composition {
        width: u32::MAX,
        height: u32::MAX,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![place(0, 0)],
            ..Default::default()
        }],
    });
    assert!(matches!(
        jpx_render(&file, 0, &opts()),
        Err(Error::Limit(_))
    ));
    // A huge scaling and crop past the layer, in a small area: clipped, done quickly.
    let file = write(Composition {
        width: 16,
        height: 16,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![
                Instruction {
                    offset: Some((u32::MAX, 3)),
                    size: Some((u32::MAX, u32::MAX)),
                    crop: Some((3, 3, u32::MAX, u32::MAX)),
                    rotation: None,
                    life: None,
                },
                Instruction {
                    offset: Some((0, 0)),
                    size: Some((u32::MAX, u32::MAX)),
                    crop: Some((3, 3, u32::MAX, u32::MAX)),
                    rotation: None,
                    life: None,
                },
            ],
            ..Default::default()
        }],
    });
    let r = jpx_render(&file, 0, &opts()).unwrap();
    assert_eq!(r.planes[1].data[0], 255);
    // A layer reused forever, zero ticks, the set repeated as often as it can be: the
    // timeline is cut at MAX_STEPS.
    let file = write(Composition {
        width: 4,
        height: 4,
        loops: 255,
        sets: vec![InstructionSet {
            repeat: u16::MAX,
            tick: 0,
            instructions: vec![
                Instruction {
                    life: Some(Life {
                        ticks: 0,
                        persist: true,
                        next_use: 1,
                    }),
                    ..Default::default()
                };
                2
            ],
        }],
    });
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.truncated);
    assert_eq!(scene.steps.len(), MAX_STEPS);
    assert_eq!(scene.frames.len(), 1);
    // Drawing all of them passes a work limit.
    let o = RenderOptions {
        max_work: Some(100_000),
        ..opts()
    };
    assert!(matches!(jpx_render(&file, 0, &o), Err(Error::Limit(_))));
    // Writing refuses mixed instruction fields and a chroma key past its bits.
    let mixed = JpxParams {
        composition: Some(Composition {
            width: 1,
            height: 1,
            loops: 0,
            sets: vec![InstructionSet {
                instructions: vec![place(0, 0), Instruction::default()],
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    assert!(jpx_file(&[&s], &mixed).is_err());
    let key = JpxParams {
        layers: vec![JpxLayerParams {
            opacity: Some(Opacity::ChromaKey(vec![256])),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(jpx_file(&[&s], &key).is_err());
    // A chroma key needs one value for each of the layer's channels (M.11.7.6), no fewer.
    let one = plane(4, 4, |_, _| 1);
    let rgb = stream(4, 4, &[one.clone(), one.clone(), one]);
    let keys = |k: Vec<i64>| JpxParams {
        layers: vec![JpxLayerParams {
            opacity: Some(Opacity::ChromaKey(k)),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(jpx_file(&[&rgb], &keys(vec![1, 2])).is_err());
    assert!(jpx_file(&[&rgb], &keys(vec![1, 2, 3])).is_ok());
    // Truncated and odd boxes read as errors, never panics.
    let file = write(Composition {
        width: 4,
        height: 4,
        loops: 0,
        sets: vec![InstructionSet {
            instructions: vec![place(1, 1)],
            ..Default::default()
        }],
    });
    let at = file.windows(4).position(|w| w == b"inst").unwrap();
    for cut in 0..file.len() {
        let mut f = file.clone();
        if cut < at + 20 {
            f[at + 4 + cut % 16] ^= 0xff;
        } else {
            f.truncate(cut);
        }
        if let Ok(scene) = jpx_scene(&f) {
            let _ = scene.render(0, &opts());
        }
    }
}

/// An instruction of `ticks` ticks, its layer used again `next_use` on.
fn timed(ticks: u32, persist: bool, next_use: u32) -> Instruction {
    Instruction {
        life: Some(Life {
            ticks,
            persist,
            next_use,
        }),
        ..Default::default()
    }
}

fn composed(refs: &[&[u8]], sets: Vec<InstructionSet>, loops: u8) -> Vec<u8> {
    jpx_file(
        refs,
        &JpxParams {
            composition: Some(Composition {
                width: 4,
                height: 4,
                loops,
                sets,
            }),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn infinite_life_repeat_and_loop() {
    let streams = flat_layers(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    // An infinite life ends the timeline: the third instruction is never carried out.
    let file = composed(
        &refs,
        vec![InstructionSet {
            repeat: 0,
            tick: 10,
            instructions: vec![
                timed(2, true, 0),
                timed(Life::FOREVER, false, 0),
                timed(1, true, 0),
            ],
        }],
        Composition::LOOP_FOREVER,
    );
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.composition.as_ref().unwrap().loops_forever());
    assert_eq!(scene.steps.len(), 2);
    let durations: Vec<_> = scene.frames.iter().map(|f| f.duration_ms).collect();
    assert_eq!(durations, vec![Some(20), None]);
    assert_eq!(scene.endless, None);
    assert_eq!(jpx_render(&file, 1, &opts()).unwrap().duration_ms, None);

    // Repeated without end, two layers each used again two instructions on: the second turn
    // starts from the first's state again, so frames 2 and 3 repeat forever.
    let file = composed(
        &refs[..2],
        vec![InstructionSet {
            repeat: InstructionSet::FOREVER,
            tick: 5,
            instructions: vec![timed(1, false, 2), timed(3, false, 2)],
        }],
        0,
    );
    let scene = jpx_scene(&file).unwrap();
    let layers: Vec<usize> = scene.steps.iter().map(|s| s.layer).collect();
    assert_eq!(layers, vec![0, 1, 0, 1]);
    assert_eq!(scene.endless, Some(2..4));
    assert!(!scene.truncated);
    let durations: Vec<_> = scene.frames.iter().map(|f| f.duration_ms).collect();
    assert_eq!(durations, vec![Some(5), Some(15), Some(5), Some(15)]);
    let r = jpx_render(&file, 3, &opts()).unwrap();
    assert_eq!([r.planes[0].data[0], r.planes[1].data[0]], [0, 255]);

    // Without end but with no layer reused: the layers run out.
    let file = composed(
        &refs,
        vec![InstructionSet {
            repeat: InstructionSet::FOREVER,
            tick: 1,
            instructions: vec![timed(1, true, 0)],
        }],
        0,
    );
    let scene = jpx_scene(&file).unwrap();
    assert_eq!((scene.steps.len(), scene.endless.clone()), (3, None));
    // Without end, its turns never ending a frame: cut at MAX_STEPS.
    let file = composed(
        &refs[..1],
        vec![InstructionSet {
            repeat: InstructionSet::FOREVER,
            tick: 1,
            instructions: vec![timed(0, true, 1)],
        }],
        0,
    );
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.truncated && scene.endless.is_none());
    assert_eq!(scene.steps.len(), MAX_STEPS);
    // A reuse map that grows each turn is not searched for long: still bounded.
    let file = composed(
        &refs[..1],
        vec![InstructionSet {
            repeat: InstructionSet::FOREVER,
            tick: 1,
            instructions: vec![timed(1, true, 1), timed(1, true, 1 << 20)],
        }],
        0,
    );
    let scene = jpx_scene(&file).unwrap();
    assert!(scene.steps.len() <= MAX_STEPS);
}

#[test]
fn reader_requirements_name_the_features_written() {
    // Features Cor. 4 to T.801 deprecates, which writers shall not include.
    const DEPRECATED: [u16; 21] = [
        1, 3, 8, 12, 18, 19, 20, 22, 24, 27, 29, 31, 42, 43, 45, 46, 63, 64, 65, 66, 70,
    ];
    let has = |file: &[u8], wanted: &[u16], not: &[u16]| {
        let r = jpx(file).unwrap().requirements;
        for f in DEPRECATED {
            assert!(!r.contains(&f), "deprecated feature {f} in {r:?}");
        }
        for f in wanted {
            assert!(r.contains(f), "feature {f} missing from {r:?}");
        }
        for f in not {
            assert!(!r.contains(f), "feature {f} in {r:?}");
        }
    };
    let streams = flat_layers(&[[1, 2, 3], [4, 5, 6], [7, 8, 9]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    // Plain layers: no opacity, no compositing, one codestream each, no animation or scaling.
    let plain = jpx_file(&refs, &JpxParams::default()).unwrap();
    has(&plain, &[2, 5], &[9, 10, 11, 13, 17, 21, 23, 25, 32, 33]);
    // A still composition, one layer scaled.
    let still = jpx_file(
        &refs[..2],
        &JpxParams {
            composition: Some(Composition {
                width: 4,
                height: 4,
                loops: 0,
                sets: vec![InstructionSet {
                    instructions: vec![
                        Instruction {
                            size: Some((4, 4)),
                            ..Default::default()
                        },
                        Instruction {
                            size: Some((2, 2)),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
            }),
            ..Default::default()
        },
    )
    .unwrap();
    has(&still, &[17, 33], &[21, 25, 26]);
    // Animated: opacity, premultiplied opacity, a chroma key, two codestreams in one layer
    // (one at half resolution), the first layer covering the area, reuse, both kinds of frame.
    let rgba = stream(4, 4, &[1, 2, 3, 255].map(|v| plane(4, 4, |_, _| v)));
    let half = stream(2, 2, &[plane(2, 2, |_, _| 9)]);
    let two = stream(4, 4, &[1, 2].map(|v| plane(4, 4, |_, _| v)));
    let reg = |codestream, s| Registration {
        codestream,
        xr: s,
        yr: s,
        xo: 0,
        yo: 0,
    };
    let file = jpx_file(
        &[&rgba, &rgba, &streams[0], &two, &half],
        &JpxParams {
            layers: vec![
                JpxLayerParams {
                    opacity: Some(Opacity::Last),
                    ..Default::default()
                },
                JpxLayerParams {
                    opacity: Some(Opacity::LastPremultiplied),
                    ..Default::default()
                },
                JpxLayerParams {
                    opacity: Some(Opacity::ChromaKey(vec![1, 2, 3])),
                    ..Default::default()
                },
                JpxLayerParams {
                    codestreams: vec![reg(3, 1), reg(4, 2)],
                    ..Default::default()
                },
            ],
            composition: Some(Composition {
                width: 4,
                height: 4,
                loops: 0,
                sets: vec![InstructionSet {
                    repeat: 0,
                    tick: 10,
                    instructions: vec![
                        timed(1, true, 4),
                        timed(1, false, 0),
                        timed(1, false, 0),
                        timed(1, true, 0),
                        timed(1, true, 0),
                    ],
                }],
            }),
            ..Default::default()
        },
    )
    .unwrap();
    has(&file, &[9, 10, 11, 17, 21, 25, 28, 30, 32], &[26, 33]);
    // Not covering: the first layer placed off the origin; no reuse; all persisting.
    let off = composed(
        &refs[..2],
        vec![InstructionSet {
            repeat: 0,
            tick: 1,
            instructions: vec![
                Instruction {
                    offset: Some((1, 0)),
                    ..timed(1, true, 0)
                },
                Instruction {
                    offset: Some((0, 0)),
                    ..timed(1, true, 0)
                },
            ],
        }],
        0,
    );
    // Animation (25) is listed with 26, not replaced by it.
    has(&off, &[25, 26], &[28, 30, 32, 33]);
}

/// A JPX file's first layer's opacity is in its JP2 header's channel definitions too, for
/// JP2 readers, where no other layer would take them as its own; the rendering is unchanged.
#[test]
fn the_first_layers_opacity_reaches_the_jp2_header() {
    use emuella_j2k_engine::{apply_jp2, codestream_of};
    let rgba = stream(
        4,
        4,
        &[10, 20, 30, 128].map(|v| plane(4, 4, move |x, _| v + x as i32)),
    );
    let rgb = stream(4, 4, &[1, 2, 3].map(|v| plane(4, 4, |_, _| v)));
    let header_defs = |file: &[u8]| codestream_of(file).unwrap().1.unwrap().channel_definitions;
    let straight = vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)];
    for (opacity, defs, want) in [
        (Some(Opacity::Last), vec![], straight.clone()),
        (Some(Opacity::LastPremultiplied), vec![], {
            let mut p = straight.clone();
            p[3].1 = 2;
            p
        }),
        (None, straight.clone(), straight.clone()),
        (None, vec![], vec![]),
    ] {
        let params = JpxParams {
            layers: vec![JpxLayerParams {
                opacity: opacity.clone(),
                channel_definitions: defs,
                ..Default::default()
            }],
            ..Default::default()
        };
        let file = jpx_file(&[&rgba], &params).unwrap();
        assert_eq!(header_defs(&file), want, "{opacity:?}");
        let (cs, info) = codestream_of(&file).unwrap();
        let planes = emuella_j2k_engine::decode(
            &emuella_j2k_engine::parse(cs).unwrap(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(apply_jp2(planes, &info.unwrap()).unwrap().len(), 4);
        let r = jpx_render(&file, 0, &opts()).unwrap();
        assert_eq!(r.opaque(), want.is_empty(), "{opacity:?}");
    }
    // A second layer with no channel definitions of its own would take the header's: none.
    let params = JpxParams {
        layers: vec![
            JpxLayerParams {
                opacity: Some(Opacity::Last),
                ..Default::default()
            },
            JpxLayerParams::default(),
        ],
        ..Default::default()
    };
    let file = jpx_file(&[&rgba, &rgb], &params).unwrap();
    assert!(header_defs(&file).is_empty());
}

/// The bytes T.801 (06/2021) fixes in a written JPX file: `ftyp` MinV 1 (M.8), enumerated
/// `colr` APPROX 1 (M.11.7.2), and an instruction set's LIFE/PERSIST/NEXT-USE flag as ITYP
/// 0x0008 (Table M.38). A set typed with the reserved 0x0004 is refused; GREPT counts the
/// showings after the first.
#[test]
fn jpx_box_fields_follow_the_2021_text() {
    let streams = flat_layers(&[[1, 2, 3], [4, 5, 6]]);
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    let file = composed(
        &refs,
        vec![InstructionSet {
            repeat: 0,
            tick: 10,
            instructions: vec![timed(1, true, 0), timed(1, true, 0)],
        }],
        2,
    );
    let find = |kind: &[u8; 4]| file.windows(4).position(|w| w == kind).unwrap() + 4;
    let ftyp = find(b"ftyp");
    assert_eq!(&file[ftyp..ftyp + 8], b"jpx \0\0\0\x01");
    let colr = find(b"colr");
    assert_eq!(&file[colr..colr + 3], &[1, 0, 1]);
    let inst = find(b"inst");
    assert_eq!(&file[inst..inst + 2], &[0, 8]);
    let scene = jpx_scene(&file).unwrap();
    assert_eq!(scene.frames.len(), 2);
    assert_eq!(scene.composition.as_ref().unwrap().repeats(), Some(2));
    // The same set typed 0x0004 (reserved) is refused rather than misread.
    let mut old = file.clone();
    old[inst + 1] = 4;
    assert!(matches!(jpx_scene(&old), Err(Error::Unsupported(_))));
    // GREPT 255: without end.
    let forever = composed(
        &refs,
        vec![InstructionSet {
            repeat: 0,
            tick: 10,
            instructions: vec![timed(1, true, 0)],
        }],
        Composition::LOOP_FOREVER,
    );
    let c = jpx_scene(&forever).unwrap().composition.unwrap();
    assert_eq!(c.repeats(), None);
}
