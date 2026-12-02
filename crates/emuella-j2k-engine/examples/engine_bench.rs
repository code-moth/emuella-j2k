// SPDX-License-Identifier: Apache-2.0
//! Times whole decodes of each file named, in process: `engine_bench <runs> <file>...`, the
//! fastest run of each on one thread.

use emuella_j2k_engine::{DecodeParams, codestream_of, decode, parse};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runs: usize = args[0].parse().expect("runs");
    for name in &args[1..] {
        let bytes = std::fs::read(name).expect("a file");
        let (cs, _) = codestream_of(&bytes).expect("a codestream");
        let stream = parse(cs).expect("parsed");
        let mut best = f64::INFINITY;
        for _ in 0..runs {
            let start = std::time::Instant::now();
            let planes = decode(&stream, &DecodeParams::default()).expect("decoded");
            best = best.min(start.elapsed().as_secs_f64());
            std::hint::black_box(planes);
        }
        println!("{name}: {:.1} ms", best * 1e3);
    }
}
