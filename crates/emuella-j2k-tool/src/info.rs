// SPDX-License-Identifier: Apache-2.0
//! `emuella-j2k info`: the container, its boxes, and the codestream's main header.

use std::fmt::Write as _;
use std::path::PathBuf;

use emuella_j2k_engine::{self as engine, Jp2Info};

use crate::args::{Arg, Args};
use crate::source::{self, Kind};
use crate::{Res, read_file, usage};

pub const HELP: &str = "\
Describe JPEG 2000 and HTJ2K codestreams and files.

Usage: emuella-j2k info <file>... [options]

Shows the container (codestream, JP2, JPH, JPX or MJ2) and its boxes, the colour space,
palette and channel definitions, JPX codestreams and MJ2 frames, then the codestream's image
and tile sizes, components, decomposition levels, quality layers, progression order,
code-block size and style (Part 1, HT or HTMIX), quantization and main header markers.

Options:
      --codestream <n>  JPX: describe this codestream (default 0)
      --frame <n>       MJ2: describe this frame's codestream (default 0)
  -h, --help            Show this text
";

pub fn run(items: Vec<String>) -> Res<()> {
    let mut a = Args::new(items);
    let mut files: Vec<PathBuf> = Vec::new();
    let (mut codestream, mut frame) = (None, None);
    while let Some(arg) = a.next_arg()? {
        match arg {
            Arg::Positional(p) => files.push(p.into()),
            Arg::Flag(f) => match f.as_str() {
                "-h" | "--help" => {
                    print!("{HELP}");
                    return Ok(());
                }
                "--codestream" => codestream = Some(a.parse(&f)?),
                "--frame" => frame = Some(a.parse(&f)?),
                _ => return usage(format!("no option {f}")),
            },
        }
    }
    if files.is_empty() {
        return usage("no file");
    }
    for (i, file) in files.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let bytes = read_file(file)?;
        print!(
            "{}",
            describe(&file.display().to_string(), &bytes, codestream, frame)?
        );
    }
    Ok(())
}

fn line(out: &mut String, key: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "{key:<14}{value}");
}

pub fn describe(
    name: &str,
    bytes: &[u8],
    codestream: Option<usize>,
    frame: Option<usize>,
) -> Res<String> {
    let mut out = String::new();
    let kind = source::kind(bytes)?;
    line(&mut out, "file", format!("{name}, {} bytes", bytes.len()));
    match kind {
        Kind::Codestream => line(&mut out, "kind", "codestream"),
        _ => {
            let brand = source::brand(bytes);
            let mut text = kind.name().to_string();
            if let Some(b) = brand {
                let _ = write!(text, " (brand `{}`)", source::type_name(&b));
            }
            line(&mut out, "kind", text);
            let boxes: Vec<String> = source::boxes(bytes)
                .iter()
                .map(|b| format!("{} {}", source::type_name(&b.kind).trim_end(), b.len))
                .collect();
            line(&mut out, "boxes", boxes.join(", "));
        }
    }
    let selected = source::select(bytes, codestream, frame, None)?;
    match kind {
        Kind::Jpx => jpx(&mut out, bytes)?,
        Kind::Mj2 => mj2(&mut out, bytes)?,
        _ => {}
    }
    if let Some(info) = &selected.info
        && kind != Kind::Jpx
    {
        jp2(&mut out, info);
    }
    match kind {
        Kind::Jpx => {
            let _ = writeln!(out, "codestream {}:", codestream.unwrap_or(0));
            if let Some(info) = &selected.info {
                jp2(&mut out, info);
            }
        }
        Kind::Mj2 => {
            let _ = writeln!(out, "frame {}:", frame.unwrap_or(0));
        }
        _ => {}
    }
    main_header(&mut out, &selected.codestream)?;
    Ok(out)
}

/// An ICC profile's version, class, colour space, model and description.
fn icc_summary(bytes: Option<&[u8]>) -> String {
    let Some(bytes) = bytes else {
        return "ICC profile".into();
    };
    match engine::icc::IccProfile::parse(bytes) {
        Ok(p) => {
            let text = |s: [u8; 4]| String::from_utf8_lossy(&s).trim_end().to_string();
            let space = match p.color_space {
                engine::icc::IccColorSpace::Other { signature, .. } => text(signature),
                s => format!("{s:?}"),
            };
            let model = if p.tag(b"A2B0").is_some() || p.tag(b"A2B1").is_some() {
                "lookup tables"
            } else if p.is_matrix_shaper() {
                "matrix and curves"
            } else {
                "no device model"
            };
            let mut s = format!(
                "ICC profile v{}.{}, {} {space}, {model}, {} bytes",
                p.version.0,
                p.version.1,
                text(p.class),
                bytes.len()
            );
            if let Some(d) = p.description().filter(|d| !d.is_empty()) {
                s.push_str(&format!(" (\"{d}\")"));
            }
            s
        }
        Err(e) => format!("ICC profile, unreadable: {e}"),
    }
}

fn jp2(out: &mut String, info: &Jp2Info) {
    if !info.header_boxes.is_empty() {
        line(out, "header boxes", info.header_boxes.join(", "));
    }
    let colour = match (info.color_space, info.icc) {
        (Some(cs), _) => format!(
            "{} (enumerated {cs})",
            engine::color_space_name(cs).unwrap_or("unknown")
        ),
        (None, true) => icc_summary(info.icc_profile.as_deref()),
        (None, false) => "not stated".to_string(),
    };
    line(out, "colour", colour);
    if let Some(p) = &info.palette {
        let columns: Vec<String> = p
            .columns
            .iter()
            .map(|&(bits, signed)| format!("{}{bits}", if signed { "s" } else { "u" }))
            .collect();
        line(
            out,
            "palette",
            format!(
                "{} entries, columns {}",
                p.entries.first().map_or(0, Vec::len),
                columns.join(" ")
            ),
        );
    }
    if !info.component_mapping.is_empty() {
        let m: Vec<String> = info
            .component_mapping
            .iter()
            .map(|&(c, how, column)| {
                if how == 1 {
                    format!("{c}->palette[{column}]")
                } else {
                    format!("{c}")
                }
            })
            .collect();
        line(out, "mapping", m.join(", "));
    }
    if !info.channel_definitions.is_empty() {
        let d: Vec<String> = info
            .channel_definitions
            .iter()
            .map(|&(channel, kind, assoc)| {
                let kind = match kind {
                    0 => "colour".to_string(),
                    1 => "opacity".to_string(),
                    2 => "premultiplied opacity".to_string(),
                    0xffff => "unspecified".to_string(),
                    k => format!("type {k}"),
                };
                let assoc = match assoc {
                    0 => "whole image".to_string(),
                    0xffff => "none".to_string(),
                    n => format!("colour {n}"),
                };
                format!("{channel}: {kind} ({assoc})")
            })
            .collect();
        line(out, "channels", d.join(", "));
    }
}

fn jpx(out: &mut String, bytes: &[u8]) -> Res<()> {
    let file = engine::jpx(bytes)?;
    let compatible: Vec<String> = file.compatible.iter().map(source::type_name).collect();
    line(out, "compatible", compatible.join(", "));
    if !file.requirements.is_empty() {
        let r: Vec<String> = file.requirements.iter().map(u16::to_string).collect();
        line(out, "requirements", format!("features {}", r.join(", ")));
    }
    line(out, "codestreams", file.codestreams.len());
    for (i, cs) in file.codestreams.iter().enumerate() {
        let summary = match engine::parse(&cs.bytes) {
            Ok(c) => {
                let h = &c.header;
                format!(
                    "{}x{}, {} components",
                    h.x1 - h.x0,
                    h.y1 - h.y0,
                    h.components.len()
                )
            }
            Err(e) => format!("unreadable: {e}"),
        };
        let colour = cs
            .info
            .color_space
            .map(|s| engine::color_space_name(s).unwrap_or("unknown"))
            .unwrap_or(if cs.info.icc { "ICC" } else { "-" });
        line(
            out,
            &format!("  {i}"),
            format!("{} bytes, {summary}, {colour}", cs.bytes.len()),
        );
    }
    match engine::jpx_scene(bytes) {
        Ok(scene) => {
            line(out, "layers", scene.layers.len());
            let text = match &scene.composition {
                Some(c) => format!(
                    "{}x{}, {} instructions, {} frames{}{}",
                    c.width,
                    c.height,
                    scene.steps.len(),
                    scene.frames.len(),
                    if scene.endless.is_some() {
                        " (the last repeating without end)"
                    } else {
                        ""
                    },
                    loops(c.loops)
                ),
                None => "none: the first layer shows".into(),
            };
            line(out, "composition", text);
        }
        Err(e) => line(out, "composition", format!("unreadable: {e}")),
    }
    Ok(())
}

/// GREPT (`copt`): how many more times the whole sequence is shown after the first.
fn loops(n: u8) -> String {
    match n {
        0 => String::new(),
        255 => ", looping without end".into(),
        1 => ", shown twice".into(),
        n => format!(", shown {} times", u32::from(n) + 1),
    }
}

/// Most instructions and frames `jpx info` lists one by one.
const LISTED: usize = 64;

/// A JPX file's compositing layers, composition instructions and frames, for `jpx info`.
pub fn composition(bytes: &[u8]) -> Res<String> {
    let scene = engine::jpx_scene(bytes)?;
    let mut out = String::new();
    let out = &mut out;
    line(out, "layers", scene.layers.len());
    for (i, l) in scene.layers.iter().enumerate() {
        let size = match scene.layer_size(i) {
            Ok((w, h)) => format!("{w}x{h}"),
            Err(e) => format!("size unreadable ({e})"),
        };
        let streams: Vec<String> = l
            .codestreams
            .iter()
            .map(|r| {
                if l.registered {
                    format!(
                        "{} (sampling {}x{}, offset {},{})",
                        r.codestream, r.xr, r.yr, r.xo, r.yo
                    )
                } else {
                    r.codestream.to_string()
                }
            })
            .collect();
        let grid = if l.registered {
            format!(" on a {}x{} grid", l.grid.0, l.grid.1)
        } else {
            String::new()
        };
        let colour = match l.colour() {
            engine::LayerColour::Enumerated(s) => {
                engine::color_space_name(s).unwrap_or("unknown").to_string()
            }
            engine::LayerColour::Icc => "ICC".into(),
            engine::LayerColour::Parameterized(p) => format!(
                "H.273 primaries {}, transfer {}, matrix {}{}",
                p.primaries,
                p.transfer,
                p.matrix,
                if p.full_range { ", full range" } else { "" }
            ),
            engine::LayerColour::Unknown => "-".into(),
        };
        let formats: Vec<String> = l
            .pixel_formats
            .iter()
            .filter_map(|(c, f)| match f {
                engine::PixelFormat::Fixed { fraction_bits } => Some(format!(
                    "channel {c} fixed point ({fraction_bits} fractional bits)"
                )),
                engine::PixelFormat::Float { mantissa_bits } => Some(format!(
                    "channel {c} floating point ({mantissa_bits} mantissa bits)"
                )),
                engine::PixelFormat::Mantissa => Some(format!("channel {c} mantissa")),
                engine::PixelFormat::Exponent => Some(format!("channel {c} exponent")),
                engine::PixelFormat::Integer => None,
            })
            .collect();
        let formats = if formats.is_empty() {
            String::new()
        } else {
            format!(", {}", formats.join(", "))
        };
        let opacity = match &l.opacity {
            None if l.channel_definitions.iter().any(|d| matches!(d.1, 1 | 2)) => {
                ", opacity by cdef".to_string()
            }
            None => String::new(),
            Some(engine::Opacity::Last) => ", opacity (last channel)".into(),
            Some(engine::Opacity::LastPremultiplied) => {
                ", premultiplied opacity (last channel)".into()
            }
            Some(engine::Opacity::ChromaKey(k)) => format!(", chroma key {k:?}"),
        };
        line(
            out,
            &format!("  {i}"),
            format!(
                "{size}, codestreams {}{grid}, {colour}{opacity}{formats}",
                streams.join(", ")
            ),
        );
    }
    let Some(c) = &scene.composition else {
        line(out, "composition", "none: the first layer shows");
        return Ok(std::mem::take(out));
    };
    line(
        out,
        "composition",
        format!("{}x{}{}", c.width, c.height, loops(c.loops)),
    );
    for (n, set) in c.sets.iter().enumerate() {
        line(
            out,
            &format!("  set {n}"),
            format!(
                "repeat {}, tick {} ms, {} instructions",
                if set.repeat == engine::InstructionSet::FOREVER {
                    "without end".to_string()
                } else {
                    set.repeat.to_string()
                },
                set.tick,
                set.instructions.len()
            ),
        );
    }
    line(
        out,
        "instructions",
        format!(
            "{} carried out{}",
            scene.steps.len(),
            if scene.truncated {
                format!(", cut at {}", engine::MAX_STEPS)
            } else {
                String::new()
            }
        ),
    );
    for (k, step) in scene.steps.iter().enumerate().take(LISTED) {
        let i = &c.sets[step.set].instructions[step.instruction];
        let mut text = format!("layer {}", step.layer);
        if let Some((x, y)) = i.offset {
            let _ = write!(text, ", at {x},{y}");
        }
        if let Some((x, y, w, h)) = i.crop {
            let _ = write!(text, ", crop {w}x{h} at {x},{y}");
        }
        if let Some(r) = i.rotation {
            let _ = write!(
                text,
                ", turned {}° clockwise{}",
                90 * u32::from(r.quarter_turns),
                if r.flip { " and flipped" } else { "" }
            );
        }
        if let Some((w, h)) = i.size {
            let _ = write!(text, ", scaled to {w}x{h}");
        }
        if let Some(l) = i.life {
            let _ = write!(
                text,
                ", life {}{}{}",
                if l.ticks == engine::Life::FOREVER {
                    "without end".to_string()
                } else {
                    format!("{} ticks", l.ticks)
                },
                if l.persist { ", persists" } else { "" },
                if l.next_use > 0 {
                    format!(", layer used again {} on", l.next_use)
                } else {
                    String::new()
                }
            );
        }
        line(out, &format!("  {k}"), text);
    }
    if scene.steps.len() > LISTED {
        line(out, "  ...", format!("{} more", scene.steps.len() - LISTED));
    }
    line(out, "frames", scene.frames.len());
    for (n, f) in scene.frames.iter().enumerate().take(LISTED) {
        let time = f
            .duration_ms
            .map_or_else(|| "without end".to_string(), |d| format!("{d} ms"));
        line(
            out,
            &format!("  {n}"),
            format!("instructions {}..{}, {time}", f.steps.start, f.steps.end),
        );
    }
    if scene.frames.len() > LISTED {
        line(
            out,
            "  ...",
            format!("{} more", scene.frames.len() - LISTED),
        );
    }
    if let Some(r) = &scene.endless {
        line(
            out,
            "endless",
            format!("frames {}..{} repeat without end", r.start, r.end),
        );
    }
    for (e, x) in scene.extensions.iter().enumerate() {
        line(
            out,
            &format!("extension {e}"),
            format!(
                "{} codestream and {} layer headers, {} times; {} threads{}",
                x.codestream_headers,
                x.layers,
                x.repeat,
                x.threads.len(),
                x.life_start_ms
                    .map_or_else(String::new, |s| format!(" from {s} ms"))
            ),
        );
        for (t, th) in x.threads.iter().enumerate() {
            line(
                out,
                &format!("  thread {t}"),
                format!(
                    "layers {}, {} frames",
                    match (th.layers.first(), th.layers.last()) {
                        (Some(a), Some(b)) => format!("{a}..={b} ({})", th.layers.len()),
                        _ => "none".into(),
                    },
                    th.frames.len()
                ),
            );
        }
    }
    Ok(std::mem::take(out))
}

fn mj2(out: &mut String, bytes: &[u8]) -> Res<()> {
    let movie = engine::mj2_frames(bytes)?;
    line(out, "track", format!("{}x{}", movie.width, movie.height));
    line(out, "frames", movie.frames.len());
    let ts = movie.timescale.max(1);
    let total: u64 = movie.frames.iter().map(|f| u64::from(f.duration)).sum();
    let first = movie.frames.first().map_or(0, |f| f.duration);
    let rate = if movie.frames.iter().all(|f| f.duration == first) && first > 0 {
        format!("{:.3} frames a second", f64::from(ts) / f64::from(first))
    } else {
        "variable".to_string()
    };
    line(
        out,
        "timing",
        format!(
            "timescale {ts}, {rate}, {:.3} s in all",
            total as f64 / f64::from(ts)
        ),
    );
    let fields = movie
        .frames
        .iter()
        .filter(|f| f.second_field.is_some())
        .count();
    if fields > 0 {
        line(out, "fields", format!("{fields} frames hold two fields"));
    }
    let tracks = engine::mj2_tracks(bytes)?;
    if tracks.tracks.len() > 1 {
        for t in &tracks.tracks {
            line(out, &format!("track {}", t.index), track_summary(t));
        }
    }
    Ok(())
}

/// One line on a movie's track: what it holds, its format and timing.
pub fn track_summary(t: &engine::Mj2Track) -> String {
    let codec = source::type_name(&t.codec);
    let codec = codec.trim_end();
    let seconds = t.duration as f64 / f64::from(t.timescale.max(1));
    let mut s = match t.kind {
        engine::Mj2TrackKind::Video => {
            let mut s = format!("video `{codec}`, {}x{}", t.width, t.height);
            match t.fields {
                Some(f) if f.count == 2 => {
                    let _ = write!(
                        s,
                        ", interlaced (fiel 2, order {}: {} stored first)",
                        f.order,
                        if f.top_stored_first() {
                            "top"
                        } else {
                            "bottom"
                        }
                    );
                }
                Some(f) => {
                    let _ = write!(s, ", fiel {} order {}", f.count, f.order);
                }
                None => {}
            }
            let _ = write!(s, ", {} frames", t.samples);
            s
        }
        engine::Mj2TrackKind::Audio => format!(
            "audio `{codec}`, {} channels, {} bits, {} Hz, {} samples",
            t.channels, t.sample_bits, t.sample_rate, t.samples
        ),
        engine::Mj2TrackKind::Other => format!(
            "handler `{}`, `{codec}`, {} samples",
            source::type_name(&t.handler).trim_end(),
            t.samples
        ),
    };
    let _ = write!(
        s,
        ", timescale {}, {seconds:.3} s, id {}",
        t.timescale, t.id
    );
    if let Some(l) = &t.language {
        let _ = write!(s, ", language {l}");
    }
    if !t.edits.is_empty() {
        let edits: Vec<String> = t
            .edits
            .iter()
            .take(4)
            .map(|e| format!("{}@{}", e.duration, e.media_time))
            .collect();
        let _ = write!(
            s,
            ", edits {}{}",
            edits.join(" "),
            if t.edits.len() > 4 { " ..." } else { "" }
        );
    }
    s
}

fn marker_name(m: u16) -> String {
    match m {
        0xff4f => "SOC",
        0xff50 => "CAP",
        0xff51 => "SIZ",
        0xff52 => "COD",
        0xff53 => "COC",
        0xff55 => "TLM",
        0xff57 => "PLM",
        0xff58 => "PLT",
        0xff59 => "CPF",
        0xff5c => "QCD",
        0xff5d => "QCC",
        0xff5e => "RGN",
        0xff5f => "POC",
        0xff60 => "PPM",
        0xff61 => "PPT",
        0xff63 => "CRG",
        0xff64 => "COM",
        0xff72 => "DFS",
        0xff73 => "ADS",
        0xff74 => "MCT",
        0xff75 => "MCC",
        0xff76 => "NLT",
        0xff77 => "MCO",
        0xff78 => "CBD",
        0xff79 => "ATK",
        0xff90 => "SOT",
        0xff93 => "SOD",
        0xffd9 => "EOC",
        _ => return format!("{m:04X}"),
    }
    .to_string()
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// SPcod or SPcoc, from its first byte.
struct Style {
    levels: u8,
    code_block: (u32, u32),
    style: u8,
    transform: u8,
    precincts: Vec<u8>,
}

fn style(seg: &[u8], at: usize, user_precincts: bool) -> Option<Style> {
    let levels = *seg.get(at)?;
    let n = if levels & 0x80 != 0 {
        0
    } else {
        usize::from(levels) + 1
    };
    Some(Style {
        levels,
        code_block: (
            1 << (u32::from(*seg.get(at + 1)?) + 2),
            1 << (u32::from(*seg.get(at + 2)?) + 2),
        ),
        style: *seg.get(at + 3)?,
        transform: *seg.get(at + 4)?,
        precincts: if user_precincts {
            seg.get(at + 5..at + 5 + n).unwrap_or_default().to_vec()
        } else {
            Vec::new()
        },
    })
}

fn describe_style(s: &Style) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    v.push((
        "levels",
        if s.levels & 0x80 != 0 {
            format!("by DFS {} (Part 2)", s.levels & 0x0f)
        } else {
            s.levels.to_string()
        },
    ));
    v.push((
        "wavelet",
        match s.transform {
            0 => "9-7 irreversible".to_string(),
            1 => "5-3 reversible".to_string(),
            k => format!("ATK {k} (Part 2)"),
        },
    ));
    let coder = match s.style & 0xc0 {
        0x40 => "HT",
        0xc0 => "HTMIX (HT and Part 1)",
        _ => "Part 1",
    };
    let mut flags = Vec::new();
    for (bit, name) in [
        (0x01, "bypass"),
        (0x02, "reset"),
        (0x04, "restart"),
        (0x08, "causal"),
        (0x10, "erterm"),
        (0x20, "segmark"),
    ] {
        if s.style & bit != 0 {
            flags.push(name);
        }
    }
    let mut cb = format!("{}x{}, {coder}", s.code_block.0, s.code_block.1);
    if !flags.is_empty() {
        let _ = write!(cb, ", {}", flags.join(" "));
    }
    v.push(("code-blocks", cb));
    if !s.precincts.is_empty() {
        let p: Vec<String> = s
            .precincts
            .iter()
            .map(|&b| format!("{}x{}", 1_u32 << (b & 15), 1_u32 << (b >> 4)))
            .collect();
        v.push(("precincts", p.join(" ")));
    }
    v
}

fn main_header(out: &mut String, cs: &[u8]) -> Res<()> {
    let parsed = engine::parse(cs)?;
    let h = &parsed.header;
    let mut markers: Vec<String> = Vec::new();
    let mut lines: Vec<(String, String)> = Vec::new();
    let mut rsiz = 0;
    let mut comments = Vec::new();
    let mut at = 2;
    while let Some(m) = u16_at(cs, at) {
        if m == 0xff90 {
            break;
        }
        let Some(len) = u16_at(cs, at + 2).map(usize::from) else {
            break;
        };
        let seg = cs.get(at + 4..at + 2 + len).unwrap_or_default();
        let name = marker_name(m);
        if !markers.contains(&name) {
            markers.push(name);
        }
        match m {
            0xff51 => rsiz = u16_at(seg, 0).unwrap_or(0),
            0xff52 => {
                let scod = seg.first().copied().unwrap_or(0);
                let order = match seg.get(1) {
                    Some(0) => "LRCP",
                    Some(1) => "RLCP",
                    Some(2) => "RPCL",
                    Some(3) => "PCRL",
                    Some(4) => "CPRL",
                    _ => "unknown",
                };
                lines.push(("progression".into(), order.into()));
                lines.push(("layers".into(), u16_at(seg, 2).unwrap_or(0).to_string()));
                let mct = match seg.get(4) {
                    Some(0) => "none",
                    Some(1) => "on the first three components",
                    Some(2) => "array-based (Part 2)",
                    _ => "unknown",
                };
                lines.push(("colour xform".into(), mct.into()));
                if let Some(s) = style(seg, 5, scod & 1 != 0) {
                    for (k, v) in describe_style(&s) {
                        lines.push((k.into(), v));
                    }
                }
                let mut packets = Vec::new();
                if scod & 2 != 0 {
                    packets.push("SOP");
                }
                if scod & 4 != 0 {
                    packets.push("EPH");
                }
                if !packets.is_empty() {
                    lines.push(("packets".into(), packets.join(" ")));
                }
            }
            0xff53 => {
                let wide = h.components.len() > 256;
                let (c, at) = if wide {
                    (u16_at(seg, 0).unwrap_or(0), 2)
                } else {
                    (u16::from(seg.first().copied().unwrap_or(0)), 1)
                };
                let scoc = seg.get(at).copied().unwrap_or(0);
                if let Some(s) = style(seg, at + 1, scoc & 1 != 0) {
                    let d: Vec<String> = describe_style(&s)
                        .into_iter()
                        .map(|(k, v)| format!("{k} {v}"))
                        .collect();
                    lines.push((format!("component {c}"), d.join("; ")));
                }
            }
            0xff5c => {
                let s = seg.first().copied().unwrap_or(0);
                let kind = match s & 0x1f {
                    0 => "none (reversible)",
                    1 => "scalar derived",
                    2 => "scalar expounded",
                    _ => "unknown",
                };
                lines.push((
                    "quantization".into(),
                    format!("{kind}, {} guard bits", s >> 5),
                ));
            }
            0xff5e => lines.push(("ROI".into(), "max-shift region (RGN)".into())),
            0xff5f => lines.push((
                "POC".into(),
                format!("{} progression changes", seg.len() / 7),
            )),
            0xff64 => {
                if u16_at(seg, 0) == Some(1) {
                    comments.push(String::from_utf8_lossy(&seg[2..]).into_owned());
                } else {
                    comments.push(format!(
                        "({} bytes of binary data)",
                        seg.len().saturating_sub(2)
                    ));
                }
            }
            _ => {}
        }
        at += 2 + len;
    }
    // The tile-parts, by their SOT markers.
    let mut tile_parts = 0_u32;
    let mut tile_markers: Vec<String> = Vec::new();
    while u16_at(cs, at) == Some(0xff90) {
        let psot = u32_at(cs, at + 6).unwrap_or(0) as usize;
        tile_parts += 1;
        let mut m_at = at + 12;
        while let Some(m) = u16_at(cs, m_at) {
            if m == 0xff93 {
                break;
            }
            let name = marker_name(m);
            if !tile_markers.contains(&name) {
                tile_markers.push(name);
            }
            let Some(len) = u16_at(cs, m_at + 2) else {
                break;
            };
            m_at += 2 + usize::from(len);
        }
        if psot == 0 {
            at = cs.len();
            break;
        }
        at += psot;
    }
    let ended = u16_at(cs, at) == Some(0xffd9);

    let mut profile = Vec::new();
    profile.push(if rsiz & 0x4000 != 0 {
        "HTJ2K (Part 15)"
    } else {
        "Part 1"
    });
    if rsiz & 0x8000 != 0 {
        profile.push("Part 2 extensions");
    }
    match rsiz & 0x3fff {
        0 => {}
        1 => profile.push("profile 0"),
        2 => profile.push("profile 1"),
        3 => profile.push("digital cinema 2K"),
        4 => profile.push("digital cinema 4K"),
        _ => {}
    }
    let pixels = u64::from(h.x1 - h.x0) * u64::from(h.y1 - h.y0);
    line(
        out,
        "codestream",
        format!(
            "{} (Rsiz {rsiz:#06x}), {} bytes, {:.3} bits per pixel",
            profile.join(", "),
            cs.len(),
            cs.len() as f64 * 8.0 / pixels.max(1) as f64
        ),
    );
    line(
        out,
        "image",
        format!(
            "{}x{} at ({}, {}) on the reference grid",
            h.x1 - h.x0,
            h.y1 - h.y0,
            h.x0,
            h.y0
        ),
    );
    let comps: Vec<String> = h
        .components
        .iter()
        .map(|c| {
            let mut s = format!(
                "{}-bit {}",
                c.precision,
                if c.signed { "signed" } else { "unsigned" }
            );
            if (c.dx, c.dy) != (1, 1) {
                let _ = write!(s, " subsampled {}x{}", c.dx, c.dy);
            }
            s
        })
        .collect();
    let all_alike = comps.windows(2).all(|w| w[0] == w[1]);
    if all_alike {
        line(out, "components", format!("{}, {}", comps.len(), comps[0]));
    } else {
        line(out, "components", comps.len());
        for (i, c) in comps.iter().enumerate() {
            line(out, &format!("  {i}"), c);
        }
    }
    line(
        out,
        "tiles",
        format!(
            "{} ({}x{} across and down), {}x{} from ({}, {}); {tile_parts} tile-parts",
            h.tile_count(),
            h.tiles_across,
            h.tiles_down,
            h.tw,
            h.th,
            h.tx0,
            h.ty0
        ),
    );
    for (k, v) in lines {
        line(out, &k, v);
    }
    for c in comments {
        line(out, "comment", c);
    }
    line(out, "main header", markers.join(" "));
    if !tile_markers.is_empty() {
        line(out, "tile headers", tile_markers.join(" "));
    }
    if !ended {
        line(out, "note", "no EOC marker where the last tile-part ends");
    }
    Ok(())
}
