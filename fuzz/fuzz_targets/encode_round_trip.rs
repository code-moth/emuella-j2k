// SPDX-License-Identifier: Apache-2.0
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| emuella_j2k_fuzz::encode_round_trip(data));
