# Verification

How the claims in these documents were checked. Reference tools were run only as black boxes
to compare outputs; none of their code is in this repository.

## Conformance suites

`crates/emuella-j2k/tests/conformance.rs` decodes published conformance data with the engine
and with the facade's `decode`, and checks each against the published tolerances. The data is
fetched separately (about 240 MB):

```sh
scripts/fetch-conformance-data.sh conformance-data
EMUELLA_CONFORMANCE_DATA=conformance-data \
  cargo test --release -p emuella-j2k --test conformance -- --nocapture
```

| Set | Tolerance | Engine | Facade |
|---|---|---|---|
| T.803 class 0: p0_01–p0_16, p1_01–p1_07 (26 references) | Tables C.1, C.4 | 26 of 26 | 13 of 13 at reduction 0 |
| T.803 class 1: same codestreams (52 component references) | Tables C.6, C.7 | 52 of 52 | 49 of 49 |
| T.803 JP2 file1–file9 against `jp2_N.tif` | Table G.1, peak 4 | 9 of 9 (ICC files 5, 7, 8 within 1) | 9 of 9, each the engine's exactly |
| OpenJPH HTJ2K set (70 codestreams, 198 components) | stated MSE ±1%, peak +1 | 198 of 198 | 198 of 198 |

Notes: the facade has no resolution reduction, so it runs only the references at reduction 0.
In the HTJ2K set, irreversible files differ from OpenJPH's decodes by one in a few samples (the
engine follows OpenJPEG), hence the margin; lossless files must be exact. One entry,
`simple_enc_irv97_tall_narrow1.j2c`, states figures no decoder at hand reproduces (OpenJPH's own
`ojph_expand` measures what the engine does), so the test uses the measured figures.

## Sample-for-sample agreement with OpenJPEG

The engine's decodes equal OpenJPEG's (built without `-ffast-math`):

- the 57 conformance codestreams of OpenJPEG's test data, at every reduction and layer limit;
- 322 random areas;
- 29 HTJ2K files from OpenJPH and OpenJPEG;
- files the encoder writes, with every group of options.

The CLI was compared with `opj_decompress` 2.5.4 (a fast-math release build) on the 59
conformance files: identical except sYCC files (within one, rounding) and two 9-7 samples of one
file (the build's fast float arithmetic).

`apply_jp2`: the same samples, precision and sign as OpenJPEG's library on the 16 files of its
test data with palettes or channel definitions that it decodes, and the same refusals on 13 more.

## Encoder round trips

- Every lossless encode decodes to the input exactly, in the engine and in OpenJPEG.
- Every lossy file decodes in OpenJPEG to the engine's samples, at every layer.
- OpenJPH's `ojph_expand` reads the JPH files exactly; FFmpeg (main branch, 5 November 2026)
  reads the HTMIX files to the engine's samples and lossless ones to the input.
- Rate control matches OpenJPEG's: 38.4, 42.5 and 50.3 dB on `Bretagne2.ppm` at 0.25, 1 and 4
  bits per pixel, against OpenJPEG's 38.4, 42.5 and 50.3.
- ROI files decode in OpenJPEG to the engine's samples, whole and layer by layer (except with the
  bypass style, which OpenJPEG 2.5.4 misreads).

## Part 2

DFS and ATK files are checked against OpenJPH on a Kakadu-written file and on the encoder's own.
Array transforms are checked on OpenJPEG's permutation files and the encoder's own (no other
decoder at hand reads them). NLT binary complement is checked by hand and on the encoder's files.

The rest of Part 2 was implemented from T.801 (06/2021) and is checked against values worked
by hand from its equations, and by round trips through the encoder where it writes them:
ADS against Figure F.14 and Annex O's FBI and SPACL decompositions; the component transforms
(dependency, decorrelation, SERM, wavelet-based, in series, in tile-part headers, CBD with
another component count) against Annex J's equations and O.3.2's example; DCO, variable
scalar and trellis-coded quantization, visual masking, NLT gamma and tables, NLT in tile-part
headers and QPD/QPC against Annexes B to E and K and A.3.11–12. No other implementation was
at hand to read or write any of them.

## Containers

- **MJ2**: FFmpeg's decode of its QuickTime JPEG 2000 files equals the engine's, frame by frame;
  FFmpeg reads the files `mj2_file` and `mj2_movie` write, decodes their frames as the engine
  does, and its stream copy of copied audio gives back the source bytes.
- **JPX**: OpenJPEG decodes the first codestream of a contiguous JPX file exactly; compositing,
  compositing layer extensions, pixel formats and H.273 colour are checked by round trips and
  by files built box by box from T.801 (06/2021) Annex M; no independent compositor was at
  hand.

## ICC

Against littleCMS 2 (through Pillow's `ImageCms`, unoptimised transforms), random 8-bit images
through 28 profiles: every sample within one, for every intent, and for relative colorimetric
with black-point compensation.

## JPIP

Over a localhost socket, the decode of a window from the rebuilt codestream equals the decode
of that window from the original, sample for sample, on Part 1 (tiles, SOP, EPH), HTJ2K, 9-7 with
PPM in JP2, and PPT with tile-parts by resolution. OpenJPEG's `opj_jpip_transcode` reads the
server's JPT-streams correctly; see the [JPIP guide](../manual/jpip.md#interoperability) for JPP.

## Fuzzing

Seven targets (see [Limits and errors](../manual/limits-and-errors.md#fuzzing)); CI runs each for
20 seconds per run; manual runs of hundreds of thousands of inputs per target found no panics.
Two out-of-memory cases and a compositing case found by fuzzing were fixed and are kept as
regressions.

## Continuous integration

`ci.yml` is started by hand on a pull request's branch and reports CI PASSED or CI FAILED on the
pull request. On Linux: format, clippy with `-D warnings`, every library crate without default
features, the tests (also with the parallel and vector paths), the documentation build; then
lints and tests with `general` and a brief run of each fuzz target; and the Python bindings'
format, lints, a built wheel and its tests. On Windows: lints and tests. The C API's tests build
and run a C program and a C++ header check where a compiler is found. The WebAssembly and
release workflows are run by hand.

## What has not been verified

The points written without the standards' texts are listed in
[`docs/review/unverified-points.md`](../review/unverified-points.md) for a reviewer: the T.803
tolerance tables as transcribed, JPX `opct`/`creg`/LIFE layouts, MJ2 field-order values, and
three black-point detection rules fitted to littleCMS. The Part 2 points have since been
checked against T.801 (06/2021); the readings that remain are of misprints and open choices
in that text (SERM's example, C-3's sign, K-3's normalization, the QPD/QPC field sizes, the
extended SOT's length, CBD output sizes, pixel-format rendering), awaiting an independent
implementation.
