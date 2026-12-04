// SPDX-License-Identifier: Apache-2.0
//! The hand-written header against the library: the same functions, the same constants.

use std::collections::BTreeSet;
use std::path::Path;

use emuella_j2k_capi_engine::*;

fn header() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("include/emuella_j2k.h");
    std::fs::read_to_string(path).expect("the header")
}

/// `text` without its `/* */` comments.
fn without_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    out.push_str(rest);
    out
}

/// Each identifier that `prefix` begins and `(` follows, after optional spaces.
fn calls(text: &str, prefix: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (at, _) in text.match_indices(prefix) {
        let name: String = text[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if text[at + name.len()..].trim_start().starts_with('(') {
            names.insert(name);
        }
    }
    names
}

#[test]
fn header_declares_every_exported_function() {
    let declared = calls(&without_comments(&header()), "ej2k_");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut exported = BTreeSet::new();
    for entry in std::fs::read_dir(src).expect("the sources") {
        let text = std::fs::read_to_string(entry.expect("a source").path()).expect("a source");
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.trim() == "#[unsafe(no_mangle)]" {
                let next = lines[i + 1];
                assert!(next.contains("extern \"C\" fn "), "{next}");
                exported.extend(calls(next, "ej2k_"));
            }
        }
    }
    assert!(exported.len() >= 28, "{exported:?}");
    assert_eq!(declared, exported);
}

#[test]
fn header_constants_match() {
    let expected: Vec<(&str, i64)> = vec![
        ("EMUELLA_J2K_ABI_VERSION", EMUELLA_J2K_ABI_VERSION.into()),
        ("EJ2K_OK", EJ2K_OK.into()),
        ("EJ2K_ERR_ARGUMENT", EJ2K_ERR_ARGUMENT.into()),
        ("EJ2K_ERR_TRUNCATED", EJ2K_ERR_TRUNCATED.into()),
        ("EJ2K_ERR_CORRUPT", EJ2K_ERR_CORRUPT.into()),
        ("EJ2K_ERR_UNSUPPORTED", EJ2K_ERR_UNSUPPORTED.into()),
        ("EJ2K_ERR_LIMIT", EJ2K_ERR_LIMIT.into()),
        ("EJ2K_ERR_REQUEST", EJ2K_ERR_REQUEST.into()),
        ("EJ2K_ERR_STOPPED", EJ2K_ERR_STOPPED.into()),
        ("EJ2K_ERR_INTERNAL", EJ2K_ERR_INTERNAL.into()),
        ("EJ2K_KIND_CODESTREAM", EJ2K_KIND_CODESTREAM.into()),
        ("EJ2K_KIND_JP2", EJ2K_KIND_JP2.into()),
        ("EJ2K_KIND_JPX", EJ2K_KIND_JPX.into()),
        ("EJ2K_KIND_MJ2", EJ2K_KIND_MJ2.into()),
        ("EJ2K_OPEN_SECOND_FIELD", EJ2K_OPEN_SECOND_FIELD.into()),
        ("EJ2K_OPEN_FIRST_FIELD", EJ2K_OPEN_FIRST_FIELD.into()),
        ("EJ2K_INTERLEAVE_CLAMP", EJ2K_INTERLEAVE_CLAMP.into()),
        ("EJ2K_PROGRESSION_LRCP", EJ2K_PROGRESSION_LRCP.into()),
        ("EJ2K_PROGRESSION_RLCP", EJ2K_PROGRESSION_RLCP.into()),
        ("EJ2K_PROGRESSION_RPCL", EJ2K_PROGRESSION_RPCL.into()),
        ("EJ2K_PROGRESSION_PCRL", EJ2K_PROGRESSION_PCRL.into()),
        ("EJ2K_PROGRESSION_CPRL", EJ2K_PROGRESSION_CPRL.into()),
        ("EJ2K_FORMAT_CODESTREAM", EJ2K_FORMAT_CODESTREAM.into()),
        ("EJ2K_FORMAT_JP2", EJ2K_FORMAT_JP2.into()),
        ("EJ2K_ALPHA_AUTO", EJ2K_ALPHA_AUTO.into()),
        ("EJ2K_ALPHA_NONE", EJ2K_ALPHA_NONE.into()),
        ("EJ2K_ALPHA_STRAIGHT", EJ2K_ALPHA_STRAIGHT.into()),
        ("EJ2K_ALPHA_PREMULTIPLIED", EJ2K_ALPHA_PREMULTIPLIED.into()),
        ("EJ2K_CINEMA_NONE", EJ2K_CINEMA_NONE.into()),
        ("EJ2K_CINEMA_2K_24", EJ2K_CINEMA_2K_24.into()),
        ("EJ2K_CINEMA_2K_48", EJ2K_CINEMA_2K_48.into()),
        ("EJ2K_CINEMA_4K_24", EJ2K_CINEMA_4K_24.into()),
        ("EJ2K_KERNEL_NONE", EJ2K_KERNEL_NONE.into()),
        ("EJ2K_KERNEL_REV53", EJ2K_KERNEL_REV53.into()),
        ("EJ2K_KERNEL_IRV53", EJ2K_KERNEL_IRV53.into()),
        ("EJ2K_KERNEL_IRV97", EJ2K_KERNEL_IRV97.into()),
        ("EJ2K_NLT_NONE", EJ2K_NLT_NONE.into()),
        (
            "EJ2K_NLT_BINARY_COMPLEMENT",
            EJ2K_NLT_BINARY_COMPLEMENT.into(),
        ),
        ("EJ2K_NLT_GAMMA", EJ2K_NLT_GAMMA.into()),
        ("EJ2K_OPACITY_NONE", EJ2K_OPACITY_NONE.into()),
        ("EJ2K_OPACITY_LAST", EJ2K_OPACITY_LAST.into()),
        (
            "EJ2K_OPACITY_LAST_PREMULTIPLIED",
            EJ2K_OPACITY_LAST_PREMULTIPLIED.into(),
        ),
        ("EJ2K_OPACITY_CHROMA_KEY", EJ2K_OPACITY_CHROMA_KEY.into()),
        ("EJ2K_INSTRUCTION_OFFSET", EJ2K_INSTRUCTION_OFFSET.into()),
        ("EJ2K_INSTRUCTION_SIZE", EJ2K_INSTRUCTION_SIZE.into()),
        ("EJ2K_INSTRUCTION_LIFE", EJ2K_INSTRUCTION_LIFE.into()),
        ("EJ2K_INSTRUCTION_CROP", EJ2K_INSTRUCTION_CROP.into()),
        (
            "EJ2K_INSTRUCTION_ROTATION",
            EJ2K_INSTRUCTION_ROTATION.into(),
        ),
        ("EJ2K_NLT_TABLE", EJ2K_NLT_TABLE.into()),
    ];
    let text = without_comments(&header());
    let mut defined = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("#define") {
            continue;
        }
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        if name == "EMUELLA_J2K_H" || name.contains('(') {
            continue;
        }
        let value = value.trim_end_matches('u');
        let value = match value.strip_prefix("0x") {
            Some(hex) => i64::from_str_radix(hex, 16),
            None => value.parse(),
        }
        .unwrap_or_else(|_| panic!("{name}'s value {value}"));
        defined.push((name, value));
    }
    defined.sort();
    let mut expected = expected;
    expected.sort();
    assert_eq!(defined, expected);
}

/// The structures' sizes on this target, which the C test program checks against `sizeof`
/// by the `struct_size` the library writes back.
#[test]
fn structure_layout() {
    assert_eq!(size_of::<ej2k_image_info>(), 18 * 4);
    assert_eq!(size_of::<ej2k_component_info>(), 7 * 4);
    assert_eq!(size_of::<ej2k_file_info>(), 10 * 4);
    assert_eq!(size_of::<ej2k_frame_info>(), 24);
    if size_of::<usize>() == 8 {
        assert_eq!(size_of::<ej2k_decode_options>(), 40 + 8 * 4);
        assert_eq!(size_of::<ej2k_plane>(), 40 + 8);
        assert_eq!(size_of::<ej2k_component>(), 32);
        // alpha, plt, color_space and cinema appended, then the Part 2 options: five
        // pointer-and-count pairs, kernel, nlt and bypass_extension (padded to 8), then
        // dc_offsets and its count, and dead_zone (padded to 8), then nlt_params and its
        // count, and tcq (padded to 8).
        assert_eq!(
            size_of::<ej2k_encode_options>(),
            26 * 4 + 9 * 8 + 16 + 10 * 8 + 3 * 4 + 4 + 2 * 8 + 8 + 2 * 8 + 8
        );
        assert_eq!(
            std::mem::offset_of!(ej2k_encode_options, decomposition),
            26 * 4 + 9 * 8 + 16
        );
        assert_eq!(
            std::mem::offset_of!(ej2k_encode_options, alpha),
            26 * 4 + 9 * 8
        );
        assert_eq!(
            std::mem::offset_of!(ej2k_encode_options, color_space),
            26 * 4 + 9 * 8 + 8
        );
    }
}
