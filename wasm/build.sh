#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build the WebAssembly module and its JavaScript glue into www/pkg, for the demo page or any
# page that imports www/pkg/emuella_j2k_wasm.js. Needs the wasm32-unknown-unknown target and
# wasm-bindgen-cli of the version Cargo.toml pins (see README.md).
set -eu
cd "$(dirname "$0")"
cargo build --release --target wasm32-unknown-unknown
wasm-bindgen --target "${TARGET:-web}" --out-dir "${OUT_DIR:-www/pkg}" \
  target/wasm32-unknown-unknown/release/emuella_j2k_wasm.wasm
