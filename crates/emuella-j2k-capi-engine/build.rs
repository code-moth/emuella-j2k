// SPDX-License-Identifier: Apache-2.0
//! Records the target triple for the C test program's compiler lookup (`tests/c_program.rs`).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=EJ2K_CAPI_TARGET={target}");
}
