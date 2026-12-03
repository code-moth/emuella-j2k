// SPDX-License-Identifier: Apache-2.0
//! `emuella-j2k decode`.

use std::path::{Path, PathBuf};

use emuella_j2k_engine::icc::{Bpc, IccOutput, IccProfile, IccTransform, Intent};
use emuella_j2k_engine::{
    self as engine, DecodeParams, Jp2Info, JpxScene, Plane, RenderOptions, Scaling,
};

use crate::args::{self, Arg, Args};
use crate::images::{self, Channel, Format};
use crate::source::{self, Kind};
use crate::{Res, create_dir, read_file, usage};

pub const HELP: &str = "\
Decode a JPEG 2000 or HTJ2K codestream, or a JP2, JPH, JPX or MJ2 file.

Usage: emuella-j2k decode <input> -o <output> [options]
       emuella-j2k decode <input.mj2|input.jpx> --frames <dir> [options]

A JPX file with a composition box, or whose first compositing layer registers codestreams or
has an opacity box, is rendered: its layers cropped, scaled, placed and composited as the
composition says, in sRGB or grey with alpha (alpha left out where every sample is opaque),
at the widest precision of the layers drawn (at most 16 bits). Other JPX files decode their
first codestream, as JP2 files do; --codestream picks a codestream to decode raw instead.
Rendering takes colour in sRGB, greyscale or sYCC; other colour is refused.

Output (by the output's extension, or --format):
  .pgm .ppm .pnm   PGM for one component, PPM for three (.pnm picks either, or PAM)
  .pam             PAM, any number of components (gray+alpha, RGBA, ...)
  .png             PNG: gray, gray+alpha, RGB or RGBA, 8 or 16 bits
  .pgx             PGX, one file a component (<name>_<n>.pgx where there are several)
  .raw             every component one after the other, row by row, little-endian, 1, 2
                   or 4 bytes a sample by precision; the layout is printed

PNM and PNG keep precisions up to 16 bits (PNM by its maximum value, PNG with an sBIT
chunk); wider samples are scaled to 16 bits. Signed samples are offset by half their range
for PNM and PNG, a JP2 file's sYCC is shown as RGB, and a file's ICC profile is applied:
its colours are converted to sRGB (gray stays gray, with sRGB's tone curve) at the samples'
precision, from 8 to 16 bits, and no profile is written. PGX and raw keep every sample as
decoded.

Options:
  -o, --output <file>      The output file
  -f, --format <fmt>       pgm, ppm, pnm, pam, png, pgx or raw (default: by extension; png
                           for --frames)
  -r, --reduce <n>         Discard n resolution levels: each halves the size
  -l, --layers <n>         Decode the first n quality layers only
  -a, --area <x0,y0,x1,y1> Decode this area of the full-resolution image only
  -c, --components <list>  Deliver these codestream components, in this order (e.g. 0,2);
                           JP2 palettes and channel definitions are then not applied
      --raw-components     Deliver the codestream's components as they are, without the
                           JP2 file's palette, channel definitions, sYCC or ICC conversion
      --no-icc             Leave the samples in the ICC profile's colour space (no sRGB
                           conversion); palettes and channel definitions are still applied
      --intent <i>         The ICC rendering intent: perceptual, relative (the default),
                           saturation or absolute
      --bpc <on|off|auto>  Black-point compensation: the profile's black to sRGB's. auto
                           (the default) for perceptual and saturation; on adds relative
      --depth <bits>       Scale PNM and PNG samples to this many bits (1 to 16)
      --codestream <n>     JPX: decode this codestream, not the composition
      --frame <n>          MJ2: the frame to decode; JPX: the composition's frame to
                           render (default 0)
      --frames <dir>       MJ2 and JPX: every frame into <dir>/<name>_<n>.<format>
      --track <n>          MJ2: the track whose frames to decode (default: the first of
                           Motion JPEG 2000 frames; `mj2 info` lists them)
      --field <1|2>        MJ2: of a frame of two fields, decode only the one stored first
                           or second; by default both are decoded and woven into the frame,
                           the top field's rows the even ones (--area is then refused)
      --scaling <how>      JPX: scale layers by nearest (the default) or bilinear
  -t, --threads <n>        Threads to decode on (default: every core)
      --max-samples <n>    Refuse a decode that would deliver more samples than this
  -q, --quiet              Print nothing on success
  -h, --help               Show this text
";

struct Options {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    format: Option<Format>,
    params: DecodeParams,
    jp2: bool,
    icc: bool,
    intent: Intent,
    bpc: Bpc,
    depth: Option<u32>,
    codestream: Option<usize>,
    frame: Option<usize>,
    frames: Option<PathBuf>,
    track: Option<usize>,
    field: Option<u8>,
    scaling: Option<Scaling>,
    quiet: bool,
}

pub fn run(items: Vec<String>) -> Res<()> {
    let mut a = Args::new(items);
    let mut o = Options {
        input: None,
        output: None,
        format: None,
        params: DecodeParams {
            threads: args::default_threads(),
            ..DecodeParams::default()
        },
        jp2: true,
        icc: true,
        intent: Intent::RelativeColorimetric,
        bpc: Bpc::Auto,
        depth: None,
        codestream: None,
        frame: None,
        frames: None,
        track: None,
        field: None,
        scaling: None,
        quiet: false,
    };
    while let Some(arg) = a.next_arg()? {
        let flag = match arg {
            Arg::Positional(p) if o.input.is_none() => {
                o.input = Some(p.into());
                continue;
            }
            Arg::Positional(p) => return usage(format!("one input only; `{p}` too")),
            Arg::Flag(f) => f,
        };
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-o" | "--output" => o.output = Some(a.path(&flag)?),
            "-f" | "--format" => {
                let v = a.value(&flag)?;
                o.format = Some(
                    Format::parse(&v)
                        .ok_or_else(|| crate::Error::Usage(format!("no format `{v}`")))?,
                );
            }
            "-r" | "--reduce" => o.params.reduce = a.parse(&flag)?,
            "-l" | "--layers" => {
                let n: u16 = a.parse(&flag)?;
                if n == 0 {
                    return usage("--layers needs at least one layer");
                }
                o.params.layers = Some(n);
            }
            "-a" | "--area" => o.params.area = Some(args::rect(&flag, &a.value(&flag)?)?),
            "-c" | "--components" => {
                o.params.components = Some(args::list(&flag, &a.value(&flag)?)?);
            }
            "--raw-components" => o.jp2 = false,
            "--no-icc" => o.icc = false,
            "--intent" => {
                o.intent = match a.value(&flag)?.as_str() {
                    "perceptual" | "0" => Intent::Perceptual,
                    "relative" | "1" => Intent::RelativeColorimetric,
                    "saturation" | "2" => Intent::Saturation,
                    "absolute" | "3" => Intent::AbsoluteColorimetric,
                    other => return usage(format!("no intent `{other}`")),
                };
            }
            "--bpc" => {
                o.bpc = match a.value(&flag)?.as_str() {
                    "on" => Bpc::On,
                    "off" => Bpc::Off,
                    "auto" => Bpc::Auto,
                    other => return usage(format!("--bpc: `{other}` is not on, off or auto")),
                };
            }
            "--depth" => {
                let d: u32 = a.parse(&flag)?;
                if !(1..=16).contains(&d) {
                    return usage("--depth is 1 to 16 bits");
                }
                o.depth = Some(d);
            }
            "--codestream" => o.codestream = Some(a.parse(&flag)?),
            "--frame" => o.frame = Some(a.parse(&flag)?),
            "--frames" => o.frames = Some(a.path(&flag)?),
            "--track" => o.track = Some(a.parse(&flag)?),
            "--field" => {
                let f: u8 = a.parse(&flag)?;
                if !(1..=2).contains(&f) {
                    return usage("--field is 1 or 2");
                }
                o.field = Some(f);
            }
            "--scaling" => {
                o.scaling = Some(match a.value(&flag)?.as_str() {
                    "nearest" => Scaling::Nearest,
                    "bilinear" => Scaling::Bilinear,
                    v => return usage(format!("--scaling is nearest or bilinear, not `{v}`")),
                });
            }
            "-t" | "--threads" => o.params.threads = a.parse::<usize>(&flag)?.max(1),
            "--max-samples" => o.params.max_samples = Some(a.parse(&flag)?),
            "-q" | "--quiet" => o.quiet = true,
            _ => return usage(format!("no option {flag}")),
        }
    }
    let Some(input) = o.input.clone() else {
        return usage("no input");
    };
    let bytes = read_file(&input)?;
    let scene = composed(&o, &bytes)?;
    if o.scaling.is_some() && scene.is_none() {
        return usage("--scaling is for rendering a JPX composition");
    }
    if let Some(dir) = o.frames.clone() {
        return match &scene {
            Some(scene) => all_rendered(&o, &input, scene, &dir),
            None => all_frames(&o, &input, &bytes, &dir),
        };
    }
    let Some(output) = o.output.clone() else {
        return usage("no output: give -o <file>");
    };
    let format = match o.format.or_else(|| Format::of_path(&output)) {
        Some(f) => f,
        None => {
            return usage(format!(
                "cannot tell the format of {}: give --format",
                output.display()
            ));
        }
    };
    if let Some(scene) = &scene {
        let frame = o.frame.unwrap_or(0);
        let (channels, duration) = render(&o, scene, frame)?;
        let written = images::write(&output, format, &channels, o.depth)?;
        if !o.quiet {
            report(&channels, &written);
            if scene.frames.len() > 1 {
                println!(
                    "frame {frame} of {}, {}",
                    scene.frames.len(),
                    duration.map_or_else(|| "shown without end".into(), |d| format!("{d} ms"))
                );
            }
        }
        return Ok(());
    }
    if o.field.is_some() && source::kind(&bytes)? != Kind::Mj2 {
        return usage("--field is for MJ2 files");
    }
    let selected = source::select(&bytes, o.codestream, o.frame, o.track)?;
    let (codestream, second) = field(&o, &selected.codestream, selected.second_field)?;
    let second = second.map(|s| (s, selected.top_first));
    let channels = decode_one(&o, codestream, second, selected.info.as_ref(), format)?;
    let written = images::write(&output, format, &channels, o.depth)?;
    if !o.quiet {
        report(&channels, &written);
    }
    Ok(())
}

/// The JPX scene to render: a JPX file decoded without --codestream, with a composition, a
/// first layer that registers codestreams or has opacity, or a frame asked for.
fn composed<'a>(o: &Options, bytes: &'a [u8]) -> Res<Option<JpxScene<'a>>> {
    if source::kind(bytes)? != Kind::Jpx {
        return Ok(None);
    }
    if o.codestream.is_some() {
        if o.frame.is_some() || o.frames.is_some() {
            return usage(
                "--codestream decodes one codestream; --frame and --frames render the \
                 composition: give one or the other",
            );
        }
        return Ok(None);
    }
    let scene = engine::jpx_scene(bytes)?;
    let first = &scene.layers[0];
    let render = o.frame.is_some()
        || o.frames.is_some()
        || scene.composition.is_some()
        || first.registered
        || first.opacity.is_some();
    if !render {
        return Ok(None);
    }
    let p = &o.params;
    let flag = if p.reduce != 0 {
        Some("--reduce")
    } else if p.area.is_some() {
        Some("--area")
    } else if p.components.is_some() {
        Some("--components")
    } else if p.layers.is_some() {
        Some("--layers")
    } else if !o.jp2 {
        Some("--raw-components")
    } else {
        None
    };
    if let Some(flag) = flag {
        return usage(format!(
            "{flag} decodes a codestream, and this JPX file's composition is rendered: give \
             --codestream <n>"
        ));
    }
    Ok(Some(scene))
}

/// Frame `frame` of a JPX composition, alpha left out where all is opaque.
fn render(o: &Options, scene: &JpxScene<'_>, frame: usize) -> Res<(Vec<Channel>, Option<u64>)> {
    if frame >= scene.frames.len() {
        return usage(format!(
            "frame {frame} asked; the composition makes {}",
            scene.frames.len()
        ));
    }
    let options = RenderOptions {
        threads: o.params.threads,
        max_samples: o.params.max_samples,
        scaling: o.scaling.unwrap_or_default(),
        ..RenderOptions::default()
    };
    let rendered = scene.render(frame, &options)?;
    let opaque = rendered.opaque();
    let duration = rendered.duration_ms;
    let mut planes = rendered.planes;
    if opaque {
        planes.pop();
    }
    Ok((planes.into_iter().map(channel).collect(), duration))
}

fn all_rendered(o: &Options, input: &Path, scene: &JpxScene<'_>, dir: &Path) -> Res<()> {
    if o.frame.is_some() || o.output.is_some() {
        return usage("--frames writes every frame: give neither --frame nor -o");
    }
    let format = o.format.unwrap_or(Format::Png);
    create_dir(dir)?;
    let stem = input
        .file_stem()
        .map_or_else(|| "frame".into(), |s| s.to_string_lossy());
    let digits = scene.frames.len().max(1).to_string().len().max(5);
    for i in 0..scene.frames.len() {
        let (channels, _) = render(o, scene, i)?;
        let path = dir.join(format!("{stem}_{i:0digits$}.{}", format.extension()));
        images::write(&path, format, &channels, o.depth)?;
    }
    if !o.quiet {
        let mut times: Vec<String> = scene
            .frames
            .iter()
            .take(16)
            .map(|f| f.duration_ms.map_or_else(|| "-".into(), |d| d.to_string()))
            .collect();
        if scene.frames.len() > 16 {
            times.push("...".into());
        }
        println!(
            "{}: {} frames as {} (ms: {})",
            dir.display(),
            scene.frames.len(),
            format.extension(),
            times.join(", ")
        );
    }
    Ok(())
}

/// The codestream to decode of a frame, and its second field's to weave with it: by
/// --field, one of the two alone.
fn field<'a>(
    o: &Options,
    first: &'a [u8],
    second: Option<&'a [u8]>,
) -> Res<(&'a [u8], Option<&'a [u8]>)> {
    match (o.field, second) {
        (Some(2), Some(s)) => Ok((s, None)),
        (Some(2), None) => usage("--field 2 asked; the frame holds one field"),
        (Some(_), _) => Ok((first, None)),
        (None, Some(_)) if o.params.area.is_some() => {
            usage("--area with a frame of two fields: give --field 1 or 2")
        }
        (None, s) => Ok((first, s)),
    }
}

/// A codestream decoded, and with `second` (a second field's codestream, and whether the
/// first is the top field) woven into one frame with it; then presented as the file says.
fn decode_one(
    o: &Options,
    codestream: &[u8],
    second: Option<(&[u8], bool)>,
    info: Option<&Jp2Info>,
    format: Format,
) -> Res<Vec<Channel>> {
    let cs = engine::parse(codestream)?;
    let mut planes = engine::decode(&cs, &o.params)?;
    if let Some((second, top_first)) = second {
        let other = engine::decode(&engine::parse(second)?, &o.params)?;
        planes = engine::weave_fields(planes, other, top_first)?;
    }
    let present = o.jp2 && o.params.components.is_none();
    let mut planes = match info {
        Some(info) if present => engine::apply_jp2(planes, info)?,
        _ => planes,
    };
    // sYCC shown as RGB in formats that hold RGB.
    let rgb_format = !matches!(format, Format::Pgx | Format::Raw);
    // An ICC profile's colours as sRGB in formats that hold RGB.
    if let Some(info) = info
        && present
        && rgb_format
        && o.icc
        && info.icc_profile.is_some()
    {
        let transform = info.icc_profile.as_deref().map_or(
            Err(engine::Error::Corrupt("no profile".into())),
            |bytes| {
                let profile = IccProfile::parse(bytes)?;
                let t = IccTransform::with_bpc(&profile, o.intent, IccOutput::Srgb, o.bpc)?;
                t.check(&planes)?;
                Ok(t.with_threads(o.params.threads))
            },
        );
        match transform {
            Ok(t) => {
                planes = t.apply_planes(planes, None)?;
                if !o.quiet {
                    eprintln!(
                        "note: ICC profile applied, colours converted to sRGB (--no-icc keeps them)"
                    );
                }
            }
            Err(e) => {
                eprintln!("warning: the ICC profile is not applied ({e}); samples as decoded");
            }
        }
    }
    if present && rgb_format && info.and_then(|i| i.color_space) == Some(SYCC) {
        let sampling: Vec<(u32, u32)> = cs.header.components.iter().map(|c| (c.dx, c.dy)).collect();
        if sycc_to_rgb(&mut planes, &sampling) {
            eprintln!("note: sYCC converted to RGB (--raw-components keeps it)");
        }
    }
    Ok(planes.into_iter().map(channel).collect())
}

/// The enumerated colour space sYCC.
const SYCC: u32 = 18;

/// The first three planes, Y, Cb and Cr, as R, G and B at the luma's size, chroma repeated
/// where it is subsampled (IEC 61966-2-1 Amendment 1). False where they are not three
/// unsigned planes of one precision.
fn sycc_to_rgb(planes: &mut [Plane], sampling: &[(u32, u32)]) -> bool {
    if planes.len() < 3 {
        return false;
    }
    let p = planes[0].precision;
    if planes[..3].iter().any(|q| q.signed || q.precision != p) || p > 30 {
        return false;
    }
    let at = |q: &Plane| sampling.get(q.component).copied().unwrap_or((1, 1));
    let (ydx, ydy) = at(&planes[0]);
    let (w, h) = (planes[0].width, planes[0].height);
    let (x0, y0) = (planes[0].x0, planes[0].y0);
    // Each output sample's index in a chroma plane.
    let index = |q: &Plane, i: u32, j: u32| -> usize {
        let (dx, dy) = at(q);
        let cx = ((x0 + i) * ydx / dx).saturating_sub(q.x0).min(q.width - 1);
        let cy = ((y0 + j) * ydy / dy).saturating_sub(q.y0).min(q.height - 1);
        (cy * q.width + cx) as usize
    };
    let (max, half) = (((1_i64 << p) - 1) as f64, (1_i64 << (p - 1)) as f64);
    let n = (w * h) as usize;
    let (mut r, mut g, mut b) = (vec![0; n], vec![0; n], vec![0; n]);
    let clamp = |v: f64| v.round().clamp(0.0, max) as i32;
    for j in 0..h {
        for i in 0..w {
            let k = (j * w + i) as usize;
            let y = f64::from(planes[0].data[k]);
            let cb = f64::from(planes[1].data[index(&planes[1], i, j)]) - half;
            let cr = f64::from(planes[2].data[index(&planes[2], i, j)]) - half;
            r[k] = clamp(y + 1.402 * cr);
            g[k] = clamp(y - 0.344_136 * cb - 0.714_136 * cr);
            b[k] = clamp(y + 1.772 * cb);
        }
    }
    for (q, data) in planes[..3].iter_mut().zip([r, g, b]) {
        q.width = w;
        q.height = h;
        q.x0 = x0;
        q.y0 = y0;
        q.data = data;
    }
    true
}

fn channel(p: Plane) -> Channel {
    Channel {
        width: p.width,
        height: p.height,
        precision: p.precision,
        signed: p.signed,
        data: p.data,
    }
}

fn report(channels: &[Channel], written: &[PathBuf]) {
    let shape: Vec<String> = channels
        .iter()
        .map(|c| {
            format!(
                "{}x{} {}{}",
                c.width,
                c.height,
                if c.signed { "s" } else { "u" },
                c.precision
            )
        })
        .collect();
    if written.len() == channels.len() && written.len() > 1 {
        for (path, s) in written.iter().zip(&shape) {
            println!("{}: {s}", path.display());
        }
    } else {
        for path in written {
            println!("{}: {}", path.display(), shape.join(", "));
        }
    }
}

fn all_frames(o: &Options, input: &Path, bytes: &[u8], dir: &Path) -> Res<()> {
    if source::kind(bytes)? != Kind::Mj2 {
        return usage("--frames is for MJ2 and JPX files");
    }
    if o.frame.is_some() || o.output.is_some() {
        return usage("--frames writes every frame: give neither --frame nor -o");
    }
    let format = o.format.unwrap_or(Format::Png);
    let movie = source::mj2_track(bytes, o.track)?;
    create_dir(dir)?;
    let stem = input
        .file_stem()
        .map_or_else(|| "frame".into(), |s| s.to_string_lossy());
    let digits = movie.frames.len().max(1).to_string().len().max(5);
    let top_first = movie.top_stored_first();
    for (i, frame) in movie.frames.iter().enumerate() {
        let (codestream, second) = field(o, frame.codestream, frame.second_field)?;
        let second = second.map(|s| (s, top_first));
        let channels = decode_one(o, codestream, second, Some(&movie.info), format)?;
        let path = dir.join(format!("{stem}_{i:0digits$}.{}", format.extension()));
        images::write(&path, format, &channels, o.depth)?;
    }
    if !o.quiet {
        println!(
            "{}: {} frames as {}",
            dir.display(),
            movie.frames.len(),
            format.extension()
        );
    }
    Ok(())
}
