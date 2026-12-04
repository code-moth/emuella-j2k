# Format support and how it is verified

Every format and coding feature this repository reads or writes, how far it goes, and what
checks it. [Standards coverage](coverage.md) is the clause-by-clause claim; this page adds the
evidence behind each line and the gaps. It reflects `main` on 4 December 2026.

## How to read this page

**Read / Write**: ✓ supported; *partial* with the limits stated; — not supported; *refused*
means the input is recognised and rejected with an `Unsupported` error rather than misread.

**Verified by** names the strongest check that runs automatically:

| Mark | Meaning | Where |
|---|---|---|
| **CI** | A test run on every push | `.github/workflows/ci.yml` (the workspace's tests) |
| **Conf** | The published conformance data, compared to its reference images within T.803's tolerances | Nightly: `crates/emuella-j2k/tests/conformance.rs` |
| **Interop** | Written by one implementation and read by another (OpenJPEG 2.5, OpenJPH, FFmpeg), samples compared | Nightly: `scripts/nightly/interop.py` |
| **Self** | Only the engine reading back what the engine wrote: consistent, but a mistake made the same way on both sides would pass | CI |
| **Nightly** | Tests that exist but that per-push CI does not run (Python, WebAssembly, fuzzing, the `general` feature) | `.github/workflows/nightly.yml` |
| **None** | No automatic check | — |

Two code paths decode. The **engine** (`emuella-j2k-engine`) is the general decoder and the
only encoder; the CLI, the C API (`emuella-j2k-capi-engine`), Python and WebAssembly use it.
The **facade** (`emuella-j2k`) uses upstream's narrower native routes, and hands what they
refuse to the engine only with the `general` feature, which is off by default. Unless a row
says otherwise, "Read" below is the engine.

## Files and streams

| Format | Read | Write | Verified by |
|---|---|---|---|
| JPEG 2000 Part 1 codestream (`.j2k`, `.j2c`, `.jpc`) | ✓ | ✓ | Conf (Part 4 class 0 39/39, class 1 101/101); Interop both ways; CI |
| HTJ2K codestream (`.j2c`, `.jhc`) | ✓ | ✓ | Conf (OpenJPH's set 396/396); Interop (OpenJPEG decodes ours; OpenJPH both ways, nightly); CI |
| HTMIX codestream (HT and Part 1 blocks mixed) | ✓ | ✓ | Self (`htmix_round_trips`); no independent decoder available (OpenJPEG 2.5.0 refuses the header: see the gaps) |
| JP2 (`.jp2`) | ✓ | ✓ (no palette) | Conf (Part 4 JP2 files 1–9, 27/27); Interop (OpenJPEG reads ours and we read its); CI |
| JPH (`.jph`) | ✓ | ✓ | Interop (OpenJPEG reads ours); CI |
| JPX (`.jpx`, `.jpf`): codestreams, fragment tables, multiple codestream boxes | ✓ | ✓ | Self (`jpx_codestreams_are_found`, `jpx_files_round_trip`, `tests/jpx_extensions.rs`); CI |
| JPX compositing: layers, `creg`, `opct`, composition with crop and rotation, animation | ✓ (rendered to sRGB or grey) | ✓ | Self (`tests/compose.rs`, `tests/jpx_extensions.rs`, four JPX fixtures); no independent decoder |
| JPX compositing layer extensions (`jclx`), presentation threads, LIFE-START | ✓ | ✓ | Self (`tests/jpx_extensions.rs`: files built box by box, and the writer's read back) |
| JPX pixel formats (`pxfm`) and H.273 colour (`colr` method 5) | ✓ (non-integer channels rendered as intensities) | ✓ | Self (`tests/pixel_formats.rs`) |
| Motion JPEG 2000 (`.mj2`) | ✓ | ✓ | Interop (FFmpeg reads ours); Self (`mj2_files_round_trip`, `movies_of_several_tracks_round_trip`); CI |
| QuickTime / MP4 with JPEG 2000 (`mjp2`) tracks | ✓ | — | Interop (FFmpeg writes, we read); CI |
| JPIP JPP-stream | ✓ (server and client) | ✓ | Self (22 tests, `crates/emuella-j2k-jpip`); CI |
| JPIP JPT-stream | ✓ | ✓ | Self (`jp2_metadata_and_jpt_streams`); CI |

The command-line tool also reads and writes plain images:

| Image format (CLI only) | Read | Write | Verified by |
|---|---|---|---|
| PNM: PGM, PPM, PAM (binary or ASCII) | ✓ | ✓ | CI (`crates/emuella-j2k-tool/tests/cli.rs`) |
| PNG, 8 and 16 bits | ✓ | ✓ | CI |
| PGX, any depth, signed or unsigned, one file a component | ✓ | ✓ | CI; Interop uses it as the exchange format |
| Raw samples | — | ✓ | CI |

## Part 1 coding features

| Feature | Read | Write | Verified by |
|---|---|---|---|
| Bit depth 1–27 bits, signed or unsigned | ✓ | ✓ | CI (`depths_from_1_to_27_round_trip_…`, Part 1 and HT); Interop (OpenJPEG decodes ours at nine depths from 1 to 27 bits; we read OpenJPEG's up to 27) |
| Bit depth 28–31 bits | *partial*: refused where a subband needs more than 30 magnitude bit-planes, which lossless coding does | *refused* | CI (the encoder's refusal); Interop records OpenJPEG's 28–31-bit lossless files as a known limitation |
| Bit depth 32–38 bits | *refused* | — | CI (`depths_of_32_to_38_bits_are_refused`) |
| Subsampled components | ✓ | ✓ | CI (`subsampled_components_round_trip`, with offsets and tiles, Part 1 and HT; the C API's `strides_subsampling_and_signed_samples`); Interop (4:2:0 and 2×1 both ways); Conf (Part 4) |
| Reversible 5-3 and irreversible 9-7 | ✓ | ✓ | Conf; Interop; CI |
| RCT and ICT | ✓ | ✓ | Conf; Interop; CI |
| Quantization: none, expounded | ✓ | ✓ | Conf; Interop; CI |
| Quantization: derived | ✓ | — | Interop (an OpenJPEG codestream rewritten to derived; both decoders agree) |
| Guard bits | ✓ | ✓ (0–7) | Interop (1 and 2); CI |
| Code-block sizes and all six style flags | ✓ | ✓ | Interop (each flag, and all together, both ways); CI (fixtures from OpenJPEG) |
| Precincts | ✓ | ✓ | Interop both ways; CI |
| Quality layers; decoding the first *n* | ✓ | ✓ (by rate or PSNR) | Interop (layered, lossless last layer, both ways); CI |
| Progressions LRCP, RLCP, RPCL, PCRL, CPRL | ✓ | ✓ | Interop both ways; CI |
| POC in the main header | ✓ | ✓ | Interop both ways; CI |
| POC in a tile-part header | ✓ | — | CI (`a_progression_change_in_a_tile_part_header`) |
| Tiles, tile and image offsets | ✓ | ✓ | Interop both ways (OpenJPEG cannot combine an image offset with tiles from raw input); CI |
| Tile-parts in any order | ✓ | ✓ (one, or one a resolution) | Interop (OpenJPEG's split by resolution, layer and component); CI |
| PPM, PPT | ✓ | ✓ | Interop (OpenJPEG reads ours); Conf (Part 4 p1_05, p1_06); CI |
| SOP, EPH | ✓ | ✓ | Interop both ways; CI |
| TLM | accepted | ✓ | Interop both ways; CI |
| PLT, PLM | accepted | — | Interop (OpenJPEG's PLT); PLM: None |
| ROI by max-shift (RGN) | ✓ | ✓ (Part 1 blocks) | Interop both ways; CI |
| COM | ✓ | ✓ | Interop; CI |
| CRG (component registration) | ignored, as allowed | — | CI (`component_registration_is_accepted_and_ignored`) |
| Area, reduction, component and layer selection | ✓ | — | CI (`an_area_is_the_whole_images_crop`, `components_stop_and_limits`, reductions of every fixture) |

## HTJ2K (Part 15)

| Feature | Read | Write | Verified by |
|---|---|---|---|
| HT cleanup, SigProp, MagRef | ✓ | ✓ (refinement passes on request) | Conf (396/396); Interop; CI |
| HT blocks in tiles, precincts, any progression, PPM/PPT | ✓ | ✓ | Interop (OpenJPEG reads ours with RPCL, precincts, tiles); CI |
| HTMIX | ✓ | ✓ | Self only |
| CAP and Rsiz | ✓ | ✓ | Interop; CI |

## Part 2 extensions

Read from T.801 (06/2021) and its amendments; the readings of its misprints are in
[`docs/review/unverified-points.md`](../review/unverified-points.md). No independent
implementation of Part 2 was at hand, so every row is checked by the engine against itself
and against values worked by hand from the text's equations.

| Extension | Read | Write | Verified by |
|---|---|---|---|
| DFS (downsampling factor styles) | ✓ | ✓ | Self (`part2_round_trips`) |
| ADS (arbitrary decomposition styles) | ✓ | ✓ | Self; `decomp.rs` against Figure F.14 and Annex O's FBI and SPACL examples |
| ATK (whole-sample symmetric kernels) | ✓ | ✓ (rev53, irv53, irv97) | Self |
| Multiple component transforms: decorrelation, SERM, dependency, wavelet-based; tile-part headers, series, a tile turning them on or off | ✓ | ✓ (irreversible decorrelation) | Self; `tests/component_transforms.rs` against J's equations (and O.3.2's SERM example) |
| CBD with more or fewer image components than SIZ | ✓ | — | Self (`cbd_of_another_number_of_components`) |
| DCO (variable DC offset) | ✓ | ✓ | Self (`tests/dc_offset.rs`, `tests/part2_encode.rs`) |
| Variable scalar quantization | ✓ | ✓ (style 4) | Self (`tests/vsq.rs`, `tests/part2_encode.rs`) |
| Trellis coded quantization | ✓ | ✓ | Self (`tests/tcq.rs`, `tests/part2_encode.rs`) |
| Visual masking (VMS) | ✓ | — | Self (`tests/vms.rs`, against E.3) |
| NLT binary complement, gamma, table; in tile-part headers | ✓ | ✓ (main header) | Self (`tests/nlt.rs`, `tests/nlt_tiles.rs`, `tests/part2_encode.rs`) |
| QPD/QPC (precinct-dependent quantization), extended SOT | ✓ | — | Self (`tests/precinct_quant.rs`) |
| Block coder extensions (Annex P) | ✓ | ✓ | Self |
| Shaped ROI (Annex L), arbitrary (non-symmetric) kernels, SSO, code-block anchor points | *refused* | — | CI (`part2_features_it_does_not_read_are_refused`) |

## JP2, JPH and colour

| Feature | Read | Write | Verified by |
|---|---|---|---|
| `ihdr`, `colr` enumerated (sRGB, grey, sYCC) | ✓ | ✓ | Conf (JP2 files); Interop; CI |
| `colr` restricted and any ICC profile, applied to sRGB | ✓ | ✓ (embeds a given profile) | Conf (JP2 files 5, 7, 8); CI (`a_jp2_files_profile_is_applied`) |
| `pclr` palettes, `cmap`, `cdef` (alpha, premultiplied) | ✓ | ✓ (no palette) | Conf (JP2 files); CI (`jp2_palettes_and_channel_definitions_apply`, `channel_definitions_are_written_as_asked`) |
| `res ` capture and display resolutions, XML, UUID | ✓ | ✓ | CI (`jp2_boxes_are_written`); Interop (OpenJPEG reads a JP2 with a resolution box) |
| ICC matrix/TRC, `curv`, `para` 0–4 | ✓ | — | CI (`curves_by_their_definitions`, `srgb_by_matrix_and_curves_is_srgb`) |
| ICC `lut8`, `lut16`, `lutAtoB` | ✓ | — | CI (`rgb_lut8_to_lab`, `lut16_to_xyz_interpolates`, `cmyk_lut16_to_lab`, `lut_a_to_b_with_every_part`) |
| Grey, RGB, CMYK, CIELAB, n-colour; four intents; Bradford; black-point compensation | ✓ | — | CI (14 tests in `tests/icc.rs`) |
| ICC `D2Bx` floating point; output other than sRGB, linear sRGB or D50 XYZ | — | — | — |

## Motion JPEG 2000

| Feature | Read | Write | Verified by |
|---|---|---|---|
| Frames, several video tracks | ✓ | ✓ | Interop (FFmpeg); CI |
| Fields (`fiel`), two codestreams a frame | ✓ (woven) | ✓ | CI (`mj2_fields_audio.mj2` fixture, round trips) |
| Edit lists, composition offsets, 64-bit chunk offsets, compact sample sizes | ✓ | edit lists of copied tracks | CI (`wide_chunk_offsets_read_back`, `mj2_frames_are_found`) |
| Audio and other tracks | listed, samples as stored | copied as stored | CI |

## JPIP (T.808)

Within the subset that [Standards coverage](coverage.md) lists (requests, data-bins, cache
model, sessions, JPP and JPT streams): CI, 22 tests including an end-to-end server and
client. Multiple codestreams, `context`, metadata-bins other than 0, uploads and the
HTTP-TCP and UDP transports are not implemented.

## Interfaces

| Interface | What it offers | Tests | In per-push CI |
|---|---|---|---|
| Rust engine (`emuella-j2k-engine`) | Decode any source, encode, JP2/JPX/MJ2, ICC | 140 tests | ✓ |
| Rust facade (`emuella-j2k`) | Upstream's API; the engine behind it with `general` | Upstream's suite; conformance | Without `general` only |
| CLI (`emuella-j2k-tool`, the `emuella-j2k` command) | info, decode, encode (every Part 2 coding option), mj2, jpx, serve, fetch | 20 tests | ✓ |
| C API (`emuella-j2k-capi-engine`, `emuella_j2k.h`) | probe, open, decode, encode, write JPX (layers, composition, extensions) and MJ2 | 24 tests and a C program | ✓ |
| Python (`python/`, PyO3) | decode, info, encode, MJ2 and JPX reading and writing | 50 tests | Nightly |
| WebAssembly (`wasm/`) | decode, info, encode, JPX writing, to RGBA | 11 host tests and a Node smoke test | Nightly |
| Fuzz targets (`fuzz/`) | 7 targets, 3 saved regressions | libFuzzer, and a stable replay | Nightly |

## Gaps and known limitations

- **28–31-bit samples.** The encoder refuses them; the decoder refuses any subband needing
  more than 30 magnitude bit-planes, which includes lossless coding at those depths. The
  nightly interop run lists OpenJPEG's 28–31-bit lossless files as known failures.
- **HTMIX has no independent check.** OpenJPEG 2.5.0 refuses our HTMIX codestreams ("failed
  to read the header"); whether it lacks HTMIX or the header is at fault is not settled.
- **Part 2 array-based transforms.** OpenJPEG 2.5.0 rejects our MCT/MCC segments ("Invalid
  multiple component transformation"), and its encoder ignores `-m`, so no independent
  implementation has read or written one alongside ours. Which side departs from T.801 is
  unconfirmed.
- **No independent implementation** of any Part 2 extension, JPX compositing or JPIP was
  available: these are checked by the engine against itself and by hand-worked values only.
  The readings of T.801's misprints (SERM's example, C-3's sign, K-3's normalization, the
  QPD/QPC field sizes, the extended SOT's length and others) wait on a check against another
  implementation such as Kakadu.
- **Not read:** shaped regions of interest (Annex L), arbitrary non-symmetric kernels, single
  sample overlap and code-block anchor points; all refused by name.
- **The `general` feature changes the facade's contract.** With it, 12 of upstream's tests
  fail (`scripts/nightly/known-general-failures.txt`): the engine decodes inputs the native
  routes are specified to refuse, such as damaged entropy data or unusual channel
  definitions, instead of failing without touching the caller's buffers. Which behaviour is
  wanted is undecided.
- **The facade without `general`** refuses much of Part 4: COC and QCC overrides, tile-part
  QCD, PPM/PPT, subsampled components with offsets, and ICC or high-bit-depth JP2
  rendering (236 of the conformance checks). The engine handles all of them.
- **Not checked at all:** PLM markers; `D2Bx` ICC profiles; writing palettes.
- **The OpenJPH interop cases** and the WebAssembly build for Node have not yet run: they
  first run in the nightly workflow.

## Running the checks yourself

```sh
# Conformance data (about 380 MB), then the suite with the engine behind the facade
sh scripts/fetch-conformance-data.sh conformance-data
EMUELLA_CONFORMANCE_DATA=$PWD/conformance-data \
  cargo test --release -p emuella-j2k --features general --test conformance -- --nocapture

# Interoperability (needs opj_compress/opj_decompress, ffmpeg; ojph_* optional)
cargo build --release -p emuella-j2k-tool
python3 scripts/nightly/interop.py --tool target/release/emuella-j2k-tool
```

The nightly workflow runs both, with the Python, WebAssembly, fuzzing and `general` checks,
at 16:17 UTC, or on demand from the Actions tab.
