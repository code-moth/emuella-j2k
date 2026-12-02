// SPDX-License-Identifier: Apache-2.0
//! Decodes each file named by the core's routes (native components, planar) and by the engine,
//! and reports whether their samples agree and each one's fastest time on one thread:
//! `route_compare <runs> <file>...`. Build without the `general` feature, so a request no
//! route admits is reported as refused rather than served by the engine.

use emuella_j2k::{ComponentLayout, DecodeMode, DecodeOptions, ImageData, decode};
use emuella_j2k_engine as engine;

fn best<T>(runs: usize, mut f: impl FnMut() -> T) -> (T, f64) {
    let mut fastest = f64::INFINITY;
    let mut last = None;
    for _ in 0..runs {
        let start = std::time::Instant::now();
        let out = f();
        fastest = fastest.min(start.elapsed().as_secs_f64());
        last = Some(out);
    }
    (last.expect("a run"), fastest * 1e3)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runs: usize = args[0].parse().expect("runs");
    let options = DecodeOptions::default()
        .with_mode(DecodeMode::Components)
        .with_target_layout(ComponentLayout::Planar);
    for file in &args[1..] {
        let name = std::path::Path::new(file)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(file).unwrap();
        let (routed, route_ms) = best(runs, || decode(&bytes, &options));
        let (general, engine_ms) = best(runs, || {
            engine::codestream_of(&bytes)
                .and_then(|(cs, _)| engine::parse(cs))
                .and_then(|cs| engine::decode(&cs, &engine::DecodeParams::default()))
        });
        let image = match routed {
            Ok(image) => image,
            Err(e) => {
                let engine_says = if general.is_ok() {
                    "decodes"
                } else {
                    "refuses"
                };
                println!("{name}\trefused\tengine {engine_says} {engine_ms:.2} ms\t{e:?}");
                continue;
            }
        };
        let Ok(planes) = general else {
            println!("{name}\troute only\troute {route_ms:.2} ms");
            continue;
        };
        let ImageData::Planes(got) = &image.data else {
            println!("{name}\tinterleaved");
            continue;
        };
        // The engine's samples in the route's storage: a byte where 8 bits or fewer, else two
        // bytes little-endian, signed as two's complement.
        let same = got.len() == planes.len()
            && got.iter().zip(&planes).all(|(g, p)| {
                let wide = p.precision > 8;
                let bytes: Vec<u8> = p
                    .data
                    .iter()
                    .flat_map(|&v| {
                        if wide {
                            (v as u16).to_le_bytes().to_vec()
                        } else {
                            vec![v as u8]
                        }
                    })
                    .collect();
                *g == bytes
            });
        let verdict = if same { "same" } else { "DIFFERENT" };
        println!(
            "{name}\t{verdict}\troute {route_ms:.2} ms\tengine {engine_ms:.2} ms\t{:.2}",
            route_ms / engine_ms
        );
    }
}
