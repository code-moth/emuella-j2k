# Planned

Work that is not done yet, grouped by area. Nothing here is scheduled; the list records what
is known to be missing so that it can be picked up later.

## Encoder: features Pillow can write

Each feature in this section is something
[Pillow's JPEG 2000 plugin](https://pillow.readthedocs.io/en/stable/handbook/image-file-formats.html#jpeg-2000)
(through OpenJPEG) can write and Emuella cannot. All three need encoder work, not
only new options in the bindings.

### Writing PLT markers

Pillow's `plt=True` writes PLT (packet length) marker segments, which needs
OpenJPEG 2.4.0 or newer. PLT lists the length of each packet in a tile-part so a
reader can find a packet without decoding the ones before it.

Today the encoder writes TLM (tile-part lengths) but never PLT, and the decoder
skips PLT segments when it reads them. Writing PLT would be an encode option
alongside `tlm`; the encoder already knows each packet's length when it writes the
tile-part. The decoder could then use PLT, where present, to reach a packet directly
for regional and reduced-resolution requests.

### JP2 files labelled CMYK or YCbCr

Pillow can write JP2 files whose colour specification says CMYK or YCbCr (sYCC);
CMYK needs OpenJPEG 2.5.3 or newer.

Today the JP2 and JPH writers label a file grey or sRGB by its component count,
or with an ICC profile. Writing these two would add the enumerated colour spaces
CMYK (12) and sYCC (18) to the JP2 writer.

Until then there is a workaround: `jpx_write` takes any enumerated colour space,
so a JPX file can already be labelled CMYK or sYCC. Python's
`decode(to_srgb=True)` already converts sYCC to sRGB on reading.

### Digital-cinema profiles

Pillow's `cinema_mode` writes the 2K profile at 24 or 48 frames per second and
the 4K profile at 24. The image must match 2048×1080 (2K) or 4096×2160 (4K) on
at least one side.

Today the encoder sets only the HT and Part 2 bits of the SIZ profile (`Rsiz`),
never the cinema ones. A cinema mode would set those bits and enforce what the
profile requires of the codestream, including the image size, tiling, code-block
size, progression order and rate limits. The rate limits (a cap per frame and per
component) are the largest part of the work.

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
hand (see [the reviewer checklist](review/unverified-points.md)). Each needs the text.

- **Arbitrary decomposition styles (ADS, Annex F)** and the **dependency and wavelet
  multi-component transforms (Annex J).** Kakadu writes both in practice, so these
  matter most.
- **DC offset (DCO, Annex B).**
- **Variable scalar and trellis-coded quantization (Annexes C and D)**, quantization
  styles 3–10, and the QPD/QPC marker segments.
- **Visual masking (Annex E).**
- **Non-linear point transforms of the gamma and lookup-table types (Annex K).** The
  binary-complement type is already supported.
- **ROI shapes (rectangles and ellipses, Annex L).**
- **The code-block anchor and SSO flags** in COD/COC, refused today when set.

The same text would settle the open questions in the checklist, in particular which
`Rsiz` capability bits stand for arbitrary decomposition and arbitrary kernels: the
encoder may be writing them swapped, which would mis-declare files it writes.

## Speed

- **HTJ2K block decoding.** HTJ2K is where the decoder is furthest behind: about
  220 ms lossless against about 139 ms for OpenJPH without SIMD on the same image. The
  block decoder's time follows branch mispredictions and its chain of dependent bit
  reads, not its instruction count. A real gain probably needs a restructured MagSgn
  decode that reads a quad pair with fewer dependent steps.
- **Tile-component planes built without zeroing.** Each decode zeroes the whole plane
  before the blocks fill it, though the blocks cover it exactly. Building it row by row,
  with a coverage check and a fallback, would save a few milliseconds per decode.
- **AVX2 for the 9-7 wavelet.** The inverse 9-7 wavelet is compute-bound at SSE2 width;
  wider lanes are the remaining lever. That needs `target_feature` calls and therefore
  `unsafe`, which the engine forbids today, so it is a policy decision first.

## Release

- **Publishing to crates.io.** Version 0.1.0 is in the source tree but not tagged or
  published; see [releasing](releasing.md).
