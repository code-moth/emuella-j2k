# Planned

Work that is not done yet, grouped by area. Nothing here is scheduled; the list records what
is known to be missing so that it can be picked up later.

## Encoder: quality and control

### Exact wavelet gains for small tiles

Rate allocation by bits per pixel and by PSNR (`layers`, `layer_psnr`) estimates each
block's contribution to image distortion from fixed synthesis gains. On tiles narrower
than a few times 2^levels, boundary extension raises the real gains, and the error is
underestimated by up to ten times, so layers miss their targets there. Computing the
gains for the actual tile size, by synthesising impulses, would fix both kinds of target.

### Quantization and coding per component

`EncodeParams` has one quantization step and one code-block style for every component.
Writing QCC and COC would allow a different step, number of decomposition levels or
code-block style per component, for example coarser steps on chroma after the colour
transform. Visual frequency weighting of the steps could follow from the same work.

### ROI shift per tile

Max-shift ROI (`roi`) writes one shift per component in the main header, sized to the
component's largest magnitude bit-plane count, and is refused when twice that exceeds
30 bits, which rules out fine 9-7 steps. Writing RGN in tile-part headers, with a shift
sized to the background magnitudes actually present in each tile, would lift that limit
for most images.

### Refinement in later HT layers

With HT blocks cut by depth, layers after the first cannot refine a block: each block
keeps the choice made for the first layer. Targets by bits per pixel and by PSNR are
both affected.

## Decoder: Part 2 extensions refused today

The engine refuses these Part 2 (ITU-T T.801 | ISO/IEC 15444-2) extensions by name
rather than guess at them, because they were written without the standard's text at
hand (see [the reviewer checklist](review/unverified-points.md)). The second edition
(T.801 (06/2021), with the amendments and corrigenda folded in) is now at hand, so each
can be implemented from it.

- **The reversible decorrelation component transform (J.3.1.1.3, SERM)**, MCT and MCC
  segments in tile-part headers or split over several segments, and a CBD stating another
  number of components than SIZ. (Arbitrary decomposition styles, ADS, and the dependency
  and wavelet component transforms are now read.)
- **DC offset (DCO, Annex B).**
- **Variable scalar and trellis-coded quantization (Annexes C and D)**, quantization
  styles 3–5, 9 and 10, and the QPD/QPC marker segments.
- **Visual masking (Annex E).**
- **Non-linear point transforms of the gamma and lookup-table types (Annex K).** The
  binary-complement type is already supported.
- **ROI shapes (rectangles and ellipses, Annex L).**
- **Code-block anchor points (Scod bits 3 and 4) and single sample overlap** (Rsiz bit
  4, with an extra SPcod/SPcoc field; Annex I), refused today when set.
- **Block coder extensions (Scod bit 5 and SXcod; Annex P, from Amendment 4).** Raw
  significance and refinement passes starting from the 2nd, 3rd or 4th significant
  bit-plane instead of the 5th. A small change to Tier-1's bypass start, for decoding and
  encoding.
- **RLT (precinct lengths in tile-part headers, new in 2021).** Refused today as an unknown
  marker; skipping it by its length, as PLT is skipped, would let such files decode.
- **Rsiz 0x0400 (arbitrary shaped ROI) and 0x0800 (precinct-dependent quantization)** are
  ignored today; they should be refused by name until implemented.

## JPX file format (Annex M)

- **Fixes to the writer and reader, from the 2021 text** (details in the
  [reviewer checklist](review/unverified-points.md)): instruction sets' LIFE flag is
  ITYP 0x0008, not 0x0004; deprecated reader-requirement features dropped and feature 25
  listed with 26; `ftyp` MinV 1; `colr` APPROX 1; `copt` GREPT repeats carried out.
- **Boxes not read yet:** pixel format (`pxfm`, for floating point and fixed point
  samples, with NLT type 3), compositing layer extensions (`jclx`, `jlxi`), multiple
  codestream boxes (`j2cx`, `j2ci`), instruction rotation (ROT), and `colr` method 5
  (H.273 parameters).

## Speed

- **PLT in the engine's decoder.** The encoder writes PLT (`plt`), and the facade's
  bounded routes check it, but the engine reads every packet header in a tile to decode a
  region or a reduced resolution. Using PLT, where present, to go straight to the packets a
  request needs would save that walk on large tiles.

- **HTJ2K block decoding.** The cleanup pass now decodes each quad row in two passes
  (codewords, MEL and UVLC, then MagSgn), with the UVLC prefixes from one table and the
  bit readers' stuffing tests made a word at a time. On Bretagne2 lossless that took the
  whole decode from about 205 to 168 ms on one thread, the blocks from about 120 to 83 ms.
  What is left is mostly the MagSgn pass's arithmetic on each sample (about 55 ms), which
  wider lanes would help, and outside the blocks about 85 ms (packet headers, the wavelet,
  plane zeroing, the colour transform and output). OpenJPH without SIMD took about 139 ms
  on a different machine; it has not been measured beside this.
- **Tile-component planes built without zeroing.** Each decode zeroes the whole plane
  before the blocks fill it, though the blocks cover it exactly. Building it row by row,
  with a coverage check and a fallback, would save a few milliseconds per decode.
- **AVX2 for the 9-7 wavelet.** The inverse 9-7 wavelet is compute-bound at SSE2 width;
  wider lanes are the remaining lever. That needs `target_feature` calls and therefore
  `unsafe`, which the engine forbids today, so it is a policy decision first.

## Release

- **Publishing to crates.io.** Version 0.1.0 is in the source tree but not tagged or
  published; see [releasing](releasing.md).
