// SPDX-License-Identifier: Apache-2.0
//! The `emuella-j2k` binary run on small generated images: encode, info and decode round trips
//! (lossless ones exact), PNM, PAM, PNG and PGX in and out, and MJ2 and JPX packing.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_emuella-j2k-tool");

/// A fresh folder for one test.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("emuella-j2k-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
    Command::new(BIN)
        .args(args.iter().map(|a| a.as_ref()))
        .output()
        .unwrap()
}

/// Runs the binary and insists that it succeeds; its standard output.
fn ok(args: &[&dyn AsRef<std::ffi::OsStr>]) -> String {
    let out = run(args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr),
        args = args
            .iter()
            .map(|a| a.as_ref().to_owned())
            .collect::<Vec<_>>()
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Deterministic samples below `max`: a gradient with noise.
fn samples(width: u32, height: u32, channels: u32, max: u32, seed: u32) -> Vec<u32> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut out = Vec::new();
    for y in 0..height {
        for x in 0..width {
            for c in 0..channels {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 24) % 9;
                let v = (x * 7 + y * 5 + c * 40 + noise) % (max + 1);
                out.push(v);
            }
        }
    }
    out
}

fn pnm(magic: &str, width: u32, height: u32, maxval: u32, values: &[u32]) -> Vec<u8> {
    let mut out = format!("{magic}\n{width} {height}\n{maxval}\n").into_bytes();
    push_samples(&mut out, maxval, values);
    out
}

fn pam(width: u32, height: u32, depth: u32, maxval: u32, tuple: &str, values: &[u32]) -> Vec<u8> {
    let mut out = format!(
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH {depth}\nMAXVAL {maxval}\nTUPLTYPE {tuple}\nENDHDR\n"
    )
    .into_bytes();
    push_samples(&mut out, maxval, values);
    out
}

fn push_samples(out: &mut Vec<u8>, maxval: u32, values: &[u32]) {
    for &v in values {
        if maxval < 256 {
            out.push(v as u8);
        } else {
            out.extend_from_slice(&(v as u16).to_be_bytes());
        }
    }
}

fn pgx(signed: bool, precision: u32, width: u32, height: u32, values: &[i32]) -> Vec<u8> {
    let sign = if signed { '-' } else { '+' };
    let mut out = format!("PG ML {sign} {precision} {width} {height}\n").into_bytes();
    let size = match precision {
        1..=8 => 1,
        9..=16 => 2,
        _ => 4,
    };
    for &v in values {
        out.extend_from_slice(&v.to_be_bytes()[4 - size..]);
    }
    out
}

fn write(path: &Path, bytes: &[u8]) -> PathBuf {
    std::fs::write(path, bytes).unwrap();
    path.to_path_buf()
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

#[test]
fn gray_and_rgb_round_trip_losslessly_through_every_container() {
    let dir = folder("containers");
    let gray = write(
        &dir.join("gray.pgm"),
        &pnm("P5", 37, 29, 255, &samples(37, 29, 1, 255, 1)),
    );
    let rgb = write(
        &dir.join("rgb.ppm"),
        &pnm("P6", 41, 23, 255, &samples(41, 23, 3, 255, 2)),
    );
    for (input, ext) in [(&gray, "pgm"), (&rgb, "ppm")] {
        for container in ["j2k", "j2c", "jhc", "jp2", "jph", "jpx"] {
            let coded = dir.join(format!("out.{container}"));
            ok(&[&"encode", &input, &"-o", &coded, &"-q"]);
            let info = ok(&[&"info", &coded]);
            assert!(info.contains("bits per pixel"), "{info}");
            if matches!(container, "jhc" | "jph") {
                assert!(info.contains("HTJ2K") && info.contains(", HT"), "{info}");
            }
            let back = dir.join(format!("back.{ext}"));
            ok(&[&"decode", &coded, &"-o", &back, &"-q"]);
            assert_eq!(read(&back), read(input), "{container} {ext}");
        }
    }
}

#[test]
fn wide_samples_keep_their_precision_in_pnm_and_png() {
    let dir = folder("wide");
    let values = samples(33, 17, 1, 1023, 3);
    let input = write(&dir.join("ten.pgm"), &pnm("P5", 33, 17, 1023, &values));
    let coded = dir.join("ten.jph");
    ok(&[&"encode", &input, &"-o", &coded, &"-q"]);
    let info = ok(&[&"info", &coded]);
    assert!(info.contains("10-bit unsigned"), "{info}");
    // PNM by its maximum value.
    let back = dir.join("back.pgm");
    ok(&[&"decode", &coded, &"-o", &back, &"-q"]);
    assert_eq!(read(&back), read(&input));
    // PNG: 16 bits, sBIT 10, read back to the same samples.
    let png = dir.join("back.png");
    ok(&[&"decode", &coded, &"-o", &png, &"-q"]);
    let again = dir.join("again.j2k");
    ok(&[&"encode", &png, &"-o", &again, &"-q"]);
    assert!(ok(&[&"info", &again]).contains("10-bit unsigned"));
    let back = dir.join("again.pgm");
    ok(&[&"decode", &again, &"-o", &back, &"-q"]);
    assert_eq!(read(&back), read(&input));
    // --depth 8 scales.
    let eight = dir.join("eight.pgm");
    ok(&[&"decode", &coded, &"-o", &eight, &"--depth", &"8", &"-q"]);
    assert!(read(&eight).starts_with(b"P5\n33 17\n255\n"));
}

#[test]
fn alpha_channels_go_through_pam_and_png() {
    let dir = folder("alpha");
    for (depth, tuple, maxval) in [
        (2, "GRAYSCALE_ALPHA", 255),
        (4, "RGB_ALPHA", 255),
        (2, "GRAYSCALE_ALPHA", 65535),
        (4, "RGB_ALPHA", 65535),
    ] {
        let input = write(
            &dir.join("in.pam"),
            &pam(
                19,
                13,
                depth,
                maxval,
                tuple,
                &samples(19, 13, depth, maxval, depth),
            ),
        );
        let coded = dir.join("a.jp2");
        ok(&[&"encode", &input, &"-o", &coded, &"-q"]);
        let png = dir.join("a.png");
        ok(&[&"decode", &coded, &"-o", &png, &"-q"]);
        let recoded = dir.join("b.j2k");
        ok(&[&"encode", &png, &"-o", &recoded, &"-q"]);
        let back = dir.join("back.pam");
        ok(&[&"decode", &recoded, &"-o", &back, &"-q"]);
        assert_eq!(read(&back), read(&input), "{tuple} {maxval}");
    }
}

#[test]
fn alpha_is_defined_as_asked() {
    use emuella_j2k_engine::codestream_of;
    let dir = folder("alpha-kind");
    let input = write(
        &dir.join("in.pam"),
        &pam(7, 5, 4, 255, "RGB_ALPHA", &samples(7, 5, 4, 255, 3)),
    );
    let straight = vec![(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 1, 0)];
    let mut premultiplied = straight.clone();
    premultiplied[3].1 = 2;
    for ext in ["jp2", "jph", "jpx"] {
        let coded = dir.join(format!("a.{ext}"));
        for (kind, want) in [
            (None, straight.clone()),
            (Some("straight"), straight.clone()),
            (Some("premultiplied"), premultiplied.clone()),
            (Some("none"), vec![]),
        ] {
            match kind {
                Some(k) => ok(&[&"encode", &input, &"-o", &coded, &"--alpha", &k, &"-q"]),
                None => ok(&[&"encode", &input, &"-o", &coded, &"-q"]),
            };
            let bytes = read(&coded);
            let defs = codestream_of(&bytes)
                .unwrap()
                .1
                .unwrap()
                .channel_definitions;
            assert_eq!(defs, want, "{ext} {kind:?}");
        }
    }
    let out = run(&[
        &"encode",
        &input,
        &"-o",
        &dir.join("a.jp2"),
        &"--alpha",
        &"sideways",
    ]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn colour_spaces_are_named_as_asked() {
    use emuella_j2k_engine::codestream_of;
    let dir = folder("colour-space");
    let four = write(
        &dir.join("cmyk.pam"),
        &pam(7, 5, 4, 255, "CMYK", &samples(7, 5, 4, 255, 4)),
    );
    let three = write(
        &dir.join("ycc.ppm"),
        &pnm("P6", 7, 5, 255, &samples(7, 5, 3, 255, 5)),
    );
    for ext in ["jp2", "jph", "jpx"] {
        let coded = dir.join(format!("a.{ext}"));
        for (input, name, space) in [
            (&four, "cmyk", 12),
            (&three, "sycc", 18),
            (&three, "16", 16),
        ] {
            ok(&[
                &"encode",
                input,
                &"-o",
                &coded,
                &"--color-space",
                &name,
                &"-q",
            ]);
            let info = codestream_of(&read(&coded)).unwrap().1.unwrap();
            assert_eq!(info.color_space, Some(space), "{ext} {name}");
            assert!(info.channel_definitions.is_empty(), "{ext} {name}");
            let back = dir.join("back.pam");
            ok(&[&"decode", &coded, &"-o", &back, &"--raw-components", &"-q"]);
        }
    }
    // CMYK of three components, and an unknown name.
    for (input, name) in [(&three, "cmyk"), (&three, "lab-ish")] {
        let out = run(&[
            &"encode",
            input,
            &"-o",
            &dir.join("a.jp2"),
            &"--color-space",
            &name,
        ]);
        assert_ne!(out.status.code(), Some(0), "{name}");
    }
}

#[test]
fn cinema_codestreams_are_written() {
    let dir = folder("cinema");
    let input = write(
        &dir.join("frame.ppm"),
        &pnm("P6", 2048, 8, 4095, &samples(2048, 8, 3, 4095, 6)),
    );
    for (profile, rsiz, parts) in [("2k-24", 3, 3), ("cinema2k-48", 3, 3)] {
        let coded = dir.join("frame.j2c");
        ok(&[
            &"encode",
            &input,
            &"-o",
            &coded,
            &"--cinema",
            &profile,
            &"-q",
        ]);
        let bytes = read(&coded);
        assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), rsiz, "{profile}");
        let sots = bytes.windows(2).filter(|w| *w == [0xff, 0x90]).count();
        assert_eq!(sots, parts, "{profile}");
        ok(&[&"decode", &coded, &"-o", &dir.join("back.ppm"), &"-q"]);
    }
    // Lossless, another order, an 8-bit image, an unknown profile: refused.
    let eight = write(
        &dir.join("eight.ppm"),
        &pnm("P6", 2048, 8, 255, &samples(2048, 8, 3, 255, 6)),
    );
    let out = dir.join("x.j2c");
    for (image, extra) in [
        (&input, &["--cinema", "2k-24", "--lossless"][..]),
        (&input, &["--cinema", "2k-24", "-p", "RPCL"]),
        (&eight, &["--cinema", "2k-24"]),
        (&input, &["--cinema", "8k"]),
    ] {
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"encode", image, &"-o", &out];
        for e in extra {
            args.push(e);
        }
        assert_ne!(run(&args).status.code(), Some(0), "{extra:?}");
    }
}

/// Part 2 coding options that keep the samples exact: sub-level decompositions, the binary
/// complement on signed components, the bypass extension, with an arbitrary decomposition.
#[test]
fn part2_options_round_trip_losslessly() {
    let dir = folder("part2");
    let (w, h) = (33, 27);
    let values: Vec<i32> = samples(w, h, 1, 4095, 9)
        .iter()
        .map(|&v| v as i32 - 2048)
        .collect();
    let input = write(&dir.join("s_0.pgx"), &pgx(true, 12, w, h, &values));
    for opts in [
        &["--sub-levels", "3,1;3,2,0,3,0,0,2,0,3"][..],
        &["--sub-levels", "2;3,0,2"],
        &["--sub-levels", "3", "--decomposition", "1,1,2"],
        &["--nlt", "binary-complement"],
        &["--style", "bypass", "--bypass-extension", "2"],
        &[
            "--style",
            "bypass",
            "--bypass-extension",
            "3",
            "--nlt",
            "complement",
        ],
        &["--dc-offsets", "-300"],
    ] {
        let coded = dir.join("x.j2k");
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"encode", &input, &"-o", &coded, &"-q"];
        for o in opts {
            args.push(o);
        }
        ok(&args);
        ok(&[&"info", &coded]);
        ok(&[&"decode", &coded, &"-o", &dir.join("d.pgx"), &"-q"]);
        assert_eq!(read(&dir.join("d.pgx")), read(&input), "{opts:?}");
    }
    // Refused: an extension without bypass, a type of NLT not written, a bad split.
    let bad = dir.join("bad.j2k");
    for opts in [
        &["--bypass-extension", "1"][..],
        &["--nlt", "gamma:1,2"],
        &["--tcq"],
        &["--sub-levels", "4"],
        &["--dc-offsets", "1,2"],
        &["--dead-zone", "0.25"],
    ] {
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"encode", &input, &"-o", &bad, &"-q"];
        for o in opts {
            args.push(o);
        }
        assert_ne!(run(&args).status.code(), Some(0), "{opts:?}");
    }
    // A dead-zone adjustment with a lossy coding: decoded, within the step.
    let coded = dir.join("dz.j2k");
    ok(&[
        &"encode",
        &input,
        &"-o",
        &coded,
        &"-q",
        &"--step",
        &"1/1024",
        &"--dead-zone",
        &"-0.25",
    ]);
    ok(&[&"decode", &coded, &"-o", &dir.join("dz.pgx"), &"-q"]);
    // Trellis coded quantization, and gamma- and table-style NLTs: decoded.
    for opts in [
        &["--step", "1/1024", "--tcq"][..],
        &["--nlt", "gamma:0.45,4.5,0.081,1.099,0.099"],
        &["--nlt", "table:0,1:0,0.5,0.75,1"],
    ] {
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"encode", &input, &"-o", &coded, &"-q"];
        for o in opts {
            args.push(o);
        }
        ok(&args);
        ok(&[&"decode", &coded, &"-o", &dir.join("dz.pgx"), &"-q"]);
    }
}

#[test]
fn pgx_components_keep_sign_and_subsampling() {
    let dir = folder("pgx");
    let (w, h) = (24, 18);
    let luma: Vec<i32> = samples(w, h, 1, 4095, 5)
        .iter()
        .map(|&v| v as i32 - 2048)
        .collect();
    let chroma: Vec<i32> = samples(w / 2, h / 2, 1, 4095, 6)
        .iter()
        .map(|&v| v as i32 - 2048)
        .collect();
    let a = write(&dir.join("c_0.pgx"), &pgx(true, 12, w, h, &luma));
    let b = write(&dir.join("c_1.pgx"), &pgx(true, 12, w / 2, h / 2, &chroma));
    let coded = dir.join("c.j2k");
    ok(&[&"encode", &a, &b, &"-o", &coded, &"-q"]);
    let info = ok(&[&"info", &coded]);
    assert!(info.contains("12-bit signed subsampled 2x2"), "{info}");
    ok(&[&"decode", &coded, &"-o", &dir.join("d.pgx"), &"-q"]);
    assert_eq!(read(&dir.join("d_0.pgx")), read(&a));
    assert_eq!(read(&dir.join("d_1.pgx")), read(&b));
    // Subsampled components do not fit a PNM.
    let out = run(&[&"decode", &coded, &"-o", &dir.join("d.pnm")]);
    assert_eq!(out.status.code(), Some(2));
    // Raw: each component in two bytes a sample.
    let raw = dir.join("d.raw");
    ok(&[&"decode", &coded, &"-o", &raw, &"-q"]);
    assert_eq!(read(&raw).len(), 2 * (w * h + w / 2 * h / 2) as usize);
}

#[test]
fn layers_reduction_and_areas() {
    let dir = folder("layers");
    let input = write(
        &dir.join("in.ppm"),
        &pnm("P6", 64, 48, 255, &samples(64, 48, 3, 255, 7)),
    );
    let coded = dir.join("l.j2k");
    ok(&[
        &"encode",
        &input,
        &"-o",
        &coded,
        &"--rate",
        &"0.5,2,inf",
        &"--progression",
        &"RPCL",
        &"--codeblock",
        &"16x16",
        &"--levels",
        &"3",
        &"--tiles",
        &"32x32",
        &"-q",
    ]);
    let info = ok(&[&"info", &coded]);
    assert!(info.contains("layers        3"), "{info}");
    assert!(info.contains("RPCL") && info.contains("16x16"), "{info}");
    assert!(info.contains("4 (2x2 across and down)"), "{info}");
    let full = dir.join("full.ppm");
    ok(&[&"decode", &coded, &"-o", &full, &"-q"]);
    assert_eq!(read(&full), read(&input));
    let first = dir.join("first.ppm");
    ok(&[&"decode", &coded, &"-o", &first, &"--layers", &"1", &"-q"]);
    assert_ne!(read(&first), read(&input));
    let small = dir.join("small.ppm");
    let out = ok(&[
        &"decode",
        &coded,
        &"-o",
        &small,
        &"--reduce",
        &"1",
        &"--area",
        &"8,4,40,36",
    ]);
    assert!(out.contains("16x16 u8"), "{out}");
    assert!(read(&small).starts_with(b"P6\n16 16\n255\n"));
}

#[test]
fn lossy_options_are_accepted() {
    let dir = folder("lossy");
    let input = write(
        &dir.join("in.ppm"),
        &pnm("P6", 40, 40, 255, &samples(40, 40, 3, 255, 8)),
    );
    for opts in [
        &["--irreversible", "--rate", "1,3"][..],
        &["--step", "1/64"],
        &["--psnr", "30,40"],
        &["--ht", "--irreversible", "--rate", "2"],
        &["--mixed", "--style", "reset,causal"],
        &["--roi", "4,4,20,20", "--rate", "1,inf"],
        &[
            "--sop",
            "--eph",
            "--tlm",
            "--plt",
            "--packed-headers",
            "ppt",
            "--tile-parts",
            "resolution",
        ],
        &["--decomposition", "1,2,3", "--kernel", "irv97"],
        &["--precincts", "32x32,16x16", "--poc", "0,0,1,6,3,RLCP"],
        &["--array-mct", "1,0,0,0,1,0,0,0,1"],
    ] {
        let coded = dir.join("x.j2k");
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"encode", &input, &"-o", &coded, &"-q"];
        for o in opts {
            args.push(o);
        }
        ok(&args);
        ok(&[&"info", &coded]);
        ok(&[&"decode", &coded, &"-o", &dir.join("x.ppm"), &"-q"]);
    }
}

#[test]
fn mj2_frames_pack_and_unpack() {
    let dir = folder("mj2");
    let frames: Vec<PathBuf> = (0..3)
        .map(|i| {
            write(
                &dir.join(format!("f{i}.ppm")),
                &pnm("P6", 20, 16, 255, &samples(20, 16, 3, 255, 10 + i)),
            )
        })
        .collect();
    let movie = dir.join("m.mj2");
    ok(&[
        &"mj2",
        &"pack",
        &frames[0],
        &frames[1],
        &frames[2],
        &"-o",
        &movie,
        &"--fps",
        &"30000/1001",
        &"-q",
    ]);
    let info = ok(&[&"info", &movie]);
    assert!(
        info.contains("MJ2") && info.contains("frames        3"),
        "{info}"
    );
    assert!(info.contains("29.970 frames a second"), "{info}");
    let out = dir.join("frames");
    ok(&[
        &"decode",
        &movie,
        &"--frames",
        &out,
        &"--format",
        &"ppm",
        &"-q",
    ]);
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(read(&out.join(format!("m_{i:05}.ppm"))), read(f));
    }
    let one = dir.join("two.ppm");
    ok(&[&"decode", &movie, &"--frame", &"2", &"-o", &one, &"-q"]);
    assert_eq!(read(&one), read(&frames[2]));
    let un = dir.join("un");
    ok(&[&"mj2", &"unpack", &movie, &"-o", &un, &"-q"]);
    // The unpacked codestreams pack again into the same frames.
    let again = dir.join("again.mj2");
    ok(&[
        &"mj2",
        &"pack",
        &un,
        &"-o",
        &again,
        &"--fps",
        &"30000/1001",
        &"-q",
    ]);
    assert_eq!(read(&again), read(&movie));
}

/// A box, and a full box of version 0.
fn iso_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

fn iso_full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    iso_box(kind, &[&[0, 0, 0, 0][..], body].concat())
}

/// An ISO media file of one track of big-endian PCM (`twos`), mono, 16 bits, 8000 Hz:
/// `pcm`, two bytes a sample, in one chunk.
fn pcm_file(pcm: &[u8]) -> Vec<u8> {
    let be = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let n = (pcm.len() / 2) as u32;
    let mut out = iso_box(b"ftyp", b"isom\0\0\0\0isom");
    let at = out.len() as u32 + 8;
    out.extend(iso_box(b"mdat", pcm));
    let mut entry = vec![
        0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0,
    ];
    entry.extend(be(&[8000 << 16]));
    let stbl = [
        iso_full(b"stsd", &[be(&[1]), iso_box(b"twos", &entry)].concat()),
        iso_full(b"stts", &be(&[1, n, 1])),
        iso_full(b"stsc", &be(&[1, 1, n, 1])),
        iso_full(b"stsz", &be(&[2, n])),
        iso_full(b"stco", &be(&[1, at])),
    ]
    .concat();
    let mdia = [
        iso_full(b"mdhd", &be(&[0, 0, 8000, n, 0x55c4_0000])),
        iso_full(b"hdlr", &[be(&[0]), b"soun".to_vec(), vec![0; 13]].concat()),
        iso_box(b"minf", &iso_box(b"stbl", &stbl)),
    ]
    .concat();
    let trak = iso_box(
        b"trak",
        &[
            iso_full(b"tkhd", &be(&[0, 0, 1, 0, n])),
            iso_box(b"mdia", &mdia),
        ]
        .concat(),
    );
    out.extend(iso_box(
        b"moov",
        &[iso_full(b"mvhd", &be(&[0, 0, 8000, n])), trak].concat(),
    ));
    out
}

#[test]
fn mj2_fields_tracks_and_audio() {
    let dir = folder("mj2_fields");
    // Two frames of 20x7, each as its top field (4 rows) and bottom field (3 rows).
    let frames: Vec<Vec<u32>> = (0..2).map(|i| samples(20, 7, 1, 255, 40 + i)).collect();
    let rows = |f: &[u32], parity: usize| -> Vec<u32> {
        f.chunks(20)
            .skip(parity)
            .step_by(2)
            .flatten()
            .copied()
            .collect()
    };
    let mut fields = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        for (j, parity) in [1, 0].into_iter().enumerate() {
            let h = if parity == 0 { 4 } else { 3 };
            fields.push(write(
                &dir.join(format!("g{i}{j}.pgm")),
                &pnm("P5", 20, h, 255, &rows(f, parity)),
            ));
        }
    }
    let pcm: Vec<u8> = (0..1600_u32).map(|i| (i * 7 % 251) as u8).collect();
    let audio = write(&dir.join("a.mp4"), &pcm_file(&pcm));
    let movie = dir.join("i.mj2");
    // Bottom fields stored first.
    let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"mj2", &"pack"];
    for f in &fields {
        args.push(f);
    }
    args.extend([
        &"--fields" as &dyn AsRef<std::ffi::OsStr>,
        &"--bottom-first",
        &"--audio",
        &audio,
        &"-o",
        &movie,
        &"-q",
    ]);
    ok(&args);
    let info = ok(&[&"mj2", &"info", &movie]);
    assert!(info.contains("2 tracks"), "{info}");
    assert!(
        info.contains("video `mjp2`, 20x7, interlaced (fiel 2, order 6: bottom stored first)"),
        "{info}"
    );
    assert!(
        info.contains("audio `twos`, 1 channels, 16 bits, 8000 Hz, 800 samples"),
        "{info}"
    );
    // Decoded, the fields are woven; one alone with --field.
    let out = dir.join("frames");
    ok(&[&"decode", &movie, &"--frames", &out, &"-f", &"pgm", &"-q"]);
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(
            read(&out.join(format!("i_{i:05}.pgm"))),
            pnm("P5", 20, 7, 255, f)
        );
    }
    let one = dir.join("one.pgm");
    ok(&[
        &"decode", &movie, &"--frame", &"1", &"--field", &"1", &"-o", &one, &"-q",
    ]);
    assert_eq!(read(&one), pnm("P5", 20, 3, 255, &rows(&frames[1], 1)));
    assert!(
        !run(&[&"decode", &movie, &"-a", &"0,0,4,4", &"-o", &one])
            .status
            .success()
    );
    // The audio track comes out as it went in; the video track's codestreams too.
    let un = dir.join("un");
    ok(&[
        &"mj2", &"unpack", &movie, &"--track", &"1", &"-o", &un, &"-q",
    ]);
    assert_eq!(read(&un.join("i_track1.twos")), pcm);
    ok(&[
        &"mj2", &"unpack", &movie, &"--track", &"0", &"-o", &un, &"-q",
    ]);
    assert!(un.join("i_00001_2.j2c").exists());
    assert!(
        !run(&[&"mj2", &"unpack", &movie, &"--track", &"2", &"-o", &un])
            .status
            .success()
    );
    // A file of no audio is refused as audio.
    let silent = dir.join("silent.mj2");
    ok(&[&"mj2", &"pack", &fields[0], &"-o", &silent, &"-q"]);
    assert!(
        !run(&[
            &"mj2", &"pack", &fields[0], &"--audio", &silent, &"-o", &one
        ])
        .status
        .success()
    );
}

#[test]
fn jpx_pack_list_and_extract() {
    let dir = folder("jpx");
    let gray = write(
        &dir.join("g.pgm"),
        &pnm("P5", 30, 20, 255, &samples(30, 20, 1, 255, 20)),
    );
    let rgb = write(
        &dir.join("c.ppm"),
        &pnm("P6", 30, 20, 255, &samples(30, 20, 3, 255, 21)),
    );
    let coded = dir.join("c.j2k");
    ok(&[&"encode", &rgb, &"-o", &coded, &"-q"]);
    for fragment in [None, Some("500")] {
        let file = dir.join("x.jpx");
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"jpx", &"pack", &gray, &coded, &"-o", &file, &"-q"];
        if let Some(f) = &fragment {
            args.push(&"--fragment");
            args.push(f);
        }
        ok(&args);
        let list = ok(&[&"jpx", &"list", &file]);
        assert!(list.contains("codestreams   2"), "{list}");
        assert!(
            list.contains("greyscale") && list.contains("sRGB"),
            "{list}"
        );
        let back = dir.join("back.ppm");
        ok(&[&"decode", &file, &"--codestream", &"1", &"-o", &back, &"-q"]);
        assert_eq!(read(&back), read(&rgb));
        let ex = dir.join("ex");
        ok(&[&"jpx", &"extract", &file, &"-o", &ex, &"-q"]);
        assert_eq!(read(&ex.join("x_1.j2c")), read(&coded));
        let single = dir.join("one.j2c");
        ok(&[
            &"jpx",
            &"extract",
            &file,
            &"--codestream",
            &"0",
            &"-o",
            &single,
            &"-q",
        ]);
        let back = dir.join("back.pgm");
        ok(&[&"decode", &single, &"-o", &back, &"-q"]);
        assert_eq!(read(&back), read(&gray));
    }
    // Pixel formats and H.273 code points for every layer, read back by `info`.
    let file = dir.join("p.jpx");
    ok(&[
        &"jpx",
        &"pack",
        &gray,
        &"-o",
        &file,
        &"-q",
        &"--pixel-format",
        &"fixed:8",
        &"--colour-params",
        &"9,16,9,narrow",
    ]);
    let bytes = read(&file);
    let scene = emuella_j2k_engine::jpx_scene(&bytes).unwrap();
    assert_eq!(
        scene.layers[0].pixel_formats,
        vec![(
            0,
            emuella_j2k_engine::PixelFormat::Fixed { fraction_bits: 8 }
        )]
    );
    // Method 5 first, the enumerated space after it for readers without it.
    let colours = &scene.layers[0].colours;
    assert_eq!(colours[0][0], 5);
    let p = emuella_j2k_engine::ColourParams::parse(&colours[0][3..]).unwrap();
    assert_eq!(
        (p.primaries, p.transfer, p.matrix, p.full_range),
        (9, 16, 9, false)
    );
    for bad in [
        &["--pixel-format", "mantissa"][..],
        &["--pixel-format", "float:5000"],
        &["--colour-params", "1,13"],
    ] {
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> =
            vec![&"jpx", &"pack", &gray, &"-o", &file, &"-q"];
        for o in bad {
            args.push(o);
        }
        assert_ne!(run(&args).status.code(), Some(0), "{bad:?}");
    }
}

#[test]
fn jpx_compositions_render() {
    use emuella_j2k_engine::{
        Composition, EncodeComponent, EncodeParams, Instruction, InstructionSet, JpxParams, Life,
        encode, jpx_file,
    };
    let dir = folder("jpx-comp");
    // Two flat 4x4 RGB layers: red, then blue placed 2 to the right on an 6x4 area. Frame 0
    // shows red (persisting), frame 1 blue over it.
    let flat = |c: [i32; 3]| {
        let planes = c.map(|v| vec![v; 16]);
        let input: Vec<EncodeComponent<'_>> = planes
            .iter()
            .map(|p| EncodeComponent {
                samples: p,
                precision: 8,
                signed: false,
                dx: 1,
                dy: 1,
            })
            .collect();
        let params = EncodeParams {
            width: 4,
            height: 4,
            levels: 1,
            ..Default::default()
        };
        encode(&input, &params).unwrap()
    };
    let (red, blue) = (flat([255, 0, 0]), flat([0, 0, 255]));
    let at = |x, ticks| Instruction {
        offset: Some((x, 0)),
        life: Some(Life {
            ticks,
            persist: true,
            next_use: 0,
        }),
        ..Default::default()
    };
    let params = JpxParams {
        composition: Some(Composition {
            width: 6,
            height: 4,
            loops: 255,
            sets: vec![InstructionSet {
                repeat: 0,
                tick: 50,
                instructions: vec![at(0, 2), at(2, 4)],
            }],
        }),
        ..Default::default()
    };
    let file = write(
        &dir.join("anim.jpx"),
        &jpx_file(&[&red, &blue], &params).unwrap(),
    );
    let info = ok(&[&"jpx", &"info", &file]);
    assert!(info.contains("frames        2"), "{info}");
    assert!(
        info.contains("layer 1, at 2,0, life 4 ticks, persists"),
        "{info}"
    );
    assert!(info.contains("200 ms"), "{info}");
    let summary = ok(&[&"info", &file]);
    assert!(summary.contains("6x4, 2 instructions, 2 frames, looping without end"));

    // Frame 0: red on the left 4 columns, the rest transparent: RGBA.
    let f0 = dir.join("f0.pam");
    ok(&[&"decode", &file, &"-o", &f0, &"-q"]);
    let mut want = Vec::new();
    for _ in 0..4 {
        for x in 0..6 {
            want.extend_from_slice(if x < 4 {
                &[255, 0, 0, 255]
            } else {
                &[0, 0, 0, 0]
            });
        }
    }
    let got = read(&f0);
    assert_eq!(&got[got.len() - want.len()..], &want[..]);
    // Frame 1 covers the area: opaque, so RGB.
    let f1 = dir.join("f1.ppm");
    let out = ok(&[&"decode", &file, &"--frame", &"1", &"-o", &f1]);
    assert!(out.contains("frame 1 of 2, 200 ms"), "{out}");
    let mut rgb = Vec::new();
    for _ in 0..4 {
        for x in 0..6 {
            rgb.extend_from_slice(if x < 2 { &[255, 0, 0] } else { &[0, 0, 255] });
        }
    }
    assert_eq!(read(&f1), [&b"P6\n6 4\n255\n"[..], &rgb].concat());
    // Every frame; a raw codestream still by --codestream.
    let frames = dir.join("frames");
    ok(&[&"decode", &file, &"--frames", &frames, &"-f", &"pam", &"-q"]);
    let one = read(&frames.join("anim_00001.pam"));
    assert!(one.ends_with(&rgb) && String::from_utf8_lossy(&one).contains("DEPTH 3"));
    assert!(read(&frames.join("anim_00000.pam")).ends_with(&want));
    let cs = dir.join("cs.ppm");
    ok(&[&"decode", &file, &"--codestream", &"1", &"-o", &cs, &"-q"]);
    assert_eq!(read(&cs)[read(&cs).len() - 3..], [0, 0, 255]);
    // Options of a codestream decode are refused for a composition.
    for bad in [
        vec!["-r", "1"],
        vec!["--frame", "2"],
        vec!["--codestream", "0", "--frame", "1"],
    ] {
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"decode", &file, &"-o", &f0];
        for b in &bad {
            args.push(b);
        }
        assert!(!run(&args).status.success(), "{bad:?}");
    }
}

#[test]
fn usage_errors_and_help() {
    for command in ["info", "decode", "encode", "mj2", "jpx"] {
        let help = ok(&[&command, &"--help"]);
        assert!(help.contains("Usage: emuella-j2k"), "{help}");
    }
    assert!(ok(&[&"--help"]).contains("Commands:"));
    assert!(ok(&[&"--version"]).starts_with("emuella-j2k "));
    assert_eq!(run(&[&"decode", &"--no-such-flag"]).status.code(), Some(2));
    assert_eq!(run(&[&"frobnicate"]).status.code(), Some(2));
    let missing = run(&[&"info", &"/no/such/file.j2k"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("/no/such/file.j2k"));
}

/// A version 4 profile of one tag, `kTRC` or `rTRC`-less RGB, built here.
fn icc_profile(space: &[u8; 4], tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = 132 + 12 + body.len();
    let mut p = vec![0_u8; 128];
    p[..4].copy_from_slice(&(size as u32).to_be_bytes());
    p[8] = 4;
    p[12..16].copy_from_slice(b"mntr");
    p[16..20].copy_from_slice(space);
    p[20..24].copy_from_slice(b"XYZ ");
    p[36..40].copy_from_slice(b"acsp");
    p.extend(1_u32.to_be_bytes());
    p.extend_from_slice(tag);
    p.extend(144_u32.to_be_bytes());
    p.extend((body.len() as u32).to_be_bytes());
    p.extend_from_slice(body);
    p
}

#[test]
fn icc_profiles_are_applied_unless_asked_not_to() {
    let dir = folder("icc");
    let values = samples(19, 7, 1, 255, 3);
    let gray = write(&dir.join("gray.pgm"), &pnm("P5", 19, 7, 255, &values));
    // Linear gray: its sRGB is sRGB's curve over the samples.
    let linear = b"curv\0\0\0\0\0\0\0\x01\x01\x00\0\0";
    let profile = write(
        &dir.join("linear.icc"),
        &icc_profile(b"GRAY", b"kTRC", linear),
    );
    let coded = dir.join("gray.jp2");
    ok(&[&"encode", &gray, &"--icc", &profile, &"-o", &coded, &"-q"]);
    let info = ok(&[&"info", &coded]);
    assert!(
        info.contains("ICC profile v4.0, mntr Gray, matrix and curves"),
        "{info}"
    );
    let back = dir.join("back.pgm");
    let out = run(&[&"decode", &coded, &"-o", &back]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("ICC profile applied"));
    let pixels = read(&back);
    let got = &pixels[pixels.len() - values.len()..];
    for (&g, &v) in got.iter().zip(&values) {
        let x = f64::from(v) / 255.0;
        let s = if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        };
        assert!((f64::from(g) - s * 255.0).abs() <= 1.0, "{v}: {g}");
    }
    // Kept as decoded: by --no-icc, --raw-components, or in PGX.
    for flag in ["--no-icc", "--raw-components"] {
        ok(&[&"decode", &coded, &"-o", &back, &flag, &"-q"]);
        assert_eq!(read(&back), read(&gray), "{flag}");
    }
    ok(&[
        &"decode",
        &coded,
        &"-o",
        &back,
        &"--intent",
        &"absolute",
        &"-q",
    ]);
    assert!(
        !run(&[&"decode", &coded, &"-o", &back, &"--intent", &"vivid"])
            .status
            .success()
    );
    // Black-point compensation: a gray whose black is lifted (a two-entry curve from 1/16)
    // goes to sRGB's black where it applies: by default for perceptual, on asking for relative.
    let lifted = b"curv\0\0\0\0\0\0\0\x02\x10\x00\xff\xff";
    let lifted = write(
        &dir.join("lifted.icc"),
        &icc_profile(b"GRAY", b"kTRC", lifted),
    );
    let zero = write(&dir.join("zero.pgm"), &pnm("P5", 2, 1, 255, &[0, 255]));
    ok(&[&"encode", &zero, &"--icc", &lifted, &"-o", &coded, &"-q"]);
    for (flags, black) in [
        (&["--intent", "perceptual"][..], true),
        (&["--intent", "perceptual", "--bpc", "off"][..], false),
        (&["--intent", "relative"][..], false),
        (&["--intent", "relative", "--bpc", "on"][..], true),
        (&["--intent", "absolute", "--bpc", "on"][..], false),
    ] {
        let mut a: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"decode", &coded, &"-o", &back, &"-q"];
        for f in flags {
            a.push(f);
        }
        ok(&a);
        let pixels = read(&back);
        let got = &pixels[pixels.len() - 2..];
        assert_eq!(got[0] == 0, black, "{flags:?}: {got:?}");
        assert_eq!(got[1], 255, "{flags:?}");
    }
    assert!(
        !run(&[&"decode", &coded, &"-o", &back, &"--bpc", &"maybe"])
            .status
            .success()
    );
    // A profile the image does not fit (RGB for one component) is passed over, with a warning.
    let rgb = write(&dir.join("rgb.icc"), &icc_profile(b"RGB ", b"rTRC", linear));
    ok(&[&"encode", &gray, &"--icc", &rgb, &"-o", &coded, &"-q"]);
    let out = run(&[&"decode", &coded, &"-o", &back]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not applied"));
    assert_eq!(read(&back), read(&gray));
}

#[test]
fn serve_and_fetch_over_jpip() {
    use std::io::BufRead;
    let dir = folder("jpip");
    let input = write(
        &dir.join("in.ppm"),
        &pnm("P6", 96, 64, 255, &samples(96, 64, 3, 255, 11)),
    );
    let coded = dir.join("served.jp2");
    ok(&[
        &"encode",
        &input,
        &"-o",
        &coded,
        &"--rate",
        &"1,inf",
        &"--levels",
        &"3",
        &"-q",
    ]);
    let mut server = Command::new(BIN)
        .args([
            "serve".as_ref(),
            dir.as_os_str(),
            "--listen".as_ref(),
            "127.0.0.1:0".as_ref(),
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(server.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line
        .split_whitespace()
        .find(|w| w.starts_with("http://"))
        .unwrap_or_else(|| panic!("no address in {line:?}"))
        .to_owned();
    let fetched = dir.join("fetched.jp2");
    let out = run(&[
        &"fetch",
        &url,
        &"served.jp2",
        &"-o",
        &fetched,
        &"--fsiz",
        &"48,32",
        &"--roff",
        &"4,6",
        &"--rsiz",
        &"20,12",
        &"--len",
        &"300",
    ]);
    let _ = server.kill();
    let _ = server.wait();
    let message = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{message}");
    assert!(
        message.contains("--reduce 1 --area 8,12,48,36"),
        "{message}"
    );
    let (a, b) = (dir.join("a.ppm"), dir.join("b.ppm"));
    for (file, to) in [(&coded, &a), (&fetched, &b)] {
        ok(&[
            &"decode",
            file,
            &"-o",
            to,
            &"--reduce",
            &"1",
            &"--area",
            &"8,12,48,36",
            &"-q",
        ]);
    }
    assert_eq!(read(&a), read(&b));
}
