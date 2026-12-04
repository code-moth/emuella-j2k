# Python guide

The `emuella_j2k` package wraps the engine for Python with numpy arrays. One abi3 wheel serves
CPython 3.10 and later. The GIL is released while the codec works, so threads decode in parallel.
The full function reference is [`python/README.md`](../../python/README.md); this page is the
task-oriented companion.

## Installing

From a release's wheel (Linux manylinux2014 or Windows):

```sh
pip install emuella_j2k-0.1.0-cp310-abi3-<platform>.whl
```

From source:

```sh
cd python
pip install maturin numpy
maturin develop --release      # into the active virtual environment
```

## Decoding

```python
import emuella_j2k as j2k

img = j2k.decode("photo.jp2")                      # path, bytes, bytearray, memoryview or ndarray
img.shape, img.dtype                               # (1944, 2592, 3) uint8

thumb = j2k.decode("photo.jp2", reduce=3)          # 1/8 size
crop  = j2k.decode("photo.jp2", area=(1000, 500, 1512, 1012))   # x0, y0, x1, y1
fast  = j2k.decode("photo.jp2", reduce=2, layers=1)              # quick preview
y_only = j2k.decode("video.j2k", components=[0])
```

The result's dtype is the smallest of uint8, uint16, int16 and int32 that holds every
component. One component gives `(h, w)`, several `(h, w, c)`. **Components of different sizes**
(4:2:0 chroma, say) come back as a list of 2-D arrays.

A JP2 file's palette and channel definitions are applied (`apply_jp2=True`); its colours are
delivered as stored unless you ask for sRGB:

```python
rgb = j2k.decode("photo.jp2", to_srgb=True)   # ICC profile or sYCC converted; sRGB/grey as is
```

`to_srgb` converts through the file's ICC profile where it has one and from sYCC where it says
so (as Pillow renders YCbCr). Subsampled sYCC and other enumerated spaces (CMYK, say) raise
`UnsupportedError`; decode without it and convert yourself.

### Safety on untrusted files

```python
try:
    img = j2k.decode(data, max_samples=50_000_000, threads=2)
except j2k.LimitError:
    ...                 # too big for this service
except j2k.UnsupportedError as e:
    ...                 # valid JPEG 2000 using an unimplemented feature
except j2k.CorruptError:
    ...                 # broken data (TruncatedError is a CorruptError)
```

`RequestError` means the request did not fit the file (an area outside the image, a frame it
lacks). All four derive from `J2kError`.

### Inspecting

```python
meta = j2k.info("photo.jp2")
meta["width"], meta["height"], meta["levels"], meta["layers"], meta["progression"]
meta["ht"], meta["reversible"], meta["jp2"] and meta["jp2"]["color_space"]
meta["origin"], meta["tile_origin"], meta["xml"], meta["xmp"]
meta["jp2"]["icc_profile"], meta["jp2"]["capture_resolution"]   # bytes; pixels per metre
```

## Encoding

```python
import math, numpy as np
rgb = np.asarray(pil_image)                               # (h, w, 3) uint8

j2k.encode(rgb)                                           # lossless Part 1 codestream
j2k.encode(rgb, format="jp2")                             # lossless JP2
j2k.encode(rgb, format="jph")                             # lossless HTJ2K (JPH)
j2k.encode(rgb, format="jp2", lossless=False, rates=[0.25, 1, 4])        # 9-7, three layers
j2k.encode(rgb, format="jp2", rates=[0.5, 2, math.inf])  # lossless, with lossy preview layers
j2k.encode(rgb, format="jph", lossless=False, psnr=[38, 44])              # layers by PSNR
j2k.encode(rgb, format="jp2", tiles=(512, 512), progression="RPCL", tlm=True)
j2k.encode(rgba, format="jp2", alpha="premultiplied")
j2k.encode(depth16, precision=12)                         # uint16 holding 12-bit data
j2k.encode([y, cb, cr], subsampling=[(1, 1), (2, 2), (2, 2)], mct=False)  # 4:2:0
j2k.encode([y, cb, cr], subsampling=[(1, 1), (2, 2), (2, 2)], format="jp2",
           color_space="sycc")                    # a JP2 file labelled sYCC
j2k.encode(cmyk, format="jp2", color_space="cmyk")  # four colours, labelled CMYK
j2k.encode(xyz12, cinema_mode="cinema2k-24")      # a DCI 2K frame, 12-bit samples in uint16
j2k.encode(rgb, origin=(16, 16), tiles=(256, 256), tile_origin=(0, 0))
j2k.encode(rgb, precincts=(128, 128))                     # or a list, lowest resolution first
j2k.encode(rgb, format="jp2", icc_profile=icc, xml="<meta/>", xmp=xmp_packet,
           capture_resolution=(300 / 0.0254, 300 / 0.0254))  # 300 dpi, in pixels per metre
j2k.encode(img, codeblock_style="bypass,reset")          # Part 1 code-block style
# Part 2 (JPEG 2000 extensions):
j2k.encode(img, decomposition=[1, 2, 3])                 # each level's split (DFS); sets levels
j2k.encode(img, sub_levels=([3, 1], [3, 2, 0, 3]))       # sub-level decompositions (ADS)
j2k.encode(img, kernel="rev53")                          # the wavelet as an ATK kernel
j2k.encode(rgb, lossless=False, array_mct=matrix9)       # array transform (+ offsets as a pair)
j2k.encode(half_floats_as_int16, nlt="binary-complement")  # Amendment 3's NLT
j2k.encode(img, codeblock_style="bypass", bypass_extension=2)  # Annex P
j2k.encode(img, dc_offsets=[100])                        # DC offsets (DCO), one a component
j2k.encode(img, lossless=False, dead_zone=-0.25)         # dead-zone adjustment (Annex C)
j2k.encode(img, lossless=False, tcq=True)                # trellis coded quantization (Annex D)
j2k.encode(img, nlt=("gamma", 0.45, 4.5, 0.081, 1.099, 0.099))  # gamma-style NLT (Annex K)
j2k.encode(img, nlt=("table", 0.0, 1.0, [0, 0.5, 0.75, 1]))   # table-style NLT
```

Arrays may be uint8, uint16, uint32, int8, int16 or int32. The output does not depend on
`threads`.

## Motion JPEG 2000 and JPX

```python
movie = j2k.mj2_frames(open("clip.mj2", "rb").read())
movie["width"], movie["height"], len(movie["frames"]), movie["timescale"]
frame10 = j2k.decode("clip.mj2", frame=10)                # interlaced frames come back woven

frames = [j2k.encode(f, ht=True) for f in video_frames]
data = j2k.mj2_write(frames, timescale=30000, frame_duration=1001)

streams = j2k.jpx_codestreams(open("pages.jpx", "rb").read())
page2 = j2k.decode("pages.jpx", codestream=1)
data = j2k.jpx_write([j2k.encode(p) for p in pages], fragment_size=1 << 16)
data = j2k.jpx_write(
    [background, logo],
    layers=[{"codestreams": [0]}, {"codestreams": [(1, 1, 1, 0, 0)], "opacity": "last"}],
    composition={"width": 640, "height": 480, "sets": [
        {"instructions": [{"offset": (0, 0)}, {"offset": (16, 16)}]},
    ]},
)
```

`jpx_write`'s `layers` and `composition` are dicts as the stub describes (registration,
opacity, channel definitions, H.273 colour, pixel formats; offsets, sizes, lives, crops and
rotations); `extensions` writes compositing layer extensions boxes, and
`multiple_codestreams` a multiple codestream box.

`mj2_tracks` lists every track; `mj2_track_samples` reads a track's samples as stored;
`mj2_write(..., audio=[...])` copies audio tracks from other ISO media files.

## Working with Pillow and friends

```python
from PIL import Image
Image.fromarray(j2k.decode("photo.jp2")).save("photo.png")
data = j2k.encode(np.asarray(Image.open("photo.png")), format="jph")
```

The test suite uses Pillow's OpenJPEG plugin as a black-box reference: Pillow reads what this
package writes, and this package reads what Pillow writes, sample for sample. Pillow's save
options map to `encode` like this:

| Pillow | emuella_j2k |
|---|---|
| `offset`, `tile_offset`, `tile_size` | `origin`, `tile_origin`, `tiles` |
| `precinct_size`, `codeblock_size` | `precincts`, `codeblock` |
| `num_resolutions` | `levels` + 1 |
| `quality_mode="rates"` / `"dB"`, `quality_layers` | `rates` / `psnr` |
| `irreversible`, `mct`, `progression`, `comment` | `lossless=False`, `mct`, `progression`, `comment` |
| `no_jp2` | `format="j2k"` |
| `xml`, `xmp` (newer Pillow) | `xml`, `xmp` |
| `info["dpi"]` | `info()["jp2"]["capture_resolution"]` × 0.0254 |

Pillow's `cinema_mode`, `plt` and JP2 files labelled CMYK or YCbCr have their equivalents
above (`cinema_mode`, `plt`, `color_space`).

## Tests

```sh
cd python && maturin develop --release && pytest
```
