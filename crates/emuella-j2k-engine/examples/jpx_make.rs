// SPDX-License-Identifier: Apache-2.0
//! Puts codestreams (`.j2k` or `.j2c` files) into one JPX file, contiguous unless `--fragment
//! bytes` splits them, each in its default colour space unless `--spaces` gives them:
//!
//! ```sh
//! cargo run --release -p emuella-j2k-engine --example jpx_make -- <out.jpx>
//!     [--fragment bytes] [--spaces 16,17,...] <codestream>...
//! ```

use emuella_j2k_engine::{JpxParams, jpx_file};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.remove(0);
    let mut params = JpxParams::default();
    while args.first().is_some_and(|a| a.starts_with("--")) {
        let flag = args.remove(0);
        let value = args.remove(0);
        match flag.as_str() {
            "--fragment" => params.fragment_size = Some(value.parse().unwrap()),
            "--spaces" => {
                params.color_spaces = value.split(',').map(|s| s.parse().unwrap()).collect();
            }
            _ => panic!("unknown {flag}"),
        }
    }
    let streams: Vec<Vec<u8>> = args.iter().map(|f| std::fs::read(f).unwrap()).collect();
    let refs: Vec<&[u8]> = streams.iter().map(|s| &s[..]).collect();
    std::fs::write(&out, jpx_file(&refs, &params).unwrap()).unwrap();
}
