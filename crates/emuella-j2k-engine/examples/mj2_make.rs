// SPDX-License-Identifier: Apache-2.0
//! Encodes 8-bit PGM or PPM frames into a Motion JPEG 2000 file, losslessly unless `--lossy
//! step` says otherwise:
//!
//! ```sh
//! cargo run --release -p emuella-j2k-engine --example mj2_make -- <out.mj2> [--fps n]
//!     [--lossy step] <frame>...
//! ```

use emuella_j2k_engine::{EncodeComponent, EncodeParams, Mj2Params, encode, mj2_file};

/// An 8-bit PGM or PPM file: width, height, components, samples by component.
fn pnm(bytes: &[u8]) -> (u32, u32, Vec<Vec<i32>>) {
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i] == b'#' {
            while bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
    }
    let comps = if fields[0] == "P6" { 3 } else { 1 };
    let (w, h): (u32, u32) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    let data = &bytes[i + 1..];
    let planes = (0..comps)
        .map(|c| {
            (0..(w * h) as usize)
                .map(|p| i32::from(data[p * comps + c]))
                .collect()
        })
        .collect();
    (w, h, planes)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.remove(0);
    let mut timing = Mj2Params::default();
    let mut step = None;
    while args.first().is_some_and(|a| a.starts_with("--")) {
        let flag = args.remove(0);
        let value = args.remove(0);
        match flag.as_str() {
            "--fps" => timing.timescale = value.parse().unwrap(),
            "--lossy" => step = Some(value.parse::<f32>().unwrap()),
            _ => panic!("unknown {flag}"),
        }
    }
    let streams: Vec<Vec<u8>> = args
        .iter()
        .map(|f| {
            let (w, h, planes) = pnm(&std::fs::read(f).unwrap());
            let comps: Vec<EncodeComponent<'_>> = planes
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
                reversible: step.is_none(),
                step: step.unwrap_or(1.0),
                ..Default::default()
            };
            encode(&comps, &params).unwrap()
        })
        .collect();
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    std::fs::write(&out, mj2_file(&refs, &timing).unwrap()).unwrap();
}
