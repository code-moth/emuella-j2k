// SPDX-License-Identifier: Apache-2.0
//! Encodes a PGM or PPM file: `engine_encode <in.pgm|ppm> <out.j2k|jp2> [--lossy step]
//! [--layers 0.25,1,inf] [--ht] [--mixed] [--alternate] [--decomp 1,2,3] [--kernel irv53|rev53|irv97]
//! [--style n] [--levels n] [--order lrcp|rlcp|rpcl|pcrl|cprl]
//! [--precincts n] [--tile n] [--threads n] [--poc rs,cs,layers,re,ce,order/...]
//! [--psnr 30,40,inf] [--roi x0,y0,x1,y1[,component...]] [--no-mct]
//! [--packed ppm|ppt] [--sop] [--eph] [--tlm] [--plt] [--by-resolution] [--icc profile] [--dpi n]
//! [--xml text]`.

use emuella_j2k_engine::{EncodeComponent, EncodeParams, Kernel, Progression, encode};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("the input");
    let (components, width, height, maxval, body) = pnm(&bytes);
    let wide = maxval > 255;
    let precision = 32 - maxval.leading_zeros();
    let samples: Vec<i32> = if wide {
        body.chunks(2)
            .map(|b| i32::from(u16::from_be_bytes([b[0], b[1]])))
            .collect()
    } else {
        body.iter().map(|&b| i32::from(b)).collect()
    };
    let planes: Vec<Vec<i32>> = (0..components)
        .map(|c| {
            samples
                .iter()
                .skip(c)
                .step_by(components)
                .copied()
                .collect()
        })
        .collect();
    let mut params = EncodeParams {
        width,
        height,
        jp2: args[2].ends_with(".jp2") || args[2].ends_with(".jph"),
        ..EncodeParams::default()
    };
    let mut i = 3;
    while i < args.len() {
        let value = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--lossy" => {
                params.reversible = false;
                params.step = value.parse().expect("a step");
            }
            "--layers" => {
                params.layers = value
                    .split(',')
                    .map(|v| {
                        if v == "inf" {
                            f64::INFINITY
                        } else {
                            v.parse().expect("bits per pixel")
                        }
                    })
                    .collect();
            }
            "--ht" => {
                params.ht = true;
                i += 1;
                continue;
            }
            "--alternate" => {
                params.ht = true;
                params.mixed = true;
                params.mixed_alternate = true;
                i += 1;
                continue;
            }
            "--mixed" => {
                params.ht = true;
                params.mixed = true;
                i += 1;
                continue;
            }
            "--decomp" => {
                params.decomposition = value
                    .split(',')
                    .map(|v| v.parse().expect("1 to 3"))
                    .collect();
                params.levels = params.decomposition.len() as u8;
            }
            "--kernel" => {
                params.kernel = Some(match value.as_str() {
                    "rev53" => Kernel::reversible_53(),
                    "irv97" => Kernel::irreversible_97(),
                    _ => Kernel::irreversible_53(),
                })
            }
            "--poc" => {
                let order = |o: &str| match o {
                    "rlcp" => emuella_j2k_engine::Progression::Rlcp,
                    "rpcl" => emuella_j2k_engine::Progression::Rpcl,
                    "pcrl" => emuella_j2k_engine::Progression::Pcrl,
                    "cprl" => emuella_j2k_engine::Progression::Cprl,
                    _ => emuella_j2k_engine::Progression::Lrcp,
                };
                params.progression_changes = value
                    .split('/')
                    .map(|e| {
                        let v: Vec<&str> = e.split(',').collect();
                        let n = |i: usize| v[i].parse::<u16>().expect("a number");
                        emuella_j2k_engine::ProgressionChange {
                            resolutions: n(0) as u8..n(3) as u8,
                            components: n(1)..n(4),
                            layers: n(2),
                            order: order(v[5]),
                        }
                    })
                    .collect();
            }
            "--psnr" => {
                params.layer_psnr = value
                    .split(',')
                    .map(|v| {
                        if v == "inf" {
                            f64::INFINITY
                        } else {
                            v.parse().expect("dB")
                        }
                    })
                    .collect();
            }
            "--no-mct" => {
                params.mct = false;
                i += 1;
                continue;
            }
            "--roi" => {
                let v: Vec<u32> = value
                    .split(',')
                    .map(|x| x.parse().expect("a number"))
                    .collect();
                params.roi = Some(emuella_j2k_engine::Roi {
                    x0: v[0],
                    y0: v[1],
                    x1: v[2],
                    y1: v[3],
                    components: v[4..].iter().map(|&c| c as usize).collect(),
                });
            }
            "--packed" => {
                params.packed_headers = if value == "ppm" {
                    emuella_j2k_engine::PackedHeaders::Main
                } else {
                    emuella_j2k_engine::PackedHeaders::TileParts
                };
            }
            flag @ ("--sop" | "--eph" | "--tlm" | "--plt" | "--by-resolution") => {
                match flag {
                    "--sop" => params.sop = true,
                    "--eph" => params.eph = true,
                    "--tlm" => params.tlm = true,
                    "--plt" => params.plt = true,
                    _ => params.tile_parts = emuella_j2k_engine::TileParts::ByResolution,
                }
                i += 1;
                continue;
            }
            "--icc" => {
                params.jp2_boxes.icc_profile = Some(std::fs::read(&value).expect("a profile"));
            }
            "--dpi" => {
                let ppm = value.parse::<f64>().expect("dots per inch") / 0.0254;
                params.jp2_boxes.capture_resolution = Some((ppm, ppm));
                params.jp2_boxes.display_resolution = Some((ppm, ppm));
            }
            "--xml" => params.jp2_boxes.xml.push(value.clone()),
            "--style" => params.code_block_style = value.parse().expect("a style"),
            "--levels" => params.levels = value.parse().expect("levels"),
            "--threads" => params.threads = value.parse().expect("threads"),
            "--precincts" => {
                let n: u8 = value.parse().expect("a precinct exponent");
                params.precincts = vec![(n, n)];
            }
            "--tile" => {
                let n: u32 = value.parse().expect("a tile size");
                params.tile_size = Some((n, n));
            }
            "--order" => {
                params.progression = match value.as_str() {
                    "rlcp" => Progression::Rlcp,
                    "rpcl" => Progression::Rpcl,
                    "pcrl" => Progression::Pcrl,
                    "cprl" => Progression::Cprl,
                    _ => Progression::Lrcp,
                }
            }
            other => panic!("unknown option {other}"),
        }
        i += 2;
    }
    let comps: Vec<EncodeComponent<'_>> = planes
        .iter()
        .map(|p| EncodeComponent {
            samples: p,
            precision,
            signed: false,
            dx: 1,
            dy: 1,
        })
        .collect();
    let start = std::time::Instant::now();
    let out = encode(&comps, &params).expect("encoded");
    eprintln!("{} bytes in {:?}", out.len(), start.elapsed());
    std::fs::write(&args[2], out).expect("written");
}

fn pnm(bytes: &[u8]) -> (usize, u32, u32, u32, &[u8]) {
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if bytes[at] == b'#' {
            while bytes[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(
            std::str::from_utf8(&bytes[start..at])
                .expect("text")
                .to_owned(),
        );
    }
    let components = if fields[0] == "P6" { 3 } else { 1 };
    (
        components,
        fields[1].parse().expect("width"),
        fields[2].parse().expect("height"),
        fields[3].parse().expect("maxval"),
        &bytes[at + 1..],
    )
}
