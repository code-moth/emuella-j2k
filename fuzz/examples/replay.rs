// SPDX-License-Identifier: Apache-2.0
//! Runs one target on each file named: `replay <target> <file>...`, for a finding.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let target: fn(&[u8]) = match args[0].as_str() {
        "engine_decode" => emuella_j2k_fuzz::engine_decode,
        "engine_options" => emuella_j2k_fuzz::engine_options,
        "encode_round_trip" => emuella_j2k_fuzz::encode_round_trip,
        "facade_decode" => emuella_j2k_fuzz::facade_decode,
        "icc_transform" => emuella_j2k_fuzz::icc_transform,
        other => panic!("no target {other}"),
    };
    for file in &args[1..] {
        target(&std::fs::read(file).expect("a file"));
        println!("{file}: ok");
    }
}
