# FAQ and glossary

## Frequently asked questions

**Will my file open?**
Any Part 1 or HTJ2K codestream will, bare or in JP2, JPH, JPX or MJ2, unless it uses one of the
Part 2 extensions listed as refused in the [Overview](../overview.md#part-2-extensions-it-refuses)
or has components wider than 31 bits. Run `emuella-j2k info file` to see what a file uses; a
refusal names the feature.

**Are the decoded pixels the same as OpenJPEG's?**
Yes, sample for sample, against OpenJPEG built without `-ffast-math`. At a reduction, where the
image starts at an odd coordinate, the size follows the standard and differs from OpenJPEG's by
one row or column.

**Lossless really means lossless?**
Yes. A 5-3 encode with every pass (the default, or `inf` as the last rate) decodes to the input
exactly, here and in OpenJPEG, OpenJPH and FFmpeg.

**Should I use HTJ2K?**
If you control the decoders and speed matters, yes. If files must open in older software, use
Part 1. See the [encoding guide](../manual/encoding-guide.md#part-1-htj2k-or-htmix).

**Why are there two decode APIs in Rust?**
The facade is the typed API inherited from the upstream project, with specialised routes; the
engine is the general decoder written here. The facade uses the engine whenever it is better.
New code can use the engine directly. See [Architecture](architecture.md).

**Is it safe on untrusted files?**
It is designed to be: no allocation on a header's word alone, no reads past the data, limits and
stop flags, seven fuzz targets. Set `max_samples` and use a timeout. See
[Limits and errors](../manual/limits-and-errors.md).

**Does it convert colour?**
Palettes and channel definitions everywhere; sYCC and ICC to sRGB in the CLI and Rust API (and
sYCC in JavaScript's RGBA output). The C, Python and JavaScript decoders do not apply ICC
profiles.

**Can I use it without the standard library?**
The lower crates build without default features, but the engine (and so everything most users
want) needs `std`.

**Where are macOS packages?**
There is no macOS build runner yet. Build from source with Rust 1.97 (`cargo build --release`);
nothing in the code is platform-specific.

**Is it on crates.io or PyPI?**
Not yet. Depend on the Git repository, or use a GitHub release's wheels and archives.

**What is its licence?**
Apache-2.0. The OpenJPH-derived HTJ2K files keep BSD-2-Clause; both are permissive. See
`LICENSE`, `NOTICE`, `LICENSES/` and `THIRD_PARTY.md`.

**How does it relate to upstream emuella-j2k?**
This repository started from upstream's library crates on 4 November 2026 and has diverged; the
histories share no commit.

## Glossary

| Term | Meaning |
|---|---|
| **Codestream** | The compressed image itself: markers, headers and packets, from SOC to EOC. |
| **Component** | One plane of samples (red, luminance, alpha, a spectral band…). |
| **Reference grid** | The coordinate system all geometry is defined on; areas are given on it at full resolution. |
| **Tile** | An independently coded rectangle of the image. |
| **Tile-part** | A piece of a tile's data; a tile may be split into several, anywhere in the codestream. |
| **Resolution / reduction** | Each wavelet level halves the size; a reduction of *r* discards the *r* finest levels. |
| **Precinct** | A rectangle of one resolution of one tile-component; the unit of spatial access and of JPIP. |
| **Code-block** | The unit of entropy coding (typically 64×64 coefficients). |
| **Quality layer** | A slice of every block's coding passes; decoding fewer layers gives lower quality. |
| **Packet** | The data of one layer, resolution, component and precinct. |
| **Progression order** | The order packets are written in (LRCP, RLCP, RPCL, PCRL, CPRL). |
| **POC** | Progression order change: a different order for part of the codestream. |
| **PPM / PPT** | Packet headers moved into the main header / tile-part headers. |
| **SOP / EPH** | Markers before a packet / after its header, for resynchronisation. |
| **TLM / PLT** | Markers recording tile-part / packet lengths. |
| **5-3 / 9-7** | The reversible (lossless) and irreversible (lossy) wavelets of Part 1. |
| **RCT / ICT** | Reversible and irreversible colour transforms (RGB to a luminance-chrominance space). |
| **MCT** | Multi-component transform: RCT/ICT in Part 1, array-based in Part 2. |
| **ROI** | Region of interest; max-shift codes it ahead of the rest. |
| **Part 1 coder (EBCOT/MQ)** | The original block coder: bit-plane passes with an arithmetic coder. |
| **HTJ2K / HT** | High-Throughput JPEG 2000 (Part 15): a much faster block coder in the same framework. |
| **HTMIX** | A codestream mixing HT and Part 1 code-blocks. |
| **JP2 / JPH / JPX** | File formats around codestreams: Part 1, HTJ2K, and Part 2 extended. |
| **MJ2** | Motion JPEG 2000: an ISO media file of codestream frames. |
| **Palette, cmap, cdef** | JP2 boxes mapping indices to colours, components to channels, and channels to colour roles. |
| **sYCC** | A YCbCr encoding of sRGB. |
| **ICC profile** | A colour description; converts a file's colours to a connection space. |
| **BPC** | Black-point compensation: maps the profile's black to the output's. |
| **JPIP** | JPEG 2000 Interactive Protocol (Part 9) for streaming windows of images. |
| **Data-bin** | JPIP's unit of transfer: a header, a precinct's packets, a tile, or metadata. |
| **JPP-stream / JPT-stream** | JPIP streams of precinct data-bins / tile data-bins. |
| **Route** | One of the facade's specialised decode paths for a specific profile. |
| **Engine** | This library's general decoder and encoder (`emuella_j2k::engine`). |
| **Source** | Anything with a length and positioned reads that the engine can decode from. |
