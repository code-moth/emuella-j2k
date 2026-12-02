// SPDX-License-Identifier: Apache-2.0
//! Times `decode` on JPEG 2000 files: the median and best of `--runs` decodes of each, on the
//! calling thread, with a hash of the decoded samples so a change to the decoder can be shown
//! to leave its output alone.
//!
//! ```sh
//! python3 crates/emuella-j2k/examples/decode_timing_inputs.py <folder>
//! cargo run --release -p emuella-j2k --example decode_timing -- <folder>/*.j2k
//! ```

use emuella_j2k::{DecodeOptions, ImageData, decode};
use std::time::{Duration, Instant};

fn fnv1a(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
}

fn main() {
    let mut runs = 15_usize;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--runs" {
            runs = args
                .next()
                .and_then(|n| n.parse().ok())
                .expect("--runs takes a number");
        } else {
            files.push(arg);
        }
    }
    assert!(!files.is_empty(), "name one or more JPEG 2000 files");
    let options = DecodeOptions::default();
    println!(
        "{:<36} {:>10} {:>10} {:>12}  hash",
        "file", "median ms", "best ms", "Mpixel/s"
    );
    for file in files {
        let bytes = std::fs::read(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
        let image = match decode(&bytes, &options) {
            Ok(image) => image,
            Err(e) => {
                println!("{file:<36} refused: {e:?}");
                continue;
            }
        };
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        match &image.data {
            ImageData::Planes(planes) => planes.iter().for_each(|p| fnv1a(&mut hash, p)),
            ImageData::Interleaved(samples) => fnv1a(&mut hash, samples),
        }
        let mut times: Vec<Duration> = (0..runs)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(decode(std::hint::black_box(&bytes), &options).unwrap());
                start.elapsed()
            })
            .collect();
        times.sort();
        let median = times[runs / 2];
        let pixels = f64::from(image.info.width) * f64::from(image.info.height);
        let name = std::path::Path::new(&file)
            .file_name()
            .map_or(file.clone(), |n| n.to_string_lossy().into_owned());
        println!(
            "{name:<36} {:>10.2} {:>10.2} {:>12.1}  {hash:016x}",
            median.as_secs_f64() * 1e3,
            times[0].as_secs_f64() * 1e3,
            pixels / median.as_secs_f64() / 1e6
        );
    }
}
