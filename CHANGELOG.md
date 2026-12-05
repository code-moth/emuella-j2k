# Changelog

All notable changes to this repository. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (pre-1.0: minor versions may break APIs). Numbers in
brackets are pull requests in the original development repository, which is not public.

## [Unreleased]

### Changed
- Engine: `Source` requires `Send` as well as `Sync`, so a `Codestream` is `Send` and can be
  kept once opened rather than opened again. A `Source` that is `Sync` but not `Send` no longer
  qualifies.

### Added
- JPX writing with layers, a composition and compositing layer extensions in the bindings:
  Python `jpx_write(..., layers=, composition=, extensions=, multiple_codestreams=)` (dicts),
  C `ej2k_write_jpx_with` with `ej2k_jpx_options` (`ej2k_jpx_options_init`) and its
  `ej2k_jpx_layer`, `ej2k_jpx_set`, `ej2k_jpx_instruction`, `ej2k_jpx_group` and
  `ej2k_jpx_extension` structures, and WebAssembly `jpxWrite(codestreams, options)`.
- JPX renderer: non-integer pixel formats (fixed point, floats, mantissa and exponent
  channels; `pxfm`, T.801 M.11.7.8) are drawn as intensities, 1.0 the full one (Table
  M.24bis), clamped. They were refused.
- CLI: `jpx pack --pixel-format` (each layer's `pxfm`) and `--colour-params` (H.273 code
  points, `colr` method 5).
- JPX writer: compositing layer extensions (`JpxParams::extensions`, `JpxExtensionParams`,
  `JpxGroupParams`; `jclx` with `jlxi`, T.801 M.11.21–22) and a multiple codestream box
  (`JpxParams::multiple_codestreams`; `j2cx` with `j2ci`, M.11.23–24).
- Trellis coded quantization and gamma- and table-style NLTs in the CLI (`--tcq`, `--nlt
  gamma:...`, `--nlt table:...`), Python (`tcq`, `nlt=('gamma', ...)` or `('table', ...)`),
  C (`tcq`, `EJ2K_NLT_GAMMA` and `EJ2K_NLT_TABLE` with `nlt_params`, appended to
  `ej2k_encode_options`) and WebAssembly (`tcq`, `nlt: "gamma"` or `"table"` with
  `nltParams`).
- JPX: LIFE-START (T.801 M.11.22) cuts short the frames before it: `JpxScene::render`
  and `render_frame` give their durations truncated there.
- Encoder: Part 2's trellis coded quantization (`EncodeParams::tcq`, T.801 Annex D): each
  code-block's indices chosen by D.3's Viterbi search against the decoder's reconstruction,
  written as quantization style 10 with Rsiz 0x0004.
- Encoder: Part 2's gamma-style and table-style non-linear point transforms
  (`NonLinearity::Gamma`, `NonLinearity::Lut`, Tnlt 1 and 2, Annex K): the samples given are
  mapped by the decoder's map's inverse, rounded, and the NLT written at each component's own
  depth.
- Encoder: Part 2's variable DC offsets (`EncodeParams::dc_offsets`, a DCO segment, T.801
  Annex B) and variable scalar quantization (`EncodeParams::dead_zone`, quantization style
  4, Annex C), with Rsiz bits 0x0001 and 0x0002; in the CLI (`--dc-offsets`,
  `--dead-zone`), Python (`dc_offsets`, `dead_zone`), C (`dc_offsets`, `dead_zone`, appended
  to `ej2k_encode_options`) and WebAssembly (`dcOffsets`, `deadZone`).
- Part 2: a CBD stating another number of components than SIZ (T.801 A.3.6, J.2.1),
  decoded: the image has CBD's components, made by the component transform's last stage.
  `Codestream::codestream_components()` gives SIZ's. Such codestreams were refused.
- Part 2's precinct-dependent quantization (QPD and QPC, T.801 A.3.11 and A.3.12, Rsiz
  0x0800 with its extended SOT), decoded. Such codestreams were refused.
- Part 2: a tile whose MCO turns the multiple component transform on or off against the
  main header's (T.801 A.3.9), decoded, each tile level shifted by its own stages. Such
  codestreams were refused.
- Part 2's NLT in tile-part headers (T.801 A.3.10), decoded: a tile's own non-linear point
  transform outranks the main header's for that tile. Such codestreams were refused.
- Part 2's visual masking (VMS, T.801 Annex E), decoded: the inverse extended non-linearity
  between dequantization and the inverse wavelet. Such codestreams were refused.
- Part 2's trellis coded quantization (T.801 Annex D, quantization styles 9 and 10), decoded:
  the full trellis reconstruction for blocks decoded to the end, the approximate one
  otherwise. Such codestreams were refused.
- Part 2's variable scalar quantization (T.801 Annex C, quantization styles 3 to 5), decoded:
  dead-zone adjustments in extended QCD and QCC segments. Such codestreams were refused.
- Part 2's gamma-style and table-style non-linear point transforms (NLT types 1 and 2, T.801
  K.2.1.2 and K.2.2), decoded; the decoded component takes the depth and sign NLT states.
  Such codestreams were refused.
- Part 2's variable DC offset (DCO, T.801 Annex B), decoded: offsets of each type (8-bit,
  16-bit, 32- and 64-bit floats) in place of the level shift, from the main header or a
  tile's first tile-part header. Such codestreams were refused.
- WebAssembly: `encode()` takes `codeBlockStyle`, `decomposition`, `subLevels`/`subLevelSplits`,
  `kernel`, `arrayMct`/`arrayMctOffsets`, `nlt` and `bypassExtension`.
- C API: `ej2k_encode_options` gains the Part 2 options, appended: `decomposition`,
  `sub_levels_most`/`sub_levels_splits`, `kernel` (`EJ2K_KERNEL_*`), `nlt` (`EJ2K_NLT_*`),
  `array_mct`/`array_mct_offsets` and `bypass_extension`. Callers built against the older
  header pass the smaller `struct_size` and get none of them.
- CLI: `--sub-levels` (ADS), `--nlt binary-complement` and `--bypass-extension` (Annex P), so
  every Part 2 coding option the encoder has can be given on the command line.
- Python: `encode()` takes `codeblock_style` and the Part 2 options `decomposition`,
  `sub_levels`, `kernel`, `array_mct`, `nlt` and `bypass_extension`.
- Part 2's reversible decorrelation component transform (SERM, T.801 J.3.1.1.3), decoded in
  exact integer arithmetic. J-5 is followed as printed; T.801's worked example (O.3.2) rounds
  its last step otherwise (see the review checklist).
- MCT and MCC marker segments in series (Zmct/Ymct, Zmcc/Ymcc), and MCT, MCC and MCO in a
  tile's first tile-part header, overriding the main header's. Such codestreams were refused.
- JPX instruction rotation (ROT, T.801 Table M.40bis), read, rendered and written:
  `Instruction::rotation` (`Rotation`: quarter turns clockwise, then a flip), applied after
  cropping and before scaling. Such instruction sets were refused.
- JPX multiple codestream boxes (`j2cx`/`j2ci`, M.11.23–24) and compositing layer extensions
  (`jclx`/`jlxi`, M.11.21–22), read: replicated codestream headers and layers, `creg`
  indices remapped, presentation threads (`JpxScene::extensions`, `presentation`,
  `render_frame`, `FrameRef`). `jpx info` lists them. Rust API only.
- JPX pixel formats (`pxfm`, T.801 M.11.7.8), read and written: fixed point, IEEE floating
  point and RGBE-style mantissa/exponent channels. `JpxLayer::pixel_formats`,
  `PixelFormat::value` and `mantissa_exponent` read samples; `JpxLayerParams::pixel_formats`
  writes the box with reader requirements 80–82. The renderer refuses non-integer channels.
- JPX `colr` method 5 (H.273 code points, M.11.7.3.4), read and written: `ColourParams`,
  `LayerColour::Parameterized`, `JpxLayerParams::colour_params`. sRGB and sYCC code points
  render as those spaces. `jpx info` shows both. Rust API only.
- Part 2's block coder extensions (T.801 (06/2021) Annex P, from Amendment 4), decoded and
  encoded: with bypass, SXcod 1 to 3 starts the raw passes at the 2nd, 3rd or 4th
  significant bit-plane instead of the 5th. `EncodeParams::bypass_extension` in the Rust
  API writes Scod bit 5 and SXcod, Rsiz 0xC000 and a CAP marker (Ccap2 bit 15). The Tier-1
  crate's `CodeBlockStyle::with_bypass_extension` and `CodeBlockEncodeSpec::bypass_extension`
  carry it.
- RLT marker segments (precinct lengths in tile-part headers, new in T.801 (06/2021)) are
  skipped as PLT is; such codestreams were refused.
- Part 2's dependency (irreversible and reversible) and wavelet-based (5-3, 9-7, ATK)
  multiple component transforms (T.801 J.3.1.2, J.3.2), decoded, with stages that read the
  stage before and null components; COD's SGcod values 4 and 6 (Table A.8).
- Part 2's arbitrary decomposition styles (ADS, T.801 Annex F), decoded and encoded: sub-bands
  of a level split again, to three sub-levels, both ways or one; with DFS's one-way levels,
  ATK, HT, precincts, tiles, layers and regions of interest. `EncodeParams::sub_levels`
  (`SubLevels`: each level's most sub-levels, dθ, and the splits, dS) in the Rust API.
- DFS and ADS indices up to 127 (Table A.9); the decoder read four bits of the index.
- Documentation suite under `docs/`: overview, getting started, manuals (CLI, Rust, C, Python,
  JavaScript, JPIP, encoding, colour, containers, limits and errors), reference (architecture,
  standards, verification, performance, FAQ), release notes, and this changelog.
- Python: `encode()` takes `origin`, `tile_origin` and `precincts`, and for JP2/JPH files
  `icc_profile`, `xml`, `xmp`, `capture_resolution` and `display_resolution`; `info()` returns
  the ICC profile's bytes, the resolutions, and the XML and XMP boxes; `decode(to_srgb=True)`
  renders sYCC and ICC-profiled colours as sRGB. Each is checked against Pillow.
- Encoder: PLT markers (`plt`) listing each tile-part's packet lengths, in the CLI (`--plt`),
  C (`plt`, appended to `ej2k_encode_options`) and Python (`plt=True`, as Pillow's).
- JP2 and JPH files labelled sYCC or CMYK (or sRGB or grey as asked): `Jp2Boxes::color_space`,
  `--color-space`, `color_space` in C and Python (as Pillow labels YCbCr and CMYK images); with
  default alpha, one component past the space's colours is alpha.
- Encoder: the digital-cinema profiles (2K at 24 or 48 frames a second, 4K at 24; Rsiz 3 and 4):
  `EncodeParams::cinema` and `cinema`, `--cinema`, `cinema` in C and `cinema_mode` in Python
  (Pillow's names). The codestream is checked against the profile, its tile-parts split by
  component (and the 4K progression changes written), and its size kept within the profile's
  caps for the whole codestream and for each component. Tile-parts by component
  (`TileParts::ByComponent`, `--tile-parts component`) are also available on their own.
- Documentation: `docs/planned.md` lists work not done yet: encoder features (exact gains for
  small tiles, settings per component, ROI per tile, refinement in later HT layers), the Part 2
  extensions the decoder refuses, speed work and the crates.io release.

### Changed
- `NonLinearity` is `Clone` and `PartialEq`, no longer `Copy` or `Eq`, as its new variants
  hold floats and a table.
- A CBD stating another number of components than SIZ is refused as unsupported, not
  corrupt: the standard allows it.
- HTJ2K cleanup decoding is faster: each quad row's codewords, MEL events and UVLC values
  are decoded before its MagSgn bits, the UVLC prefixes of a quad pair come from one table,
  each quad's magnitude bits are read with one refill check, and the bit readers test eight
  bytes for stuffing at once. Bretagne2 lossless decodes in about 168 ms on one thread,
  from about 205 (the blocks about 83 ms, from 120); samples are unchanged.

### Fixed
- Part 2: with the multiple component transform, the codestream's components are
  dequantized and level shifted at SIZ's depths, not CBD's (T.801 J.2.1); irreversible
  codings whose CBD depth differs from SIZ's decoded mis-scaled.
- JPX: a composition box's instructions take top-level compositing layers only (M.5.3);
  with compositing layer extensions they could take the extensions' layers.
- JPX writer: a chroma key (`Opacity::ChromaKey`) must have one value for each of the
  layer's channels (T.801 M.11.7.6); fewer were written, as an `opct` box the standard
  forbids.
- Decoder: an NLT marker segment whose bit depth or sign differs from its input's (CBD's,
  else SIZ's) is refused as corrupt, as K.2.3 requires; it was refused as unsupported.
- Decoder: Rsiz stating Part 2's arbitrary shaped region of interest (0x0400) or
  precinct-dependent quantization (0x0800, which changes SOT's syntax) is refused by name;
  both were ignored.
- JPX files follow T.801 (06/2021), with its Cor. 3 and Cor. 4: an instruction set's
  LIFE, PERSIST and NEXT-USE flag is ITYP 0x0008 (Table M.38), not 0x0004, in the reader and
  the writer; a set typed with the reserved 0x0004 is now refused. Animated JPX files
  written before this mis-declare their instructions. The writer lists no reader-requirement
  feature that Cor. 4 deprecates (8, 12, 18–20, 22, 24, 27, 29, 31, 45, 46), and lists 25
  (animation) alongside 26; `ftyp` MinV is 1 and enumerated `colr` APPROX is 1, as JPX
  requires. `copt`'s count is GREPT, the showings after the first (`Composition::repeats`),
  and `jpx info` says "shown n times".
- Part 2's multiple component transform follows T.801 J.2: each stage's collections read the
  stage before (they ran in place one after another), and with any stage no component is
  level shifted, offsets being added in the transform. An unsigned component no offset array
  names is no longer shifted by half its range.
- Part 2 Rsiz capability bits, checked against T.801 (08/2002) Table A.2: the encoder wrote
  0x0080 for an arbitrary decomposition and 0x0020 for an ATK kernel, and no bit for an NLT.
  It now writes 0x0020, 0x0040 with 0x0080 (its kernels are whole-sample symmetric) and
  0x0200. Codestreams written before this mis-declare their Part 2 capabilities.
- Decoder: a Part 2 Rsiz stating single sample overlap is refused (its extra SPcod byte
  would have been misread), and quantization styles 6 to 8, reserved in T.801, are refused
  as corrupt rather than as unsupported Part 2 styles.
- The native multi-tile partial route admits tile-parts carrying PLT segments (as the encoder's
  `plt` and OpenJPEG write them), checking them against the payload and the parsed packets;
  it refused such codestreams outright before.

## [0.1.0] — not yet tagged

The first release. Detailed notes: [`docs/release-notes/0.1.0.md`](docs/release-notes/0.1.0.md).

### Added
- `emuella-j2k-engine`: a general decoder for every Part 1 and HTJ2K codestream, and an encoder,
  replacing an earlier external decoder dependency [#3].
- Encoder: quality layers by bits per pixel [#4] and by PSNR [#25]; HT blocks cut by depth in
  layers with rates [#11]; POC [#24]; ROI by max-shift [#23], with the bypass style [#28]; PPM and
  PPT [#26]; JP2/JPH ICC profile, resolutions, XML and UUID boxes [#27]; channel definitions and
  alpha in JP2, JPH and JPX [#46].
- HTMIX decoded and written [#7].
- Part 2: DFS, ATK and array-based component transforms [#8]; NLT binary complement, and named
  refusals of the other extensions [#47].
- JP2 palettes and channel definitions applied (`apply_jp2`) [#12].
- Motion JPEG 2000 reading [#31] and writing [#32]; tracks, fields, copied audio and edit lists
  [#52], in the CLI, C, Python and wasm [#53].
- JPX codestream reading [#33] and writing [#34]; compositing layers, registration, opacity,
  composition and animation [#42].
- ICC colour engine (`engine::icc`) [#40]; black-point compensation [#48]; the facade renders
  ICC-coloured JP2 files through it [#51].
- The facade renders palettes and sYCC with channel definitions through the engine [#39].
- Conformance suite (T.803, OpenJPH HTJ2K set) and fetch script [#35].
- `emuella-j2k` command-line tool [#36]; `serve` and `fetch` over JPIP [#50].
- C API: `emuella-j2k-capi` with `emuella_j2k.h` [#37].
- Python bindings (PyO3, maturin, abi3) [#38].
- WebAssembly bindings and demo page [#43].
- JPIP: `emuella-j2k-jpip` server and client [#49], brought into line with T.808 (12/2022) [#55].
- Fuzz targets [#13], extended to newer encoder options [#29] and JPIP.
- Release workflow: wheels, C library and CLI packages for Linux and Windows [#41, #44].
- Reviewer checklist of unverified points [#54].

### Changed
- `general` on by default; the engine ahead of the routes for 9-7 codestreams [#6] and for whole
  Part 1 images, reversible too [#17].
- The engine on every core under the `parallel` feature [#16].
- Faster decoding: the engine's own Part 1 block decoder and lifting over lanes [#5]; stripe-column
  flags [#9]; Part 1 passes, 9-7 lanes, HT cleanup [#15]; significance pass from row masks [#18];
  HT cleanup by whole quad rows [#20]. 9-7 decoding 16–37% faster on the routes [#1].
- Faster encoding, better spread over threads [#10].
- The earlier external decoder dependency followed its main branch [#2], then was removed [#3].

### Fixed
- 9-7 encodes of tiles whose origin is not a multiple of 2^levels: a lone odd sample is doubled
  [#30].
- Part 1 encoder truncation points far enough for the decoder [#22].
- Out-of-memory on hostile codestreams: fallible allocation and capped precinct records [#13].
- Upstream fixes `857055c`..`dfb2de5`, with the caller's decode limits kept [#14].
- Tests and builds for `general`, `no_std` and missing fixtures [#1].

[Unreleased]: https://github.com/code-moth/emuella-j2k/compare/dfb2de5...HEAD
