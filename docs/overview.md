# Overview: what emuella-j2k does, and what it does not

emuella-j2k is a JPEG 2000 codec in pure Rust. It covers the parts of the JPEG 2000 family that
working imaging systems use: Part 1 and High-Throughput JPEG 2000 (HTJ2K, Part 15), the JP2,
JPH, JPX and Motion JPEG 2000 file formats, ICC colour, and JPIP streaming. It decodes the same
samples as OpenJPEG, encodes files that OpenJPEG, OpenJPH and FFmpeg read back exactly, and
refuses by name anything it cannot decode faithfully, so it never returns a wrong picture in
place of an error.

This page is the scope statement. [Standards coverage](reference/coverage.md) goes clause by
clause; [Verification](reference/verification.md) shows how each claim was checked.

## At a glance

| Area | What you get |
|---|---|
| **Decoding** | Every Part 1 codestream and every HTJ2K codestream, HTMIX included; any progression, POC, PPM/PPT, ROI, tiles, precincts, code-block styles; nearly all of Part 2 (see below). A region at any resolution, chosen components and quality layers, on many threads, stoppable, under a sample limit. |
| **Encoding** | Part 1, HTJ2K or HTMIX; lossless (5-3) or lossy (9-7); quality layers by bit rate or PSNR; tiles, precincts, five progressions and progression changes; SOP, EPH, TLM, PLT, PPM/PPT, tile-parts by resolution or component; digital-cinema 2K and 4K profiles; ROI by max-shift; most Part 2 coding options. |
| **Files** | JP2 and JPH read and written (ICC profile, resolutions, XML and UUID boxes, alpha); JPX read and written (compositing layers, animation, layer extensions, pixel formats and H.273 colour rendered); Motion JPEG 2000 read and written, with fields and copied audio tracks. |
| **Colour** | Palettes and channel definitions applied as OpenJPEG does; sYCC to sRGB; ICC v2 and v4 profiles (matrix/TRC and lookup tables; grey, RGB, CMYK, Lab, n-colour) to sRGB, linear sRGB or XYZ, all four intents, black-point compensation. |
| **Streaming** | JPIP (ITU-T T.808): a JPP- and JPT-stream server over HTTP with sessions and cache models, and a client that rebuilds decodable codestreams from what it receives. |
| **Interfaces** | Rust crate, C/C++ library with a C89 header, Python wheel (numpy), WebAssembly module, and a command-line tool. |
| **Safety** | Allocation and work limits, stop flags, no panics across the C boundary, seven fuzz targets. |
| **Licence** | Apache-2.0; the HTJ2K block-decoder files derived from OpenJPH stay BSD-2-Clause. |

## What it does

### Decodes everything in Parts 1 and 15

The general decoder (the *engine*) takes any Part 1 or HTJ2K codestream, bare or in a JP2, JPH,
JPX or MJ2 file. It handles all five progression orders and progression order changes, packed
packet headers (PPM, PPT), SOP and EPH markers, every code-block style, regions of interest,
tiles and tile-parts in any order, precincts, any number of components with any subsampling,
and precisions of 1 to 31 bits, signed or unsigned (the standard's 32- to 38-bit components are
refused, since samples are delivered as 32-bit integers). HTMIX codestreams, where some
code-blocks are HT and some Part 1, are decoded block by block.

What sets it apart is how little it reads and decodes for a part of an image. You can ask for:

- **an area** of the reference grid (it reads only the tile-parts of the tiles the area touches,
  through any random-access `Source`, so a small window of a large or remote file is a small read);
- **a reduction** (discard resolution levels, each halving the size);
- **a subset of components** in any order;
- **the first *n* quality layers**;
- **any number of threads**, with a **stop flag** another thread can raise, and a **limit** on the
  samples it may deliver.

Its arithmetic follows OpenJPEG's on purpose, so its output is OpenJPEG's output, sample for
sample, on OpenJPEG's own test data, at every reduction and layer limit.

### Encodes Part 1, HTJ2K and HTMIX

The encoder writes bare codestreams or JP2/JPH/JPX files:

- **Lossless** with the reversible 5-3 wavelet (the default), or **lossy** with the 9-7 wavelet
  quantized by a step you choose.
- **Quality layers** cut by post-compression rate-distortion optimisation to rates in bits per
  pixel or to PSNR targets in decibels; a last layer of every pass gives a lossless file with
  lossy preview layers.
- **HTJ2K** (fast block coder) or **HTMIX** (each block coded both ways, the smaller kept).
- **Structure**: decomposition levels, code-block and precinct sizes, tiles and tile grid origin,
  image origin, five progression orders and POC changes, tile-parts by resolution, SOP, EPH, TLM,
  PLT, packed headers (PPM or PPT), guard bits, a comment, Part 1 code-block styles.
- **Region of interest** by max-shift (Part 1 blocks).
- **Part 2**: per-level decomposition directions (DFS) and sub-level decompositions (ADS), the
  ATK kernels rev53, irv53 and irv97, an array-based component transform, variable DC offsets
  (DCO), dead-zone adjustment (variable scalar quantization), trellis coded quantization, the
  non-linear point transforms (binary complement, gamma and lookup table) and the block coder
  extension (Annex P).
- **JP2/JPH boxes**: an ICC profile, capture and display resolutions, XML and UUID boxes, and
  channel definitions marking straight or premultiplied alpha.

Encoding is spread over threads, and the output does not depend on how many.

### Reads and writes the file formats

- **JP2 and JPH**: header boxes read; palettes, component mappings and channel definitions
  applied exactly as OpenJPEG's library does; files written with the boxes above.
- **JPX**: every codestream, contiguous or in fragment tables; reader requirements; compositing
  layers, codestream registration, opacity (straight, premultiplied, chroma key) and the
  composition box with its instruction sets, lives, persistence and loops; frames rendered as
  Annex M of Part 2 sets out; crop and rotation; compositing layer extensions with their
  presentation threads and LIFE-START; multiple codestream boxes; pixel formats (fixed point,
  floats, mantissa and exponent channels) and H.273 colour. Written with all of these, from
  Rust, the C API, Python and WebAssembly.
- **Motion JPEG 2000** (and QuickTime or MP4 files with `mjp2` tracks): frames with their times,
  interlaced frames of two fields (woven for you), every track listed with its edit lists, any
  track's samples as stored. Written with one or more video tracks, fields, and audio tracks
  copied in from other ISO media files.

### Converts colour

Rendered output is grey, RGB or RGBA. sYCC is converted to sRGB. ICC-coloured images are taken
to sRGB by the library's own colour engine (no littleCMS dependency), which agrees with
littleCMS 2 within one code value on 28 test profiles, every intent. See
[Colour and presentation](manual/colour.md).

### Streams over JPIP

`emuella-j2k-jpip` serves a directory of JPEG 2000 files over HTTP. A client asks for a window
(frame size, region, components, layers, byte budget) and gets only the data-bins that window
needs; in a session, later requests get only what is new. The client caches data-bins and
rebuilds a codestream (or JP2 file) whose decode of the window equals the decode of the window
from the original file, sample for sample. See the [JPIP guide](manual/jpip.md).

## What it does not do

The library refuses what it does not implement with an `Unsupported` error that names the
feature. It never guesses.

### Part 2 extensions it refuses

The decoder reads the rest of Part 2: DCO, variable scalar and trellis-coded quantization,
visual masking, DFS and ADS, whole-sample symmetric kernels, every multiple component
transform (in tile-part headers too, and with CBD stating more or fewer components than
SIZ), every non-linear point transform, precinct-dependent quantization and the block coder
extension. It refuses:

| Extension | Status |
|---|---|
| Arbitrary (non-symmetric) wavelet kernels | refused; whole-sample symmetric kernels are decoded |
| Single-sample overlap, code-block anchor points | refused |
| Arbitrarily shaped regions of interest (Annex L) | refused |
| A DFS level of type 0 | refused |

Part 2 was implemented from the text of T.801 (06/2021); no independent implementation was at
hand to compare with, and the readings taken where the text is misprinted are listed in
[`review/unverified-points.md`](review/unverified-points.md).

### Other things outside its scope

- **Other parts of the family**: no JP3D (Part 10), JPWL (Part 11), JPSEC (Part 8), JPEG 2000 in
  HEIF (Part 16), or the Part 1 extensions of later parts not listed above.
- **ICC**: the floating-point `D2Bx` tags are not read; output is sRGB, linear sRGB or D50 XYZ only
  (not other profiles); decoded files carry no profile.
- **JPX rendering** takes colour in sRGB, greyscale or sYCC; other colour needs a `ColourConvert`
  hook (such as the ICC engine) from Rust, and is refused by the command.
- **Motion JPEG 2000**: audio is copied, never decoded; there is no video playback.
- **JPIP**: one codestream per target (no JPX layers or `context`), no metadata-bins other than 0,
  no `tpmodel`/`tpneed`, no uploads, no HTTP-TCP or UDP transports, no JPT-streams of PPM
  codestreams. The [crate README](../crates/emuella-j2k-jpip/README.md#not-implemented) has the
  full list.
- **WebAssembly** runs on one thread.
- **Encoder**: ROI only by max-shift, only on Part 1 blocks, and not with PSNR-targeted layers; in HTJ2K, the rate control keeps
  each block whole in one layer, or cuts it by depth where every layer has a rate.
- **Components wider than 31 bits** are refused.
- **Packaging**: release builds exist for Linux and Windows (no macOS packages), and nothing is
  published to crates.io or PyPI yet.

### Known differences from other decoders

- At a resolution reduction, sizes follow the standard; where the image begins at an odd
  coordinate they differ from OpenJPEG's by one row or column of zeros.
- 9-7 samples match OpenJPEG built **without** `-ffast-math`; a fast-math build of
  `opj_decompress` differs by one in rare samples.
- 9-7 samples differ from OpenJPH's by one in a few places (OpenJPEG's rounding is followed).

## Who it is for

- **Archives, libraries and cultural heritage**: lossless JP2 masters with ICC profiles, JPX
  multi-page files, region-of-interest viewing, JPIP delivery of large images.
- **Medical and scientific imaging**: high bit depths, signed samples, many components,
  reversible coding, tight memory bounds on hostile input.
- **Digital cinema and broadcast**: HTJ2K for throughput, Motion JPEG 2000 with interlaced
  fields, decode of a reduced resolution for proxies.
- **Geospatial**: tiled, precinct-partitioned files read window by window from object storage.
- **Web and edge**: the WebAssembly module decodes JP2 and HTJ2K in the browser with no plugin.

## Where it came from

The workspace began as a copy of the emuella-j2k project's library crates
(github.com/emuella/emuella-j2k), taken on 4 November 2026, and has been developed by PelionForge
since. Its source is project-authored except the HTJ2K block-decoding files derived from OpenJPH,
which keep their BSD-2-Clause notices. OpenJPEG, OpenJPH, FFmpeg and littleCMS were used only as
black-box references to compare outputs; no code was copied from them. See
[`PROVENANCE.md`](../PROVENANCE.md).
