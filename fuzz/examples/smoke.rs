// SPDX-License-Identifier: Apache-2.0
//! The fuzz targets without libFuzzer, on stable: each fed random mutations of the seed
//! files for a while, every panic reported with the input written to `smoke-findings/`.
//!
//! ```sh
//! cargo run --release --no-default-features --example smoke -- <seconds a target> <seed folder>...
//! ```
//!
//! Each finding kept in `regressions/<target>/` is run first. `SMOKE_TARGET` names one
//! target alone. The input being run is kept in `smoke-findings/<target>-current`, so one
//! that hangs or aborts is left behind.

use std::time::{Duration, Instant};

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutate(rng: &mut Rng, seed: &[u8], seeds: &[Vec<u8>]) -> Vec<u8> {
    let mut v = seed.to_vec();
    for _ in 0..1 + rng.below(8) {
        let n = v.len();
        match rng.below(7) {
            0 if n > 0 => {
                let i = rng.below(n);
                v[i] ^= 1 << rng.below(8);
            }
            1 if n > 0 => {
                let i = rng.below(n);
                v[i] = [0, 0xff, 0x7f, 0x80, 1][rng.below(5)];
            }
            2 if n > 0 => v.truncate(rng.below(n)),
            3 if n > 0 => {
                let i = rng.below(n);
                v[i] = rng.next() as u8;
            }
            4 => {
                let i = rng.below(n + 1);
                v.insert(i, rng.next() as u8);
            }
            5 if n > 4 => {
                // A run copied from elsewhere in the input.
                let (a, b) = (rng.below(n), rng.below(n));
                let len = rng.below(16).min(n - a.max(b));
                let run: Vec<u8> = v[a..a + len].to_vec();
                v[b..b + len].copy_from_slice(&run);
            }
            _ => {
                // A splice of another seed's tail.
                let other = &seeds[rng.below(seeds.len())];
                if !other.is_empty() {
                    let at = rng.below(other.len());
                    v.truncate(rng.below(n + 1));
                    v.extend_from_slice(&other[at..]);
                }
            }
        }
    }
    v
}

type Target = fn(&[u8]);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds: u64 = args[0].parse().expect("seconds a target");
    let mut seeds: Vec<Vec<u8>> = Vec::new();
    for dir in &args[1..] {
        for entry in std::fs::read_dir(dir).expect("a seed folder") {
            let path = entry.unwrap().path();
            if path.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                if bytes.len() <= 1 << 20 {
                    seeds.push(bytes);
                }
            }
        }
    }
    assert!(!seeds.is_empty(), "no seeds");
    std::panic::set_hook(Box::new(|_| {}));
    std::fs::create_dir_all("smoke-findings").unwrap();
    let targets: [(&str, Target); 7] = [
        ("engine_decode", emuella_j2k_fuzz::engine_decode),
        ("engine_options", emuella_j2k_fuzz::engine_options),
        ("encode_round_trip", emuella_j2k_fuzz::encode_round_trip),
        ("facade_decode", emuella_j2k_fuzz::facade_decode),
        ("icc_transform", emuella_j2k_fuzz::icc_transform),
        ("jpip_request", emuella_j2k_fuzz::jpip_request),
        ("jpip_stream", emuella_j2k_fuzz::jpip_stream),
    ];
    // ICC profiles of their own for the ICC target, beside the files.
    let mut icc_seeds = emuella_j2k_fuzz::icc_seeds();
    icc_seeds.extend(seeds.iter().cloned());
    // Queries and the responses served to them, for the JPIP targets.
    let (jpip_queries, jpip_streams) = emuella_j2k_fuzz::jpip_seeds();
    let mut rng = Rng(0x5eed);
    let mut failed = false;
    let only = std::env::var("SMOKE_TARGET").ok();
    for (name, target) in targets {
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        // Each finding kept in `regressions/<target>/` first.
        if let Ok(dir) = std::fs::read_dir(format!("regressions/{name}")) {
            for entry in dir {
                let path = entry.unwrap().path();
                let input = std::fs::read(&path).unwrap();
                if std::panic::catch_unwind(|| target(&input)).is_err() {
                    eprintln!("{name}: {} panics again", path.display());
                    failed = true;
                }
            }
        }
        let (start, mut runs, mut found) = (Instant::now(), 0_u64, 0);
        while start.elapsed() < Duration::from_secs(seconds) {
            let input = if name == "encode_round_trip" {
                (0..rng.below(400)).map(|_| rng.next() as u8).collect()
            } else {
                let pool = match name {
                    "icc_transform" => &icc_seeds,
                    "jpip_request" => &jpip_queries,
                    "jpip_stream" => &jpip_streams,
                    _ => &seeds,
                };
                let seed = &pool[rng.below(pool.len())];
                let mut v = mutate(&mut rng, seed, pool);
                if name == "engine_options" {
                    let head: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
                    v.splice(0..0, head);
                }
                v
            };
            runs += 1;
            // Kept until the next, so an input that hangs is left behind.
            std::fs::write(format!("smoke-findings/{name}-current"), &input).unwrap();
            if std::panic::catch_unwind(|| target(&input)).is_err() {
                found += 1;
                let file = format!("smoke-findings/{name}-{runs}");
                std::fs::write(&file, &input).unwrap();
                eprintln!("{name}: a panic, input in {file}");
                failed = true;
                if found >= 5 {
                    break;
                }
            }
        }
        println!("{name}: {runs} inputs, {found} panics");
    }
    if failed {
        std::process::exit(1);
    }
}
