# emuella-j2k for Python

Python bindings for emuella-j2k, a JPEG 2000 and HTJ2K codec in Rust (Apache-2.0). They decode
and encode Part 1, HTJ2K and HTMIX codestreams, bare or in JP2, JPH, JPX and Motion JPEG 2000
files, to and from numpy arrays, through the crate's general engine (`emuella_j2k::engine`).
The GIL is released while the codec works, and one abi3 wheel serves CPython 3.10 and later.

## Build

```sh
python3 -m venv .venv && . .venv/bin/activate
pip install maturin numpy pytest
maturin develop --release        # or: maturin build --release
pytest
```

This directory is a Cargo workspace of its own, excluded from the root one (as `fuzz/` is).

## Use

```python
import numpy as np
import emuella_j2k as j2k

rgb = np.zeros((480, 640, 3), np.uint8)

data = j2k.encode(rgb)                                   # lossless Part 1 codestream
data = j2k.encode(rgb, format="jp2", lossless=False, rates=[0.5, 2.0])  # 9-7, two layers
data = j2k.encode(rgb, format="jph")                     # HTJ2K in a JPH file

image = j2k.decode(data)                                 # (480, 640, 3) uint8
thumb = j2k.decode(data, reduce=2)                       # (120, 160, 3)
crop = j2k.decode(data, area=(100, 50, 300, 250))        # x0, y0, x1, y1, full resolution
j2k.info(data)                                           # dict: size, components, COD, JP2 boxes
```

### `decode(data, *, reduce=0, layers=None, area=None, components=None, codestream=0, frame=0, apply_jp2=True, max_samples=None, threads=None, to_srgb=False)`

`data` is `bytes` (read without a copy), any other buffer (`bytearray`, `memoryview`, a numpy
array; copied once), or a path. The result is `(height, width)` for one component and
`(height, width, components)` for more, in the smallest of uint8, uint16, int16 and int32 that
holds every component's precision and sign. **Where the components differ in size** (4:2:0
chroma, say), the result is a list of 2-D arrays, one a component, each in its own dtype.

- `reduce`: resolution levels to discard, each halving the size.
- `layers`: decode only the first quality layers.
- `area`: `(x0, y0, x1, y1)` on the full-resolution reference grid, clipped to the image.
- `components`: indices of the components to deliver, in that order (skips `apply_jp2`).
- `codestream`: a JPX file's codestream (in an MJ2 frame, 1 is the second field).
- `frame`: a Motion JPEG 2000 file's frame.
- `apply_jp2`: map a JP2/JPX file's palette and channel definitions as OpenJPEG does. No colour
  space conversion is done unless `to_srgb` asks for it.
- `to_srgb`: deliver a file's colours in sRGB: through its ICC profile where it has one, from
  sYCC where it says so (as Pillow does with YCbCr), as they are for sRGB and greyscale.
  Subsampled sYCC and other enumerated spaces raise `UnsupportedError`; it needs `apply_jp2`
  and no `components`.
- `max_samples`: refuse (with `LimitError`) to deliver more samples than this.
- `threads`: threads to decode on; by default every core.

### `encode(array, *, ...)`

`array` is uint8, uint16, uint32, int8, int16 or int32, `(height, width)` or
`(height, width, components)`, or a list of 2-D arrays (one a component, possibly of different
dtypes) sized by `subsampling`, a `(dx, dy)` for each. The precision is the dtype's for 8 and 16
bits and the bits the samples need for 32; `precision=` states fewer.

- `lossless=True` codes with the reversible 5-3 wavelet; `lossless=False` with the 9-7,
  quantized by `step` (a fraction of the range, default 1/256).
- `rates`: quality layers of these bits per pixel, rising; `math.inf` for everything left (a
  lossless file with lossy preview layers is `rates=[0.5, math.inf]`). `psnr`: layers by
  decibels instead.
- `ht=True` writes HTJ2K code-blocks (the default for `format="jph"`); `mixed=True` HTMIX.
- `tiles=(w, h)`, `progression` (LRCP, RLCP, RPCL, PCRL, CPRL), `codeblock=(w, h)` (powers of
  two), `levels`, `mct` (default on for three or more alike components), `sop`, `eph`, `tlm`,
  `plt` (PLT packet lengths, as Pillow's `plt=True`), `comment`.
- `origin=(x0, y0)`: the image's offset on the reference grid; `tile_origin=(x, y)`: the tile
  grid's, at or before the image's (Pillow's `offset` and `tile_offset`).
- `precincts`: `(w, h)` for every resolution, or a list of them, lowest resolution first (the
  last repeated for the rest); powers of two (Pillow's `precinct_size`, though OpenJPEG halves
  one size for each lower resolution where this repeats it).
- `format`: `"j2k"` a bare codestream (HTJ2K too when `ht`), `"jp2"`, `"jph"`, or `"jpx"`.
  JP2 and JPH files are grey or sRGB by the component count, or `icc_profile`'s, or
  `color_space`'s: `"srgb"`, `"grey"`, `"sycc"` or `"cmyk"` (or the number; any number for
  JPX), as Pillow labels its YCbCr and CMYK images. The samples are written as given; `"sycc"`
  takes Y, Cb and Cr and turns `mct` off by default.
- For JP2 and JPH files: `icc_profile` (bytes, a restricted profile, in place of the enumerated
  colour space), `xml` (a str or a list of them, one box each), `xmp` (bytes or str, in the XMP
  `uuid` box), `capture_resolution` and `display_resolution` (`(across, down)` in pixels per
  metre; Pillow's `dpi` is the capture resolution times 0.0254).
- `cinema_mode`: `"cinema2k-24"`, `"cinema2k-48"` or `"cinema4k-24"` (Pillow's names): a
  digital-cinema codestream of three 12-bit components (`precision` defaults to 12), as wide
  or as high as 2048×1080 or 4096×2160, cut to the profile's size caps; arguments left at their
  defaults take the profile's settings, and what it does not admit is refused.
- `alpha`: what a file says the last component is: by default straight alpha of a 2nd or 4th
  component; `True` or `"straight"`, `"premultiplied"`, or `False` or `"none"` (all colour).
- `threads`: by default every core; the output does not depend on it.

### `info(data, *, codestream=0, frame=0) -> dict`

`format`, `codestreams` (or `frames` and `timescale` for MJ2), `width`, `height`, `origin`,
`tile_size`, `tile_origin`, `tiles`, `components` (each `precision`, `signed`, `subsampling`,
`width`, `height`), from the COD marker `progression`, `layers`, `levels`, `codeblock`,
`reversible`, `mct`, `sop`, `eph`, `ht`, `mixed`, then `comments`, `jp2` (header boxes, colour
space, `icc` and the `icc_profile` bytes, channel definitions, component mapping, palette, and
`capture_resolution` and `display_resolution` in pixels per metre; None for a bare codestream),
and a JP2, JPH or JPX file's top-level `xml` boxes (a list of str) and `xmp` packet (bytes or
None).

### Motion JPEG 2000 and JPX

- `mj2_frames(data, *, track=None)`: the video track: `track`, `width`, `height`,
  `timescale`, `fields` (the `fiel` box's count and order), `top_first`, `jp2`, and `frames`,
  each with its `codestream` (bytes), `second_field`, `time`, `duration` and `presentation`.
  `decode(data, frame=n)` decodes a frame directly, a frame of two fields woven (`field=1` or
  `2` for one alone; `track=` for another video track).
- `mj2_tracks(data)`: every track: kind, handler, codec, timing, size and fields or channels,
  bits and rate, edit list. `mj2_track_samples(data, track)`: a track's samples as stored.
- `mj2_write(codestreams, *, timescale=25, frame_duration=1, second_fields=None,
  top_first=True, audio=())`: one video track, a codestream a frame (or two fields), with the
  audio tracks of other ISO media files copied in.
- `jpx_codestreams(data)`: a JPX file's codestreams, fragments joined.
- `jpx_write(codestreams, *, color_spaces=None, fragment_size=None)`: one compositing layer
  each; `color_spaces` enumerated (16 sRGB, 17 greyscale, 18 sYCC, ...).

### Errors

Every codec failure raises a `J2kError`: `CorruptError` (with `TruncatedError` under it),
`UnsupportedError`, `LimitError` and `RequestError` (an area outside the image, a codestream,
frame or component the file lacks, a reduction past the levels coded). Bad arguments raise
`ValueError` or `TypeError`.

## Tests

`pytest` covers lossless round trips (8 and 16 bits, grey, RGB, RGBA, signed, 32-bit, all four
formats), lossy quality, layers, reduction and areas, subsampled components, MJ2 and JPX, the
errors, and threads. Where Pillow has OpenJPEG, it is also used as a black-box reference:
Pillow reads what this package writes, and this package reads what Pillow writes, sample for
sample, and with origins, tile origins and precincts both ways; its YCbCr rendering against
`to_srgb`; its `dpi` against our resolution; and, where the Pillow has them, XML and XMP both
ways.
