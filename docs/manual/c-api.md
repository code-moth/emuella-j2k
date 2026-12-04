# C and C++ guide

`emuella-j2k-capi` builds the codec as a C library: `libemuella_j2k_capi` (`.so`, `.dylib` or
`.dll`, plus `.a` or `.lib` for static linking), declared by the hand-written, C89-compatible
header `crates/emuella-j2k-capi/include/emuella_j2k.h`. It wraps the engine, so it decodes
everything the engine decodes, from memory: bare codestreams, JP2, JPH and JPX files, and
Motion JPEG 2000 frames.

## Building and linking

```sh
cargo build --release -p emuella-j2k-capi
cc -I crates/emuella-j2k-capi/include app.c -L target/release -lemuella_j2k_capi -o app
LD_LIBRARY_PATH=target/release ./app        # or link the static library
```

A static link also needs the system libraries Rust's standard library uses; the release package's
README names them for each platform (printed at build time by `cargo rustc --release -p
emuella-j2k-capi --lib -- --print native-static-libs`). Release packages
(`emuella-j2k-capi-<version>-<target>.tar.gz` or `.zip`) hold both libraries, the header, the
README, LICENSE and NOTICE.

The header compiles as C89 and as C++ (`extern "C"`).

## Conventions

- **Status codes.** Every call that can fail returns `ej2k_status`: `EJ2K_OK` (0), or
  `EJ2K_ERR_ARGUMENT`, `_TRUNCATED`, `_CORRUPT`, `_UNSUPPORTED`, `_LIMIT`, `_REQUEST`,
  `_STOPPED`, `_INTERNAL`. `ej2k_status_name(s)` names a code.
- **Messages.** `ej2k_last_error()` returns the last failing call's message *on this thread*;
  it stays valid until the next `ej2k_` call on the thread.
- **No panics cross the boundary.** An internal failure is reported as `EJ2K_ERR_INTERNAL`.
- **Opaque handles** (`ej2k_codestream`, `ej2k_image`, `ej2k_buffer`, `ej2k_stop`) are freed by
  their own `_free` function. Freeing NULL is allowed.
- **Versioned structures.** Every option and info structure begins with `struct_size`. Option
  structures are prepared by their `_init` function given `sizeof` the structure; for output
  structures set `struct_size` to `sizeof` before the call, and the library fills up to that size
  and sets it to the bytes written, so the ABI (`EMUELLA_J2K_ABI_VERSION`, now 1) can grow
  by appending fields. Compare `ej2k_abi_version()` with the header's macro at start-up if you
  load the library dynamically.
- **Threads.** Handles can be used from any thread. A codestream handle can be decoded from
  several threads at once; images and buffers are read-only. Decodes and encodes use worker
  threads of their own when you ask for more than one.
- **Booleans** are `uint32_t`: zero is false, anything else true.

## The API

| Group | Functions |
|---|---|
| Library | `ej2k_version`, `ej2k_abi_version`, `ej2k_status_name`, `ej2k_last_error` |
| Probing | `ej2k_probe` (kind: codestream, JP2/JPH, JPX, MJ2; count of codestreams or frames; brand; MJ2 size, timescale, fields, tracks), `ej2k_mj2_frame_info` (a frame's time, duration, second field) |
| Opening | `ej2k_open(data, size, index, flags)` → `ej2k_codestream`; `ej2k_codestream_info` (image and tile geometry, JP2 colour space, ICC, palette, channel definitions), `ej2k_codestream_component`, `ej2k_codestream_bytes` |
| Decoding | `ej2k_decode_options_init`, `ej2k_decode`, `ej2k_decode_memory` (open and decode in one call) |
| Results | `ej2k_image_plane_count`, `ej2k_image_plane` (int32 samples with size, origin, precision, sign, subsampling), `ej2k_image_interleave` (8- or 16-bit interleaved, scaled or clamped, with a row stride) |
| Cancelling | `ej2k_stop_new`, `ej2k_stop_raise`, `ej2k_stop_reset`, `ej2k_stop_free` |
| Encoding | `ej2k_encode_options_init`, `ej2k_encode` |
| Files | `ej2k_write_mj2`, `ej2k_write_mj2_fields`, `ej2k_write_jpx`, `ej2k_jpx_options_init`, `ej2k_write_jpx_with` |
| Buffers | `ej2k_buffer_get`, `ej2k_buffer_free` |

### Decode options (`ej2k_decode_options`)

| Field | Meaning | Default |
|---|---|---|
| `reduce` | resolution levels to discard | 0 |
| `layers` | quality layers; 0 for all | 0 |
| `threads` | 0 or 1: the calling thread | 0 |
| `use_area`, `area_x0..area_y1` | an area of the full-resolution reference grid | off |
| `apply_jp2` | apply the file's palette and channel definitions | on |
| `components`, `num_components` | components to decode, in order | all |
| `max_samples` | most samples the planes may hold; 0 no limit | 0 |
| `stop` | an `ej2k_stop` another thread may raise | NULL |

The C API applies palettes and channel definitions but does **not** convert sYCC or ICC colour;
use the Rust API or the command for that.

### Open flags

For an MJ2 frame of two fields, `ej2k_open` with no flags decodes both fields woven into the frame
(an area is then refused); `EJ2K_OPEN_FIRST_FIELD` or `EJ2K_OPEN_SECOND_FIELD` decodes one.

### Encode options (`ej2k_encode_options`)

| Field | Meaning | Default |
|---|---|---|
| `width`, `height`, `x0`, `y0` | image size and origin | — |
| `tile_width`, `tile_height`, `tile_x0`, `tile_y0` | tiles (0: one tile) | one tile |
| `reversible`, `step` | 5-3 lossless, or 9-7 quantized by `step` (fraction of the range) | 5-3; 1/256 |
| `levels` | decomposition levels | 5 |
| `code_block_width_exp`, `code_block_height_exp` | code-block exponents (sum ≤ 12) | 6, 6 |
| `progression` | `EJ2K_PROGRESSION_LRCP` … `_CPRL` | LRCP |
| `mct` | colour transform over the first three components | on |
| `ht`, `mixed` | HTJ2K blocks; HTMIX | off |
| `code_block_style` | Part 1 styles: bypass 0x01, reset 0x02, terminate 0x04, causal 0x08, predictable termination 0x10, segmentation 0x20 | 0 |
| `sop`, `eph`, `tlm`, `plt`, `tile_parts_by_resolution` | markers and tile-parts (`plt` appended after ABI version 1) | off |
| `format` | `EJ2K_FORMAT_CODESTREAM` or `EJ2K_FORMAT_JP2` (JPH when `ht`) | codestream |
| `guard_bits` | 0–7 | 2 |
| `threads` | threads to code on | 1 |
| `layer_rates`, `num_layer_rates` | layers by bits per pixel, rising; `HUGE_VAL` for every pass | one layer |
| `layer_psnr`, `num_layer_psnr` | or layers by PSNR in dB | — |
| `precincts`, `num_precincts` | (w, h) exponent pairs, lowest resolution first | maximal |
| `comment` | COM text | none |
| `icc_profile`, `icc_profile_size` | JP2: an ICC profile instead of an enumerated space | none |
| `alpha` | JP2: `EJ2K_ALPHA_AUTO`, `_NONE`, `_STRAIGHT`, `_PREMULTIPLIED` | auto |
| `color_space` | JP2: the enumerated space named, 16 sRGB, 17 grey, 18 sYCC or 12 CMYK (appended after ABI version 1) | 0: by colours |
| `cinema` | `EJ2K_CINEMA_2K_24`, `_2K_48`, `_4K_24`: a digital-cinema codestream; options left at their defaults take the profile's settings (appended after ABI version 1) | `EJ2K_CINEMA_NONE` |
| `decomposition`, `num_decomposition` | Part 2 DFS: each level's split, finest first (1 both ways, 2 across, 3 down); sets the levels (appended after ABI version 1, as are the rows below) | none |
| `sub_levels_most`, `sub_levels_splits` (+ counts) | Part 2 ADS: each level's most sub-levels (1–3, finest first), then each sub-band's split (0 whole, 1 both ways, 2 across, 3 down) | none |
| `kernel` | `EJ2K_KERNEL_REV53`, `_IRV53`, `_IRV97`: the wavelet as a Part 2 arbitrary kernel (ATK) | `EJ2K_KERNEL_NONE` |
| `nlt` | `EJ2K_NLT_BINARY_COMPLEMENT`: Amendment 3's NLT of every signed component; `EJ2K_NLT_GAMMA` or `EJ2K_NLT_TABLE` with `nlt_params` | `EJ2K_NLT_NONE` |
| `array_mct`, `array_mct_offsets` (+ counts) | an irreversible array-based component transform (with `reversible` 0): decoding matrix row by row, and offsets (none: the level shifts) | none |
| `bypass_extension` | 1 to 3 with bypass in `code_block_style`: raw passes from an earlier bit-plane (Annex P) | 0 |
| `dc_offsets`, `num_dc_offsets` | variable DC offsets (DCO, Annex B), one a component, in place of the level shift | none |
| `dead_zone` | with `reversible` 0, the dead-zone adjustment, -1 to below 1 (Annex C) | 0 |
| `nlt_params`, `num_nlt_params` | `EJ2K_NLT_GAMMA`'s E, S, T, A, B, or `EJ2K_NLT_TABLE`'s dmin, dmax and values (Annex K) | none |
| `tcq` | with `reversible` 0, non-zero for trellis coded quantization (Annex D) | 0 |

Each `ej2k_component` gives `samples` (int32, row by row), `stride` (0: the width), `precision`
(1–31), `is_signed`, `dx`, `dy`. A subsampled component holds
`ceil((x0 + width) / dx) - ceil(x0 / dx)` columns and the like rows.

## Example: a thumbnailer

Decodes any file at a quarter of its size and writes PPM or PGM. Compiles with
`cc -std=c89 -pedantic -Wall -Wextra`.

```c
/* thumb.c: decode a JPEG 2000 file at 1/4 size and write it as PPM or PGM. */
#include <emuella_j2k.h>
#include <stdio.h>
#include <stdlib.h>

static unsigned char *read_file(const char *path, size_t *size) {
    FILE *f = fopen(path, "rb");
    unsigned char *buf;
    long n;
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    n = ftell(f);
    fseek(f, 0, SEEK_SET);
    buf = (unsigned char *)malloc((size_t)n);
    if (buf && fread(buf, 1, (size_t)n, f) != (size_t)n) { free(buf); buf = NULL; }
    fclose(f);
    *size = (size_t)n;
    return buf;
}

int main(int argc, char **argv) {
    size_t size, out_size;
    unsigned char *data, *pixels;
    ej2k_file_info file;
    ej2k_codestream *cs;
    ej2k_image_info info;
    ej2k_decode_options opts;
    ej2k_image *img;
    ej2k_plane plane;
    uint32_t planes;
    FILE *out;

    if (argc != 3) { fprintf(stderr, "usage: thumb in.jp2 out.ppm\n"); return 2; }
    data = read_file(argv[1], &size);
    if (!data) { perror(argv[1]); return 1; }

    file.struct_size = sizeof file;
    if (ej2k_probe(data, size, &file) != EJ2K_OK) goto fail;
    printf("kind %u, %u codestream(s)\n", file.kind, file.count);

    if (ej2k_open(data, size, 0, 0, &cs) != EJ2K_OK) goto fail;
    info.struct_size = sizeof info;
    ej2k_codestream_info(cs, &info);
    printf("%ux%u, %u components\n", info.x1 - info.x0, info.y1 - info.y0,
           info.num_components);

    ej2k_decode_options_init(&opts, sizeof opts);
    opts.reduce = 2;        /* a quarter of the size */
    opts.threads = 4;
    opts.max_samples = 100000000u;
    if (ej2k_decode(cs, &opts, &img) != EJ2K_OK) { ej2k_codestream_free(cs); goto fail; }
    ej2k_codestream_free(cs);

    ej2k_image_plane_count(img, &planes);
    plane.struct_size = sizeof plane;
    ej2k_image_plane(img, 0, &plane);
    if (planes != 1 && planes != 3) {
        fprintf(stderr, "%u planes: not grey or RGB\n", planes);
        ej2k_image_free(img);
        free(data);
        return 1;
    }
    out_size = (size_t)plane.width * plane.height * planes;
    pixels = (unsigned char *)malloc(out_size);
    if (ej2k_image_interleave(img, 1, 0, pixels, out_size, 0) != EJ2K_OK) {
        free(pixels); ej2k_image_free(img); goto fail;
    }
    out = fopen(argv[2], "wb");
    fprintf(out, "P%c\n%u %u\n255\n", planes == 3 ? '6' : '5', plane.width, plane.height);
    fwrite(pixels, 1, out_size, out);
    fclose(out);
    free(pixels);
    ej2k_image_free(img);
    free(data);
    return 0;

fail:
    fprintf(stderr, "emuella-j2k: %s\n", ej2k_last_error());
    free(data);
    return 1;
}
```

```text
$ ./thumb photo.jp2 photo.ppm
kind 1, 1 codestream(s)
256x192, 3 components
```

## Example: encoding a 12-bit image as lossy JP2 with layers

```c
/* encode.c: encode a synthetic 12-bit grey image as lossy JP2 with three layers. */
#include <emuella_j2k.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    enum { W = 512, H = 384 };
    int32_t *samples = (int32_t *)malloc(sizeof(int32_t) * W * H);
    ej2k_component comp;
    ej2k_encode_options opts;
    ej2k_buffer *buf;
    const uint8_t *bytes;
    size_t size;
    double rates[3];
    int x, y;
    FILE *f;

    for (y = 0; y < H; y++)
        for (x = 0; x < W; x++) samples[y * W + x] = (x * 8 + y * 2) & 4095;

    comp.samples = samples;
    comp.stride = 0;         /* rows packed */
    comp.precision = 12;
    comp.is_signed = 0;
    comp.dx = comp.dy = 1;

    ej2k_encode_options_init(&opts, sizeof opts);
    opts.width = W;
    opts.height = H;
    opts.reversible = 0;     /* 9-7 */
    opts.progression = EJ2K_PROGRESSION_RPCL;
    opts.format = EJ2K_FORMAT_JP2;
    rates[0] = 0.25; rates[1] = 1.0; rates[2] = HUGE_VAL;
    opts.layer_rates = rates;
    opts.num_layer_rates = 3;
    opts.threads = 4;

    if (ej2k_encode(&comp, 1, &opts, &buf) != EJ2K_OK) {
        fprintf(stderr, "%s\n", ej2k_last_error());
        return 1;
    }
    ej2k_buffer_get(buf, &bytes, &size);
    f = fopen("out.jp2", "wb");
    fwrite(bytes, 1, size, f);
    fclose(f);
    printf("%lu bytes\n", (unsigned long)size);
    ej2k_buffer_free(buf);
    free(samples);
    return 0;
}
```

## Example: cancelling a decode

```c
ej2k_stop *stop;
ej2k_stop_new(&stop);
opts.stop = stop;
/* … start ej2k_decode on a worker thread; from the UI thread: */
ej2k_stop_raise(stop);          /* the decode returns EJ2K_ERR_STOPPED soon after */
/* … once the worker has returned: */
ej2k_stop_free(stop);
```

## Example: writing a Motion JPEG 2000 file

```c
const uint8_t *frames[100]; size_t sizes[100];   /* codestreams from ej2k_encode */
ej2k_buffer *mj2;
ej2k_write_mj2(frames, sizes, 100, 30000, 1001, &mj2);   /* 29.97 frames a second */
```

`ej2k_write_mj2_fields` writes interlaced frames from first and second fields;
`ej2k_write_jpx` writes codestreams as one JPX file, one compositing layer each, with optional
enumerated colour spaces and fragmenting.

`ej2k_write_jpx_with` takes an `ej2k_jpx_options` (prepared with `ej2k_jpx_options_init`):
`layers` (`ej2k_jpx_layer`: registered codestreams, grid, `EJ2K_OPACITY_*` with a chroma
key, channel definition triples, H.273 code points, Table M.35bis pixel format codes), a
composition (`has_composition`, `width`, `height`, `loops` and `ej2k_jpx_set`s of
`ej2k_jpx_instruction`s, their `fields` `EJ2K_INSTRUCTION_*` bits), compositing layer
extensions (`ej2k_jpx_extension`, each of `ej2k_jpx_group`s: layers then sets, with its
LIFE-START) and `multiple_codestreams` (the extensions' codestreams in a `j2cx` box).

```c
ej2k_jpx_registration regs[2] = {{0, 1, 1, 0, 0}, {1, 1, 1, 0, 0}};
ej2k_jpx_layer layers[2] = {{0}};
ej2k_jpx_instruction at[2] = {{0}};
ej2k_jpx_set set = {0, 0, at, 2};
ej2k_jpx_options o;
ej2k_jpx_options_init(&o, sizeof o);
layers[0].codestreams = &regs[0]; layers[0].num_codestreams = 1;
layers[1].codestreams = &regs[1]; layers[1].num_codestreams = 1;
layers[1].opacity = EJ2K_OPACITY_LAST;
at[0].fields = at[1].fields = EJ2K_INSTRUCTION_OFFSET;
at[1].x = at[1].y = 16;
o.layers = layers; o.num_layers = 2;
o.has_composition = 1; o.width = 640; o.height = 480;
o.sets = &set; o.num_sets = 1;
ej2k_write_jpx_with(ptrs, sizes, 2, &o, &out);
```

## Tests

`cargo test -p emuella-j2k-capi` calls every function from Rust, and where a system C compiler is
found it builds and runs a C program and a C++ header check.
