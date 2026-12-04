# Encoding guide

JPEG 2000 has many knobs. This page says which ones matter for common jobs and what each costs.
Option names are the command's; the Rust, C, Python and JavaScript APIs have the same settings
under similar names (see each manual).

## Recipes

| Job | Command |
|---|---|
| Lossless archive master | `encode in.ppm -o out.jp2` |
| Lossless master with fast previews | `encode in.ppm -o out.jp2 --rate 0.25,1,inf -p RPCL --precincts 256x256,128x128` |
| Web delivery, visually lossless | `encode in.ppm -o out.jp2 -I --rate 1.5` |
| Large image for zooming or JPIP | `encode in.ppm -o out.jp2 -I --rate 0.1,0.5,2 -p RPCL --precincts 128x128 --tiles 1024x1024 --tlm` |
| Fastest encode and decode | `encode in.ppm -o out.jph` (HTJ2K, lossless) or `-I` for lossy |
| Smallest HTJ2K | `encode in.ppm -o out.jph --mixed` (HTMIX) |
| Video frames | `mj2 pack frames/ -o clip.mj2 --ht -I --step 1/128` |
| Medical / scientific, 16-bit signed | `encode slice.pgx -o slice.j2k` (lossless, precision kept) |
| A face or label kept sharp | `encode in.ppm -o out.j2k -I --rate 0.3 --roi x0,y0,x1,y1` |
| Digital-cinema frame (DCI 2K or 4K) | `encode frame.ppm -o frame.j2c --cinema 2k-24` (12-bit XYZ, a PPM of maxval 4095) |

## Lossless or lossy

- **Lossless (default)**: the reversible 5-3 wavelet with the reversible colour transform. The
  decoded samples equal the input exactly.
- **Lossy**: `-I` (the 9-7 wavelet). Quality is set by **the quantization step** (`--step`,
  default 1/256 of the range, about one grey level of an 8-bit image) and/or by **rate
  control** (`--rate` or `--psnr`), which discards coding passes to meet targets.

With rate control, the step mostly sets the finest quality reachable; the rate then decides what
is kept. On `Bretagne2.ppm` (2592×1944 RGB), 9-7 at 0.25, 1 and 4 bits per pixel gives 38.4,
42.5 and 50.3 dB PSNR, the same as OpenJPEG's own rate control at those rates.

## Quality layers

`--rate a,b,c` (bits per pixel, cumulative, rising) or `--psnr a,b,c` (decibels) makes one
quality layer per value. A decoder that reads only the first layers gets a lower-quality image
quickly: useful for previews, progressive download and JPIP. `inf` as the last value adds every
remaining pass, so a 5-3 file with `--rate 0.5,2,inf` is **lossless** with two preview layers.

`--psnr` targets are estimated by the rate control and land within about a decibel when decoded.

Layers cost little: a few header bytes per packet.

## Part 1, HTJ2K or HTMIX

| Block coder | Option | Speed | Size | Layers |
|---|---|---|---|---|
| Part 1 (EBCOT/MQ) | default | slowest | smallest | fine-grained: any pass in any layer |
| HTJ2K | `--ht`, or `.jph`/`.jhc` | 2–5× faster to decode here (see [Performance](../reference/performance.md)) | somewhat larger at the same quality | each block whole in one layer, or cut by depth where every layer has a rate |
| HTMIX | `--mixed` | encode codes each block twice | the smaller of the two per block | as HTJ2K |

HTJ2K is the right choice where throughput matters (video, cinema, medical workflows, servers).
Part 1 is right where every byte counts or where old decoders must read the file. On Bretagne2
at 0.25 and 1 bpp, HTJ2K with depth-cut layers reaches 38.0 and 42.1 dB against Part 1's 38.4
and 42.5.

## Progression order

The order packets are written in decides what a truncated or streamed file shows first.

| Order | First comes | Use for |
|---|---|---|
| `LRCP` (default) | quality: the whole image at low quality | progressive quality, simple files |
| `RLCP` | resolution, then quality | thumbnails first |
| `RPCL` | resolution, then position | zooming viewers, JPIP |
| `PCRL` | position (top to bottom) | strip-by-strip decoding, scanners, printers |
| `CPRL` | component | separate planes (e.g. luminance first) |

`--poc` changes the order part-way (for example, the low resolutions in LRCP and the rest in
RPCL).

## Tiles and precincts

- **Tiles** (`--tiles WxH`) split the image into independent pieces. They bound memory and let a
  decoder skip unneeded parts, but at low rates their edges can show. 512–2048 is typical for
  large images; small images need no tiles.
- **Precincts** (`--precincts`) split each resolution into regions without boundary artefacts.
  They make region decoding and JPIP efficient. 128×128 or 256×256 is a good default for large
  images; the list runs from the lowest resolution and the last value repeats.
- **TLM** (`--tlm`) records tile-part lengths in the main header so a decoder can find tiles
  without walking the file. It helps large tiled files on slow storage.
- **PLT** (`--plt`) records each packet's length in its tile-part's header, so a decoder can
  reach a packet (a precinct, a resolution) without reading the packet headers before it.
  Each length counts the packet's bytes in the tile-part: its SOP marker, and its header
  unless the headers are packed into PPM or PPT. Like TLM, it costs a few bytes and is
  counted against the rate.
- **Tile-parts by component** (`--tile-parts component`) start a new tile-part wherever the
  packets' component changes: one per component in CPRL, as digital cinema has them.
- **Tile-parts by resolution** (`--tile-parts resolution`) let a reader take all low-resolution
  data from the front of each tile.

## Code-blocks

64×64 (the default) is the best general choice. Smaller blocks (32×32) make region-of-interest
coding and region decoding finer-grained; they cost compression. Width × height may not exceed 4096.

Part 1 code-block styles (`--style`) trade size for robustness or speed: `bypass` (raw coding of
the lower bit-planes, faster), `reset`, `restart`, `causal` (vertically causal contexts, for
striped hardware), `erterm`, `segmark` (error detection). Most files need none.

## Decomposition levels

Five levels (the default) suits images up to a few thousand pixels. Each level halves the
smallest resolution a decoder can ask for: use more levels for very large images (`--levels 7`
or 8 for gigapixel scans) so thumbnails stay cheap.

## Colour

Three or more components of the same size get the colour transform by default (RCT for
lossless, ICT for lossy). Turn it off (`--no-mct`) for components that are not RGB, such as
already-YCbCr data or multispectral bands. For many correlated bands, Part 2's array transform
(`--array-mct`) can decorrelate them, at the cost of compatibility.

To carry a colour space other than sRGB or grey, embed its ICC profile (`--icc`). Alpha is
marked by channel definitions: grey+alpha and RGBA inputs are marked straight alpha
automatically; `--alpha premultiplied` or `none` changes that.

## Markers for robustness

`--sop` and `--eph` add resynchronisation markers around packets, useful on lossy channels.
They cost a few bytes per packet.

## Region of interest

`--roi x0,y0,x1,y1[:components]` codes the region first by max-shift: at a low rate it is
sharper than the rest. It applies to Part 1 blocks only, and not with `--psnr` layers; OpenJPEG decodes such files to the same
samples (except with the `bypass` style, which OpenJPEG 2.5.4 misreads).

## Digital cinema

`--cinema 2k-24`, `2k-48` or `4k-24` writes a codestream of the digital-cinema profiles
(ISO/IEC 15444-1 Annex A.10, Rsiz 3 and 4, as DCI packages use them; Pillow's `cinema_mode`).
The frame must be three 12-bit components, as wide or as high as 2048×1080 (2K) or
4096×2160 (4K): 1998×1080 and 2048×858 are the usual 2K frames. The profile fixes the rest,
and the options take its values unless given: the 9-7 wavelet (at a step of 1/4096), 5 levels
(4K: 6, so that the 2K picture comes out by dropping one), 32×32 code-blocks with no mode
switches, precincts of 128×128 at the lowest resolution and 256×256 above, CPRL, one layer, a
tile-part for each component (4K: one each for the 2K resolutions, then one each for the
last, with the profile's two progression changes) and TLM. The codestream is cut to at most
1,302,083 bytes (24 frames a second; 651,041 at 48), each component's tile-parts to at most
1,041,666 (520,833): a component over its cap gives up passes of its own. `--rate` may ask
for less; `--levels` (within the profile), `--step`, `--no-mct`, `--sop`, `--eph` and `--plt`
may change. Anything else the profile does not admit is refused rather than changed.

The colour transform stays on by default, as OpenJPEG's `opj_compress` writes cinema
codestreams; Pillow writes them without it, which `--no-mct` matches.

## Part 2 options

Part 2 extensions need a Part 2 decoder; many decoders do not have one. Use them only where
you control the decoders.

| Option | Does |
|---|---|
| `--decomposition 1,1,2,3,…` | per-level split: both directions (1), horizontal only (2), vertical only (3); for very wide or tall images |
| `--sub-levels <most>[;<splits>]` | sub-level decompositions (ADS): sub-bands split again |
| `--kernel rev53\|irv53\|irv97` | writes the wavelet as an arbitrary kernel (ATK) |
| `--array-mct <matrix>[;<offsets>]` | an array-based component transform |
| `--dc-offsets <o,…>` | variable DC offsets (DCO), one a component, in place of the level shift |
| `--dead-zone <nz>` | with a lossy coding, a wider (negative) or narrower (positive) dead zone (Annex C) |
| `--tcq` | with a lossy coding, trellis coded quantization (Annex D) |
| `--nlt binary-complement\|gamma:…\|table:…` | a non-linear point transform: the samples are mapped by the curve's inverse, and the decoder applies the curve |
| `--style bypass --bypass-extension 1–3` | raw passes from an earlier bit-plane (Annex P) |

The same options are in Rust (`EncodeParams`), the C API (`ej2k_encode_options`), Python
(`encode`) and WebAssembly (`encode`); see each manual for their names.

## Compatibility checklist

Every file the encoder writes, with each group of options, has been decoded by OpenJPEG to the
engine's samples (lossless ones to the input). OpenJPH's `ojph_expand` reads the JPH files and
FFmpeg (its main branch) the HTMIX and MJ2 files exactly. FFmpeg 6.1 decodes HTJ2K wrongly.
