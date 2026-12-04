# Command-line manual: `emuella-j2k`

`emuella-j2k` puts the decoder, the encoder, the file-format tools and JPIP on the command line.
It is built from `crates/emuella-j2k-cli`.

```sh
cargo install --path crates/emuella-j2k-cli    # or: cargo run --release -p emuella-j2k-cli -- <args>
emuella-j2k --version
emuella-j2k help <command>                     # same as: emuella-j2k <command> --help
```

| Command | Does |
|---|---|
| [`info`](#info) | Describes a codestream or a JP2, JPH, JPX or MJ2 file |
| [`decode`](#decode) | Decodes to PNM/PAM, PNG, PGX or raw samples |
| [`encode`](#encode) | Encodes PNM, PAM, PNG or PGX images as J2K, JHC, JP2, JPH or JPX |
| [`mj2`](#mj2) | Packs frames into a Motion JPEG 2000 file, unpacks one, lists its tracks |
| [`jpx`](#jpx) | Packs codestreams into a JPX file, lists, describes or extracts them |
| [`serve`](#serve) | Serves files over JPIP |
| [`fetch`](#fetch) | Asks a JPIP server for a window and writes the file it rebuilds |

**Conventions.** Decoding and encoding use every core unless `--threads` says otherwise. On
success each command prints a one-line summary (silence it with `-q`). On failure it prints
`emuella-j2k <command>: <reason>` to standard error and exits with status 1. Reasons begin with
the failure's kind where the codec gave one (`corrupt`, `truncated`, `unsupported`, `past a
limit`, ...).

---

## `info`

```
emuella-j2k info <file>... [--codestream <n>] [--frame <n>]
```

Shows, in order: the container and its top-level boxes; the JP2 header boxes (colour space or
ICC profile with its version, class, model and description; palette; component mapping;
channel definitions); for JPX, the codestreams, layers and composition in brief; for MJ2, the
track's frames and rate; then the codestream: Part 1 or HTJ2K (Rsiz), size and bit rate, image
and tile geometry, components (precision, sign, subsampling), progression, layers, colour
transform, levels, wavelet, code-block size and coder (Part 1, HT or HTMIX), quantization and
the main header's markers.

```text
$ emuella-j2k info photo.jp2
file          photo.jp2, 8215 bytes
kind          JP2 (brand `jp2 `)
header boxes  ihdr, colr
colour        sRGB (enumerated 16)
codestream    Part 1 (Rsiz 0x0000), 8130 bytes, 1.323 bits per pixel
image         256x192 at (0, 0) on the reference grid
components    3, 8-bit unsigned
tiles         4 (2x2 across and down), 128x128 from (0, 0); 4 tile-parts
progression   RPCL
layers        3
levels        5
wavelet       9-7 irreversible
code-blocks   64x64, Part 1
...
```

---

## `decode`

```
emuella-j2k decode <input> -o <output> [options]
emuella-j2k decode <input.mj2|input.jpx> --frames <dir> [options]
```

### Output formats

Chosen by the output's extension, or by `--format`.

| Extension | Format | Notes |
|---|---|---|
| `.pgm` `.ppm` `.pnm` | PGM (1 component), PPM (3) | precision up to 16 bits kept by the maximum value |
| `.pam` | PAM | any number of components: grey+alpha, RGBA, … |
| `.png` | PNG | grey, grey+alpha, RGB, RGBA; 8 or 16 bits; precision kept in an `sBIT` chunk |
| `.pgx` | PGX | one file a component: `<name>_<n>.pgx` |
| `.raw` | raw planes | every component one after another, little-endian, 1, 2 or 4 bytes a sample; the layout is printed |

For PNM and PNG, samples wider than 16 bits are scaled to 16, signed samples are offset by half
their range, and `--depth <bits>` rescales to 1–16 bits. PGX and raw keep every sample exactly
as decoded.

### What is decoded

| Option | Effect |
|---|---|
| `-r, --reduce <n>` | discard *n* resolution levels; each halves width and height |
| `-l, --layers <n>` | decode only the first *n* quality layers |
| `-a, --area <x0,y0,x1,y1>` | decode only this rectangle of the full-resolution reference grid (end exclusive) |
| `-c, --components <list>` | deliver these codestream components in this order (e.g. `2,1,0`); skips the JP2 presentation |
| `-t, --threads <n>` | threads to decode on |
| `--max-samples <n>` | refuse any decode that would deliver more than *n* samples |

`--reduce` and `--area` combine: the area is always given in full-resolution coordinates.

### Colour and presentation

By default a JP2-family file is *presented*: its palette is applied, its channels are ordered by
their definitions, sYCC is shown as RGB, and an ICC profile's colours are converted to sRGB
(grey stays grey, with sRGB's tone curve). No profile is written into the output.

| Option | Effect |
|---|---|
| `--raw-components` | none of the above: the codestream's components as they are |
| `--no-icc` | apply palette and channel definitions, but leave colours in the profile's space |
| `--intent <i>` | `perceptual`, `relative` (default), `saturation` or `absolute` |
| `--bpc <on\|off\|auto>` | black-point compensation; `auto` (default) uses it for perceptual and saturation, `on` adds relative colorimetric |

### Files with many images

| Option | Applies to | Effect |
|---|---|---|
| `--frame <n>` | MJ2 | the frame to decode |
| `--frame <n>` | JPX with a composition | the composition's frame to render |
| `--frames <dir>` | MJ2, JPX | every frame into `<dir>/<name>_<n>.<format>` (PNG by default) |
| `--track <n>` | MJ2 | another video track (`mj2 info` lists them) |
| `--field <1\|2>` | MJ2 | of an interlaced frame, only the field stored first or second; by default both are woven into the frame (and `--area` is refused) |
| `--codestream <n>` | JPX | decode this codestream raw instead of rendering the composition |
| `--scaling <nearest\|bilinear>` | JPX | how layers are scaled when rendered (default `nearest`) |

A JPX file with a composition box, or whose first layer registers several codestreams or has an
opacity box, is **rendered**: layers decoded, cropped, scaled, placed and composited, in sRGB or
grey with alpha (alpha left out where everything is opaque), at the widest precision drawn (up
to 16 bits). Rendering takes colour in sRGB, greyscale or sYCC; other colour is refused. Other
JPX files decode their first codestream, as JP2 files do.

### Examples

```sh
emuella-j2k decode scan.jp2 -o scan.png                         # presented, ICC to sRGB
emuella-j2k decode scan.jp2 -o thumb.png --reduce 3             # 1/8 size
emuella-j2k decode big.jp2 -o crop.png --area 4096,2048,5120,2816
emuella-j2k decode big.jp2 -o preview.png --reduce 2 --layers 1 # fast preview
emuella-j2k decode cmyk.jp2 -o out.png --intent perceptual      # BPC on (auto)
emuella-j2k decode mri.j2k -o mri.pgx                           # 16-bit signed, exact
emuella-j2k decode movie.mj2 --frames frames/ --format png      # every frame
emuella-j2k decode movie.mj2 -o f10.png --frame 10 --field 1    # one field of frame 10
emuella-j2k decode slides.jpx -o f3.png --frame 3 --scaling bilinear
emuella-j2k decode hostile.j2k -o x.pgx --max-samples 100000000 --threads 1
```

---

## `encode`

```
emuella-j2k encode <input>... -o <output> [options]
```

**Inputs** are PNM (PGM, PPM, PAM; binary or ASCII), PNG or PGX. Several inputs are joined
component after component (one PGX file a component, say); a component smaller than the largest
is coded subsampled by the whole factor that gives its size. Precision comes from the input (a
PNG `sBIT` chunk or a PNM maximum value narrows it).

**Outputs**, by extension or `-F/--format`:

| Extension | Writes |
|---|---|
| `.j2k` `.j2c` `.jpc` | a Part 1 codestream (HT when `--ht`) |
| `.jhc` | an HTJ2K codestream |
| `.jp2` | a JP2 file |
| `.jph` | a JPH file (HTJ2K) |
| `.jpx` `.jpf` | a JPX file of one codestream |

**The default is lossless**: the reversible 5-3 wavelet, five levels, 64×64 code-blocks, LRCP,
the colour transform over the first three components, every coding pass in one layer.

### Options

**Wavelet and quantization**

| Option | Effect |
|---|---|
| `-I, --irreversible` | 9-7 wavelet, quantized by `--step` (lossy) |
| `--step <s>` | quantization step as a fraction of each component's range (`0.004`, `1/256` default); implies `-I` |
| `--levels <n>` | decomposition levels (default 5) |
| `--no-mct` | no colour transform |

**Quality layers**

| Option | Effect |
|---|---|
| `-r, --rate <bpp,...>` | one layer per value, cumulative bits per pixel, rising; `inf` for a last layer of every pass |
| `--psnr <dB,...>` | one layer per value by estimated PSNR, rising; `inf` for every pass |

With the 5-3 wavelet, `--rate 0.5,2,inf` gives a **lossless** file whose first layers are lossy
previews. A 5-3 file cut short of `inf` is lossy.

**Code-blocks**

| Option | Effect |
|---|---|
| `--ht` | HTJ2K code-blocks (implied by `.jph`, `.jhc`) |
| `--mixed` | HTMIX: each block coded both ways, the smaller kept (implies `--ht`) |
| `--codeblock <WxH>` | powers of two from 4, at most 4096 samples (default `64x64`) |
| `--style <list>` | Part 1 styles: `bypass`, `reset`, `restart`, `causal`, `erterm`, `segmark` |

**Packets and tiles**

| Option | Effect |
|---|---|
| `-p, --progression <o>` | `LRCP` (default), `RLCP`, `RPCL`, `PCRL`, `CPRL` |
| `--poc <r0,c0,l1,r1,c1,order>[/...]` | progression order changes (resolution 0 the lowest) |
| `--precincts <WxH,...>` | precinct sizes, lowest resolution first; the last repeats |
| `--tiles <WxH>` | tile size (default one tile) |
| `--tile-origin <x,y>`, `--origin <x,y>` | tile grid and image offsets on the reference grid |
| `--tile-parts <one\|resolution\|component>` | a tile-part per resolution (needs LRCP, RLCP or RPCL), or a new one wherever the component changes |
| `--cinema <2k-24\|2k-48\|4k-24>` | a digital-cinema codestream: the profile's settings unless given, its size caps; see the [encoding guide](encoding-guide.md#digital-cinema) |
| `--sop`, `--eph` | SOP before each packet, EPH after each packet header |
| `--packed-headers <ppm\|ppt>` | packet headers in the main header or each tile-part header |
| `--tlm` | a TLM marker of tile-part lengths |
| `--plt` | PLT markers of each tile-part's packet lengths |
| `--guard-bits <n>` | 0–7 (default 2) |
| `--roi <x0,y0,x1,y1>[:<c,...>]` | a region of interest coded first by max-shift (Part 1 blocks) |
| `--comment <text>` | a COM marker |

**Part 2**

| Option | Effect |
|---|---|
| `--decomposition <list>` | each level's split, finest first: `1` both ways, `2` across, `3` down (sets `--levels`) |
| `--kernel <rev53\|irv53\|irv97>` | an arbitrary wavelet kernel (ATK) |
| `--array-mct <matrix>[;<offsets>]` | an array-based component transform: the decoding matrix row by row, and offsets |
| `--sub-levels <most>[;<splits>]` | sub-level decompositions (ADS): each level's most sub-levels (1–3, finest first), then each sub-band's split (`0` whole, `1` both ways, `2` across, `3` down) |
| `--nlt binary-complement` | the binary-complement non-linear point transform (Amendment 3) of every signed component |
| `--nlt gamma:<E>,<S>,<T>,<A>,<B>` | the gamma-style NLT (Tnlt 1): the samples mapped by the inverse of the curve the decoder applies |
| `--nlt table:<dmin>,<dmax>:<v0>,<v1>,...` | the table-style NLT (Tnlt 2), values 0 to 1 running one way |
| `--bypass-extension <1-3>` | with `--style bypass`, raw passes from an earlier bit-plane (Annex P) |
| `--dc-offsets <o,...>` | variable DC offsets (DCO), one a component, in place of the level shift (Annex B) |
| `--dead-zone <nz>` | with a lossy coding, the dead-zone adjustment, -1 to below 1 (Annex C) |
| `--tcq` | with a lossy coding, trellis coded quantization (Annex D) |

**JP2 and JPH boxes**

| Option | Effect |
|---|---|
| `--icc <file>` | an ICC profile instead of an enumerated colour space |
| `--color-space <srgb\|grey\|sycc\|cmyk>` | the enumerated colour space named (JPX: any number); the samples are written as they are |
| `--capture-dpi <x[,y]>`, `--display-dpi <x[,y]>` | resolution boxes, pixels per inch |
| `--xml <file>` | an XML box (repeatable) |
| `--uuid <32 hex>:<file>` | a UUID box (repeatable) |
| `--alpha <auto\|straight\|premultiplied\|none>` | what the last component is; `auto` marks grey+alpha and RGBA as straight alpha |

### Examples

```sh
emuella-j2k encode master.ppm -o master.jp2                         # lossless archive master
emuella-j2k encode master.ppm -o access.jp2 -I --rate 0.25,1,4 -p RPCL --precincts 256x256,128x128 --tiles 1024x1024
emuella-j2k encode master.ppm -o master.jp2 --rate 0.5,2,inf        # lossless with previews
emuella-j2k encode frame.ppm -o frame.jph                           # HTJ2K lossless
emuella-j2k encode frame.ppm -o frame.jph -I --step 1/128           # HTJ2K lossy
emuella-j2k encode frame.ppm -o frame.jph --mixed --psnr 40,48       # HTMIX, two layers by PSNR
emuella-j2k encode scan.png -o scan.jp2 --icc AdobeRGB1998.icc --capture-dpi 600
emuella-j2k encode y.pgx cb.pgx cr.pgx -o yuv420.j2k --no-mct        # subsampled chroma
emuella-j2k encode face.ppm -o face.j2k -I --rate 0.5 --roi 100,80,300,260
```

---

## `mj2`

```
emuella-j2k mj2 pack <input>... -o <out.mj2> [--fps <rate>] [--fields [--bottom-first]] [--audio <file>]... [coding options]
emuella-j2k mj2 unpack <in.mj2> -o <dir> [--track <n>]
emuella-j2k mj2 info <in.mj2>
```

- **pack**: each input is a frame, in order. An image (PNM, PNG, PGX) is encoded with `encode`'s
  options (lossless by default); a codestream or JP2/JPH file is taken as it is. A folder stands
  for its files by name. Every frame must have the same size and components. `--fps` takes `25`
  (default), `29.97` or `30000/1001`. `--fields` pairs inputs as the two fields of each frame
  (top first unless `--bottom-first`). `--audio` copies an MP4, QuickTime or MJ2 file's audio
  tracks in, as stored, with their timing and edit lists.
- **unpack**: writes each frame's codestream as `<dir>/<name>_<n>.j2c` (second fields as
  `_<n>_2.j2c`); a non-video track's samples go to `<dir>/<name>_track<n>.<codec>`.
- **info**: every track: video size, fields and frames; audio codec, channels and rate; timing
  and edit lists.

```sh
emuella-j2k mj2 pack frames/ -o movie.mj2 --fps 30000/1001 --ht
emuella-j2k mj2 pack f0_top.ppm f0_bot.ppm f1_top.ppm f1_bot.ppm -o interlaced.mj2 --fields
emuella-j2k mj2 pack frames/ -o withsound.mj2 --audio source.mov
emuella-j2k mj2 info movie.mj2
```

---

## `jpx`

```
emuella-j2k jpx pack <input>... -o <out.jpx> [--fragment <bytes>] [--color-space <list>]
    [--pixel-format <list>] [--colour-params <P,T,M[,full|narrow]>] [coding options]
emuella-j2k jpx list <in.jpx>
emuella-j2k jpx info <in.jpx>
emuella-j2k jpx extract <in.jpx> -o <dir>
emuella-j2k jpx extract <in.jpx> --codestream <n> -o <file>
```

- **pack**: each input becomes a codestream and a compositing layer. `--fragment` splits each
  codestream into fragments listed by fragment tables at the file's end. `--color-space` gives
  each codestream's enumerated space by number or name (`sRGB`, `greyscale`, `sYCC`, …).
  `--pixel-format` gives every layer's channels' pixel formats (`pxfm`), one a channel: `int`,
  `fixed:<fraction bits>`, `float:<mantissa bits>`, `half` or `single`. `--colour-params`
  gives every layer H.273 code points (`colr` method 5, before the enumerated space).
- **list**: codestreams, sizes and colour spaces. **info**: layers, registration, colour,
  opacity, the composition's instruction sets, the instructions as carried out, and the frames.
- **extract**: codestreams as `<dir>/<name>_<n>.j2c`, or one to a file.

To render a JPX composition, use `decode` with `--frame`.

---

## `serve`

```
emuella-j2k serve <file-or-directory> [--listen <addr>] [--max-sessions <n>] [--max-connections <n>] [--max-response <bytes>]
```

Answers JPIP requests over HTTP with JPP-streams (or JPT-streams). Given a directory, the
request's `target` names a file under it; given a file, every request is for it. Defaults:
`127.0.0.1:8080`, 256 sessions, 64 connections, 256 MiB a response. See the
[JPIP guide](jpip.md).

## `fetch`

```
emuella-j2k fetch <url> <target> -o <output> [--fsiz w,h] [--round down|up|closest] [--roff x,y] [--rsiz w,h]
                  [--comps 0-2,4] [--layers n] [--len bytes] [--jpt] [--session]
```

Asks `<url>` for a window of `<target>`, caches the data-bins that come back, and writes the
codestream (or JP2 file) they rebuild. It prints the `--reduce` and `--area` to decode the result
with. `--len` repeats requests in a session until the window is complete.

```sh
emuella-j2k serve /srv/images --listen 0.0.0.0:8080 &
emuella-j2k fetch http://localhost:8080/jpip map.jp2 -o part.jp2 --fsiz 1024,768 --roff 256,128 --rsiz 512,384
emuella-j2k decode part.jp2 -o part.png --reduce 2 --area 1024,512,3072,2048   # as fetch printed
```

---

## Agreement with other tools

`decode` was compared with OpenJPEG 2.5.4's `opj_decompress` on the 59 conformance files, at
reductions, layer limits and areas: the same samples, except sYCC files (both show RGB, within
one for rounding) and two 9-7 samples of one file (the reference build used fast-math). Files
`encode` writes decode in OpenJPEG to the same samples; OpenJPH's `ojph_expand` reads its JPH
files and FFmpeg its HTMIX and MJ2 files exactly.
