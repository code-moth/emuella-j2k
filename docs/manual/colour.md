# Colour and presentation

A JPEG 2000 codestream holds *components*: numbered planes of integers. What they mean as
colour is said by the file around them (JP2, JPH, JPX, MJ2). emuella-j2k separates the two
steps, so you can have either the components exactly as coded or the picture as the file means
it to be shown.

| Step | What it does | Rust | CLI default | C | Python | JS |
|---|---|---|---|---|---|---|
| Decode | the codestream's components (after the inverse colour transform) | `engine::decode` | — | ✓ | ✓ | ✓ |
| Presentation | palette through the component mapping; channels ordered by their definitions | `engine::apply_jp2` | ✓ | ✓ (`apply_jp2`) | ✓ (`apply_jp2`) | ✓ |
| sYCC → sRGB | for files whose colour space is sYCC | via the facade's rendered mode | ✓ | — | — | ✓ (`decodeToImageData`) |
| ICC → sRGB | for files with an ICC profile | `engine::icc` | ✓ | — | — | — |

## Presentation (`apply_jp2`)

`apply_jp2` follows OpenJPEG's library exactly:

- **Palettes** (`pclr` with `cmap`): each index component is replaced by the palette columns the
  component mapping names. OpenJPEG's checks and its correction of a single component's mapping
  are reproduced.
- **Channel definitions** (`cdef`): channels are moved to the positions the definitions give
  (colour 1, 2, 3, then opacity), so an RGBA file whose components are stored as ARGB comes out
  RGBA.

On OpenJPEG's test data, the 16 files with such boxes that it decodes give the same samples,
precision and sign, and the 13 it refuses are refused here too.

## Colour transforms inside the codestream

The reversible (RCT) and irreversible (ICT) component transforms are part of decoding and are
always undone: you get R, G, B, not Y, Cb, Cr, from an RGB file. Part 2's multiple component
transforms (array decorrelation, SERM, dependency and wavelet-based) are undone the same way,
and its non-linear point transforms (binary complement, gamma, lookup table) applied last.

## sYCC

Files whose enumerated colour space is sYCC (18) hold Y, Cb, Cr. Rendered output (the CLI, the
facade's rendered mode, `decodeToImageData`) converts three equally sampled 8-bit components to
sRGB, in any order the channel definitions give.

## ICC profiles

The engine includes a colour engine written from the ICC specifications, with no dependencies.

### What it reads

- **Profile versions** 2 and 4.
- **Matrix/TRC model**: grey and RGB; `curv` gamma and tables, `para` of all five types.
- **Lookup-table model**: `A2B0`–`A2B2` as `lut8`, `lut16` or `lutAtoB` with any of its curves,
  matrix and colour lookup table (tetrahedral interpolation).
- **Data colour spaces**: grey, RGB, CMYK, CIELAB, and any n-colour space.
- **Connection spaces**: XYZ or CIELAB; D50 is taken to D65 by the Bradford transform.

Not read: the floating-point `D2Bx` tags.

### What it produces

sRGB (default), linear sRGB, or D50 XYZ; as integer planes at the input's precision (8 to 16
bits) or as floats. Grey profiles give grey; a straight alpha channel is carried through.

### Intents and black-point compensation

| Intent | Table used | Black-point compensation by default |
|---|---|---|
| Perceptual | `A2B0` | on |
| Relative colorimetric (default) | `A2B1`, else `A2B0` | off (on request) |
| Saturation | `A2B2`, else `A2B0` | on |
| Absolute colorimetric | `A2B1` scaled by the media white point | off |

Black-point compensation (Adobe's method, as ISO 18619 describes it) maps the profile's black
point to sRGB's, as littleCMS does towards its version 4 sRGB. A version 4 table's black is the
perceptual reference medium's.

### Accuracy

Against littleCMS 2 (Pillow's `ImageCms`, unoptimised transforms) on random 8-bit images through
28 profiles (matrix and LUT; grey, RGB, CMYK and CIELAB; version 2 and 4; FOGRA39 and the
conformance files' among them), every sample is within one for every intent, and for relative
colorimetric with BPC asked of both. On the T.803 conformance files 5, 7 and 8, the result is
within one of the references.

Hostile profiles are refused, never followed past their bytes; the ICC fuzz target exercises
parsing and every intent and output.

### Using it

```sh
emuella-j2k decode scan.jp2 -o scan.png                         # relative colorimetric
emuella-j2k decode scan.jp2 -o scan.png --intent perceptual     # BPC on (auto)
emuella-j2k decode scan.jp2 -o scan.png --intent relative --bpc on
emuella-j2k decode scan.jp2 -o scan-raw.png --no-icc            # keep the profile's colours
emuella-j2k info scan.jp2                                       # names the profile
```

```rust
use emuella_j2k::engine::icc::{Bpc, IccOptions, IccOutput, IccProfile, IccTransform, Intent};

# let (planes, profile_bytes): (Vec<emuella_j2k::engine::Plane>, Vec<u8>) = unimplemented!();
let profile = IccProfile::parse(&profile_bytes)?;
let planes = IccTransform::with_bpc(&profile, Intent::Perceptual, IccOutput::LinearSrgb, Bpc::Auto)?
    .with_threads(8)
    .apply_planes(planes, Some(16))?;        // 16-bit linear sRGB
# Ok::<(), Box<dyn std::error::Error>>(())
```

The decoded output carries no profile: it is sRGB (or what you asked for).

### Writing profiles

The encoder embeds a profile you give it in place of the enumerated colour space
(`--icc file.icc`, `jp2_boxes.icc_profile`, `icc_profile` in C).

### Naming an enumerated colour space

Without a profile, a JP2 or JPH file says sRGB for three colours or more and greyscale for
fewer. To name another space, give it (`--color-space`, `jp2_boxes.color_space`,
`color_space` in C and Python): sRGB (16), greyscale (17), sYCC (18) or CMYK (12, from JPX's
list, as OpenJPEG 2.5.3 and later write it and Pillow labels its CMYK images). The samples are
written as they are: for sYCC, give Y, Cb and Cr (subsampled if you like), usually with the
colour transform off. With alpha left to `auto`, one component past the space's colours is
straight alpha, so CMYK takes four colours and a fifth for alpha. A JPX file takes any
enumerated space for its layer.

## JPX compositing and colour

Rendering a JPX composition brings each layer to sRGB before compositing. sRGB, greyscale and
sYCC layers are handled directly, as are layers whose H.273 code points (`colr` method 5) name
one of them; other colour goes through a `ColourConvert` hook you supply from Rust (for
example, one that calls the ICC engine) and is refused by the command. Channels of a
non-integer pixel format (`pxfm`: fixed point, floats, mantissa and exponent) are drawn as
intensities, 1.0 the full one, clamped to 0 to 1.
