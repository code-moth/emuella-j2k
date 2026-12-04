// SPDX-License-Identifier: Apache-2.0
//! `emuella-j2k encode`, and the coding options `mj2 pack` and `jpx pack` share with it.

use std::path::{Path, PathBuf};

use emuella_j2k_engine::{
    self as engine, ArrayMct, ChannelDefinitions, Cinema, EncodeComponent, EncodeParams, JpxParams,
    Kernel, PackedHeaders, Progression, ProgressionChange, Roi, TileParts,
};

use crate::args::{self, Arg, Args};
use crate::images::{self, Channel};
use crate::{Error, Res, read_file, usage, write_file};

pub const HELP: &str = "\
Encode an image as a JPEG 2000 or HTJ2K codestream, or a JP2, JPH or JPX file.

Usage: emuella-j2k encode <input>... -o <output> [options]

Inputs are PNM (PGM, PPM, PAM; binary or ASCII), PNG or PGX images; several are joined
component after component (a PGX file a component, say). Components smaller than the
largest are coded subsampled, by the whole factor that gives their size.

Output (by the output's extension, or --format):
  .j2k .j2c .jpc   a Part 1 codestream          .jhc   an HTJ2K codestream
  .jp2             a JP2 file                   .jph   a JPH file (HTJ2K)
  .jpx .jpf        a JPX file of one codestream

The default is lossless: the reversible 5-3 wavelet and every coding pass in one layer.

Options:
  -o, --output <file>        The output file
  -F, --format <fmt>         j2k, j2c, jhc, jp2, jph or jpx (default: by extension)
  -t, --threads <n>          Threads to code on (default: every core)
  -q, --quiet                Print nothing on success
  -h, --help                 Show this text
";

pub const CODING_HELP: &str = "
Wavelet and quantization:
  -I, --irreversible         The 9-7 wavelet, quantized (lossy) by --step
      --step <s>             The 9-7 quantization step as a fraction of each component's
                             range, as 0.004 or 1/256 (the default); implies --irreversible
      --levels <n>           Decomposition levels (default 5)
      --no-mct               No colour transform over the first three components
      --cinema <profile>     A digital-cinema codestream: 2k-24, 2k-48 or 4k-24 (Pillow's
                             cinema2k-24 and so on too). Three 12-bit components (a PPM
                             of maxval 4095, say), as wide or as high as 2048x1080 or
                             4096x2160; the 9-7, 32x32 blocks, the profile's precincts,
                             CPRL, tile-parts by component, TLM and the profile's size caps
                             unless given otherwise; --levels, --step, --rate (lower),
                             --no-mct and markers may change; the rest is refused

Quality layers (the wavelet stays as chosen above; a 5-3 codestream cut short is lossy):
  -r, --rate <bpp,...>       One layer a value: bits per pixel of the image up to and
                             including it, rising; `inf` for a last layer of every pass
      --psnr <dB,...>        One layer a value, by PSNR in decibels as the rate control
                             estimates it, rising; `inf` for every pass

Code-blocks:
      --ht                   HTJ2K code-blocks (implied by .jph and .jhc)
      --mixed                HTMIX: each block coded both ways and the smaller kept
                             (implies --ht)
      --codeblock <WxH>      Code-block size, powers of two from 4, at most 4096 samples
                             (default 64x64)
      --style <list>         Part 1 code-block style, comma-separated: bypass, reset,
                             restart (terminate each pass), causal, erterm (predictable
                             termination), segmark (segmentation symbols)

Packets and tiles:
  -p, --progression <order>  LRCP (default), RLCP, RPCL, PCRL or CPRL
      --poc <change>[/...]   Progression order changes, each r0,c0,l1,r1,c1,order: the
                             resolutions r0 to before r1, components c0 to before c1 and
                             layers before l1, in that order (resolution 0 the lowest)
      --precincts <WxH,...>  Precinct sizes, powers of two, lowest resolution first; the
                             last repeats for the rest
      --tiles <WxH>          Tile size (default: one tile)
      --tile-origin <x,y>    The tile grid's origin (default 0,0)
      --origin <x,y>         The image's offset on the reference grid (default 0,0)
      --tile-parts <split>   one (default), resolution (a tile-part each resolution) or
                             component (a new one wherever the component changes)
      --sop                  An SOP marker before each packet
      --eph                  An EPH marker after each packet header
      --packed-headers <at>  Packet headers packed in the main header (ppm) or in each
                             tile-part's header (ppt)
      --tlm                  A TLM marker listing every tile-part's length
      --plt                  PLT markers listing every packet's length in each tile-part
      --guard-bits <n>       Guard bits, 0 to 7 (default 2)
      --roi <x0,y0,x1,y1>[:<c,...>]  A region of interest, coded first by max-shift, over
                             the components listed (default every one); Part 1 blocks only
      --comment <text>       A COM marker holding the text

Part 2 (JPEG 2000 extensions):
      --decomposition <list> Each level's split, finest first: 1 both ways, 2 across only,
                             3 down only (one a level; sets --levels)
      --kernel <name>        An arbitrary wavelet kernel (ATK): rev53, irv53 or irv97
      --array-mct <matrix>[;<offsets>]  An array-based component transform over every
                             component: its decoding matrix, row by row, comma-separated,
                             and each component's offset (default: the level shifts)
      --sub-levels <most>[;<splits>]  Sub-level decompositions (ADS): each level's most
                             sub-levels, 1 to 3, finest first (the last for the levels
                             past it), then the splits sub-band by sub-band: 0 whole, 1 both
                             ways, 2 across only, 3 down only (default: both ways)
      --nlt <type>           A non-linear point transform of every component:
                             binary-complement (Amendment 3, signed components),
                             gamma:<E>,<S>,<T>,<A>,<B> (Tnlt 1) or
                             table:<dmin>,<dmax>:<v0>,<v1>,... (Tnlt 2, values 0 to 1 running
                             one way); the samples are mapped by the curve's inverse
      --bypass-extension <n> With --style bypass, raw passes from the (n+1)th significant
                             bit-plane, n 1 to 3, instead of the 5th (Annex P)
      --dc-offsets <o,...>   Variable DC offsets (DCO), one a component, subtracted in
                             place of the level shift (Annex B)
      --dead-zone <nz>       With --irreversible, the dead-zone adjustment, -1 to below 1,
                             of every sub-band (variable scalar quantization, Annex C)
      --tcq                  With --irreversible, trellis coded quantization (Annex D)

JP2 and JPH boxes:
      --icc <file>           An ICC profile in place of the enumerated colour space
      --capture-dpi <x[,y]>  The capture resolution, in pixels per inch
      --display-dpi <x[,y]>  The display resolution, in pixels per inch
      --xml <file>           An XML box holding the file (may repeat)
      --uuid <hex>:<file>    A UUID box: 32 hex digits, then the file it holds (may repeat)
      --color-space <name>   The enumerated colour space named (JP2, JPH and JPX): srgb,
                             grey, sycc or cmyk, or for JPX any number (default: sRGB for
                             three colours or more, else grey). The samples are written as
                             they are: sycc takes Y, Cb and Cr; with --alpha auto, one
                             component past the space's colours is straight alpha
      --alpha <kind>         What the last component is (JP2, JPH and JPX): auto (the
                             default: straight alpha of gray+alpha or RGBA, as PAM and PNG
                             give them), straight, premultiplied, or none (all colour)
";

/// The coding options, as given.
#[derive(Default)]
pub struct Coding {
    pub params: EncodeParams,
    irreversible: bool,
    lossless: bool,
    kernel: Option<String>,
    array_mct: Option<String>,
    roi: Option<String>,
    /// Whether --levels was given.
    levels: bool,
    /// Whether --step was given.
    step: bool,
    /// A digital-cinema profile.
    cinema: Option<Cinema>,
    pub threads: Option<usize>,
}

/// Takes `flag` (and its value) where it is a coding option; false where it is not one.
pub fn coding_flag(flag: &str, a: &mut Args, c: &mut Coding) -> Res<bool> {
    let p = &mut c.params;
    match flag {
        "-I" | "--irreversible" => c.irreversible = true,
        "--lossless" => c.lossless = true,
        "--step" => {
            let v = a.value(flag)?;
            p.step = fraction(flag, &v)?;
            c.irreversible = true;
            c.step = true;
        }
        "--cinema" => {
            let v = a.value(flag)?;
            let name = v.to_ascii_lowercase();
            c.cinema = Some(match name.trim_start_matches("cinema") {
                "2k-24" | "2k24" | "2k" => Cinema::Cinema2k24,
                "2k-48" | "2k48" => Cinema::Cinema2k48,
                "4k-24" | "4k24" | "4k" => Cinema::Cinema4k24,
                _ => return usage(format!("{flag}: `{v}` is not 2k-24, 2k-48 or 4k-24")),
            });
        }
        "--levels" => {
            p.levels = a.parse(flag)?;
            c.levels = true;
        }
        "--no-mct" => p.mct = false,
        "-r" | "--rate" => {
            let v = a.value(flag)?;
            p.layers = v
                .split(',')
                .map(|x| args::target(flag, x))
                .collect::<Res<_>>()?;
        }
        "--psnr" => {
            let v = a.value(flag)?;
            p.layer_psnr = v
                .split(',')
                .map(|x| args::target(flag, x))
                .collect::<Res<_>>()?;
        }
        "--ht" => p.ht = true,
        "--mixed" => {
            p.ht = true;
            p.mixed = true;
        }
        "--codeblock" => {
            let (w, h) = args::pair(flag, &a.value(flag)?)?;
            p.code_block = (exponent(flag, w)?, exponent(flag, h)?);
        }
        "--style" => {
            let mut style = 0;
            for name in a.value(flag)?.split(',') {
                style |= match name.trim() {
                    "bypass" => 0x01,
                    "reset" => 0x02,
                    "restart" => 0x04,
                    "causal" => 0x08,
                    "erterm" => 0x10,
                    "segmark" => 0x20,
                    other => return usage(format!("{flag}: no style `{other}`")),
                };
            }
            p.code_block_style = style;
        }
        "-p" | "--progression" => p.progression = progression(flag, &a.value(flag)?)?,
        "--poc" => {
            p.progression_changes = a
                .value(flag)?
                .split('/')
                .map(|change| poc(flag, change))
                .collect::<Res<_>>()?;
        }
        "--precincts" => {
            p.precincts = a
                .value(flag)?
                .split(',')
                .map(|s| {
                    let (w, h) = args::pair(flag, s)?;
                    Ok((exponent(flag, w)?, exponent(flag, h)?))
                })
                .collect::<Res<_>>()?;
        }
        "--tiles" => p.tile_size = Some(args::pair(flag, &a.value(flag)?)?),
        "--tile-origin" => p.tile_origin = args::pair(flag, &a.value(flag)?)?,
        "--origin" => (p.x0, p.y0) = args::pair(flag, &a.value(flag)?)?,
        "--tile-parts" => {
            p.tile_parts = match a.value(flag)?.as_str() {
                "one" => TileParts::One,
                "resolution" | "resolutions" => TileParts::ByResolution,
                "component" | "components" => TileParts::ByComponent,
                other => {
                    return usage(format!(
                        "{flag}: `{other}` is not one, resolution or component"
                    ));
                }
            }
        }
        "--sop" => p.sop = true,
        "--eph" => p.eph = true,
        "--packed-headers" => {
            p.packed_headers = match a.value(flag)?.to_ascii_lowercase().as_str() {
                "ppm" | "main" => PackedHeaders::Main,
                "ppt" | "tile-parts" => PackedHeaders::TileParts,
                "inline" | "none" => PackedHeaders::Inline,
                other => return usage(format!("{flag}: `{other}` is not ppm or ppt")),
            }
        }
        "--tlm" => p.tlm = true,
        "--plt" => p.plt = true,
        "--guard-bits" => p.guard_bits = a.parse(flag)?,
        "--roi" => c.roi = Some(a.value(flag)?),
        "--comment" => p.comment = Some(a.value(flag)?),
        "--decomposition" => p.decomposition = args::list(flag, &a.value(flag)?)?,
        "--kernel" => c.kernel = Some(a.value(flag)?),
        "--array-mct" => c.array_mct = Some(a.value(flag)?),
        "--sub-levels" => {
            let v = a.value(flag)?;
            let (most, splits) = match v.split_once(';') {
                Some((m, s)) => (m, args::list(flag, s)?),
                None => (v.as_str(), Vec::new()),
            };
            p.sub_levels = Some(engine::SubLevels {
                most: args::list(flag, most)?,
                splits,
            });
        }
        "--nlt" => {
            let v = a.value(flag)?.to_ascii_lowercase();
            p.nlt = match v.split_once(':') {
                Some(("gamma", params)) => {
                    let [e, s, t, a, b] = args::list::<f64>(flag, params)?[..] else {
                        return usage(format!("{flag}: gamma takes E,S,T,A,B"));
                    };
                    Some(engine::NonLinearity::Gamma { e, s, t, a, b })
                }
                Some(("table", rest)) => {
                    let Some((span, values)) = rest.split_once(':') else {
                        return usage(format!("{flag}: table takes <dmin>,<dmax>:<values>"));
                    };
                    let [dmin, dmax] = args::list::<f64>(flag, span)?[..] else {
                        return usage(format!("{flag}: table takes <dmin>,<dmax>:<values>"));
                    };
                    Some(engine::NonLinearity::Lut {
                        dmin,
                        dmax,
                        values: args::list(flag, values)?,
                    })
                }
                _ => match v.as_str() {
                    "binary-complement" | "complement" | "3" => {
                        Some(engine::NonLinearity::BinaryComplement)
                    }
                    "none" | "0" => None,
                    other => {
                        return usage(format!(
                            "{flag}: `{other}` is not binary-complement, gamma:... or table:..."
                        ));
                    }
                },
            }
        }
        "--bypass-extension" => p.bypass_extension = a.parse(flag)?,
        "--dc-offsets" => p.dc_offsets = args::list(flag, &a.value(flag)?)?,
        "--dead-zone" => p.dead_zone = a.parse(flag)?,
        "--tcq" => p.tcq = true,
        "--icc" => p.jp2_boxes.icc_profile = Some(read_file(&a.path(flag)?)?),
        "--capture-dpi" => p.jp2_boxes.capture_resolution = Some(dpi(flag, &a.value(flag)?)?),
        "--display-dpi" => p.jp2_boxes.display_resolution = Some(dpi(flag, &a.value(flag)?)?),
        "--xml" => {
            let path = a.path(flag)?;
            let text = String::from_utf8(read_file(&path)?).map_err(|_| {
                Error::Usage(format!("{flag}: {} is not UTF-8 text", path.display()))
            })?;
            p.jp2_boxes.xml.push(text);
        }
        "--uuid" => {
            let v = a.value(flag)?;
            let (hex, file) = v
                .split_once(':')
                .ok_or_else(|| Error::Usage(format!("{flag}: expected <hex>:<file>")))?;
            let id = uuid(flag, hex)?;
            p.jp2_boxes.uuid.push((id, read_file(Path::new(file))?));
        }
        "--color-space" | "--colour-space" => {
            let v = a.value(flag)?;
            p.jp2_boxes.color_space = Some(match v.to_ascii_lowercase().as_str() {
                "srgb" | "rgb" => 16,
                "grey" | "gray" | "greyscale" | "grayscale" => 17,
                "sycc" | "ycc" | "ycbcr" => 18,
                "cmyk" => 12,
                other => other.parse().map_err(|_| {
                    Error::Usage(format!(
                        "{flag}: `{v}` is not srgb, grey, sycc, cmyk or a number"
                    ))
                })?,
            });
        }
        "--alpha" => {
            p.jp2_boxes.channels = match a.value(flag)?.to_ascii_lowercase().as_str() {
                "auto" => ChannelDefinitions::Auto,
                "straight" | "on" => ChannelDefinitions::Opacity,
                "premultiplied" => ChannelDefinitions::PremultipliedOpacity,
                "none" | "off" => ChannelDefinitions::None,
                other => {
                    return usage(format!(
                        "{flag}: `{other}` is not auto, straight, premultiplied or none"
                    ));
                }
            }
        }
        "-t" | "--threads" => c.threads = Some(a.parse::<usize>(flag)?.max(1)),
        _ => return Ok(false),
    }
    Ok(true)
}

/// The parameters for `channels`, with the options' checks that need the image.
pub fn params_for(c: &Coding, channels: &[Channel]) -> Res<(EncodeParams, Vec<(u32, u32)>)> {
    let mut p = c.params.clone();
    if c.lossless && c.irreversible {
        return usage("--lossless and --irreversible (or --step) together");
    }
    // The array transform is irreversible, so it brings the 9-7 unless --lossless refuses it.
    p.reversible = !c.irreversible && !(c.array_mct.is_some() && !c.lossless);
    if let Some(name) = &c.kernel {
        let kernel = match name.as_str() {
            "rev53" => Kernel::reversible_53(),
            "irv53" => Kernel::irreversible_53(),
            "irv97" => Kernel::irreversible_97(),
            other => return usage(format!("--kernel: no kernel `{other}`")),
        };
        if kernel.reversible != p.reversible {
            if c.lossless || c.irreversible {
                return usage(format!(
                    "--kernel {name} is {}, unlike the wavelet asked",
                    if kernel.reversible {
                        "reversible"
                    } else {
                        "irreversible"
                    }
                ));
            }
            p.reversible = kernel.reversible;
        }
        p.kernel = Some(kernel);
    }
    if !c.levels && !p.decomposition.is_empty() {
        p.levels = p.decomposition.len() as u8;
    }
    if let Some(cinema) = c.cinema {
        // The profile's settings where none were given; what conflicts, the encoder refuses.
        if c.lossless {
            return usage("--cinema takes the 9-7 wavelet: not --lossless");
        }
        let base = EncodeParams::cinema(0, 0, cinema);
        let default = EncodeParams::default();
        p.reversible = false;
        if !c.step {
            p.step = base.step;
        }
        if !c.levels {
            p.levels = base.levels;
        }
        if p.code_block == default.code_block {
            p.code_block = base.code_block;
        }
        if p.precincts.is_empty() {
            p.precincts = base.precincts;
        }
        if p.progression == default.progression {
            p.progression = base.progression;
        }
        if p.tile_parts == TileParts::One {
            p.tile_parts = TileParts::ByComponent;
        }
        p.tlm = true;
        p.cinema = Some(cinema);
    }
    p.threads = c.threads.unwrap_or_else(args::default_threads);
    // The image's size is the largest component's; the others are subsampled.
    let width = channels.iter().map(|ch| ch.width).max().unwrap_or(0);
    let height = channels.iter().map(|ch| ch.height).max().unwrap_or(0);
    let x1 = p.x0.checked_add(width);
    let y1 = p.y0.checked_add(height);
    let (Some(x1), Some(y1)) = (x1, y1) else {
        return usage("the image does not fit the reference grid at that origin");
    };
    p.width = width;
    p.height = height;
    let mut sampling = Vec::with_capacity(channels.len());
    for (i, ch) in channels.iter().enumerate() {
        let dx = factor(p.x0, x1, ch.width)
            .ok_or_else(|| Error::Usage(subsampling_error(i, ch, width, height)))?;
        let dy = factor(p.y0, y1, ch.height)
            .ok_or_else(|| Error::Usage(subsampling_error(i, ch, width, height)))?;
        sampling.push((dx, dy));
    }
    if let Some(text) = &c.array_mct {
        p.array_mct = Some(array_mct(text, channels)?);
    }
    if let Some(text) = &c.roi {
        let (rect, comps) = match text.split_once(':') {
            Some((r, cs)) => (r, args::list("--roi", cs)?),
            None => (text.as_str(), Vec::new()),
        };
        let (x0, y0, x1, y1) = args::rect("--roi", rect)?;
        p.roi = Some(Roi {
            x0,
            y0,
            x1,
            y1,
            components: comps,
        });
    }
    Ok((p, sampling))
}

fn subsampling_error(i: usize, ch: &Channel, width: u32, height: u32) -> String {
    format!(
        "component {i} is {}x{}, not a whole subsampling of the image's {width}x{height}",
        ch.width, ch.height
    )
}

/// The subsampling that gives `n` samples over `a..b` of the reference grid.
fn factor(a: u32, b: u32, n: u32) -> Option<u32> {
    (1..=255).find(|&d| b.div_ceil(d) - a.div_ceil(d) == n)
}

/// Encodes `channels` as a codestream (or a JP2 or JPH file where `params.jp2`).
pub fn encode_channels(
    channels: &[Channel],
    params: &EncodeParams,
    sampling: &[(u32, u32)],
) -> Res<Vec<u8>> {
    let components: Vec<EncodeComponent<'_>> = channels
        .iter()
        .zip(sampling)
        .map(|(ch, &(dx, dy))| EncodeComponent {
            samples: &ch.data,
            precision: ch.precision,
            signed: ch.signed,
            dx,
            dy,
        })
        .collect();
    Ok(engine::encode(&components, params)?)
}

/// Reads every input image and joins their components.
pub fn read_images(inputs: &[PathBuf]) -> Res<Vec<Channel>> {
    let mut channels = Vec::new();
    for input in inputs {
        channels.extend(images::read(input, &read_file(input)?)?);
    }
    Ok(channels)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Out {
    Codestream,
    Jp2,
    Jpx,
}

pub fn run(items: Vec<String>) -> Res<()> {
    let mut a = Args::new(items);
    let mut c = Coding::default();
    let mut inputs = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut format: Option<String> = None;
    let mut quiet = false;
    while let Some(arg) = a.next_arg()? {
        let flag = match arg {
            Arg::Positional(p) => {
                inputs.push(PathBuf::from(p));
                continue;
            }
            Arg::Flag(f) => f,
        };
        if coding_flag(&flag, &mut a, &mut c)? {
            continue;
        }
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{HELP}{CODING_HELP}");
                return Ok(());
            }
            "-o" | "--output" => output = Some(a.path(&flag)?),
            "-F" | "--format" => format = Some(a.value(&flag)?.to_ascii_lowercase()),
            "-q" | "--quiet" => quiet = true,
            _ => return usage(format!("no option {flag}")),
        }
    }
    if inputs.is_empty() {
        return usage("no input");
    }
    let Some(output) = output else {
        return usage("no output: give -o <file>");
    };
    let format = format.or_else(|| {
        output
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
    });
    let out = match format.as_deref() {
        Some("j2k" | "j2c" | "jpc") => Out::Codestream,
        Some("jhc") => {
            c.params.ht = true;
            Out::Codestream
        }
        Some("jp2") => {
            if c.params.ht {
                return usage("HTJ2K goes in a JPH file: write .jph, or leave out --ht");
            }
            Out::Jp2
        }
        Some("jph") => {
            c.params.ht = true;
            Out::Jp2
        }
        Some("jpx" | "jpf") => Out::Jpx,
        Some(other) => return usage(format!("cannot write `{other}`: give --format")),
        None => return usage("cannot tell the output format: give --format"),
    };
    c.params.jp2 = out == Out::Jp2;
    let channels = read_images(&inputs)?;
    let (mut params, sampling) = params_for(&c, &channels)?;
    // A JPX file's channel definitions are its compositing layer's, not the codestream's.
    let layer_channels = std::mem::take(&mut params.jp2_boxes.channels);
    let layer_space = params.jp2_boxes.color_space;
    if out == Out::Jpx {
        params.jp2_boxes.color_space = None;
    } else {
        params.jp2_boxes.channels = layer_channels.clone();
    }
    let coded = encode_channels(&channels, &params, &sampling)?;
    let bytes = match out {
        Out::Jpx => {
            let layer = engine::JpxLayerParams {
                channel_definitions: match layer_space {
                    Some(space) => layer_channels.definitions_in(channels.len(), space)?,
                    None => layer_channels.definitions(channels.len())?,
                },
                ..Default::default()
            };
            let jpx = JpxParams {
                color_spaces: layer_space.into_iter().collect(),
                layers: vec![layer],
                ..Default::default()
            };
            engine::jpx_file(&[&coded], &jpx)?
        }
        _ => coded,
    };
    write_file(&output, &bytes)?;
    if !quiet {
        let pixels = u64::from(params.width) * u64::from(params.height);
        println!(
            "{}: {} bytes, {}x{}, {} components, {:.3} bits per pixel ({:.2}:1)",
            output.display(),
            bytes.len(),
            params.width,
            params.height,
            channels.len(),
            bytes.len() as f64 * 8.0 / pixels as f64,
            channels
                .iter()
                .map(|ch| (u64::from(ch.width) * u64::from(ch.height)) as f64
                    * f64::from(ch.precision))
                .sum::<f64>()
                / 8.0
                / bytes.len() as f64
        );
    }
    Ok(())
}

fn fraction(flag: &str, v: &str) -> Res<f32> {
    let x: f32 = match v.split_once('/') {
        Some((n, d)) => args::parse::<f32>(flag, n)? / args::parse::<f32>(flag, d)?,
        None => args::parse(flag, v)?,
    };
    if x > 0.0 && x.is_finite() {
        Ok(x)
    } else {
        usage(format!("{flag}: `{v}` is not a positive step"))
    }
}

/// The exponent of a power of two from 4 to 2^15.
fn exponent(flag: &str, n: u32) -> Res<u8> {
    if n.is_power_of_two() && (1..=32768).contains(&n) {
        Ok(n.trailing_zeros() as u8)
    } else {
        usage(format!("{flag}: {n} is not a power of two"))
    }
}

fn progression(flag: &str, v: &str) -> Res<Progression> {
    Ok(match v.to_ascii_uppercase().as_str() {
        "LRCP" => Progression::Lrcp,
        "RLCP" => Progression::Rlcp,
        "RPCL" => Progression::Rpcl,
        "PCRL" => Progression::Pcrl,
        "CPRL" => Progression::Cprl,
        _ => return usage(format!("{flag}: no order `{v}`")),
    })
}

fn poc(flag: &str, v: &str) -> Res<ProgressionChange> {
    let parts: Vec<&str> = v.split(',').collect();
    let [r0, c0, l1, r1, c1, order] = parts[..] else {
        return usage(format!("{flag}: expected r0,c0,l1,r1,c1,order, not `{v}`"));
    };
    Ok(ProgressionChange {
        resolutions: args::parse(flag, r0)?..args::parse(flag, r1)?,
        components: args::parse(flag, c0)?..args::parse(flag, c1)?,
        layers: args::parse(flag, l1)?,
        order: progression(flag, order)?,
    })
}

fn dpi(flag: &str, v: &str) -> Res<(f64, f64)> {
    let values: Vec<f64> = args::list(flag, v)?;
    let (x, y) = match values[..] {
        [x] => (x, x),
        [x, y] => (x, y),
        _ => return usage(format!("{flag}: expected x or x,y")),
    };
    if !(x > 0.0 && y > 0.0 && x.is_finite() && y.is_finite()) {
        return usage(format!("{flag}: resolutions are positive"));
    }
    // Pixels per inch to pixels per metre.
    Ok((x / 0.0254, y / 0.0254))
}

fn uuid(flag: &str, hex: &str) -> Res<[u8; 16]> {
    let hex: String = hex.chars().filter(|&ch| ch != '-').collect();
    let mut id = [0_u8; 16];
    if hex.len() != 32 || !hex.is_ascii() {
        return usage(format!("{flag}: a UUID is 32 hex digits"));
    }
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
            .map_err(|_| Error::Usage(format!("{flag}: `{hex}` is not hex")))?;
    }
    Ok(id)
}

fn array_mct(text: &str, channels: &[Channel]) -> Res<ArrayMct> {
    let flag = "--array-mct";
    let n = channels.len();
    let (m, o) = match text.split_once(';') {
        Some((m, o)) => (m, Some(o)),
        None => (text, None),
    };
    let matrix: Vec<f32> = args::list(flag, m)?;
    if matrix.len() != n * n {
        return usage(format!(
            "{flag}: {n} components need a {n}x{n} matrix, {} values; {} given",
            n * n,
            matrix.len()
        ));
    }
    let offsets: Vec<f32> = match o {
        Some(o) => args::list(flag, o)?,
        None => channels
            .iter()
            .map(|ch| {
                if ch.signed {
                    0.0
                } else {
                    (1_u64 << (ch.precision - 1)) as f32
                }
            })
            .collect(),
    };
    if offsets.len() != n {
        return usage(format!(
            "{flag}: {n} offsets needed; {} given",
            offsets.len()
        ));
    }
    Ok(ArrayMct { matrix, offsets })
}
