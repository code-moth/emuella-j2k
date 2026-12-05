// SPDX-License-Identifier: Apache-2.0
//! The engine against OpenJPEG's decodes of the files in `tests/data` (written by
//! `tests/data/make_fixtures.py`), and its own areas, threads, stops and damage.

use emuella_j2k_engine::{
    DecodeParams, Error, Plane, codestream_of, decode, decode_stoppable, decode_with_stop, parse,
};

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DATA}/{name}")).unwrap()
}

fn decode_file(bytes: &[u8], params: &DecodeParams) -> Result<Vec<Plane>, Error> {
    let (cs, _) = codestream_of(bytes)?;
    decode(&parse(cs)?, params)
}

fn hash(planes: &[Plane]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in planes
        .iter()
        .flat_map(|p| p.data.iter().flat_map(|v| v.to_le_bytes()))
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Every file at full resolution, one level down and one layer, as OpenJPEG decodes it.
#[test]
fn every_file_decodes_as_openjpeg_decodes_it() {
    let expected = std::fs::read_to_string(format!("{DATA}/expected.txt")).unwrap();
    let mut checked = 0;
    for line in expected.lines() {
        let [name, request, want] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line}")
        };
        let params = match request {
            "full" => DecodeParams::default(),
            "reduce1" => DecodeParams {
                reduce: 1,
                ..Default::default()
            },
            _ => DecodeParams {
                layers: Some(1),
                ..Default::default()
            },
        };
        // OpenJPEG's reduced size is ⌈size / 2⌉, the standard's ⌈x1 / 2⌉ − ⌈x0 / 2⌉: they
        // differ where the image begins at an odd coordinate, as these do.
        if request == "reduce1" && matches!(name, "offset_tiles.j2k" | "ht_tiles.j2c") {
            continue;
        }
        let planes =
            decode_file(&read(name), &params).unwrap_or_else(|e| panic!("{name} {request}: {e}"));
        assert_eq!(format!("{:016x}", hash(&planes)), want, "{name} {request}");
        checked += 1;
    }
    assert!(checked >= 60);
}

/// An area is the full decode's crop, at every reduction, on one thread or several.
#[test]
fn an_area_is_the_whole_images_crop() {
    for name in [
        "tiles.j2k",
        "offset_tiles.j2k",
        "rgb_97.j2k",
        "ht_tiles.j2c",
        "precincts.j2k",
    ] {
        let bytes = read(name);
        for reduce in 0..2 {
            let full = decode_file(
                &bytes,
                &DecodeParams {
                    reduce,
                    ..Default::default()
                },
            )
            .unwrap();
            for (x0, y0, x1, y1) in [
                (0, 0, 9, 7),
                (13, 4, 40, 31),
                (31, 15, 67, 45),
                (66, 44, 67, 45),
            ] {
                for threads in [1, 3] {
                    let params = DecodeParams {
                        area: Some((x0, y0, x1, y1)),
                        reduce,
                        threads,
                        ..Default::default()
                    };
                    let part = decode_file(&bytes, &params).unwrap();
                    for (p, f) in part.iter().zip(&full) {
                        for y in 0..p.height {
                            for x in 0..p.width {
                                let (fx, fy) = (p.x0 + x - f.x0, p.y0 + y - f.y0);
                                assert_eq!(
                                    p.data[(y * p.width + x) as usize],
                                    f.data[(fy * f.width + fx) as usize],
                                    "{name} reduce {reduce} area {:?}",
                                    (x0, y0, x1, y1)
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Components come in the order asked; a raised stop stops; a limit refuses.
#[test]
fn components_stop_and_limits() {
    let bytes = read("rgb_53.j2k");
    let all = decode_file(&bytes, &DecodeParams::default()).unwrap();
    let some = decode_file(
        &bytes,
        &DecodeParams {
            components: Some(vec![2, 0]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!((some[0].component, some[1].component), (2, 0));
    assert_eq!((&some[0].data, &some[1].data), (&all[2].data, &all[0].data));
    let (cs, _) = codestream_of(&bytes).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert_eq!(
        decode_stoppable(&parse(cs).unwrap(), &DecodeParams::default(), Some(&stop)),
        Err(Error::Stopped)
    );
    // A stop function is asked as the flag is read: true stops, false lets the decode run.
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let stopping = || {
        asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    };
    assert_eq!(
        decode_with_stop(&parse(cs).unwrap(), &DecodeParams::default(), &stopping),
        Err(Error::Stopped)
    );
    assert!(asked.load(std::sync::atomic::Ordering::Relaxed) > 0);
    assert_eq!(
        decode_with_stop(&parse(cs).unwrap(), &DecodeParams::default(), &|| false),
        decode(&parse(cs).unwrap(), &DecodeParams::default())
    );
    let limited = DecodeParams {
        max_samples: Some(100),
        ..Default::default()
    };
    assert!(matches!(
        decode_file(&bytes, &limited),
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        decode_file(
            &bytes,
            &DecodeParams {
                components: Some(vec![3]),
                ..Default::default()
            }
        ),
        Err(Error::Request(_))
    ));
}

/// Damaged data is an error or a decode, never a panic: every cut, and bytes changed.
#[test]
fn damage_is_never_a_panic() {
    for name in [
        "rgb_97.j2k",
        "layers.j2k",
        "ht_rgb.j2c",
        "ht_tiles.j2c",
        "rpcl.j2k",
    ] {
        let bytes = read(name);
        for cut in (0..bytes.len()).step_by(7) {
            let _ = decode_file(&bytes[..cut], &DecodeParams::default());
        }
        let mut seed = 0x2545_f491_u32;
        for _ in 0..300 {
            let mut b = bytes.clone();
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let at = seed as usize % b.len();
                b[at] = (seed >> 8) as u8;
            }
            let _ = decode_file(&b, &DecodeParams::default());
        }
    }
}

fn pattern(w: u32, h: u32, p: u32, bits: u32) -> Vec<i32> {
    (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let v = ((3 * x) / 4 + (7 * x + p) % 13 + y * 2 + ((x ^ y) & 31) + (x * y + p) % 7)
                    % 256;
                (((v << bits.saturating_sub(8)) | ((x * 7 + y) % (1 << bits.saturating_sub(8))))
                    & ((1 << bits) - 1)) as i32
            })
        })
        .collect()
}

/// Encode `comps` components of `bits` bits by `params`, decode, and give the largest
/// difference and the PSNR.
fn round_trip(
    comps: u32,
    bits: u32,
    signed: bool,
    params: &emuella_j2k_engine::EncodeParams,
) -> (Vec<u8>, i32, f64) {
    let shift = if signed { 1 << (bits - 1) } else { 0 };
    let planes: Vec<Vec<i32>> = (0..comps)
        .map(|c| {
            pattern(params.width, params.height, c * 5, bits)
                .into_iter()
                .map(|v| v - shift)
                .collect()
        })
        .collect();
    let input: Vec<_> = planes
        .iter()
        .map(|s| emuella_j2k_engine::EncodeComponent {
            samples: s,
            precision: bits,
            signed,
            dx: 1,
            dy: 1,
        })
        .collect();
    let bytes = emuella_j2k_engine::encode(&input, params).unwrap();
    let out = decode_file(&bytes, &DecodeParams::default()).unwrap();
    let mut max = 0;
    let mut sum = 0.0;
    for (o, i) in out.iter().zip(&planes) {
        for (a, b) in o.data.iter().zip(i) {
            max = max.max((a - b).abs());
            sum += f64::from(a - b).powi(2);
        }
    }
    let mse = sum / (planes.len() * planes[0].len()) as f64;
    let peak = f64::from((1_u32 << bits) - 1);
    (
        bytes,
        max,
        if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (peak * peak / mse).log10()
        },
    )
}

/// Every encoder setting round-trips: lossless exactly, quantized within a bound.
#[test]
fn the_encoder_round_trips() {
    use emuella_j2k_engine::{EncodeParams, Progression, TileParts};
    let base = EncodeParams {
        width: 157,
        height: 101,
        ..Default::default()
    };
    let cases: Vec<(&str, u32, u32, bool, EncodeParams)> = vec![
        ("gray", 1, 8, false, base.clone()),
        ("rgb", 3, 8, false, base.clone()),
        (
            "rgba",
            4,
            8,
            false,
            EncodeParams {
                jp2: true,
                ..base.clone()
            },
        ),
        ("u16", 1, 16, false, base.clone()),
        ("signed12", 1, 12, true, base.clone()),
        (
            "no mct",
            3,
            8,
            false,
            EncodeParams {
                mct: false,
                ..base.clone()
            },
        ),
        (
            "tiles and offsets",
            3,
            8,
            false,
            EncodeParams {
                x0: 5,
                y0: 3,
                tile_origin: (1, 2),
                tile_size: Some((40, 33)),
                ..base.clone()
            },
        ),
        (
            "no levels",
            1,
            8,
            false,
            EncodeParams {
                levels: 0,
                ..base.clone()
            },
        ),
        (
            "eight levels",
            1,
            8,
            false,
            EncodeParams {
                levels: 8,
                ..base.clone()
            },
        ),
        (
            "32 by 16 blocks",
            1,
            8,
            false,
            EncodeParams {
                code_block: (5, 4),
                ..base.clone()
            },
        ),
        (
            "RPCL precincts",
            3,
            8,
            false,
            EncodeParams {
                precincts: vec![(4, 4), (5, 5)],
                progression: Progression::Rpcl,
                levels: 3,
                ..base.clone()
            },
        ),
        (
            "PCRL",
            3,
            8,
            false,
            EncodeParams {
                precincts: vec![(5, 5)],
                progression: Progression::Pcrl,
                ..base.clone()
            },
        ),
        (
            "CPRL",
            3,
            8,
            false,
            EncodeParams {
                precincts: vec![(5, 5)],
                progression: Progression::Cprl,
                ..base.clone()
            },
        ),
        (
            "RLCP, SOP and EPH",
            1,
            8,
            false,
            EncodeParams {
                progression: Progression::Rlcp,
                sop: true,
                eph: true,
                ..base.clone()
            },
        ),
        (
            "every block style",
            1,
            8,
            false,
            EncodeParams {
                code_block_style: 0x3f,
                ..base.clone()
            },
        ),
        (
            "bypass",
            3,
            12,
            false,
            EncodeParams {
                code_block_style: 0x01,
                ..base.clone()
            },
        ),
        (
            "HT",
            1,
            8,
            false,
            EncodeParams {
                ht: true,
                ..base.clone()
            },
        ),
        (
            "HT 16 bits in JPH",
            1,
            16,
            false,
            EncodeParams {
                ht: true,
                jp2: true,
                ..base.clone()
            },
        ),
        (
            "HT tiles",
            3,
            8,
            false,
            EncodeParams {
                ht: true,
                tile_size: Some((64, 48)),
                x0: 3,
                y0: 1,
                ..base.clone()
            },
        ),
        (
            "HT refinement",
            3,
            8,
            false,
            EncodeParams {
                ht: true,
                ht_refinement: true,
                ..base.clone()
            },
        ),
        (
            "HT refinement, causal",
            1,
            8,
            false,
            EncodeParams {
                ht: true,
                ht_refinement: true,
                code_block_style: 0x08,
                ..base.clone()
            },
        ),
        (
            "threads",
            3,
            8,
            false,
            EncodeParams {
                threads: 3,
                ..base.clone()
            },
        ),
    ];
    for (name, comps, bits, signed, params) in &cases {
        let (_, max, _) = round_trip(*comps, *bits, *signed, params);
        assert_eq!(max, 0, "{name}");
    }
    for (name, comps, bits, ht, floor) in [
        ("gray", 1, 8, false, 45.0),
        ("rgb", 3, 8, false, 40.0),
        ("u16", 1, 16, false, 75.0),
        ("HT rgb", 3, 8, true, 40.0),
    ] {
        let params = EncodeParams {
            reversible: false,
            ht,
            step: if bits == 16 {
                1.0 / 4096.0
            } else {
                1.0 / 128.0
            },
            ..base.clone()
        };
        let (_, _, psnr) = round_trip(comps, bits, false, &params);
        assert!(psnr > floor, "{name}: {psnr} dB");
    }
    // The NITF writer's profile: tile-parts by resolution, TLM, a comment.
    let nitf = EncodeParams {
        tile_size: Some((64, 64)),
        tile_parts: TileParts::ByResolution,
        tlm: true,
        comment: Some("emuella".into()),
        ..base.clone()
    };
    let (bytes, max, _) = round_trip(1, 12, false, &nitf);
    assert_eq!(max, 0);
    let count = |m: [u8; 2]| bytes.windows(2).filter(|w| *w == m).count();
    assert_eq!(count([0xff, 0x55]), 1, "one TLM");
    assert!(
        count([0xff, 0x90]) >= 6 * 6,
        "six resolutions in each of six tiles"
    );
    assert!(bytes.windows(7).any(|w| w == b"emuella"));
}

/// Quality layers: a codestream cut to a rate holds no more than it, each layer adds to the
/// last, and a last layer of every pass is lossless.
#[test]
fn layers_meet_their_rates() {
    use emuella_j2k_engine::{EncodeParams, Progression};
    let base = EncodeParams {
        width: 211,
        height: 173,
        ..Default::default()
    };
    let lossy = EncodeParams {
        reversible: false,
        step: 1.0 / 512.0,
        ..base.clone()
    };
    let cases: Vec<(&str, u32, EncodeParams)> = vec![
        ("lossless", 3, base.clone()),
        ("lossy", 3, lossy.clone()),
        (
            "tiles, precincts, RPCL",
            1,
            EncodeParams {
                tile_size: Some((64, 80)),
                precincts: vec![(6, 6)],
                progression: Progression::Rpcl,
                ..base.clone()
            },
        ),
        (
            "every block style",
            1,
            EncodeParams {
                code_block_style: 0x3f,
                ..lossy.clone()
            },
        ),
        (
            "bypass",
            3,
            EncodeParams {
                code_block_style: 0x01,
                ..base.clone()
            },
        ),
        (
            "HT",
            3,
            EncodeParams {
                ht: true,
                ..base.clone()
            },
        ),
        (
            "HT lossy",
            3,
            EncodeParams {
                ht: true,
                ..lossy.clone()
            },
        ),
    ];
    let pixels = 211.0 * 173.0;
    for (name, comps, params) in cases {
        // One layer cut to a rate.
        let one = EncodeParams {
            layers: vec![1.0],
            ..params.clone()
        };
        let (bytes, _, _) = round_trip(comps, 8, false, &one);
        assert!(
            bytes.len() as f64 <= pixels / 8.0,
            "{name}: {} bytes",
            bytes.len()
        );
        assert!(
            bytes.len() as f64 > 0.8 * pixels / 8.0,
            "{name}: {} bytes",
            bytes.len()
        );
        // Several, the last every pass.
        let several = EncodeParams {
            layers: vec![0.25, 1.0, f64::INFINITY],
            ..params.clone()
        };
        let (bytes, max, _) = round_trip(comps, 8, false, &several);
        if params.reversible {
            assert_eq!(max, 0, "{name}");
        }
        let mut last = 0.0;
        for layers in 1..=3 {
            let out = decode_file(
                &bytes,
                &DecodeParams {
                    layers: Some(layers),
                    ..DecodeParams::default()
                },
            )
            .unwrap();
            let sum: f64 = out
                .iter()
                .enumerate()
                .flat_map(|(c, p)| {
                    p.data
                        .iter()
                        .zip(pattern(211, 173, c as u32 * 5, 8))
                        .map(|(a, b)| f64::from(a - b).powi(2))
                })
                .sum();
            let psnr = 10.0 * (255.0 * 255.0 * pixels * f64::from(comps) / sum.max(1e-9)).log10();
            assert!(
                psnr >= last,
                "{name}: layer {layers} {psnr} dB after {last}"
            );
            last = psnr;
        }
    }
    // Rates that fall are refused.
    let falling = EncodeParams {
        layers: vec![2.0, 1.0],
        ..base
    };
    let samples = pattern(211, 173, 0, 8);
    let input = [emuella_j2k_engine::EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    assert!(emuella_j2k_engine::encode(&input, &falling).is_err());
}

/// HTMIX: HT and Part 1 code-blocks side by side, in a checkerboard or by size, with Part 1's
/// styles, layers, tiles and precincts, decode to their source.
#[test]
fn htmix_round_trips() {
    use emuella_j2k_engine::{EncodeParams, Progression};
    let base = EncodeParams {
        width: 157,
        height: 101,
        ht: true,
        mixed: true,
        mixed_alternate: true,
        code_block: (4, 4),
        ..Default::default()
    };
    let cases: Vec<(&str, u32, EncodeParams)> = vec![
        ("alternate", 3, base.clone()),
        (
            "by size",
            3,
            EncodeParams {
                mixed_alternate: false,
                ..base.clone()
            },
        ),
        (
            "causal, segmentation symbols, reset",
            1,
            EncodeParams {
                code_block_style: 0x2a,
                ..base.clone()
            },
        ),
        (
            "layers",
            3,
            EncodeParams {
                layers: vec![0.5, 2.0, f64::INFINITY],
                ..base.clone()
            },
        ),
        (
            "tiles and precincts",
            1,
            EncodeParams {
                tile_size: Some((64, 48)),
                precincts: vec![(5, 5)],
                progression: Progression::Rpcl,
                ..base.clone()
            },
        ),
    ];
    for (name, comps, params) in cases {
        let (bytes, max, _) = round_trip(comps, 8, false, &params);
        assert_eq!(max, 0, "{name}");
        // The codestream says HTMIX: COD's code-block style holds both HT bits.
        let cod = bytes.windows(2).position(|w| w == [0xff, 0x52]).unwrap();
        assert_eq!(bytes[cod + 12] & 0xc0, 0xc0, "{name}");
    }
    // A Part 1 style HTMIX cannot carry is refused.
    let samples = pattern(157, 101, 0, 8);
    let input = [emuella_j2k_engine::EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let bypass = EncodeParams {
        code_block_style: 0x01,
        ..base
    };
    assert!(emuella_j2k_engine::encode(&input, &bypass).is_err());
}

/// Part 2: arbitrary decompositions (DFS), wavelet kernels (ATK) and array-based component
/// transforms (MCT) written and decoded: lossless kernels exactly, the rest within a bound.
#[test]
fn part2_round_trips() {
    use emuella_j2k_engine::{ArrayMct, EncodeParams, Kernel, Progression};
    let base = EncodeParams {
        width: 157,
        height: 101,
        levels: 4,
        ..Default::default()
    };
    let lossy = EncodeParams {
        reversible: false,
        step: 1.0 / 512.0,
        ..base.clone()
    };
    let decomposition = vec![1, 2, 3, 1];
    let cases: Vec<(&str, u32, f64, EncodeParams)> = vec![
        (
            "DFS, 5-3",
            3,
            f64::INFINITY,
            EncodeParams {
                decomposition: decomposition.clone(),
                ..base.clone()
            },
        ),
        (
            "DFS, 9-7",
            3,
            40.0,
            EncodeParams {
                decomposition: decomposition.clone(),
                ..lossy.clone()
            },
        ),
        (
            "ATK reversible 5-3, DFS, HT, precincts, RPCL",
            1,
            f64::INFINITY,
            EncodeParams {
                kernel: Some(Kernel::reversible_53()),
                decomposition: vec![3, 3, 1, 2],
                ht: true,
                precincts: vec![(5, 5)],
                progression: Progression::Rpcl,
                ..base.clone()
            },
        ),
        (
            "ATK irreversible 5-3, tiles",
            3,
            40.0,
            EncodeParams {
                kernel: Some(Kernel::irreversible_53()),
                tile_size: Some((64, 48)),
                ..lossy.clone()
            },
        ),
        (
            "ATK 9-7, DFS, HT",
            1,
            40.0,
            EncodeParams {
                kernel: Some(Kernel::irreversible_97()),
                decomposition: decomposition.clone(),
                ht: true,
                ..lossy.clone()
            },
        ),
        (
            "array-based component transform",
            3,
            40.0,
            EncodeParams {
                array_mct: Some(ArrayMct {
                    matrix: vec![1.0, 0.0, 1.4, 1.0, -0.34, -0.71, 1.0, 1.77, 0.0],
                    offsets: vec![128.0, 128.0, 128.0],
                }),
                guard_bits: 3,
                ..lossy.clone()
            },
        ),
    ];
    for (name, comps, floor, params) in cases {
        let (bytes, max, psnr) = round_trip(comps, 8, false, &params);
        if floor.is_infinite() {
            assert_eq!(max, 0, "{name}");
        } else {
            assert!(psnr > floor, "{name}: {psnr} dB");
        }
        // A reduction's size follows the decomposition's splits.
        let (cs, _) = emuella_j2k_engine::codestream_of(&bytes).unwrap();
        // SOC, SIZ's marker and length, then Rsiz: Part 2, and T.801 Table A.2's bits for
        // an arbitrary decomposition (0x0020), an ATK kernel (0x0040) that is whole-sample
        // symmetric (0x0080) and a multiple component transform (0x0100); HT is 0x4000.
        let expected = 0x8000
            | if params.decomposition.is_empty() {
                0
            } else {
                0x0020
            }
            | if params.kernel.is_some() { 0x00c0 } else { 0 }
            | if params.array_mct.is_some() {
                0x0100
            } else {
                0
            }
            | if params.ht { 0x4000 } else { 0 };
        assert_eq!(u16::from_be_bytes([cs[6], cs[7]]), expected, "{name}: Rsiz");
        let planes = emuella_j2k_engine::decode(
            &emuella_j2k_engine::parse(cs).unwrap(),
            &DecodeParams {
                reduce: 2,
                ..DecodeParams::default()
            },
        )
        .unwrap();
        let (sx, sy) = match &params.decomposition[..] {
            [] => (2, 2),
            d => d[..2].iter().fold((0, 0), |(x, y), &t| {
                (x + u32::from(t != 3), y + u32::from(t != 2))
            }),
        };
        assert_eq!(
            (planes[0].width, planes[0].height),
            (157_u32.div_ceil(1 << sx), 101_u32.div_ceil(1 << sy)),
            "{name}"
        );
    }
}

/// Part 2's sub-levels (ADS, T.801 Annex F): sub-bands split again within their level, on
/// their own and with DFS's one-way levels, ATK, HT, precincts, tiles, layers and a region
/// of interest; lossless exactly, quantized within a bound. The lower resolutions, which no
/// sub-level touches, decode as without the ADS.
#[test]
fn sub_levels_round_trip() {
    use emuella_j2k_engine::{EncodeParams, Kernel, Progression, Roi, SubLevels};
    let base = EncodeParams {
        width: 157,
        height: 101,
        levels: 3,
        x0: 3,
        y0: 5,
        ..Default::default()
    };
    let lossy = EncodeParams {
        reversible: false,
        step: 1.0 / 512.0,
        ..base.clone()
    };
    // Figure F.14's decomposition: dR 1, 2, 3; dθ 3 then 1; dS 3, 2, 0, 3, 0, 0, 2, 0, 3.
    let figure = SubLevels {
        most: vec![3, 1],
        splits: vec![3, 2, 0, 3, 0, 0, 2, 0, 3],
    };
    let full = SubLevels {
        most: vec![2],
        splits: Vec::new(),
    };
    let cases: Vec<(&str, f64, EncodeParams)> = vec![
        (
            "figure F.14, 5-3",
            f64::INFINITY,
            EncodeParams {
                decomposition: vec![1, 2, 3],
                sub_levels: Some(figure.clone()),
                ..base.clone()
            },
        ),
        (
            "figure F.14, 9-7",
            40.0,
            EncodeParams {
                decomposition: vec![1, 2, 3],
                sub_levels: Some(figure.clone()),
                ..lossy.clone()
            },
        ),
        (
            "every sub-band split once more, Part 1 levels, tiles",
            f64::INFINITY,
            EncodeParams {
                sub_levels: Some(full.clone()),
                tile_size: Some((64, 48)),
                tile_origin: (1, 2),
                ..base.clone()
            },
        ),
        (
            "HL split across, HH down, again each level, HT, precincts, RPCL",
            f64::INFINITY,
            EncodeParams {
                sub_levels: Some(SubLevels {
                    most: vec![2],
                    splits: vec![3, 0, 2],
                }),
                ht: true,
                precincts: vec![(5, 5)],
                progression: Progression::Rpcl,
                ..base.clone()
            },
        ),
        (
            "ATK 9-7, sub-levels, layers",
            34.0,
            EncodeParams {
                kernel: Some(Kernel::irreversible_97()),
                sub_levels: Some(full.clone()),
                layers: vec![0.5, 2.0, 8.0],
                ..lossy.clone()
            },
        ),
        (
            "region of interest",
            f64::INFINITY,
            EncodeParams {
                sub_levels: Some(figure.clone()),
                decomposition: vec![1, 2, 3],
                roi: Some(Roi {
                    x0: 40,
                    y0: 30,
                    x1: 90,
                    y1: 70,
                    components: Vec::new(),
                }),
                ..base.clone()
            },
        ),
    ];
    for (name, floor, params) in cases {
        let (bytes, max, psnr) = round_trip(3, 8, false, &params);
        if floor.is_infinite() {
            assert_eq!(max, 0, "{name}");
        } else {
            assert!(psnr > floor, "{name}: {psnr} dB");
        }
        let (cs, _) = emuella_j2k_engine::codestream_of(&bytes).unwrap();
        // Rsiz: Part 2's arbitrary decomposition bit (with ATK's and HT's where used).
        let rsiz = u16::from_be_bytes([cs[6], cs[7]]);
        assert_eq!(rsiz & 0x80ff & !0x00c0, 0x8020, "{name}: Rsiz {rsiz:#06x}");
        // ADS 1 in the main header, as given; a DFS beside it; and each tile's first
        // tile-part naming decomposition style 1 by a COC for each component.
        let segs = main_segments(cs);
        let sub = params.sub_levels.as_ref().unwrap();
        let ads: Vec<_> = segs.iter().filter(|s| s.1 == 0xff73).collect();
        assert_eq!(ads.len(), 1, "{name}");
        assert_eq!(ads[0].2[0], 1);
        assert_eq!(usize::from(ads[0].2[1]), sub.most.len());
        assert!(segs.iter().any(|s| s.1 == 0xff72), "{name}: DFS");
        let tiles = cs.windows(2).filter(|w| *w == [0xff, 0x90]).count();
        let tile_cocs = cs
            .windows(5)
            .filter(|w| w[0] == 0xff && w[1] == 0x53)
            .count();
        assert!(
            tile_cocs >= 3 * (tiles + 1),
            "{name}: {tile_cocs} COCs, {tiles} tiles"
        );
        // The lower resolutions match those of the same codestream without sub-levels.
        if params.reversible && params.roi.is_none() {
            let plain = EncodeParams {
                sub_levels: None,
                decomposition: if params.decomposition.is_empty() {
                    vec![1; 3]
                } else {
                    params.decomposition.clone()
                },
                ..params.clone()
            };
            let (plain_bytes, _, _) = round_trip(3, 8, false, &plain);
            for reduce in 1..=3 {
                let dp = DecodeParams {
                    reduce,
                    ..DecodeParams::default()
                };
                let a = decode_file(&bytes, &dp).unwrap();
                let b = decode_file(&plain_bytes, &dp).unwrap();
                assert_eq!(hash(&a), hash(&b), "{name}: reduced by {reduce}");
            }
        }
    }
}

/// Sub-levels the encoder cannot write are refused as requests: precincts too small for
/// their splits, a structure too short, and values out of range.
#[test]
fn sub_levels_it_cannot_write_are_refused() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, SubLevels};
    let samples: Vec<i32> = (0..64 * 64).map(|i| i % 251).collect();
    let input = [EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let base = EncodeParams {
        width: 64,
        height: 64,
        levels: 2,
        ..Default::default()
    };
    for (name, params) in [
        (
            "precincts too small",
            EncodeParams {
                sub_levels: Some(SubLevels {
                    most: vec![3],
                    splits: Vec::new(),
                }),
                precincts: vec![(2, 2)],
                ..base.clone()
            },
        ),
        (
            "a structure too short",
            EncodeParams {
                sub_levels: Some(SubLevels {
                    most: vec![2],
                    splits: vec![1, 1],
                }),
                ..base.clone()
            },
        ),
        (
            "most sub-levels 4",
            EncodeParams {
                sub_levels: Some(SubLevels {
                    most: vec![4],
                    splits: Vec::new(),
                }),
                ..base.clone()
            },
        ),
    ] {
        assert!(
            matches!(
                emuella_j2k_engine::encode(&input, &params),
                Err(Error::Request(_))
            ),
            "{name}"
        );
    }
}

/// The main header's marker segments of a codestream: (offset of the marker, marker, body).
fn main_segments(cs: &[u8]) -> Vec<(usize, u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        let m = u16::from_be_bytes([cs[at], cs[at + 1]]);
        if m == 0xff90 {
            return out;
        }
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        out.push((at, m, cs[at + 4..at + 2 + len].to_vec()));
        at += 2 + len;
    }
}

/// `cs` with the marker segment `marker` (body `body`) put in its main header after SIZ.
fn with_segment(cs: &[u8], marker: u16, body: &[u8]) -> Vec<u8> {
    let (at, _, siz) = &main_segments(cs)[0];
    let end = at + 4 + siz.len();
    let mut out = cs[..end].to_vec();
    out.extend_from_slice(&marker.to_be_bytes());
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&cs[end..]);
    out
}

fn decode_cs(cs: &[u8]) -> Result<Vec<Plane>, Error> {
    decode(&parse(cs)?, &DecodeParams::default())
}

/// Part 2's NLT with Amendment 3's binary complement: the encoder maps the samples, the
/// decoder maps them back, and by hand on a small image.
#[test]
fn the_binary_complement_round_trips() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, NonLinearity};
    // Eight signed 8-bit samples, the ends among them, and an unsigned component.
    let signed = [-128, -127, -100, -2, -1, 0, 5, 127];
    let unsigned = [0, 1, 2, 3, 128, 200, 254, 255];
    let params = EncodeParams {
        width: 4,
        height: 2,
        levels: 1,
        mct: false,
        nlt: Some(NonLinearity::BinaryComplement),
        ..Default::default()
    };
    let input = [
        EncodeComponent {
            samples: &signed,
            precision: 8,
            signed: true,
            dx: 1,
            dy: 1,
        },
        EncodeComponent {
            samples: &unsigned,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        },
    ];
    let cs = emuella_j2k_engine::encode(&input, &params).unwrap();
    // The components differ in sign: an NLT each, Tnlt 3, with each one's depth and sign.
    let nlts: Vec<_> = main_segments(&cs)
        .into_iter()
        .filter(|s| s.1 == 0xff76)
        .map(|s| s.2)
        .collect();
    assert_eq!(nlts, vec![vec![0, 0, 0x87, 3], vec![0, 1, 0x07, 3]]);
    // Rsiz: Part 2 with the non-linear point transform's bit (T.801 Table A.2).
    assert_eq!(u16::from_be_bytes([cs[6], cs[7]]), 0x8200, "Rsiz");
    let planes = decode_cs(&cs).unwrap();
    assert_eq!(planes[0].data, signed);
    assert_eq!(planes[1].data, unsigned);
    // With Tnlt 0 in place of 3, the samples coded: min(-2^7 - z - 1, -1) of each negative z,
    // by hand.
    let mut plain = cs.clone();
    for (at, m, _) in main_segments(&cs) {
        if m == 0xff76 {
            plain[at + 7] = 0;
        }
    }
    let coded = decode_cs(&plain).unwrap();
    assert_eq!(coded[0].data, [-1, -2, -29, -127, -128, 0, 5, 127]);
    assert_eq!(coded[1].data, unsigned);

    // One NLT for every component where they share a depth and sign, on a larger image and
    // an area of it. (Lossy coding suits the map ill: it jumps at zero.)
    let (w, h) = (61_u32, 37_u32);
    let a: Vec<i32> = (0..w * h).map(|i| (i as i32 * 37) % 4096 - 2048).collect();
    let b: Vec<i32> = (0..w * h).map(|i| 2047 - (i as i32 * 11) % 4096).collect();
    let input: Vec<_> = [&a, &b]
        .iter()
        .map(|s| EncodeComponent {
            samples: s,
            precision: 12,
            signed: true,
            dx: 1,
            dy: 1,
        })
        .collect();
    let params = EncodeParams {
        width: w,
        height: h,
        levels: 3,
        mct: false,
        nlt: Some(NonLinearity::BinaryComplement),
        ..Default::default()
    };
    let cs = emuella_j2k_engine::encode(&input, &params).unwrap();
    let nlts: Vec<_> = main_segments(&cs)
        .into_iter()
        .filter(|s| s.1 == 0xff76)
        .map(|s| s.2)
        .collect();
    assert_eq!(nlts, vec![vec![0xff, 0xff, 0x8b, 3]]);
    let planes = decode_cs(&cs).unwrap();
    assert_eq!(planes[0].data, a);
    assert_eq!(planes[1].data, b);
    let area = decode(
        &parse(&cs).unwrap(),
        &DecodeParams {
            area: Some((10, 5, 30, 20)),
            ..DecodeParams::default()
        },
    )
    .unwrap();
    for y in 0..15 {
        for x in 0..20 {
            assert_eq!(area[0].data[y * 20 + x], a[(y + 5) * w as usize + x + 10]);
        }
    }
    // The fuzz seeds in tests/data: an NLT for every component, and HT with an NLT each,
    // decode to their inputs (written again by EMUELLA_WRITE_SEEDS=1).
    let (w, h) = (24_u32, 16_u32);
    let s12: Vec<i32> = (0..w * h).map(|i| (i as i32 * 173) % 4096 - 2048).collect();
    let u8s: Vec<i32> = (0..w * h).map(|i| (i as i32 * 29) % 256).collect();
    for (name, ht, unsigned_too) in [
        ("nlt_signed.j2k", false, false),
        ("nlt_mixed_ht.j2c", true, true),
    ] {
        let mut input = vec![EncodeComponent {
            samples: &s12,
            precision: 12,
            signed: true,
            dx: 1,
            dy: 1,
        }];
        if unsigned_too {
            input.push(EncodeComponent {
                samples: &u8s,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            });
        }
        let params = EncodeParams {
            width: w,
            height: h,
            levels: 2,
            ht,
            mct: false,
            nlt: Some(NonLinearity::BinaryComplement),
            ..Default::default()
        };
        if std::env::var_os("EMUELLA_WRITE_SEEDS").is_some() {
            let cs = emuella_j2k_engine::encode(&input, &params).unwrap();
            std::fs::write(format!("{DATA}/{name}"), cs).unwrap();
        }
        let planes = decode_cs(&read(name)).unwrap();
        assert_eq!(planes[0].data, s12, "{name}");
        if unsigned_too {
            assert_eq!(planes[1].data, u8s, "{name}");
        }
    }
    // A sample outside its component's range is refused.
    let bad = [-200, 0, 0, 0, 0, 0, 0, 0];
    let input = [EncodeComponent {
        samples: &bad,
        precision: 8,
        signed: true,
        dx: 1,
        dy: 1,
    }];
    let params = EncodeParams {
        width: 4,
        height: 2,
        levels: 1,
        nlt: Some(NonLinearity::BinaryComplement),
        ..Default::default()
    };
    assert!(matches!(
        emuella_j2k_engine::encode(&input, &params),
        Err(Error::Request(_))
    ));
}

/// The Part 2 features the engine does not read are refused by name, never misread: NLT's
/// other styles and malformed NLTs, DCO, VMS, Part 2's quantization styles, coding-style bits
/// and regions of interest; and malformed ADS segments.
#[test]
fn part2_features_it_does_not_read_are_refused() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams};
    let samples: Vec<i32> = (0..64).map(|i| i * 3 % 256).collect();
    let input = [EncodeComponent {
        samples: &samples,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    let params = EncodeParams {
        width: 8,
        height: 8,
        levels: 2,
        ..Default::default()
    };
    let cs = emuella_j2k_engine::encode(&input, &params).unwrap();
    assert!(decode_cs(&cs).is_ok());
    let unsupported = |bytes: &[u8], what: &str| match decode_cs(bytes) {
        Err(Error::Unsupported(m)) => assert!(m.contains(what), "{what}: {m}"),
        other => panic!("{what}: {:?}", other.map(|_| ())),
    };
    let corrupt = |bytes: &[u8], what: &str| {
        assert!(matches!(decode_cs(bytes), Err(Error::Corrupt(_))), "{what}")
    };
    // NLT: short gamma and table styles; a depth or sign other than the component's (K.2.3),
    // reserved values, another length, and two for one component, all corrupt.
    // Gamma and table types are read (tests/nlt.rs): bodies too short for them are corrupt.
    corrupt(
        &with_segment(&cs, 0xff76, &[0, 0, 7, 1, 0, 0]),
        "a short gamma",
    );
    corrupt(
        &with_segment(&cs, 0xff76, &[0, 0, 7, 2, 0, 0]),
        "a short table",
    );
    corrupt(
        &with_segment(&cs, 0xff76, &[0xff, 0xff, 0x87, 3]),
        "a sign other than the component's",
    );
    corrupt(
        &with_segment(&cs, 0xff76, &[0, 0, 8, 0]),
        "a depth other than the component's",
    );
    corrupt(
        &with_segment(&cs, 0xff76, &[0x40, 0, 7, 3]),
        "a reserved Cnlt",
    );
    corrupt(
        &with_segment(&cs, 0xff76, &[0, 1, 7, 3]),
        "a component not given",
    );
    corrupt(&with_segment(&cs, 0xff76, &[0, 0, 7, 4]), "a reserved Tnlt");
    corrupt(&with_segment(&cs, 0xff76, &[0, 0, 7, 3, 0]), "a long NLT");
    corrupt(&with_segment(&cs, 0xff76, &[0, 0, 7]), "a short NLT");
    let twice = with_segment(
        &with_segment(&cs, 0xff76, &[0, 0, 7, 3]),
        0xff76,
        &[0, 0, 7, 0],
    );
    corrupt(&twice, "two NLTs for one component");
    // An NLT of type 0 changes nothing; one for the component outranks one for all.
    let none = with_segment(&cs, 0xff76, &[0, 0, 7, 0]);
    assert_eq!(decode_cs(&none).unwrap()[0].data, samples);
    let both = with_segment(
        &with_segment(&cs, 0xff76, &[0xff, 0xff, 0x8f, 3]),
        0xff76,
        &[0, 0, 7, 0],
    );
    assert_eq!(decode_cs(&both).unwrap()[0].data, samples);
    // The marker segments of Part 2 the engine knows by name and does not read.
    // DCO is read (tests/dc_offset.rs): a body that does not fit the components is corrupt.
    corrupt(
        &with_segment(&cs, 0xff70, &[0, 0, 0]),
        "a DCO of the wrong length",
    );
    // VMS is read (tests/vms.rs): a body of another length is corrupt.
    corrupt(&with_segment(&cs, 0xff71, &[0, 0]), "a short VMS");
    // ADS is read: one of index 0, or whose strings run past its length, is corrupt.
    corrupt(&with_segment(&cs, 0xff73, &[0, 0, 0]), "ADS index 0");
    corrupt(&with_segment(&cs, 0xff73, &[1, 4, 0x55]), "a short ADS");
    // QPD and QPC are read (tests/precinct_quant.rs): one cut short is corrupt.
    corrupt(&with_segment(&cs, 0xff5a, &[0, 0]), "a short QPD");
    // Part 2's quantization styles, a bit of Scod past EPH, Scoc past precincts, and a
    // region of interest of another shape than max-shift's.
    let segs = main_segments(&cs);
    let (cod, _, _) = segs.iter().find(|s| s.1 == 0xff52).unwrap();
    let (qcd, _, _) = segs.iter().find(|s| s.1 == 0xff5c).unwrap();
    // T.801 Table A.12: 3 to 5 variable scalar, 9 and 10 trellis coded (both read);
    // 6 to 8 and 11 up reserved.
    // Trellis coded quantization is read (tests/tcq.rs): with this reversible codestream's
    // 5-3 it is corrupt (Annex D: irreversible transforms only).
    for style in [9_u8, 10] {
        let mut b = cs.clone();
        b[qcd + 4] = (b[qcd + 4] & 0xe0) | style;
        assert!(
            decode_cs(&b).is_err(),
            "TCQ style {style} over a reversible codestream"
        );
    }
    // Variable dead-zone styles are read (tests/vsq.rs): a reversible codestream's QCD body is
    // not one of theirs.
    for style in [3_u8, 5] {
        let mut b = cs.clone();
        b[qcd + 4] = (b[qcd + 4] & 0xe0) | style;
        corrupt(&b, "a variable dead-zone style over a reversible QCD");
    }
    for style in [6_u8, 8, 11] {
        let mut b = cs.clone();
        b[qcd + 4] = (b[qcd + 4] & 0xe0) | style;
        corrupt(&b, "a reserved quantization style");
    }
    // Single sample overlap, which only Rsiz states (with HT's bit too); Part 1's profile
    // numbers in the same bits mean nothing of the kind.
    for (rsiz, refused) in [(0x8010_u16, true), (0xc010, true), (0x0010, false)] {
        let mut b = cs.clone();
        b[6..8].copy_from_slice(&rsiz.to_be_bytes());
        if refused {
            unsupported(&b, "single sample overlap");
        } else {
            assert!(decode_cs(&b).is_ok(), "Rsiz {rsiz:#06x}");
        }
    }
    for bit in [0x08_u8, 0x10, 0x80] {
        let mut b = cs.clone();
        b[cod + 4] |= bit;
        unsupported(&b, "Scod");
    }
    unsupported(&with_segment(&cs, 0xff53, &[0, 2, 2, 4, 4, 0, 1]), "Scoc");
    unsupported(
        &with_segment(&cs, 0xff5e, &[0, 1, 2, 0, 0, 0, 0]),
        "rectangle",
    );
    unsupported(
        &with_segment(&cs, 0xff5e, &[0, 2, 2, 0, 0, 0, 0]),
        "ellipse",
    );
    // Rsiz's arbitrary shaped ROI (T.801 (06/2021) Table A.2), named; the same bit without
    // Part 2's means nothing of the kind. (Precinct-dependent quantization, 0x0800, is read.)
    {
        let mut b = cs.clone();
        b[6..8].copy_from_slice(&0x8400_u16.to_be_bytes());
        unsupported(&b, "arbitrary shaped");
        b[6..8].copy_from_slice(&0x0400_u16.to_be_bytes());
        assert!(decode_cs(&b).is_ok(), "Rsiz 0x0400");
    }
    // An RLT in a tile-part header (A.3.14) is skipped, as PLT is: the same samples.
    let sot = cs.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
    {
        let mut b = cs[..sot + 12].to_vec();
        // Srlt 2^31 (16-bit lengths), one length.
        b.extend_from_slice(&[0xff, 0x94, 0, 8, 0x80, 0, 0, 0, 0, 1]);
        b.extend_from_slice(&cs[sot + 12..]);
        let psot = u32::from_be_bytes(b[sot + 6..sot + 10].try_into().unwrap());
        if psot != 0 {
            b[sot + 6..sot + 10].copy_from_slice(&(psot + 10).to_be_bytes());
        }
        assert_eq!(decode_cs(&b).unwrap(), decode_cs(&cs).unwrap());
    }
    // An NLT in a tile-part header is read (tests/nlt_tiles.rs): the binary complement leaves
    // an unsigned component be.
    let mut b = cs[..sot + 12].to_vec();
    b.extend_from_slice(&[0xff, 0x76, 0, 6, 0, 0, 7, 3]);
    b.extend_from_slice(&cs[sot + 12..]);
    let psot = u32::from_be_bytes(b[sot + 6..sot + 10].try_into().unwrap());
    if psot != 0 {
        b[sot + 6..sot + 10].copy_from_slice(&(psot + 8).to_be_bytes());
    }
    assert_eq!(decode_cs(&b).unwrap(), decode_cs(&cs).unwrap());
}

/// Part 2's block coder extension (T.801 (06/2021) Annex P): bypass's raw passes from the
/// 2nd, 3rd or 4th significant bit-plane. Lossless exactly, in layers each better than the
/// one before, written with Scod bit 5 and SXcod, Rsiz 0xC000 and a CAP with Ccap2 bit 15;
/// refused without bypass, with HT, or past 3.
#[test]
fn the_block_coder_extension_round_trips() {
    use emuella_j2k_engine::EncodeParams;
    let base = EncodeParams {
        width: 97,
        height: 83,
        code_block: (4, 4),
        code_block_style: 0x01,
        layers: vec![0.5, 2.0, f64::INFINITY],
        ..Default::default()
    };
    let mut sizes = Vec::new();
    for sx in 0..=3_u8 {
        let params = EncodeParams {
            bypass_extension: sx,
            ..base.clone()
        };
        let (cs, max, _) = round_trip(3, 10, false, &params);
        assert_eq!(max, 0, "SXcod {sx}");
        sizes.push(cs.len());
        let rsiz = u16::from_be_bytes([cs[6], cs[7]]);
        let segs = main_segments(&cs);
        let cap = segs.iter().find(|s| s.1 == 0xff50);
        let (_, _, cod) = segs.iter().find(|s| s.1 == 0xff52).unwrap();
        if sx == 0 {
            assert_eq!((rsiz, cap.is_some(), cod[0] & 0x20), (0, false, 0));
        } else {
            assert_eq!(rsiz, 0xc000);
            assert_eq!(cap.unwrap().2, [0x40, 0, 0, 0, 0x80, 0]);
            assert_eq!(cod[0] & 0x20, 0x20);
            assert_eq!(&cod[cod.len() - 2..], &[0, sx]);
        }
        // Each layer decodes, each better than the last.
        let full = decode_cs(&cs).unwrap();
        let mut last = 0.0;
        for layers in 1..=2 {
            let part = decode_file(
                &cs,
                &DecodeParams {
                    layers: Some(layers),
                    ..Default::default()
                },
            )
            .unwrap();
            let mut sum = 0.0;
            for (a, b) in part.iter().zip(&full) {
                for (x, y) in a.data.iter().zip(&b.data) {
                    sum += f64::from(x - y).powi(2);
                }
            }
            let psnr = 10.0 * (1023.0_f64.powi(2) * (3 * 97 * 83) as f64 / sum).log10();
            assert!(psnr > last, "SXcod {sx}, layer {layers}: {psnr:.2} dB");
            last = psnr;
        }
    }
    // Fewer coded passes are arithmetic coded the earlier bypass starts: the files differ.
    assert!(sizes.windows(2).all(|w| w[0] != w[1]), "{sizes:?}");
    for bad in [
        EncodeParams {
            bypass_extension: 1,
            code_block_style: 0,
            ..base.clone()
        },
        EncodeParams {
            bypass_extension: 1,
            code_block_style: 0x05,
            ..base.clone()
        },
        EncodeParams {
            bypass_extension: 4,
            ..base.clone()
        },
        EncodeParams {
            bypass_extension: 1,
            ht: true,
            ..base.clone()
        },
    ] {
        let p = pattern(97, 83, 0, 8);
        let input = [emuella_j2k_engine::EncodeComponent {
            samples: &p,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }];
        assert!(emuella_j2k_engine::encode(&input, &bad).is_err());
    }
}

/// The encoder's threads change nothing it writes: transforms, blocks and layers alike.
#[test]
fn threads_write_the_same_bytes() {
    use emuella_j2k_engine::EncodeParams;
    let base = EncodeParams {
        width: 203,
        height: 141,
        code_block: (4, 4),
        ..Default::default()
    };
    for (name, params) in [
        ("lossless", base.clone()),
        (
            "9-7 in layers",
            EncodeParams {
                reversible: false,
                step: 1.0 / 256.0,
                layers: vec![0.5, 2.0, f64::INFINITY],
                ..base.clone()
            },
        ),
        (
            "HT, tiles",
            EncodeParams {
                ht: true,
                tile_size: Some((64, 64)),
                ..base.clone()
            },
        ),
    ] {
        let one = round_trip(3, 8, false, &params).0;
        for threads in [2, 5] {
            let many = round_trip(
                3,
                8,
                false,
                &EncodeParams {
                    threads,
                    ..params.clone()
                },
            )
            .0;
            assert!(one == many, "{name}, {threads} threads");
        }
    }
}

/// HT blocks cut by depth where every layer has a rate: within the rates, rising in quality,
/// and a layer better than blocks kept or left out whole give at the same rate.
#[test]
fn ht_layers_cut_blocks_by_depth() {
    use emuella_j2k_engine::EncodeParams;
    let (w, h) = (211, 173);
    let pixels = f64::from(w * h);
    let psnr = |bytes: &[u8], layers: u16| -> f64 {
        let out = decode_file(
            bytes,
            &DecodeParams {
                layers: Some(layers),
                ..DecodeParams::default()
            },
        )
        .unwrap();
        let mut sum = 0.0;
        for (c, p) in out.iter().enumerate() {
            for (a, b) in p.data.iter().zip(pattern(w, h, c as u32 * 5, 8)) {
                sum += f64::from(a - b).powi(2);
            }
        }
        10.0 * (255.0_f64.powi(2) / (sum / (3.0 * pixels))).log10()
    };
    let params = EncodeParams {
        width: w,
        height: h,
        ht: true,
        reversible: false,
        step: 1.0 / 512.0,
        layers: vec![0.5, 2.0],
        ..Default::default()
    };
    let (by_depth, _, _) = round_trip(3, 8, false, &params);
    assert!(
        by_depth.len() as f64 <= 2.0 * pixels / 8.0,
        "{} bytes",
        by_depth.len()
    );
    let (first, second) = (psnr(&by_depth, 1), psnr(&by_depth, 2));
    assert!(first < second, "{first} then {second}");
    // A lossless last layer keeps blocks whole.
    let (whole, _, _) = round_trip(
        3,
        8,
        false,
        &EncodeParams {
            layers: vec![0.5, f64::INFINITY],
            ..params
        },
    );
    let kept = psnr(&whole, 1);
    assert!(first > kept + 1.0, "{first} against {kept} whole");
}

/// Progression order changes: the packets in another order, the samples the same, and lists
/// past the resolutions, components or layers refused.
#[test]
fn progression_changes_round_trip() {
    use emuella_j2k_engine::{EncodeParams, Progression, ProgressionChange};
    let change =
        |r: std::ops::Range<u8>, c: std::ops::Range<u16>, layers, order| ProgressionChange {
            resolutions: r,
            components: c,
            layers,
            order,
        };
    let base = EncodeParams {
        width: 157,
        height: 101,
        levels: 3,
        layers: vec![0.5, 2.0, f64::INFINITY],
        ..Default::default()
    };
    let (plain, _, _) = round_trip(3, 8, false, &base);
    for changes in [
        vec![change(0..2, 0..3, 3, Progression::Rpcl)],
        vec![
            change(0..4, 1..3, 1, Progression::Cprl),
            change(1..3, 0..1, 3, Progression::Pcrl),
        ],
        vec![change(3..4, 2..3, 2, Progression::Rlcp)],
    ] {
        for extra in [
            EncodeParams::default(),
            EncodeParams {
                precincts: vec![(5, 5)],
                tile_size: Some((64, 64)),
                ..Default::default()
            },
        ] {
            let p = EncodeParams {
                progression_changes: changes.clone(),
                precincts: extra.precincts.clone(),
                tile_size: extra.tile_size,
                ..base.clone()
            };
            let (bytes, max, _) = round_trip(3, 8, false, &p);
            assert_eq!(max, 0, "{changes:?}");
            assert!(bytes.windows(2).any(|w| w == [0xff, 0x5f]), "a POC marker");
            if extra.tile_size.is_none() && extra.precincts.is_empty() {
                assert_ne!(bytes, plain, "{changes:?}");
            }
        }
    }
    let input = pattern(157, 101, 0, 8);
    let one = [emuella_j2k_engine::EncodeComponent {
        samples: &input,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    for bad in [
        change(0..5, 0..1, 1, Progression::Lrcp),
        change(0..1, 0..2, 1, Progression::Lrcp),
        change(0..1, 0..1, 4, Progression::Lrcp),
        change(2..2, 0..1, 1, Progression::Lrcp),
        change(0..1, 0..1, 0, Progression::Lrcp),
    ] {
        let p = EncodeParams {
            progression_changes: vec![bad.clone()],
            ..base.clone()
        };
        assert!(emuella_j2k_engine::encode(&one, &p).is_err(), "{bad:?}");
    }
}

/// Layers by PSNR: each decodes near its target, rising, and a lossless last layer is exact;
/// rates and PSNRs together are refused.
#[test]
fn layers_reach_their_psnr() {
    use emuella_j2k_engine::EncodeParams;
    let (w, h) = (211, 173);
    let psnr = |bytes: &[u8], layers: u16| -> f64 {
        let out = decode_file(
            bytes,
            &DecodeParams {
                layers: Some(layers),
                ..DecodeParams::default()
            },
        )
        .unwrap();
        let mut sum = 0.0;
        for (c, p) in out.iter().enumerate() {
            for (a, b) in p.data.iter().zip(pattern(w, h, c as u32 * 5, 8)) {
                sum += f64::from(a - b).powi(2);
            }
        }
        if sum == 0.0 {
            return f64::INFINITY;
        }
        10.0 * (255.0_f64.powi(2) / (sum / f64::from(3 * w * h))).log10()
    };
    let base = EncodeParams {
        width: w,
        height: h,
        layer_psnr: vec![28.0, 34.0, 40.0],
        ..Default::default()
    };
    for p in [
        EncodeParams {
            layer_psnr: vec![28.0, 34.0, 40.0, f64::INFINITY],
            ..base.clone()
        },
        EncodeParams {
            reversible: false,
            step: 1.0 / 1024.0,
            ..base.clone()
        },
        EncodeParams {
            reversible: false,
            step: 1.0 / 1024.0,
            mct: false,
            tile_size: Some((64, 64)),
            ..base.clone()
        },
    ] {
        let (bytes, _, _) = round_trip(3, 8, false, &p);
        let got: Vec<f64> = (1..=p.layer_psnr.len() as u16)
            .map(|l| psnr(&bytes, l))
            .collect();
        for (g, t) in got.iter().zip(&p.layer_psnr) {
            if t.is_infinite() {
                assert!(g.is_infinite(), "{got:?}");
            } else {
                assert!((g - t).abs() < 1.5, "{got:?} for {:?}", p.layer_psnr);
            }
        }
        assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
    }
    // HT: the first layer by depth.
    let (bytes, _, _) = round_trip(
        3,
        8,
        false,
        &EncodeParams {
            ht: true,
            reversible: false,
            step: 1.0 / 1024.0,
            layer_psnr: vec![30.0],
            ..base.clone()
        },
    );
    let first = psnr(&bytes, 1);
    assert!((first - 30.0).abs() < 1.5, "{first}");
    let input = pattern(w, h, 0, 8);
    let one = [emuella_j2k_engine::EncodeComponent {
        samples: &input,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    for bad in [
        EncodeParams {
            layers: vec![1.0],
            ..base.clone()
        },
        EncodeParams {
            layer_psnr: vec![40.0, 30.0],
            ..base.clone()
        },
    ] {
        assert!(emuella_j2k_engine::encode(&one, &bad).is_err());
    }
}

/// A region of interest by max-shift: lossless files come back exactly, and at a low first
/// layer the region is far better than the rest, bypass included; HT is refused.
#[test]
fn a_region_of_interest_comes_first() {
    use emuella_j2k_engine::{EncodeParams, Roi};
    let (w, h) = (211, 173);
    let region = (60, 40, 140, 110);
    let roi = |components: Vec<usize>| Roi {
        x0: region.0,
        y0: region.1,
        x1: region.2,
        y1: region.3,
        components,
    };
    let params = EncodeParams {
        width: w,
        height: h,
        roi: Some(roi(Vec::new())),
        layers: vec![1.5, f64::INFINITY],
        ..Default::default()
    };
    // Squared error inside and outside the region, at `layers`.
    let errors = |bytes: &[u8], layers: u16, comps: usize| -> (f64, f64) {
        let out = decode_file(
            bytes,
            &DecodeParams {
                layers: Some(layers),
                ..DecodeParams::default()
            },
        )
        .unwrap();
        let (mut inside, mut outside) = ((0.0, 0), (0.0, 0));
        for (c, p) in out.iter().enumerate().take(comps) {
            for (i, (a, b)) in p
                .data
                .iter()
                .zip(pattern(w, h, c as u32 * 5, 8))
                .enumerate()
            {
                let (x, y) = (i as u32 % w, i as u32 / w);
                let e = f64::from(a - b).powi(2);
                if (region.0..region.2).contains(&x) && (region.1..region.3).contains(&y) {
                    inside = (inside.0 + e, inside.1 + 1);
                } else {
                    outside = (outside.0 + e, outside.1 + 1);
                }
            }
        }
        (
            inside.0 / f64::from(inside.1),
            outside.0 / f64::from(outside.1),
        )
    };
    for p in [
        params.clone(),
        EncodeParams {
            tile_size: Some((64, 64)),
            ..params.clone()
        },
        EncodeParams {
            reversible: false,
            step: 1.0 / 64.0,
            layers: vec![1.5, 4.0],
            ..params.clone()
        },
        EncodeParams {
            roi: Some(roi(vec![0])),
            mct: false,
            ..params.clone()
        },
        // Bypass too: OpenJPEG misreads it, the engine reads it as Annex D counts.
        EncodeParams {
            code_block_style: 1,
            ..params.clone()
        },
    ] {
        let (bytes, max, _) = round_trip(3, 8, false, &p);
        if p.reversible {
            assert_eq!(max, 0, "{p:?}");
        }
        let comps = if p.roi.as_ref().unwrap().components.is_empty() {
            3
        } else {
            1
        };
        let (inside, outside) = errors(&bytes, 1, comps);
        // The same without the region.
        let (plain, _, _) = round_trip(
            3,
            8,
            false,
            &EncodeParams {
                roi: None,
                ..p.clone()
            },
        );
        let (inside_plain, outside_plain) = errors(&plain, 1, comps);
        assert!(
            inside * 4.0 < inside_plain && outside > outside_plain,
            "{inside} inside, {outside} outside, against {inside_plain} and {outside_plain}: {p:?}"
        );
    }
    for p in [
        EncodeParams {
            ht: true,
            ..params.clone()
        },
        EncodeParams {
            layers: Vec::new(),
            layer_psnr: vec![30.0],
            ..params.clone()
        },
        EncodeParams {
            roi: Some(Roi {
                x1: region.0,
                ..roi(Vec::new())
            }),
            ..params.clone()
        },
    ] {
        let input = pattern(w, h, 0, 8);
        let one = [emuella_j2k_engine::EncodeComponent {
            samples: &input,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }];
        assert!(emuella_j2k_engine::encode(&one, &p).is_err());
    }
}

/// Packed packet headers, in the main header or in each tile-part's: the samples as inline,
/// and the markers where they belong.
#[test]
fn packed_headers_round_trip() {
    use emuella_j2k_engine::{EncodeParams, PackedHeaders, Progression, TileParts};
    let base = EncodeParams {
        width: 157,
        height: 101,
        layers: vec![0.5, f64::INFINITY],
        ..Default::default()
    };
    let variants = [
        base.clone(),
        EncodeParams {
            tile_size: Some((64, 64)),
            sop: true,
            eph: true,
            ..base.clone()
        },
        EncodeParams {
            tile_size: Some((80, 80)),
            progression: Progression::Rlcp,
            tile_parts: TileParts::ByResolution,
            tlm: true,
            ..base.clone()
        },
        EncodeParams {
            ht: true,
            precincts: vec![(4, 4)],
            ..base.clone()
        },
    ];
    for v in variants {
        let (inline, _, _) = round_trip(3, 8, false, &v);
        for (packed, code) in [
            (PackedHeaders::Main, 0x60),
            (PackedHeaders::TileParts, 0x61),
        ] {
            let p = EncodeParams {
                packed_headers: packed,
                ..v.clone()
            };
            let (bytes, max, _) = round_trip(3, 8, false, &p);
            assert_eq!(max, 0, "{packed:?}");
            // The marker before the first SOT (PPM) or after it (PPT).
            let sot = bytes.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
            let at = bytes.windows(2).position(|w| w == [0xff, code]).unwrap();
            assert_eq!(at < sot, packed == PackedHeaders::Main, "{packed:?}");
            // The first layer as good as inline, its rate counting the headers wherever they
            // are.
            let first = |bytes: &[u8]| -> f64 {
                let out = decode_file(
                    bytes,
                    &DecodeParams {
                        layers: Some(1),
                        ..DecodeParams::default()
                    },
                )
                .unwrap();
                let mut sum = 0.0;
                for (c, p) in out.iter().enumerate() {
                    for (a, b) in p.data.iter().zip(pattern(157, 101, c as u32 * 5, 8)) {
                        sum += f64::from(a - b).powi(2);
                    }
                }
                10.0 * (255.0_f64.powi(2) * f64::from(3 * 157 * 101) / sum.max(1.0)).log10()
            };
            let (a, b) = (first(&inline), first(&bytes));
            assert!((a - b).abs() < 1.5, "{packed:?}: {b} dB against {a} inline");
        }
    }
}

/// The packet lengths in each tile-part's PLT segments: as many as its packets, summing to its
/// body, each landing on the next SOP where there are SOP markers; headers counted only where
/// they are in the packets. The samples are as without PLT.
#[test]
fn plt_lists_each_packet() {
    use emuella_j2k_engine::{EncodeParams, PackedHeaders, Progression, TileParts};
    let base = EncodeParams {
        width: 157,
        height: 101,
        layers: vec![0.5, 2.0, f64::INFINITY],
        plt: true,
        ..Default::default()
    };
    let variants = [
        base.clone(),
        EncodeParams {
            tile_size: Some((64, 64)),
            sop: true,
            eph: true,
            ..base.clone()
        },
        EncodeParams {
            tile_size: Some((80, 80)),
            progression: Progression::Rpcl,
            precincts: vec![(4, 4), (5, 5)],
            tile_parts: TileParts::ByResolution,
            tlm: true,
            ..base.clone()
        },
        EncodeParams {
            packed_headers: PackedHeaders::TileParts,
            sop: true,
            ..base.clone()
        },
        EncodeParams {
            packed_headers: PackedHeaders::Main,
            tile_size: Some((64, 64)),
            sop: true,
            ..base.clone()
        },
        EncodeParams {
            ht: true,
            sop: true,
            ..base.clone()
        },
    ];
    for v in variants {
        let (bytes, max, _) = round_trip(3, 8, false, &v);
        assert_eq!(max, 0, "{v:?}");
        let (without, _, _) = round_trip(
            3,
            8,
            false,
            &EncodeParams {
                plt: false,
                ..v.clone()
            },
        );
        let mut at = bytes.windows(2).position(|w| w == [0xff, 0x90]).unwrap();
        let mut packets = 0;
        while bytes[at..at + 2] == [0xff, 0x90] {
            let psot = u32::from_be_bytes(bytes[at + 6..at + 10].try_into().unwrap()) as usize;
            let mut i = at + 12;
            let mut lengths = Vec::new();
            let mut z = 0;
            while bytes[i..i + 2] != [0xff, 0x93] {
                let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
                if bytes[i + 1] == 0x58 {
                    assert_eq!(bytes[i + 4], z, "Zplt");
                    z += 1;
                    let mut value = 0;
                    for &b in &bytes[i + 5..i + 2 + len] {
                        value = (value << 7) | usize::from(b & 0x7f);
                        if b & 0x80 == 0 {
                            lengths.push(value);
                            value = 0;
                        }
                    }
                }
                i += 2 + len;
            }
            assert!(z > 0, "a PLT in each tile-part");
            let body = at + psot - (i + 2);
            assert_eq!(lengths.iter().sum::<usize>(), body, "{v:?}");
            let mut p = i + 2;
            for len in &lengths {
                if v.sop {
                    assert_eq!(bytes[p..p + 2], [0xff, 0x91], "{v:?}");
                }
                p += len;
            }
            packets += lengths.len();
            at += psot;
        }
        assert_eq!(bytes[at..], [0xff, 0xd9]);
        if v.sop {
            let sops = without.windows(2).filter(|w| *w == [0xff, 0x91]).count();
            assert_eq!(packets, sops, "a length for every packet");
        }
    }
}

/// JP2 boxes: an ICC profile in `colr`, resolutions in `res`, XML and UUID boxes, each where
/// it belongs, the samples unchanged; and the refusals.
#[test]
fn jp2_boxes_are_written() {
    use emuella_j2k_engine::{EncodeParams, Jp2Boxes, codestream_of};
    // A profile's header and a little more: the encoder copies it as it is.
    let mut profile = vec![0_u8; 200];
    profile[..4].copy_from_slice(&200_u32.to_be_bytes());
    profile[36..40].copy_from_slice(b"acsp");
    let id = *b"0123456789abcdef";
    for ht in [false, true] {
        let p = EncodeParams {
            width: 97,
            height: 61,
            jp2: true,
            ht,
            jp2_boxes: Jp2Boxes {
                icc_profile: Some(profile.clone()),
                capture_resolution: Some((2854.33, 11811.0)),
                display_resolution: Some((1.0e7, 0.5)),
                xml: vec!["<a>one</a>".into(), "<b/>".into()],
                uuid: vec![(id, b"data".to_vec())],
                ..Default::default()
            },
            ..Default::default()
        };
        let (bytes, max, _) = round_trip(3, 8, false, &p);
        assert_eq!(max, 0);
        let (_, info) = codestream_of(&bytes).unwrap();
        let info = info.unwrap();
        assert!(info.icc && info.color_space.is_none(), "{info:?}");
        assert_eq!(info.icc_profile.as_ref(), Some(&profile));
        assert!(
            info.header_boxes.contains(&"res "),
            "{:?}",
            info.header_boxes
        );
        // The top-level boxes in order, and their contents.
        let mut at = 0;
        let mut top = Vec::new();
        while at + 8 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            top.push((
                bytes[at + 4..at + 8].to_vec(),
                bytes[at + 8..at + len].to_vec(),
            ));
            at += len;
        }
        let kinds: Vec<&[u8]> = top.iter().map(|b| b.0.as_slice()).collect();
        assert_eq!(
            kinds,
            [
                b"jP  ", b"ftyp", b"jp2h", b"xml ", b"xml ", b"uuid", b"jp2c"
            ]
            .map(|k| &k[..])
        );
        assert_eq!(top[3].1, b"<a>one</a>");
        assert_eq!(top[5].1, [&id[..], b"data"].concat());
        let header = &top[2].1;
        let colr = header.windows(4).position(|w| w == b"colr").unwrap() + 4;
        assert_eq!(&header[colr..colr + 3], [2, 0, 0]);
        assert_eq!(&header[colr + 3..colr + 3 + profile.len()], &profile[..]);
        // Each resolution back within a part in 10,000: VR first, then HR.
        let value = |b: &[u8]| {
            let f = |i: usize| f64::from(u16::from_be_bytes([b[i], b[i + 1]]));
            let e = |i: usize| 10_f64.powi(i32::from(b[i] as i8));
            (f(4) / f(6) * e(9), f(0) / f(2) * e(8))
        };
        for (kind, want) in [(b"resc", (2854.33, 11811.0)), (b"resd", (1.0e7, 0.5))] {
            let at = header.windows(4).position(|w| w == kind).unwrap() + 4;
            let (across, down) = value(&header[at..at + 10]);
            assert!(
                (across / want.0 - 1.0).abs() < 1e-4,
                "{across} for {}",
                want.0
            );
            assert!((down / want.1 - 1.0).abs() < 1e-4, "{down} for {}", want.1);
            // No negative exponent, which some readers take as a large one.
            assert!(header[at + 8] < 128 && header[at + 9] < 128);
        }
    }
    let input = pattern(97, 61, 0, 8);
    let one = [emuella_j2k_engine::EncodeComponent {
        samples: &input,
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    for bad in [
        EncodeParams {
            jp2_boxes: Jp2Boxes {
                xml: vec!["<a/>".into()],
                ..Jp2Boxes::default()
            },
            ..Default::default()
        },
        EncodeParams {
            jp2: true,
            jp2_boxes: Jp2Boxes {
                capture_resolution: Some((0.0, 1.0)),
                ..Jp2Boxes::default()
            },
            ..Default::default()
        },
        EncodeParams {
            jp2: true,
            jp2_boxes: Jp2Boxes {
                icc_profile: Some(vec![0; 20]),
                ..Jp2Boxes::default()
            },
            ..Default::default()
        },
    ] {
        let bad = EncodeParams {
            width: 97,
            height: 61,
            ..bad
        };
        assert!(emuella_j2k_engine::encode(&one, &bad).is_err());
    }
}

/// Enumerated colour spaces: the `colr` box names the one asked, opacity follows the space's
/// colours, the samples are unchanged; spaces a JP2 file cannot name, colour counts that do
/// not fit and a space with an ICC profile are refused.
#[test]
fn jp2_colour_spaces_are_named() {
    use emuella_j2k_engine::{ChannelDefinitions, EncodeParams, Jp2Boxes, codestream_of};
    let file = |comps: u32, ht: bool, space: Option<u32>, channels: ChannelDefinitions| {
        let p = EncodeParams {
            width: 41,
            height: 29,
            jp2: true,
            ht,
            mct: false,
            jp2_boxes: Jp2Boxes {
                color_space: space,
                channels,
                ..Default::default()
            },
            ..Default::default()
        };
        (comps, p)
    };
    let cases = [
        // (components, space, the space named, the channel definitions written)
        (4, Some(12), 12, vec![]),
        (
            5,
            Some(12),
            12,
            vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 0, 4), (4, 1, 0)],
        ),
        (3, Some(18), 18, vec![]),
        (
            4,
            Some(18),
            18,
            vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)],
        ),
        (1, Some(17), 17, vec![]),
        (2, Some(17), 17, vec![(0, 0, 1), (1, 1, 0)]),
        (3, Some(16), 16, vec![]),
        // Without a space, as before: RGBA's alpha, sRGB.
        (
            4,
            None,
            16,
            vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)],
        ),
    ];
    for ht in [false, true] {
        for (comps, space, named, defs) in &cases {
            let (n, p) = file(*comps, ht, *space, ChannelDefinitions::Auto);
            let (bytes, max, _) = round_trip(n, 8, false, &p);
            assert_eq!(max, 0);
            let (_, info) = codestream_of(&bytes).unwrap();
            let info = info.unwrap();
            assert_eq!(info.color_space, Some(*named), "{comps} {space:?}");
            assert_eq!(&info.channel_definitions, defs, "{comps} {space:?}");
        }
    }
    // CMYK with premultiplied alpha, named.
    let (n, p) = file(5, false, Some(12), ChannelDefinitions::PremultipliedOpacity);
    let (bytes, _, _) = round_trip(n, 8, false, &p);
    let info = codestream_of(&bytes).unwrap().1.unwrap();
    assert_eq!(info.channel_definitions[4], (4, 2, 0));
    let mut profile = vec![0_u8; 200];
    profile[..4].copy_from_slice(&200_u32.to_be_bytes());
    profile[36..40].copy_from_slice(b"acsp");
    for (comps, space, channels, icc) in [
        (3, 12, ChannelDefinitions::Auto, false),    // CMYK of three
        (4, 16, ChannelDefinitions::None, false),    // sRGB of four colours
        (3, 17, ChannelDefinitions::Auto, false),    // grey of three
        (4, 12, ChannelDefinitions::Opacity, false), // CMY and alpha named CMYK
        (3, 14, ChannelDefinitions::Auto, false),    // CIELab: not for JP2
        (3, 16, ChannelDefinitions::Auto, true),     // with an ICC profile
    ] {
        let (n, mut p) = file(comps, false, Some(space), channels);
        if icc {
            p.jp2_boxes.icc_profile = Some(profile.clone());
        }
        let planes: Vec<Vec<i32>> = (0..n).map(|c| pattern(41, 29, c, 8)).collect();
        let input: Vec<_> = planes
            .iter()
            .map(|s| emuella_j2k_engine::EncodeComponent {
                samples: s,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        assert!(
            emuella_j2k_engine::encode(&input, &p).is_err(),
            "{comps} components named {space}"
        );
    }
    // Only in a file.
    let (n, mut p) = file(3, false, Some(18), ChannelDefinitions::Auto);
    p.jp2 = false;
    let planes: Vec<Vec<i32>> = (0..n).map(|c| pattern(41, 29, c, 8)).collect();
    let input: Vec<_> = planes
        .iter()
        .map(|s| emuella_j2k_engine::EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    assert!(emuella_j2k_engine::encode(&input, &p).is_err());
}

/// A main-header marker segment: its marker and body.
type Segment = (u16, Vec<u8>);
/// A tile-part's tile, index, count and Psot.
type PartHeader = (u16, u8, u8, usize);

/// The main-header segments and each tile-part's header fields of a codestream.
fn cinema_layout(cs: &[u8]) -> (Vec<Segment>, Vec<PartHeader>) {
    let mut at = 2;
    let mut main = Vec::new();
    while cs[at..at + 2] != [0xff, 0x90] {
        let len = usize::from(u16::from_be_bytes([cs[at + 2], cs[at + 3]]));
        main.push((
            u16::from_be_bytes([cs[at], cs[at + 1]]),
            cs[at + 4..at + 2 + len].to_vec(),
        ));
        at += 2 + len;
    }
    let mut parts = Vec::new();
    while cs[at..at + 2] == [0xff, 0x90] {
        let psot = u32::from_be_bytes(cs[at + 6..at + 10].try_into().unwrap()) as usize;
        parts.push((
            u16::from_be_bytes([cs[at + 4], cs[at + 5]]),
            cs[at + 10],
            cs[at + 11],
            psot,
        ));
        at += psot;
    }
    assert_eq!(cs[at..], [0xff, 0xd9]);
    (main, parts)
}

/// Encode three 12-bit planes by `params`.
fn cinema_encode(planes: &[Vec<i32>], params: &emuella_j2k_engine::EncodeParams) -> Vec<u8> {
    let input: Vec<_> = planes
        .iter()
        .map(|s| emuella_j2k_engine::EncodeComponent {
            samples: s,
            precision: 12,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    emuella_j2k_engine::encode(&input, params).unwrap()
}

/// Digital-cinema profiles: Rsiz, the coding style the profile fixes, one tile-part a
/// component (4K: the 2K resolutions, then the last), the 4K profile's two progression
/// changes and no more, a TLM marker; and the samples back closely.
#[test]
fn cinema_codestreams_keep_their_profile() {
    use emuella_j2k_engine::{Cinema, EncodeParams};
    for (cinema, (w, h), rsiz, levels) in [
        (Cinema::Cinema2k24, (2048, 24), 3, 5),
        (Cinema::Cinema2k48, (2048, 20), 3, 5),
        (Cinema::Cinema4k24, (4096, 16), 4, 6),
    ] {
        let planes: Vec<Vec<i32>> = (0..3).map(|c| pattern(w, h, c * 5, 12)).collect();
        let params = EncodeParams::cinema(w, h, cinema);
        let cs = cinema_encode(&planes, &params);
        let (main, parts) = cinema_layout(&cs);
        let codes: Vec<u16> = main.iter().map(|m| m.0).collect();
        let siz = &main[0].1;
        assert_eq!(u16::from_be_bytes([siz[0], siz[1]]), rsiz, "{cinema:?}");
        let cod = &main.iter().find(|m| m.0 == 0xff52).unwrap().1;
        // Precincts; CPRL, one layer, the transform; levels; 32x32; no switches; 9-7; then
        // 128 at the lowest resolution, 256 above.
        assert_eq!(&cod[..4], [0x01, 4, 0, 1], "{cinema:?}");
        assert_eq!(&cod[5..9], [levels, 3, 3, 0], "{cinema:?}");
        assert_eq!(cod[9], 0, "9-7");
        assert_eq!(cod[10], 0x77);
        assert!(cod[11..].iter().all(|&p| p == 0x88));
        assert!(codes.contains(&0xff55), "TLM");
        let pocs: Vec<&Vec<u8>> = main
            .iter()
            .filter(|m| m.0 == 0xff5f)
            .map(|m| &m.1)
            .collect();
        if rsiz == 4 {
            assert_eq!(
                pocs,
                [&vec![
                    0,
                    0,
                    0,
                    1,
                    levels,
                    3,
                    4,
                    levels,
                    0,
                    0,
                    1,
                    levels + 1,
                    3,
                    4
                ]]
            );
            assert_eq!(parts.len(), 6);
        } else {
            assert!(pocs.is_empty());
            assert_eq!(parts.len(), 3);
        }
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(
                (p.0, usize::from(p.1), usize::from(p.2)),
                (0, i, parts.len())
            );
        }
        assert!(cs.len() <= cinema.caps().0);
        let out = decode_file(&cs, &DecodeParams::default()).unwrap();
        for (o, i) in out.iter().zip(&planes) {
            let mse = o
                .data
                .iter()
                .zip(i)
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum::<f64>()
                / i.len() as f64;
            let psnr = 10.0 * (4095.0_f64.powi(2) / mse.max(1e-9)).log10();
            assert!(psnr > 50.0, "{cinema:?}: {psnr} dB");
        }
    }
}

/// The caps: a component of noise and two flat ones, at 48 frames a second, keep the whole
/// codestream and each component's tile-parts within the profile's bytes.
#[test]
fn cinema_caps_hold() {
    use emuella_j2k_engine::{Cinema, EncodeParams};
    let (w, h) = (2048, 300);
    let mut state = 12_345_u32;
    let noise: Vec<i32> = (0..w * h)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((state >> 8) & 4095) as i32
        })
        .collect();
    let flat = vec![2000; (w * h) as usize];
    let planes = vec![flat.clone(), flat, noise];
    let cinema = Cinema::Cinema2k48;
    let (total, each) = cinema.caps();
    // Without the colour transform the noise stays in the last component.
    let params = EncodeParams {
        mct: false,
        ..EncodeParams::cinema(w, h, cinema)
    };
    let cs = cinema_encode(&planes, &params);
    let (_, parts) = cinema_layout(&cs);
    assert!(cs.len() <= total, "{} bytes", cs.len());
    assert!(parts.iter().all(|p| p.3 <= each), "{parts:?}");
    // The cap binds: the noise's tile-part is near it.
    assert!(parts[2].3 > each * 99 / 100, "{parts:?}");
    // A lower rate asked is kept.
    let low = EncodeParams {
        layers: vec![1.0],
        ..params.clone()
    };
    let cs = cinema_encode(&planes, &low);
    assert!(cs.len() as f64 <= f64::from(w * h) / 8.0);
}

/// Tile-parts by component in any order: a new one wherever the component changes, each
/// holding one component's packets, lossless; past 255 in a tile, refused.
#[test]
fn tile_parts_split_by_component() {
    use emuella_j2k_engine::{EncodeParams, Progression, TileParts};
    for (order, layers, want) in [
        (Progression::Cprl, 1, 3),
        (Progression::Lrcp, 2, 2 * 4 * 3),
        (Progression::Rpcl, 1, 4 * 3),
    ] {
        let p = EncodeParams {
            width: 61,
            height: 47,
            levels: 3,
            progression: order,
            tile_parts: TileParts::ByComponent,
            layers: if layers == 1 {
                Vec::new()
            } else {
                vec![1.0, f64::INFINITY]
            },
            ..Default::default()
        };
        let (bytes, max, _) = round_trip(3, 8, false, &p);
        assert_eq!(max, 0, "{order:?}");
        let (_, parts) = cinema_layout(&bytes);
        assert_eq!(parts.len(), want, "{order:?}");
    }
    let many = EncodeParams {
        width: 61,
        height: 47,
        levels: 5,
        progression: Progression::Lrcp,
        tile_parts: TileParts::ByComponent,
        layers: (1..=20).map(f64::from).collect(),
        ..Default::default()
    };
    let planes: Vec<Vec<i32>> = (0..3).map(|c| pattern(61, 47, c, 8)).collect();
    let input: Vec<_> = planes
        .iter()
        .map(|s| emuella_j2k_engine::EncodeComponent {
            samples: s,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    assert!(emuella_j2k_engine::encode(&input, &many).is_err());
}

/// What the profiles do not admit is refused.
#[test]
fn cinema_refuses_what_its_profile_does_not_admit() {
    use emuella_j2k_engine::{Cinema, EncodeParams, PackedHeaders, Progression, TileParts};
    let (w, h) = (2048, 8);
    let good = EncodeParams::cinema(w, h, Cinema::Cinema2k24);
    let planes: Vec<Vec<i32>> = (0..3).map(|c| pattern(w, h, c, 12)).collect();
    let try_encode = |p: &EncodeParams, planes: &[Vec<i32>], bits: u32| {
        let input: Vec<_> = planes
            .iter()
            .map(|s| emuella_j2k_engine::EncodeComponent {
                samples: s,
                precision: bits,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        emuella_j2k_engine::encode(&input, p)
    };
    assert!(try_encode(&good, &planes, 12).is_ok());
    assert!(try_encode(&good, &planes, 10).is_err(), "10 bits");
    assert!(
        try_encode(&good, &planes[..2], 12).is_err(),
        "two components"
    );
    let small: Vec<Vec<i32>> = (0..3).map(|c| pattern(2000, 8, c, 12)).collect();
    let narrow = EncodeParams {
        width: 2000,
        ..good.clone()
    };
    assert!(
        try_encode(&narrow, &small, 12).is_err(),
        "neither side full"
    );
    let bad = [
        EncodeParams {
            reversible: true,
            ..good.clone()
        },
        EncodeParams {
            levels: 6,
            ..good.clone()
        },
        EncodeParams {
            code_block: (6, 6),
            ..good.clone()
        },
        EncodeParams {
            code_block_style: 1,
            ..good.clone()
        },
        EncodeParams {
            precincts: vec![(8, 8)],
            ..good.clone()
        },
        EncodeParams {
            progression: Progression::Lrcp,
            ..good.clone()
        },
        EncodeParams {
            tile_parts: TileParts::ByResolution,
            ..good.clone()
        },
        EncodeParams {
            layers: vec![1.0, 2.0],
            ..good.clone()
        },
        EncodeParams {
            layer_psnr: vec![40.0],
            ..good.clone()
        },
        EncodeParams {
            tile_size: Some((1024, 8)),
            ..good.clone()
        },
        EncodeParams {
            x0: 1,
            ..good.clone()
        },
        EncodeParams {
            ht: true,
            ..good.clone()
        },
        EncodeParams {
            packed_headers: PackedHeaders::Main,
            ..good.clone()
        },
        EncodeParams {
            decomposition: vec![1; 5],
            ..good.clone()
        },
        EncodeParams {
            height: 1081,
            ..good.clone()
        },
    ];
    for (i, p) in bad.iter().enumerate() {
        let planes: Vec<Vec<i32>> = (0..3).map(|c| pattern(p.width, p.height, c, 12)).collect();
        assert!(try_encode(p, &planes, 12).is_err(), "case {i}");
    }
    // 4K: at least one level.
    let four = EncodeParams {
        levels: 0,
        ..EncodeParams::cinema(4096, 4, Cinema::Cinema4k24)
    };
    let planes: Vec<Vec<i32>> = (0..3).map(|c| pattern(4096, 4, c, 12)).collect();
    assert!(try_encode(&four, &planes, 12).is_err());
}

/// Irreversible tiles whose origin is no multiple of 2^levels leave a line of one sample at
/// an odd place somewhere: a high-pass coefficient twice the sample, as the decoders read it.
/// Every such tile comes back as finely as the step allows, in every irreversible path.
#[test]
fn a_lone_odd_sample_is_doubled() {
    use emuella_j2k_engine::{EncodeParams, Kernel};
    for (tile, extra, levels) in [(24, 1, 4), (24, 2, 4), (24, 5, 5), (40, 1, 3), (50, 3, 5)] {
        for (kernel, decomposition, ht) in [
            (None, Vec::new(), false),
            (None, vec![1; levels], false),
            (None, Vec::new(), true),
            (Some(Kernel::irreversible_97()), Vec::new(), false),
            (Some(Kernel::irreversible_53()), Vec::new(), false),
        ] {
            let p = EncodeParams {
                width: tile + extra,
                height: tile + extra,
                reversible: false,
                step: 1.0 / 1024.0,
                levels: levels as u8,
                decomposition,
                kernel,
                ht,
                tile_size: Some((tile, tile)),
                ..Default::default()
            };
            let (_, max, _) = round_trip(1, 8, false, &p);
            assert!(
                max <= 1,
                "{max} off: {tile} + {extra}, {levels} levels, {p:?}"
            );
        }
    }
}

/// A box: its length, its type, its contents.
fn mj2_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

/// A full box: version and flags 0, then `body`.
fn mj2_full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    mj2_box(kind, &[&[0, 0, 0, 0][..], body].concat())
}

/// Motion JPEG 2000 frames: a file built by hand, its samples in chunks of two then one (a
/// sample-to-chunk run of each), some wrapped in `jp2c` boxes and one of two fields, gives
/// back each frame's codestream and its time; a file with no such track is refused.
#[test]
fn mj2_frames_are_found() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, encode, is_mj2, mj2_frames};
    let (w, h) = (24_u32, 16_u32);
    let streams: Vec<Vec<u8>> = (0..5)
        .map(|f| {
            let samples = pattern(w, h, f * 3, 8);
            let one = [EncodeComponent {
                samples: &samples,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            }];
            let p = EncodeParams {
                width: w,
                height: h,
                levels: 2,
                ..Default::default()
            };
            encode(&one, &p).unwrap()
        })
        .collect();
    // Frame 0 bare, 1 and 2 in jp2c boxes, 3 of two fields, 4 bare.
    let samples: Vec<Vec<u8>> = vec![
        streams[0].clone(),
        mj2_box(b"jp2c", &streams[1]),
        mj2_box(b"jp2c", &streams[2]),
        [mj2_box(b"jp2c", &streams[3]), mj2_box(b"jp2c", &streams[0])].concat(),
        streams[4].clone(),
    ];
    let mut file = mj2_box(b"jP  ", &[13, 10, 0x87, 10]);
    file.extend(mj2_box(
        b"ftyp",
        &[b"mjp2".as_slice(), &[0, 0, 0, 0], b"mjp2"].concat(),
    ));
    // The samples, in chunks: 0 and 1, 2 and 3, then 4.
    let mdat_at = file.len() + 8;
    let data: Vec<u8> = samples.concat();
    file.extend(mj2_box(b"mdat", &data));
    let mut at = mdat_at as u32;
    let mut chunk_offsets = Vec::new();
    for (i, s) in samples.iter().enumerate() {
        if i % 2 == 0 {
            chunk_offsets.push(at);
        }
        at += s.len() as u32;
    }
    let u32s = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let mut entry = vec![0_u8; 78];
    entry[24..26].copy_from_slice(&(w as u16).to_be_bytes());
    entry[26..28].copy_from_slice(&(h as u16).to_be_bytes());
    let mut ihdr = u32s(&[h, w]);
    ihdr.extend_from_slice(&[0, 1, 7, 7, 0, 0]);
    let jp2h = mj2_box(
        b"jp2h",
        &[
            mj2_box(b"ihdr", &ihdr),
            mj2_box(b"colr", &[1, 0, 0, 0, 0, 0, 17]),
        ]
        .concat(),
    );
    entry.extend(jp2h);
    let stbl = [
        mj2_full(b"stsd", &[u32s(&[1]), mj2_box(b"mjp2", &entry)].concat()),
        mj2_full(b"stts", &u32s(&[3, 1, 4, 3, 1000, 1, 9])),
        mj2_full(b"stsc", &u32s(&[2, 1, 2, 1, 3, 1, 1])),
        mj2_full(
            b"stsz",
            &[
                u32s(&[0, 5]),
                u32s(&samples.iter().map(|s| s.len() as u32).collect::<Vec<_>>()),
            ]
            .concat(),
        ),
        mj2_full(b"stco", &[u32s(&[3]), u32s(&chunk_offsets)].concat()),
    ]
    .concat();
    let mdhd = mj2_full(b"mdhd", &u32s(&[0, 0, 25, 30]));
    let minf = mj2_box(b"minf", &mj2_box(b"stbl", &stbl));
    let trak = mj2_box(b"trak", &mj2_box(b"mdia", &[mdhd, minf].concat()));
    file.extend(mj2_box(b"moov", &trak));
    assert!(is_mj2(&file));
    let mj2 = mj2_frames(&file).unwrap();
    assert_eq!((mj2.width, mj2.height, mj2.timescale), (24, 16, 25));
    assert_eq!(mj2.info.color_space, Some(17));
    assert_eq!(mj2.frames.len(), 5);
    let want = [0, 1, 2, 3, 4];
    for (frame, (&k, time)) in mj2
        .frames
        .iter()
        .zip(want.iter().zip([0, 4, 1004, 2004, 3004]))
    {
        assert_eq!(frame.codestream, &streams[k][..], "frame {k}");
        assert_eq!(frame.time, time, "frame {k}");
    }
    assert_eq!(mj2.frames[3].second_field, Some(&streams[0][..]));
    assert!(mj2.frames[0].second_field.is_none());
    // Each frame decodes.
    for frame in &mj2.frames {
        let stream = emuella_j2k_engine::parse(frame.codestream).unwrap();
        emuella_j2k_engine::decode(&stream, &DecodeParams::default()).unwrap();
    }
    // A JP2 file is no Motion JPEG 2000 one.
    let jp2 = encode(
        &[EncodeComponent {
            samples: &pattern(w, h, 0, 8),
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }],
        &EncodeParams {
            width: w,
            height: h,
            jp2: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!is_mj2(&jp2));
    assert!(mj2_frames(&jp2).is_err());
    // Cut short anywhere, an error, never a panic.
    for cut in (0..file.len()).step_by(7) {
        let _ = mj2_frames(&file[..cut]);
    }
}

/// A Motion JPEG 2000 file written by `mj2_file` reads back: the same codestreams, times
/// by the frame length, the header's colour space and size; frames of no number, of
/// different sizes, or no time are refused.
#[test]
fn mj2_files_round_trip() {
    use emuella_j2k_engine::{
        EncodeComponent, EncodeParams, Mj2Params, encode, is_mj2, mj2_file, mj2_frames,
    };
    let frame = |w: u32, h: u32, comps: u32, seed: u32| -> Vec<u8> {
        let planes: Vec<Vec<i32>> = (0..comps).map(|c| pattern(w, h, seed + c, 8)).collect();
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
        encode(
            &input,
            &EncodeParams {
                width: w,
                height: h,
                levels: 2,
                ..Default::default()
            },
        )
        .unwrap()
    };
    for comps in [1, 3] {
        let streams: Vec<Vec<u8>> = (0..4).map(|f| frame(30, 20, comps, f * 7)).collect();
        let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
        let timing = Mj2Params {
            timescale: 30_000,
            frame_duration: 1001,
        };
        let file = mj2_file(&refs, &timing).unwrap();
        assert!(is_mj2(&file));
        let mj2 = mj2_frames(&file).unwrap();
        assert_eq!((mj2.width, mj2.height, mj2.timescale), (30, 20, 30_000));
        assert_eq!(mj2.info.color_space, Some(if comps == 3 { 16 } else { 17 }));
        assert_eq!(mj2.frames.len(), 4);
        for (i, (f, s)) in mj2.frames.iter().zip(&streams).enumerate() {
            assert_eq!(f.codestream, &s[..]);
            assert_eq!((f.time, f.duration), (1001 * i as u64, 1001));
            assert!(f.second_field.is_none());
        }
    }
    let a = frame(30, 20, 1, 0);
    let b = frame(31, 20, 1, 0);
    let c = frame(30, 20, 3, 0);
    let timing = Mj2Params::default();
    assert!(mj2_file(&[], &timing).is_err());
    assert!(mj2_file(&[&a, &b], &timing).is_err());
    assert!(mj2_file(&[&a, &c], &timing).is_err());
    assert!(
        mj2_file(
            &[&a],
            &Mj2Params {
                timescale: 0,
                frame_duration: 1
            }
        )
        .is_err()
    );
}

/// A JP2 file around `codestream`: its components' count, height, width and bits in `ihdr`,
/// enumerated sRGB or greyscale, then `extra`'s boxes in the header box.
fn jp2_around(
    codestream: &[u8],
    comps: u16,
    w: u32,
    h: u32,
    bits: u8,
    extra: &[(&[u8; 4], Vec<u8>)],
) -> Vec<u8> {
    let boxed = |kind: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    };
    let mut ihdr = h.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&comps.to_be_bytes());
    ihdr.extend_from_slice(&[bits - 1, 7, 0, 0]);
    let space: u32 = if comps >= 3 { 16 } else { 17 };
    let mut colr = vec![1, 0, 0];
    colr.extend_from_slice(&space.to_be_bytes());
    let mut header = boxed(b"ihdr", &ihdr);
    header.extend(boxed(b"colr", &colr));
    for (kind, body) in extra {
        header.extend(boxed(kind, body));
    }
    let mut out = vec![0, 0, 0, 12, b'j', b'P', b' ', b' ', 13, 10, 0x87, 10];
    out.extend(boxed(b"ftyp", b"jp2 \0\0\0\0jp2 "));
    out.extend(boxed(b"jp2h", &header));
    out.extend(boxed(b"jp2c", codestream));
    out
}

/// A palette through its component mapping and channel definitions that move colours into
/// place, as OpenJPEG presents them; and the checks it makes refuse what it refuses.
#[test]
fn jp2_palettes_and_channel_definitions_apply() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, apply_jp2, encode};
    let (w, h) = (37_u32, 29_u32);
    // Indices 0 to 5, and one past the palette, which is held to its last entry.
    let index: Vec<i32> = (0..w * h).map(|i| (i % 7) as i32).collect();
    let cs = encode(
        &[EncodeComponent {
            samples: &index,
            precision: 8,
            signed: false,
            dx: 1,
            dy: 1,
        }],
        &EncodeParams {
            width: w,
            height: h,
            ..Default::default()
        },
    )
    .unwrap();
    let entries: [[u8; 3]; 6] = [
        [0, 0, 0],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [10, 20, 30],
        [200, 100, 50],
    ];
    let mut pclr = vec![0, 6, 3, 7, 7, 7];
    for e in &entries {
        pclr.extend_from_slice(e);
    }
    let cmap = vec![0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2];
    // Channel 0 is blue, 1 green, 2 red: moved to red, green, blue.
    let cdef = vec![0, 3, 0, 0, 0, 0, 0, 3, 0, 1, 0, 0, 0, 2, 0, 2, 0, 0, 0, 1];
    let file = jp2_around(
        &cs,
        1,
        w,
        h,
        8,
        &[
            (b"pclr", pclr.clone()),
            (b"cmap", cmap.clone()),
            (b"cdef", cdef),
        ],
    );
    let (c, info) = codestream_of(&file).unwrap();
    let info = info.unwrap();
    let planes = apply_jp2(
        decode(&parse(c).unwrap(), &DecodeParams::default()).unwrap(),
        &info,
    )
    .unwrap();
    assert_eq!(planes.len(), 3);
    for (k, plane) in planes.iter().enumerate() {
        let column = 2 - k;
        let want: Vec<i32> = index
            .iter()
            .map(|&i| i32::from(entries[(i as usize).min(5)][column]))
            .collect();
        assert_eq!(plane.data, want, "channel {k}");
    }
    // A mapping to a column the palette lacks, and a channel left undefined, are refused.
    let bad = [
        vec![
            (b"pclr", pclr.clone()),
            (b"cmap", vec![0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 5]),
        ],
        vec![
            (b"pclr", pclr.clone()),
            (b"cmap", cmap.clone()),
            (b"cdef", vec![0, 1, 0, 0, 0, 0, 0, 1]),
        ],
    ];
    for extra in bad {
        let file = jp2_around(&cs, 1, w, h, 8, &extra);
        let (c, info) = codestream_of(&file).unwrap();
        let planes = decode(&parse(c).unwrap(), &DecodeParams::default()).unwrap();
        assert!(apply_jp2(planes, &info.unwrap()).is_err());
    }
}
/// A box: its length, its type, its contents.
fn jpx_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

/// JPX codestreams: one contiguous, one in three fragments held in a media data box, one in a
/// single fragment, numbered in file order; each takes its own codestream and compositing
/// layer header over the JP2 header; the reader requirements' features are listed. A JP2 file
/// reads as one codestream; fragments in other files, or past the end, are refused.
#[test]
fn jpx_codestreams_are_found() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, color_space_name, encode, jpx};
    use std::borrow::Cow;
    let stream = |comps: u32, seed: u32| -> Vec<u8> {
        let planes: Vec<Vec<i32>> = (0..comps).map(|c| pattern(20, 12, seed + c, 8)).collect();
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
        encode(
            &input,
            &EncodeParams {
                width: 20,
                height: 12,
                levels: 1,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let (a, b, c) = (stream(3, 0), stream(4, 9), stream(1, 5));
    let u32s = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let colr = |space: u32| jpx_box(b"colr", &[&[1_u8, 0, 0][..], &space.to_be_bytes()].concat());
    let mut file = jpx_box(b"jP  ", &[13, 10, 0x87, 10]);
    file.extend(jpx_box(
        b"ftyp",
        &[&b"jpx "[..], &[0, 0, 0, 0], b"jpx ", b"jp2 "].concat(),
    ));
    // Mask length 1: FUAM, DCM, two standard features (5 and 2) each with a mask, none vendor.
    file.extend(jpx_box(
        b"rreq",
        &[1, 0xc0, 0x80, 0, 2, 0, 5, 0x80, 0, 2, 0x40, 0, 0],
    ));
    let mut ihdr = u32s(&[12, 20]);
    ihdr.extend_from_slice(&[0, 3, 7, 7, 0, 0]);
    file.extend(jpx_box(
        b"jp2h",
        &[jpx_box(b"ihdr", &ihdr), colr(16)].concat(),
    ));
    file.extend(jpx_box(b"jp2c", &a));
    // b in three pieces, out of order in the media data.
    let cut = [0, 7, b.len() / 2, b.len()];
    let mdat_body: Vec<u8> = [&b[cut[2]..cut[3]], &b[cut[0]..cut[1]], &b[cut[1]..cut[2]]].concat();
    // Codestream and compositing layer headers count on their own: a's, then b's.
    file.extend(jpx_box(b"jpch", &[]));
    file.extend(jpx_box(b"jplh", &jpx_box(b"cgrp", &colr(16))));
    let mut ihdr4 = u32s(&[12, 20]);
    ihdr4.extend_from_slice(&[0, 4, 7, 7, 0, 0]);
    file.extend(jpx_box(b"jpch", &jpx_box(b"ihdr", &ihdr4)));
    file.extend(jpx_box(b"jplh", &jpx_box(b"cgrp", &colr(12))));
    // Where the media data's contents would begin with no fragment tables before it.
    let mdat_at = file.len() + 8;
    let pieces = [
        (mdat_at + (cut[3] - cut[2]), cut[1] - cut[0]),
        (
            mdat_at + (cut[3] - cut[2]) + (cut[1] - cut[0]),
            cut[2] - cut[1],
        ),
        (mdat_at, cut[3] - cut[2]),
    ];
    let flst = |list: &[(usize, usize)], reference: u16| -> Vec<u8> {
        let mut f = (list.len() as u16).to_be_bytes().to_vec();
        for &(at, len) in list {
            f.extend_from_slice(&(at as u64).to_be_bytes());
            f.extend_from_slice(&(len as u32).to_be_bytes());
            f.extend_from_slice(&reference.to_be_bytes());
        }
        jpx_box(b"ftbl", &jpx_box(b"flst", &f))
    };
    // Fragment tables refer forward, to the media data that follows them.
    let tables_len = flst(&pieces, 0).len() + flst(&[(0, c.len())], 0).len();
    let shift = |list: &[(usize, usize)]| -> Vec<(usize, usize)> {
        list.iter()
            .map(|&(at, len)| (at + tables_len, len))
            .collect()
    };
    let c_at = mdat_at + mdat_body.len() + tables_len;
    file.extend(flst(&shift(&pieces), 0));
    file.extend(flst(&[(c_at, c.len())], 0));
    file.extend(jpx_box(b"mdat", &[mdat_body.clone(), c.clone()].concat()));
    let got = jpx(&file).unwrap();
    assert_eq!(&got.brand, b"jpx ");
    assert_eq!(got.compatible, vec![*b"jpx ", *b"jp2 "]);
    assert_eq!(got.requirements, vec![5, 2]);
    assert_eq!(got.codestreams.len(), 3);
    assert_eq!(&got.codestreams[0].bytes[..], &a[..]);
    assert_eq!(&got.codestreams[1].bytes[..], &b[..]);
    assert!(matches!(got.codestreams[1].bytes, Cow::Owned(_)));
    assert_eq!(&got.codestreams[2].bytes[..], &c[..]);
    assert!(matches!(got.codestreams[2].bytes, Cow::Borrowed(_)));
    assert_eq!(got.codestreams[0].info.color_space, Some(16));
    assert_eq!(got.codestreams[1].info.color_space, Some(12));
    assert_eq!(color_space_name(12), Some("CMYK"));
    for (cs, comps) in got.codestreams.iter().zip([3, 4, 1]) {
        let s = emuella_j2k_engine::parse(&cs.bytes).unwrap();
        let planes = emuella_j2k_engine::decode(&s, &DecodeParams::default()).unwrap();
        assert_eq!(planes.len(), comps);
    }
    // A JP2 file: one codestream.
    let jp2 = [
        jpx_box(b"jP  ", &[13, 10, 0x87, 10]),
        jpx_box(b"ftyp", &[&b"jp2 "[..], &[0, 0, 0, 0], b"jp2 "].concat()),
        jpx_box(b"jp2c", &c),
    ]
    .concat();
    assert_eq!(jpx(&jp2).unwrap().codestreams.len(), 1);
    // A fragment in another file, or past the end, and no codestream at all.
    let head = [
        jpx_box(b"jP  ", &[13, 10, 0x87, 10]),
        jpx_box(b"ftyp", &[&b"jpx "[..], &[0, 0, 0, 0], b"jpx "].concat()),
    ]
    .concat();
    assert!(jpx(&[head.clone(), flst(&[(0, 10)], 1)].concat()).is_err());
    assert!(jpx(&[head.clone(), flst(&[(1 << 40, 10)], 0)].concat()).is_err());
    assert!(jpx(&head).is_err());
    // Cut short anywhere, an error or fewer codestreams, never a panic.
    for cut in (0..file.len()).step_by(5) {
        let _ = jpx(&file[..cut]);
    }
}

#[test]
fn jpx_files_round_trip() {
    use emuella_j2k_engine::{EncodeComponent, EncodeParams, JpxParams, encode, jpx, jpx_file};
    let stream = |w: u32, h: u32, comps: u32, seed: u32| -> Vec<u8> {
        let planes: Vec<Vec<i32>> = (0..comps).map(|c| pattern(w, h, seed + c, 8)).collect();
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
            levels: 2,
            ..Default::default()
        };
        encode(&input, &params).unwrap()
    };
    let streams = [
        stream(30, 20, 3, 1),
        stream(24, 16, 1, 5),
        stream(30, 20, 3, 9),
    ];
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    for fragment_size in [None, Some(37), Some(1 << 20)] {
        let params = JpxParams {
            color_spaces: vec![16, 17, 18],
            fragment_size,
            ..Default::default()
        };
        let file = jpx_file(&refs, &params).unwrap();
        let read = jpx(&file).unwrap();
        assert_eq!(&read.brand, b"jpx ");
        let jp2 = read.compatible.contains(b"jp2 ");
        assert_eq!(jp2, fragment_size.is_none());
        let r = &read.requirements;
        assert!(r.contains(&5) && r.contains(&2) && r.contains(&23));
        // 13 for fragments; contiguous codestreams have no feature (12 is deprecated).
        assert_eq!(r.contains(&13), fragment_size.is_some());
        assert!(!r.contains(&12));
        assert_eq!(read.codestreams.len(), 3);
        for ((c, s), space) in read.codestreams.iter().zip(&streams).zip([16, 17, 18]) {
            assert_eq!(&c.bytes[..], &s[..]);
            assert_eq!(c.info.color_space, Some(space));
        }
    }
    // An unknown colour space, no codestreams, empty fragments.
    assert!(
        jpx_file(
            &refs,
            &JpxParams {
                color_spaces: vec![2],
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(jpx_file(&[], &JpxParams::default()).is_err());
    let empty = JpxParams {
        fragment_size: Some(0),
        ..Default::default()
    };
    assert!(jpx_file(&refs, &empty).is_err());
}

/// Channel definitions: by default the last of two or four components straight opacity; as
/// asked otherwise; written where they fit and read back as written; refused where not.
#[test]
fn channel_definitions_are_written_as_asked() {
    use emuella_j2k_engine::{ChannelDefinitions as C, EncodeParams, Jp2Boxes, apply_jp2};
    let straight = |n: u16| -> Vec<(u16, u16, u16)> {
        (0..n)
            .map(|k| if k + 1 < n { (k, 0, k + 1) } else { (k, 1, 0) })
            .collect()
    };
    let params = |channels: C| EncodeParams {
        width: 13,
        height: 9,
        jp2: true,
        jp2_boxes: Jp2Boxes {
            channels,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut premultiplied = straight(4);
    premultiplied[3].1 = 2;
    let swapped = vec![(0, 0, 3), (1, 0, 2), (2, 0, 1), (3, 1, 0)];
    for (comps, channels, want, space) in [
        (1, C::Auto, vec![], 17),
        (2, C::Auto, straight(2), 17),
        (3, C::Auto, vec![], 16),
        (4, C::Auto, straight(4), 16),
        (5, C::Auto, vec![], 16),
        (2, C::Opacity, straight(2), 17),
        (4, C::PremultipliedOpacity, premultiplied, 16),
        (4, C::None, vec![], 16),
        (4, C::Explicit(swapped.clone()), swapped, 16),
    ] {
        let (bytes, max, _) = round_trip(comps, 8, false, &params(channels.clone()));
        assert_eq!(max, 0);
        let (cs, info) = codestream_of(&bytes).unwrap();
        let info = info.unwrap();
        assert_eq!(info.channel_definitions, want, "{comps} {channels:?}");
        assert_eq!(info.color_space, Some(space), "{comps} {channels:?}");
        let planes = decode(&parse(cs).unwrap(), &DecodeParams::default()).unwrap();
        assert_eq!(apply_jp2(planes, &info).unwrap().len(), comps as usize);
    }
    // Without them, the file is as it was: Auto writes the same bytes as before the option.
    let (a, _, _) = round_trip(4, 8, false, &params(C::Auto));
    let (b, _, _) = round_trip(4, 8, false, &params(C::Opacity));
    assert_eq!(a, b);
    for (comps, channels) in [
        (3, C::Opacity),
        (1, C::PremultipliedOpacity),
        (3, C::Explicit(vec![(0, 0, 1), (1, 0, 2)])),
        (3, C::Explicit(vec![(0, 0, 1), (1, 0, 2), (1, 0, 3)])),
        (3, C::Explicit(vec![(0, 0, 1), (1, 0, 2), (2, 1, 0)])),
        (2, C::Explicit(vec![(0, 0, 1), (1, 7, 0)])),
        (2, C::Explicit(vec![(0, 0, 1), (1, 1, 2)])),
    ] {
        let planes: Vec<Vec<i32>> = (0..comps).map(|_| vec![0; 13 * 9]).collect();
        let input: Vec<_> = planes
            .iter()
            .map(|s| emuella_j2k_engine::EncodeComponent {
                samples: s,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        let e = emuella_j2k_engine::encode(&input, &params(channels.clone()));
        assert!(matches!(e, Err(Error::Request(_))), "{comps} {channels:?}");
    }
    // Not without a file.
    let p = EncodeParams {
        jp2: false,
        ..params(C::None)
    };
    let planes = [vec![0; 13 * 9]];
    let input = [emuella_j2k_engine::EncodeComponent {
        samples: &planes[0],
        precision: 8,
        signed: false,
        dx: 1,
        dy: 1,
    }];
    assert!(emuella_j2k_engine::encode(&input, &p).is_err());
}
