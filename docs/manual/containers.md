# Containers: JP2, JPH, JPX and Motion JPEG 2000

| Format | Extension | Holds | Read | Written |
|---|---|---|---|---|
| Codestream | `.j2k` `.j2c` `.jpc` `.jhc` | one codestream, no file header | ✓ | ✓ |
| JP2 (Part 1 Annex I) | `.jp2` | one codestream, colour, resolutions, metadata | ✓ | ✓ |
| JPH (Part 15) | `.jph` | as JP2, for HTJ2K | ✓ | ✓ |
| JPX (Part 2 Annex M) | `.jpx` `.jpf` | many codestreams, layers, composition, animation | ✓ | ✓ |
| Motion JPEG 2000 (Part 3) | `.mj2` (also `.mov`, `.mp4` with `mjp2` tracks) | video tracks of codestreams, audio | ✓ | ✓ |

## JP2 and JPH

**Read**: the signature, file type and JP2 header boxes: image header, colour specification
(enumerated space, or an ICC profile by method 2 or 3), palette, component mapping, channel
definitions, resolution. `info` lists every box.

**Written**: the codestream with an enumerated colour space (sRGB or grey by component count,
or sRGB, grey, sYCC or CMYK as asked), or an ICC profile; capture and display resolutions; XML and UUID boxes; channel definitions for
straight or premultiplied alpha.

```sh
emuella-j2k encode in.png -o out.jp2 --icc profile.icc --display-dpi 300 --xml meta.xml \
    --uuid 0123456789abcdef0123456789abcdef:payload.bin
```

## JPX

### Reading

`engine::jpx(bytes)` gives each codestream in file order, contiguous or assembled from fragment
tables (fragments within the file), each with its codestream header and compositing layer header
over the JP2 header, and the reader requirements' feature list. `color_space_name` names
enumerated spaces.

### Compositing and animation

`jpx_scene` reads compositing layers and the composition box, with the instructions unrolled
into frames; `jpx_render` (or `JpxScene::render`) renders frame *n*:

1. each layer's codestreams decoded and registered (`creg`);
2. brought to sRGB (from sRGB, greyscale or sYCC, named by enumerated space or by H.273 code
   points in a `colr` method 5 box; other colour through a `ColourConvert` hook);
3. cropped, turned and flipped (ROT), scaled (nearest or bilinear) and placed;
4. composited over the transparent render area with straight, premultiplied or chroma-key
   opacity (`opct`), persisting layers kept for later frames.

Without a composition box the first layer is shown. LIFE 0x7FFFFFFF shows a frame forever,
REPT 65535 repeats a set until it settles into a cycle (`JpxScene::endless`) or `MAX_STEPS`, and
`copt`'s GREPT (T.801 Cor. 3; `Composition::loops`) shows the whole sequence that many more
times after the first, each from a cleared area (`Composition::repeats`), and 255 loops
forever; the scene holds one showing, which a player repeats. `max_samples` and `max_work` in `RenderOptions` bound what a hostile file
can make the renderer do.

> The layouts of `opct`, `creg` and the LIFE persistence bit were written without the standard's
> text to hand; see [`docs/review/unverified-points.md`](../review/unverified-points.md).

### Compositing layer extensions and multiple codestream boxes

Codestreams in multiple codestream boxes (`j2cx`) follow the top-level ones. A compositing
layer extensions box (`jclx`) repeats its codestream and compositing layer headers Mjclx times;
`JpxScene::layers` holds those layers after the top-level ones, each replica's registered
codestreams renumbered, and `JpxScene::extensions` their presentation threads. A global
presentation thread is the composition's frames, then each extension's thread
(`JpxScene::presentation(t)`, `presentation_threads`); `render_frame` draws one, over what
the composition left in the background, its duration cut short where a later extension's
LIFE-START begins (M.11.22). At most 65,535 codestreams and layers.

### Writing

`jpx_file(&codestreams, &JpxParams)` writes one compositing layer per codestream, contiguous or
in fragments (`fragment_size`), each with its own image header and enumerated colour space where
they differ from the first's, and a reader requirements box naming the features used.

`JpxParams::extensions` writes compositing layer extensions boxes after the composition: each
`JpxExtensionParams` takes `repeat` replicas of `codestreams` codestreams (the last ones given,
after the top level's) and its compositing groups' layers, each group but the last with
instruction sets (a presentation thread) and the box with its LIFE-START. A layer's registered
codestreams are numbered as a reader takes them: the top level's as they are, the extension's
first replica's from the top level's count on. `multiple_codestreams` puts the extensions'
codestreams in one multiple codestream box (`j2cx`).

The same parameters are in the C API (`ej2k_write_jpx_with`), Python (`jpx_write`) and
WebAssembly (`jpxWrite`); the command line's `jpx pack` writes one layer a codestream, with
pixel formats and H.273 colour.

### Pixel formats and parameterized colour

A pixel format box (`pxfm`, T.801 M.11.7.8) says how a channel's decoded integers are read:
as fixed point numbers (`PixelFormat::Fixed`), as ISO/IEC/IEEE 60559 floats with a sign bit, the
channel's remaining bits split into exponent and mantissa (`Float`, half floats being 16-bit
channels with 10 mantissa bits), or as RGBE-style mantissa and exponent channels paired through
`cdef` (`Mantissa`, `Exponent`; `mantissa_exponent` joins them). `JpxLayer::pixel_formats`
gives a layer's, and `PixelFormat::value` turns a decoded sample into its number. Floats code
best as signed integers with NLT type 3 (`NonLinearity::BinaryComplement`), which makes their
sign and magnitude two's complement. The renderer draws non-integer channels (fixed point,
floats, and mantissas with the exponent channel associated with their colour, else with the
whole image) as intensities with 1.0 the full one (Table M.24bis's MAXᵢ), clamped to 0 to 1,
NaN as 0. `JpxLayerParams::pixel_formats` writes the box, with features 80 to 82.

`colr` method 5 names a colour space by Rec. ITU-T H.273 code points (`ColourParams`). The
renderer takes BT.709 primaries with the sRGB transfer at full range as sRGB, with the
identity matrix, or sYCC, with BT.601's; others come back as `LayerColour::Parameterized` for a
colour hook. `JpxLayerParams::colour_params` writes one in the layer's colour group, ahead of its
enumerated space. Both are in the Rust API only.
`JpxParams::layers` builds layers of several registered codestreams with opacity and channel
definitions; `JpxParams::composition` adds a render area, repeat count (GREPT) and instruction sets
(offsets, sizes, crops, lives, persistence, reuse).

OpenJPEG decodes the first codestream of a contiguous JPX file exactly (it does not read
fragment tables).

```sh
emuella-j2k jpx pack page1.png page2.png page3.png -o book.jpx --fragment 65536
emuella-j2k jpx info book.jpx
emuella-j2k decode book.jpx -o p2.png --codestream 1
```

## Motion JPEG 2000

### Reading

- `mj2_frames` finds the frames of the first video track (in an MJ2 file, or any ISO media file,
  QuickTime or MP4, with a track of `mjp2` samples): each frame's codestream, time and duration,
  and the second field's codestream where a frame has two.
- `mj2_tracks` lists every track: video (size, `fiel` field coding), audio (codec, channels,
  rate), others by handler, each with timing and edit list.
- `mj2_track_frames` reads any MJ2 track; `mj2_track_samples` any track's samples as stored, with
  decoding and presentation times (composition offsets and edit lists applied). 64-bit chunk
  offsets and compact sample sizes are read.
- `weave_fields` weaves two decoded fields into a frame (the top field's rows the even ones).

FFmpeg's own decode of its QuickTime JPEG 2000 files and the engine's agree exactly, frame by
frame.

### Writing

- `mj2_file` writes one video track, a codestream a frame.
- `mj2_movie` writes several video tracks (progressive, or two fields a frame with a `fiel` box),
  and tracks copied as stored from other ISO media files (audio: PCM `twos`/`sowt`/`lpcm`, AAC,
  …) with their sample descriptions, timing and edit lists, chunks of up to a second interleaved
  by time.

FFmpeg reads such files, decodes their frames as the engine does, and its stream copy of their
audio gives back the source's bytes. **Audio is never decoded.**

```sh
emuella-j2k mj2 pack frames/ -o clip.mj2 --fps 30000/1001 --ht --audio source.mov
emuella-j2k mj2 info clip.mj2
emuella-j2k decode clip.mj2 --frames out/ --format png
emuella-j2k mj2 unpack clip.mj2 -o streams/ --track 1      # the audio track's samples
```

> Field order values, the sample entry height of two-field tracks and `ctts` signedness are
> listed for review in [`docs/review/unverified-points.md`](../review/unverified-points.md).
