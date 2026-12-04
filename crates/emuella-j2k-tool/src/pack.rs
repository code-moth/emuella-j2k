// SPDX-License-Identifier: Apache-2.0
//! `emuella-j2k mj2` and `emuella-j2k jpx`: packing codestreams into Motion JPEG 2000 and JPX
//! files, and taking them out.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use emuella_j2k_engine::{self as engine, JpxParams, Mj2Params};

use crate::args::{self, Arg, Args};
use crate::encode::{self, CODING_HELP, Coding};
use crate::images;
use crate::source::{self, Kind};
use crate::{Error, Res, create_dir, read_file, usage, write_file};

pub const MJ2_HELP: &str = "\
Pack frames into a Motion JPEG 2000 file, or take its codestreams out.

Usage: emuella-j2k mj2 pack <input>... -o <out.mj2> [options] [coding options]
       emuella-j2k mj2 unpack <in.mj2> -o <dir> [--track <n>]
       emuella-j2k mj2 info <in.mj2>

pack: each input is one frame, in order: an image (PNM, PNG or PGX), encoded with the coding
options of `encode` (lossless by default), or a codestream or JP2/JPH file, taken as it is.
A folder stands for the files in it, by name. Every frame must have the same size and
components.
  -o, --output <file>       The MJ2 file
      --fps <rate>          Frames a second: 25 (the default), 29.97 or 30000/1001
      --fields              Inputs are fields, two a frame: each frame of two inputs in
                            turn, the first stored first and the earlier; by default the
                            top field (its rows the frame's even ones)
      --bottom-first        With --fields: the field stored first is the bottom one
      --audio <file>        Copy the audio tracks of this ISO media file (MP4, QuickTime,
                            MJ2) into the movie, as stored: samples, description, timing
                            and edit list; may be given more than once
  -t, --threads <n>         Threads to code on (default: every core)
  -q, --quiet               Print nothing on success

unpack: writes each frame's codestream as <dir>/<name>_<n>.j2c (a second field as
<name>_<n>_2.j2c), of the first Motion JPEG 2000 track or of track n. A track of other
samples (audio, say) is written as stored, its samples one after another, to
<dir>/<name>_track<n>.<codec>. To decode the frames, use
`emuella-j2k decode <in.mj2> --frames <dir> [--track <n>]`.

info: the movie's tracks: video (size, fields, frames), audio (codec, channels, rate) and
others, with their timing and edit lists.
";

pub const JPX_HELP: &str = "\
Pack codestreams into a JPX file, or list or take out a JPX file's codestreams.

Usage: emuella-j2k jpx pack <input>... -o <out.jpx> [options] [coding options]
       emuella-j2k jpx list <in.jpx>
       emuella-j2k jpx info <in.jpx>
       emuella-j2k jpx extract <in.jpx> -o <dir> | --codestream <n> -o <file>

pack: each input becomes one codestream and compositing layer, in order: an image (PNM, PNG
or PGX), encoded with the coding options of `encode` (lossless by default), or a codestream
or JP2/JPH file, taken as it is.
  -o, --output <file>         The JPX file
      --fragment <bytes>      Split each codestream into fragments of at most this size,
                              kept at the file's end and listed by fragment tables
      --color-space <list>    Each codestream's enumerated colour space, by number or name
                              (sRGB, greyscale, sYCC, ...); default sRGB for three
                              components or more, greyscale for fewer
      --pixel-format <list>   Each layer's channels' pixel formats (pxfm), one a channel:
                              int, fixed:<fraction bits>, float:<mantissa bits>, half
                              (float:10) or single (float:23)
      --colour-params <P,T,M[,full|narrow]>  H.273 code points for every layer (colr
                              method 5): colour primaries, transfer characteristics,
                              matrix coefficients, and the range (default full)
  -q, --quiet                 Print nothing on success

list: the codestreams, their sizes and colour spaces (as `info` shows them).

info: the compositing layers (their codestreams, registration, colour and opacity), the
composition's instruction sets, the instructions as carried out, and the frames they make.
To render the composition, use `emuella-j2k decode <in.jpx> -o <image> [--frame <n>]`.

extract: writes every codestream as <dir>/<name>_<n>.j2c, or codestream n alone to a file.
";

/// The files a list of inputs names: folders' files in order of name.
fn expand(inputs: &[PathBuf]) -> Res<Vec<PathBuf>> {
    let mut out = Vec::new();
    for input in inputs {
        if input.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(input)
                .map_err(|e| Error::Failed(format!("reading {}: {e}", input.display())))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            out.extend(files);
        } else {
            out.push(input.clone());
        }
    }
    Ok(out)
}

/// Each input as a codestream: coded inputs as they are, images encoded.
fn codestreams(inputs: &[PathBuf], coding: &Coding) -> Res<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        let bytes = read_file(input)?;
        if let Some(cs) = source::coded(&bytes) {
            out.push(cs.to_vec());
            continue;
        }
        let channels = images::read(input, &bytes)?;
        let (mut params, sampling) = encode::params_for(coding, &channels)?;
        params.jp2 = false;
        // A codestream says nothing of its channels.
        params.jp2_boxes.channels = Default::default();
        out.push(encode::encode_channels(&channels, &params, &sampling)?);
    }
    Ok(out)
}

struct Common {
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
    coding: Coding,
    quiet: bool,
    codestream: Option<usize>,
}

/// Parses the arguments after a subcommand: `extra` takes the subcommand's own flags.
fn parse(
    items: Vec<String>,
    help: &str,
    with_coding: bool,
    mut extra: impl FnMut(&str, &mut Args) -> Res<bool>,
) -> Res<Option<Common>> {
    let mut a = Args::new(items);
    let mut c = Common {
        inputs: Vec::new(),
        output: None,
        coding: Coding::default(),
        quiet: false,
        codestream: None,
    };
    while let Some(arg) = a.next_arg()? {
        let flag = match arg {
            Arg::Positional(p) => {
                c.inputs.push(p.into());
                continue;
            }
            Arg::Flag(f) => f,
        };
        if with_coding && encode::coding_flag(&flag, &mut a, &mut c.coding)? {
            continue;
        }
        if extra(&flag, &mut a)? {
            continue;
        }
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{help}");
                if with_coding {
                    print!("{CODING_HELP}");
                }
                return Ok(None);
            }
            "-o" | "--output" => c.output = Some(a.path(&flag)?),
            "-q" | "--quiet" => c.quiet = true,
            "--codestream" if !with_coding => c.codestream = Some(a.parse(&flag)?),
            _ => return usage(format!("no option {flag}")),
        }
    }
    if c.inputs.is_empty() {
        return usage("no input");
    }
    Ok(Some(c))
}

fn one_input(c: &Common) -> Res<&Path> {
    match &c.inputs[..] {
        [one] => Ok(one),
        _ => usage("one input only"),
    }
}

fn output(c: &Common) -> Res<&Path> {
    c.output
        .as_deref()
        .ok_or_else(|| Error::Usage("no output: give -o".into()))
}

fn stem(path: &Path) -> Cow<'_, str> {
    path.file_stem()
        .map_or_else(|| "codestream".into(), |s| s.to_string_lossy())
}

pub fn run_mj2(mut items: Vec<String>) -> Res<()> {
    let action = if items.is_empty() {
        String::new()
    } else {
        items.remove(0)
    };
    match action.as_str() {
        "pack" => {
            let mut fps = Mj2Params::default();
            let (mut fields, mut bottom_first) = (false, false);
            let mut audio: Vec<PathBuf> = Vec::new();
            let Some(c) = parse(items, MJ2_HELP, true, |flag, a| {
                match flag {
                    "--fps" => fps = rate(flag, &a.value(flag)?)?,
                    "--fields" => fields = true,
                    "--bottom-first" => bottom_first = true,
                    "--audio" => audio.push(a.path(flag)?),
                    _ => return Ok(false),
                }
                Ok(true)
            })?
            else {
                return Ok(());
            };
            if bottom_first && !fields {
                return usage("--bottom-first is for --fields");
            }
            let inputs = expand(&c.inputs)?;
            if fields && inputs.len() % 2 != 0 {
                return usage(format!(
                    "--fields takes inputs in pairs; {} given",
                    inputs.len()
                ));
            }
            let streams = codestreams(&inputs, &c.coding)?;
            let refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
            let video = if fields {
                let pairs: Vec<(&[u8], &[u8])> = refs
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| (p[0], p[1]))
                    .collect();
                engine::Mj2VideoTrack::interlaced(&pairs, fps, !bottom_first)
            } else {
                engine::Mj2VideoTrack::progressive(&refs, fps)
            };
            let sources: Vec<Vec<u8>> = audio.iter().map(|p| read_file(p)).collect::<Res<_>>()?;
            let mut copies = Vec::new();
            for (path, bytes) in audio.iter().zip(&sources) {
                let movie = engine::mj2_tracks(bytes)?;
                let before = copies.len();
                for t in movie
                    .tracks
                    .iter()
                    .filter(|t| t.kind == engine::Mj2TrackKind::Audio)
                {
                    copies.push(engine::mj2_track_samples(bytes, t.index)?);
                }
                if copies.len() == before {
                    return Err(Error::Failed(format!("{}: no audio track", path.display())));
                }
            }
            let bytes = engine::mj2_movie(std::slice::from_ref(&video), &copies)?;
            let out = output(&c)?;
            write_file(out, &bytes)?;
            if !c.quiet {
                println!(
                    "{}: {} frames{}, {} bytes, {:.3} frames a second{}",
                    out.display(),
                    video.frames.len(),
                    if fields { " of two fields" } else { "" },
                    bytes.len(),
                    f64::from(fps.timescale) / f64::from(fps.frame_duration),
                    match copies.len() {
                        0 => String::new(),
                        n => format!(", {n} audio tracks copied"),
                    }
                );
            }
            Ok(())
        }
        "unpack" => {
            let mut track: Option<usize> = None;
            let Some(c) = parse(items, MJ2_HELP, false, |flag, a| {
                if flag == "--track" {
                    track = Some(a.parse(flag)?);
                    return Ok(true);
                }
                Ok(false)
            })?
            else {
                return Ok(());
            };
            let input = one_input(&c)?;
            let dir = output(&c)?;
            let bytes = read_file(input)?;
            let name = stem(input);
            if let Some(n) = track {
                let tracks = engine::mj2_tracks(&bytes)?;
                let Some(t) = tracks.tracks.get(n) else {
                    return usage(format!(
                        "track {n} asked; the file holds {}",
                        tracks.tracks.len()
                    ));
                };
                if &t.codec != b"mjp2" {
                    let samples = engine::mj2_track_samples(&bytes, n)?;
                    let codec = source::type_name(&t.codec);
                    let ext: String = codec
                        .trim_end()
                        .chars()
                        .filter(char::is_ascii_alphanumeric)
                        .collect();
                    let ext = if ext.is_empty() { "bin".into() } else { ext };
                    let data: Vec<u8> = samples
                        .samples
                        .iter()
                        .flat_map(|s| s.data.iter().copied())
                        .collect();
                    create_dir(dir)?;
                    let path = dir.join(format!("{name}_track{n}.{ext}"));
                    write_file(&path, &data)?;
                    if !c.quiet {
                        println!(
                            "{}: {} samples, {} bytes",
                            path.display(),
                            samples.track.samples,
                            data.len()
                        );
                    }
                    return Ok(());
                }
            }
            let movie = source::mj2_track(&bytes, track)?;
            create_dir(dir)?;
            for (i, f) in movie.frames.iter().enumerate() {
                write_file(&dir.join(format!("{name}_{i:05}.j2c")), f.codestream)?;
                if let Some(second) = f.second_field {
                    write_file(&dir.join(format!("{name}_{i:05}_2.j2c")), second)?;
                }
            }
            if !c.quiet {
                println!("{}: {} frames", dir.display(), movie.frames.len());
            }
            Ok(())
        }
        "info" => {
            let Some(c) = parse(items, MJ2_HELP, false, |_, _| Ok(false))? else {
                return Ok(());
            };
            let input = one_input(&c)?;
            let bytes = read_file(input)?;
            let movie = engine::mj2_tracks(&bytes)?;
            println!(
                "{}: {} tracks, timescale {}, {:.3} s",
                input.display(),
                movie.tracks.len(),
                movie.timescale,
                movie.duration as f64 / f64::from(movie.timescale.max(1))
            );
            for t in &movie.tracks {
                println!("track {}: {}", t.index, crate::info::track_summary(t));
            }
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print!("{MJ2_HELP}");
            Ok(())
        }
        "" => usage("pack, unpack or info?"),
        other => usage(format!("no action `{other}`: pack, unpack or info")),
    }
}

/// A frame rate: whole, decimal or a fraction.
fn rate(flag: &str, v: &str) -> Res<Mj2Params> {
    let (timescale, frame_duration) = match v.split_once('/') {
        Some((n, d)) => (args::parse(flag, n)?, args::parse(flag, d)?),
        None => match v.parse::<u32>() {
            Ok(n) => (n, 1),
            Err(_) => {
                let x: f64 = args::parse(flag, v)?;
                ((x * 1000.0).round() as u32, 1000)
            }
        },
    };
    if timescale == 0 || frame_duration == 0 {
        return usage(format!("{flag}: `{v}` is not a positive rate"));
    }
    Ok(Mj2Params {
        timescale,
        frame_duration,
    })
}

fn color_space(flag: &str, v: &str) -> Res<u32> {
    if let Ok(n) = v.parse() {
        return Ok(n);
    }
    let want = v.to_ascii_lowercase();
    let alias = match want.as_str() {
        "gray" | "grey" | "grayscale" => "greyscale".to_string(),
        "srgb" => "srgb".to_string(),
        _ => want,
    };
    (0..64)
        .find(|&n| {
            engine::color_space_name(n).is_some_and(|name| name.to_ascii_lowercase() == alias)
        })
        .ok_or_else(|| Error::Usage(format!("{flag}: no colour space `{v}`")))
}

/// A pixel format by name (Table M.35bis): int, fixed:<n>, float:<n>, half or single.
fn pixel_format(flag: &str, name: &str) -> Res<engine::PixelFormat> {
    let bits = |v: &str| -> Res<u16> {
        v.parse()
            .ok()
            .filter(|&n: &u16| n < 0x1000)
            .ok_or_else(|| Error::Usage(format!("{flag}: `{v}` is not 0 to 4095 bits")))
    };
    Ok(match name.to_ascii_lowercase().as_str() {
        "int" | "integer" => engine::PixelFormat::Integer,
        "half" => engine::PixelFormat::Float { mantissa_bits: 10 },
        "single" => engine::PixelFormat::Float { mantissa_bits: 23 },
        other => match other.split_once(':') {
            Some(("fixed", n)) => engine::PixelFormat::Fixed {
                fraction_bits: bits(n)?,
            },
            Some(("float", n)) => engine::PixelFormat::Float {
                mantissa_bits: bits(n)?,
            },
            _ => {
                return usage(format!(
                    "{flag}: `{name}` is not int, fixed:<n>, float:<n>, half or single \
                     (mantissa and exponent channels need channel definitions, which `jpx \
                     pack` does not write)"
                ));
            }
        },
    })
}

/// H.273 code points: primaries, transfer, matrix, then `full` (the default) or `narrow`.
fn colour_params_of(flag: &str, v: &str) -> Res<engine::ColourParams> {
    let parts: Vec<&str> = v.split(',').map(str::trim).collect();
    let code = |s: &str| -> Res<u16> {
        s.parse()
            .map_err(|_| Error::Usage(format!("{flag}: `{s}` is not a code point")))
    };
    let (full_range, codes) = match parts[..] {
        [p, t, m] => (true, [p, t, m]),
        [p, t, m, "full"] => (true, [p, t, m]),
        [p, t, m, "narrow"] => (false, [p, t, m]),
        _ => return usage(format!("{flag}: expected P,T,M[,full|narrow], not `{v}`")),
    };
    Ok(engine::ColourParams {
        primaries: code(codes[0])?,
        transfer: code(codes[1])?,
        matrix: code(codes[2])?,
        full_range,
    })
}

pub fn run_jpx(mut items: Vec<String>) -> Res<()> {
    let action = if items.is_empty() {
        String::new()
    } else {
        items.remove(0)
    };
    match action.as_str() {
        "pack" => {
            let mut params = JpxParams::default();
            let mut pixel_formats = Vec::new();
            let mut colour_params = None;
            let Some(c) = parse(items, JPX_HELP, true, |flag, a| {
                match flag {
                    "--fragment" => {
                        let n: usize = a.parse(flag)?;
                        if n == 0 {
                            return usage("--fragment needs a positive size");
                        }
                        params.fragment_size = Some(n);
                    }
                    "--pixel-format" => {
                        pixel_formats = a
                            .value(flag)?
                            .split(',')
                            .map(|s| pixel_format(flag, s.trim()))
                            .collect::<Res<_>>()?;
                    }
                    "--colour-params" | "--color-params" => {
                        colour_params = Some(colour_params_of(flag, &a.value(flag)?)?);
                    }
                    "--color-space" | "--colour-space" => {
                        params.color_spaces = a
                            .value(flag)?
                            .split(',')
                            .map(|s| color_space(flag, s.trim()))
                            .collect::<Res<_>>()?;
                    }
                    _ => return Ok(false),
                }
                Ok(true)
            })?
            else {
                return Ok(());
            };
            let inputs = expand(&c.inputs)?;
            let streams = codestreams(&inputs, &c.coding)?;
            let refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
            if !pixel_formats.is_empty() || colour_params.is_some() {
                params.layers = (0..refs.len())
                    .map(|_| engine::JpxLayerParams {
                        pixel_formats: pixel_formats.clone(),
                        colour_params,
                        ..Default::default()
                    })
                    .collect();
            }
            let bytes = engine::jpx_file(&refs, &params)?;
            let out = output(&c)?;
            write_file(out, &bytes)?;
            if !c.quiet {
                println!(
                    "{}: {} codestreams, {} bytes{}",
                    out.display(),
                    streams.len(),
                    bytes.len(),
                    if params.fragment_size.is_some() {
                        ", in fragments"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
        "list" => {
            let Some(c) = parse(items, JPX_HELP, false, |_, _| Ok(false))? else {
                return Ok(());
            };
            let input = one_input(&c)?;
            let bytes = read_file(input)?;
            if source::kind(&bytes)? != Kind::Jpx {
                return usage(format!("{} is not a JPX file", input.display()));
            }
            print!(
                "{}",
                crate::info::describe(&input.display().to_string(), &bytes, c.codestream, None)?
            );
            Ok(())
        }
        "info" => {
            let Some(c) = parse(items, JPX_HELP, false, |_, _| Ok(false))? else {
                return Ok(());
            };
            let input = one_input(&c)?;
            let bytes = read_file(input)?;
            if source::kind(&bytes)? != Kind::Jpx {
                return usage(format!("{} is not a JPX file", input.display()));
            }
            print!("{}", crate::info::composition(&bytes)?);
            Ok(())
        }
        "extract" => {
            let Some(c) = parse(items, JPX_HELP, false, |_, _| Ok(false))? else {
                return Ok(());
            };
            let input = one_input(&c)?;
            let out = output(&c)?;
            let bytes = read_file(input)?;
            let file = engine::jpx(&bytes)?;
            match c.codestream {
                Some(n) => {
                    let cs = file.codestreams.get(n).ok_or_else(|| {
                        Error::Usage(format!(
                            "codestream {n} asked; the file holds {}",
                            file.codestreams.len()
                        ))
                    })?;
                    write_file(out, &cs.bytes)?;
                    if !c.quiet {
                        println!("{}: {} bytes", out.display(), cs.bytes.len());
                    }
                }
                None => {
                    create_dir(out)?;
                    let name = stem(input);
                    for (i, cs) in file.codestreams.iter().enumerate() {
                        write_file(&out.join(format!("{name}_{i}.j2c")), &cs.bytes)?;
                    }
                    if !c.quiet {
                        println!("{}: {} codestreams", out.display(), file.codestreams.len());
                    }
                }
            }
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print!("{JPX_HELP}");
            Ok(())
        }
        "" => usage("pack, list, info or extract?"),
        other => usage(format!("no action `{other}`: pack, list, info or extract")),
    }
}
