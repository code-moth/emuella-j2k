# Rust programmer's guide

The `emuella-j2k` crate offers two APIs over one codec:

| | The **facade** (`emuella_j2k::*`) | The **engine** (`emuella_j2k::engine`) |
|---|---|---|
| Shape | Typed options, caller-owned output, `inspect` before decode, structured `J2kError` | Plain parameters and `Vec<Plane>` of `i32` samples |
| Decodes | Every codestream the engine decodes (with `general`) | Every Part 1 and HTJ2K codestream, HTMIX, and Part 2 but shaped ROI, non-symmetric kernels and SSO |
| Extras | Decode into your own buffers, reusable workspaces, prepared requests, resource-bounded encode | Any `Source`, reductions, layers, stop flags, JP2/JPX/MJ2, ICC, JPX rendering, the full encoder |
| Best for | Applications that want a stable, typed contract | Anything else, and everything the facade does not expose |

Most new code should start with the engine: it is what the CLI, C API, Python and WebAssembly
bindings use.

## Features

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | standard library; required by the engine |
| `general` | yes | the engine behind the facade's decode calls, and `emuella_j2k::engine` itself |
| `parallel` | no | the facade's routes on threads (rayon), and the engine on every core by default |
| `simd` | no | vector kernels in the routes' transforms, with scalar fallbacks |

```toml
emuella-j2k = { git = "https://github.com/code-moth/emuella-j2k", features = ["parallel"] }
```

The lower crates (`emuella-j2k-core`, `-codestream`, `-tier1`, …) are internal; their APIs can
change in any release.

---

## The engine

### Decoding

```rust
use emuella_j2k::engine::{self, DecodeParams};

let bytes = std::fs::read("image.jp2")?;
let (codestream, jp2) = engine::codestream_of(&bytes)?;   // bare codestream, JP2 or JPH
let cs = engine::parse(codestream)?;                       // main header + tile-part index

let h = &cs.header;                                        // image area: x0 <= x < x1, y0 <= y < y1
println!("{}x{}, {} components, {} tiles",
    h.x1 - h.x0, h.y1 - h.y0, h.components.len(), h.tile_count());

let planes = engine::decode(&cs, &DecodeParams {
    area: Some((1000, 1000, 2024, 1768)),   // reference grid, full resolution, end exclusive
    reduce: 1,                              // half size
    components: None,                       // all, in order
    layers: Some(2),                        // first two quality layers
    threads: 8,
    max_samples: Some(64 << 20),
})?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`parse` reads only the main header and each tile-part's SOT marker. `decode` then reads the
tile-parts of the tiles the area meets. Each `Plane` has `component`, `width`, `height`, `x0`,
`y0` (its first column and row on the component's own grid at the reduction), `precision`,
`signed`, and `data: Vec<i32>` row by row.

`DecodeParams` fields:

| Field | Meaning | Default |
|---|---|---|
| `area` | `(x0, y0, x1, y1)` on the full-resolution reference grid, clipped to the image | whole image |
| `reduce` | resolution levels discarded | 0 |
| `components` | codestream components to deliver, in this order | all |
| `layers` | quality layers to decode | all |
| `threads` | 0 or 1: the calling thread | 0 |
| `max_samples` | most samples the planes may hold together | no limit |

To stop a decode from another thread, use `decode_stoppable(&cs, &params, Some(&flag))` with an
`AtomicBool`; it returns `Error::Stopped` soon after the flag is raised. To stop on a condition
of your own, such as a deadline or a cancellation your application already tracks, use
`decode_with_stop(&cs, &params, &|| deadline_passed())`: the decode calls the function where it
would read the flag, on whichever of its threads is working, and returns `Error::Stopped` once
it returns true. The function must be `Sync`.

### Reading from files and remote storage

`engine::open` takes any `Source`: a length and positioned reads. Only the bytes a decode needs
are read, so a window of a 10 GB file on object storage costs a few small reads.

```rust
use emuella_j2k::engine::{self, Source};
use std::os::unix::fs::FileExt;

struct FileSource(std::fs::File, u64);
impl Source for FileSource {
    fn len(&self) -> u64 { self.1 }
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        self.0.read_exact_at(buf, offset)
    }
}

let f = std::fs::File::open("huge.j2k")?;
let len = f.metadata()?.len();
let cs = engine::open(FileSource(f, len))?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

For a codestream inside a file, wrap the source in `engine::Window::new(&source, offset, len)`.
`[u8]` slices are sources already.

### Presentation: JP2 palettes, channel definitions, ICC

`codestream_of` returns the file's `Jp2Info` (header boxes, colour space, ICC profile, channel
definitions, palette, component mapping). Apply it to the decoded planes:

```rust
use emuella_j2k::engine::{self, icc::{self, IccOptions}};

# let bytes = std::fs::read("image.jp2")?;
let (codestream, jp2) = engine::codestream_of(&bytes)?;
let cs = engine::parse(codestream)?;
let mut planes = engine::decode(&cs, &Default::default())?;
if let Some(info) = &jp2 {
    planes = engine::apply_jp2(planes, info)?;                  // palette, cdef order
    planes = icc::apply_icc(planes, info, &IccOptions::default())?;  // ICC colours to sRGB
}
# Ok::<(), Box<dyn std::error::Error>>(())
```

`IccOptions` has `intent` (`Intent::RelativeColorimetric` by default), `output`
(`IccOutput::Srgb`, `LinearSrgb` or `XyzD50`), `bits` (output precision; `None` keeps the
input's, 8 to 16 bits; floats are available through `IccTransform`), `threads`, and `bpc`
(`Bpc::Auto`, `On`, `Off`). `IccProfile::parse`, `IccTransform::new` and
`IccTransform::apply_planes` give finer control. See [Colour and presentation](colour.md).

### Encoding

```rust
use emuella_j2k::engine::{self, EncodeComponent, EncodeParams, Progression, TileParts};

# let (w, h) = (1024u32, 768u32);
# let (r, g, b) = (vec![0i32; (w*h) as usize], vec![0i32; (w*h) as usize], vec![0i32; (w*h) as usize]);
let comps = [&r, &g, &b].map(|s| EncodeComponent {
    samples: s, precision: 8, signed: false, dx: 1, dy: 1,
});
let params = EncodeParams {
    width: w, height: h,
    reversible: false, step: 1.0 / 256.0,    // 9-7
    layers: vec![0.25, 1.0, 4.0],            // three layers, bits per pixel
    progression: Progression::Rpcl,
    precincts: vec![(7, 7), (8, 8)],         // 128x128 at the lowest resolution, then 256x256
    tile_size: Some((512, 512)),
    tile_parts: TileParts::ByResolution,
    tlm: true,
    jp2: true,
    threads: 8,
    ..Default::default()
};
let jp2 = engine::encode(&comps, &params)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`EncodeParams` (defaults in brackets):

| Group | Fields |
|---|---|
| Image | `width`, `height`, `x0`, `y0` [0] |
| Tiles | `tile_size` [one tile], `tile_origin` [(0, 0)], `tile_parts` [`TileParts::One`; `ByResolution`, `ByComponent`] |
| Wavelet | `reversible` [true], `step` [1/256 of the range], `levels` [5], `decomposition` [none: Part 2 DFS, one entry per level], `sub_levels` [none: Part 2 ADS, `SubLevels { most, splits }`], `kernel` [none: Part 2 ATK, `Kernel::reversible_53()`, `irreversible_53()`, `irreversible_97()`] |
| Quantization | `dead_zone` [0: Part 2 variable scalar quantization, -1 to below 1], `tcq` [false: Part 2 trellis coded quantization], `guard_bits` [2] |
| Components | `mct` [true], `array_mct` [none: Part 2 matrix and offsets], `dc_offsets` [none: Part 2 DCO, one a component], `nlt` [none: `NonLinearity::BinaryComplement`, `Gamma { e, s, t, a, b }` or `Lut { dmin, dmax, values }`, the samples mapped by the curve's inverse] |
| Blocks | `code_block` [(6, 6) exponents: 64×64], `code_block_style` [0], `bypass_extension` [0: Part 2 Annex P, with bypass, 1–3 start raw passes at the 2nd–4th bit-plane], `ht` [false], `mixed` [false] |
| Packets | `precincts` [none: maximal], `progression` [`Lrcp`], `progression_changes` [none], `sop`, `eph`, `tlm` [false], `plt` [false], `packed_headers` [`Inline`; `Main` for PPM, `TileParts` for PPT] |
| Rate | `layers` [one layer, every pass; bits per pixel, rising, `f64::INFINITY` for every pass], `layer_psnr` [none; dB, rising] |
| ROI | `roi` [none: `Roi { x0, y0, x1, y1, components }`, max-shift] |
| Profile | `cinema` [none: `Cinema::Cinema2k24`, `Cinema2k48`, `Cinema4k24`; start from `EncodeParams::cinema(width, height, profile)`, which gives settings the profile admits] |
| File | `jp2` [false: a bare codestream; true: JP2, or JPH when `ht`], `jp2_boxes` [`Jp2Boxes`: `icc_profile`, `color_space` [none: grey or sRGB by colours; 16, 17, 18 or 12], `capture_resolution`, `display_resolution`, `xml`, `uuid`, `channels`], `comment` |
| Work | `threads` [1]; the output does not depend on it |

Components may be subsampled (`dx`, `dy`); each then holds
`ceil((x0 + width) / dx) - ceil(x0 / dx)` by the like rows. Precision is 1 to 31 bits, signed
or not. The [encoding guide](encoding-guide.md) helps choose values.

### Errors

Every engine call returns `engine::Result<T>`, whose `Error` is one of:

| Variant | Meaning |
|---|---|
| `Truncated(msg)` | the data ends before what its markers say it holds |
| `Corrupt(msg)` | the data breaks the standard |
| `Unsupported(msg)` | valid, but uses a feature the engine does not implement (named in `msg`) |
| `Limit(msg)` | the request would pass a limit (`max_samples`, memory a header asks for, …) |
| `Request(msg)` | the request does not fit the file (an area outside the image, a missing component, a reduction past the levels coded, …) |
| `Stopped` | the stop flag was raised |

See [Limits, untrusted input and errors](limits-and-errors.md).

### Containers

| Function | Does |
|---|---|
| `codestream_of(bytes)` | the codestream of a bare codestream, JP2 or JPH file, and its `Jp2Info` |
| `jpx(bytes)` | a JPX file's `codestreams` (fragments joined), each with its `Jp2Info`, and its reader `requirements` |
| `jpx_file(&[codestreams], &JpxParams)` | writes a JPX file: `color_spaces`, `fragment_size`, `layers` (registration, opacity, channel definitions, H.273 colour, pixel formats), `composition`, `extensions` (`JpxExtensionParams`, `JpxGroupParams`), `multiple_codestreams` |
| `jpx_scene(bytes)`, `jpx_render(bytes, frame, &RenderOptions)` | reads a composition and renders frame *n* as RGB(A) or grey(+alpha) planes |
| `JpxScene::presentation(t)`, `render_frame(FrameRef, …)` | a presentation thread's frames, compositing layer extensions included, and one of them rendered (durations cut short at LIFE-START) |
| `Codestream::codestream_components()` | SIZ's components, where Part 2's component transform makes the image's (`header.components`) from them |
| `mj2_frames(bytes)` | the first Motion JPEG 2000 track: `width`, `height`, `timescale`, `fields`, `frames` (each `codestream`, `second_field`, `time`, `duration`, `presentation`) |
| `mj2_tracks`, `mj2_track_frames`, `mj2_track_samples` | every track of a movie; frames of any MJ2 track; samples of any track as stored |
| `weave_fields(first, second, top_first)` | two decoded fields woven into a frame |
| `mj2_file(&[codestreams], &Mj2Params)` | one video track (`timescale`, `frame_duration`) |
| `mj2_movie(&[Mj2VideoTrack], &[Mj2Samples])` | several video tracks, fields, and tracks copied from other files |

Details and examples are in [Containers](containers.md).

### Lower-level geometry

`tile_layout`, `tile_packets` and `main_header_bin` expose resolutions, precincts and the
packets of each, as JPIP uses them. They are stable enough to build on, but less polished than
the rest.

---

## The facade

The facade's contracts are typed and `#[non_exhaustive]`: build options from `Default` and match
errors with a wildcard arm.

| Task | Entry points |
|---|---|
| Inspect without decoding | `inspect(&bytes, &InspectOptions) -> Metadata` |
| Decode a whole image | `decode(&bytes, &DecodeOptions) -> Image` |
| Discover the shape, then decode into your buffers | `decode_shape`, `decode_into` |
| Region, reduction, components | `decode_partial`, `decode_partial_into` (`PartialDecodeOptions`: `region`, `tile`, `resolution`, `components`, `max_quality_layers`, `limits`) |
| Rendered (grey/RGB/RGBA) partial output | `decode_rendered_partial*` |
| Encode Part 1 | `encode(ImageView, &EncodeOptions)`, `encode_into` |
| Encode HTJ2K | `encode_htj2k`, `encode_htj2k_jph`, `encode_htj2k_lossy`, `encode_htj2k_lossy_jph` |
| Bounded resources | `encode_with_limits`, `lossless_encode_requirements`, `DecodeLimits` |
| Reuse allocations | `Part1DecodeWorkspace`, `Htj2kDecodeWorkspace`, `decode_*_with_workspace` |

```rust
use emuella_j2k::{decode, DecodeMode, DecodeOptions, ImageData};

let bytes = std::fs::read("image.jp2")?;
let mut opts = DecodeOptions::default();
opts.mode = DecodeMode::Rendered;          // grey, RGB or RGBA; Components for native samples
let image = decode(&bytes, &opts)?;
println!("{}x{}", image.info.width, image.info.height);
match image.data {
    ImageData::Interleaved(bytes) => { /* … */ }
    ImageData::Planes(planes) => { /* … */ }
    _ => {}
}
# Ok::<(), emuella_j2k::J2kError>(())
```

### How the facade chooses a decoder

The facade holds specialised *routes* for common profiles and the general engine (with the
`general` feature, on by default):

- every **irreversible (9-7)** codestream goes to the engine first, because its samples match
  OpenJPEG's and the routes' differ by one in places;
- **whole reversible Part 1** images go to the engine too (it is faster, and all samples agree);
- **reversible HTJ2K**, and **partial** decodes of the reversible wavelet, stay with the routes;
- anything a route refuses falls through to the engine;
- rendered output of palettes, sYCC with channel definitions and ICC-coloured files is produced
  by the engine where the routes refuse it.

Without `general` the facade decodes only what its routes admit, and refuses the rest.
`examples/route_compare.rs` measures the routes against the engine.

---

## Threads

- The engine uses the threads you ask for in `DecodeParams::threads` and `EncodeParams::threads`.
- With `parallel`, the facade's routes run on rayon and route decodes to the engine use every core.
- Output never depends on the number of threads.

## Examples in the repository

- `crates/emuella-j2k/examples/`: `decode_dump`, `decode_timing` (time and hash decodes),
  `route_compare` (build without `general`).
- `crates/emuella-j2k-engine/examples/`: `engine_bench`, `engine_dump`, `engine_encode`,
  `mj2_dump`, `mj2_make`, `jpx_make` (the CLI supersedes the last five for everyday use).

Run with `cargo run --release -p <crate> --example <name> -- <args>`.
