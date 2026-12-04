<!-- SPDX-License-Identifier: Apache-2.0 -->
# emuella-j2k-wasm

emuella-j2k's engine (`emuella-j2k-engine`) for JavaScript, through WebAssembly and
wasm-bindgen: decode, describe and encode JPEG 2000 and HTJ2K images in a browser, a worker or
Node.js. It reads bare codestreams and JP2, JPH, JPX and Motion JPEG 2000 files. Everything runs
on the calling thread (the module has no threads): decode in a worker to keep a page responsive.

This crate is a workspace of its own, outside the root one (as `fuzz/` is), so the root
workspace never builds it.

## Build

Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` of exactly the version of
`wasm-bindgen` that `Cargo.toml` pins (0.2.130):

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
./build.sh                       # www/pkg/: emuella_j2k_wasm.js, _bg.wasm, .d.ts
TARGET=nodejs OUT_DIR=pkg-node ./build.sh   # for Node.js (require)
```

The Rust layer (file selection, interleaving, RGBA, the description, encoding) builds and is
tested on any target: `cargo test`, `cargo clippy --all-targets -- -D warnings`. The bindings
compile on the host too, but only work in WebAssembly.

The `wasm.yml` workflow (run by hand, like `ci.yml`) checks and tests the crate, builds the
module for `wasm32-unknown-unknown`, runs `wasm-bindgen` and keeps `www/` with `pkg/` as the
artifact `emuella-j2k-wasm`. It is not part of `ci.yml`: run it on branches that change `wasm/`
or the engine's API (`gh workflow run wasm.yml --ref <branch>`).

## The demo

`www/index.html` with `www/app.js`, plain HTML and JavaScript with no bundler and nothing
fetched from elsewhere. Build into `www/pkg`, then serve `www/` over HTTP (a module and its
`.wasm` cannot be loaded from `file:`):

```sh
python3 -m http.server -d www 8000   # then open http://localhost:8000/
```

Drop a file (or click to choose one): the page shows `info`, draws the image, and lets you pick
the reduction, the quality layers, the JPX codestream or MJ2 frame, and raw components; it
shows how long the decode took. "Encode what is shown" re-encodes the canvas as JP2 or JPH,
lossless or at a rate, and offers the file for download.

## API

```js
import init, { decode, decodeToImageData, info, encode, jpxWrite } from './pkg/emuella_j2k_wasm.js';
await init();

const bytes = new Uint8Array(await file.arrayBuffer());
const about = info(bytes);                    // { kind, width, height, components, layers, levels, ... }
const image = decode(bytes, { reduce: 1 });   // { width, height, channels, bitDepth, data, ... }
const pixels = decodeToImageData(bytes, {});  // ImageData, for putImageData
const jph = encode(pixels.data, pixels.width, pixels.height, { ht: true });
```

Every failure is thrown as an `Error` with the decoder's or encoder's message (`corrupt: ...`,
`unsupported: ...`, `past a limit: ...`). Options are plain objects; a field left out takes its
default.

**`decode(bytes, options)`** returns `{ width, height, channels, bitDepth, precisions, signed,
colorSpace, alpha, data }`. `data` holds the channels interleaved: a `Uint8Array` where every
channel is unsigned and of at most 8 bits, a `Uint16Array` up to 16 bits, an `Int32Array`
otherwise (signed, or deeper). Channels subsampled on the reference grid are repeated to the
size of the finest. `precisions` and `signed` give each channel's own; `colorSpace` is the JP2
enumerated colour space (16 sRGB, 17 grey, 18 sYCC, ...) or `null`; `alpha` the opacity
channel's index or `null`. In a JP2 file the palette and the channel definitions are applied.

| option | default | |
|---|---|---|
| `reduce` | 0 | resolution levels to discard, each halving the size |
| `layers` | all | quality layers to decode |
| `area` | whole image | `[x0, y0, x1, y1]` on the reference grid at full resolution |
| `components` | all | codestream components, in order (skips the JP2 presentation) |
| `index` | 0 | the JPX codestream or the MJ2 frame |
| `field` | both | MJ2: of a frame of two fields, only the one stored first (1) or second (2); by default both, woven into the frame (top field's rows the even ones; `area` is then refused) |
| `raw` | false | the codestream's components without the JP2 palette and channel definitions |
| `maxSamples` | 67,108,864 | the most samples the decoded components may hold; 0 for no limit |

The limit guards the page's memory: the engine holds 32-bit samples, and WebAssembly's memory
is at most 4 GiB.

**`decodeToImageData(bytes, options)`** decodes as `decode` does and returns 8-bit RGBA: an
`ImageData` where the global `ImageData` exists, else `{ width, height, data }` with a
`Uint8ClampedArray`. One channel is shown as grey, two as grey and opacity, three as colour
(sYCC converted to RGB), four as colour and opacity, or CMYK converted where the file says
CMYK. Samples are scaled to 8 bits, signed ones offset by half their range.

**`info(bytes, options)`** describes a file: `kind` (`codestream`, `JP2`, `JPH`, `JPX`, `MJ2`),
`count` (JPX codestreams or MJ2 frames), `width`, `height`, `x0`, `y0`, `tiles`, `components`
(`precision`, `signed`, `dx`, `dy`), the main header's `layers`, `levels`, `progression`,
`reversible` and `htj2k`, and `jp2` (`boxes`, `colorSpace`, `colorSpaceName`, `icc`,
`channelDefinitions`, `palette`). Option `index` as for `decode`.

**`encode(pixels, width, height, options)`** encodes interleaved samples, a `Uint8Array`,
`Uint8ClampedArray` (an `ImageData`'s `data`) or `Uint16Array`, and returns the file as a
`Uint8Array`.

| option | default | |
|---|---|---|
| `channels` | length ÷ pixels | interleaved channels in `pixels` |
| `bitDepth` | 8, or 16 for `Uint16Array` | bits a sample |
| `alpha` | false | keep the opacity channel (the last of two or four): `true` or `"straight"`, or `"premultiplied"` (colours multiplied by it), as a JP2 file then says; dropped otherwise |
| `lossless` | true | the 5-3 wavelet; false for the 9-7, quantized by `step` |
| `step` | 1/256 | the 9-7 quantization step as a fraction of the range |
| `ht` | false | HTJ2K code-blocks (a JPH file) |
| `levels` | 5 | wavelet decomposition levels |
| `layers` | one | quality layers by bits per pixel, rising (`Infinity` for every pass) |
| `psnr` | none | quality layers by PSNR in decibels, rising, in place of `layers` |
| `jp2` | true | a JP2 or JPH file; false for a bare codestream |
| `progression` | `"LRCP"` | `"LRCP"`, `"RLCP"`, `"RPCL"`, `"PCRL"` or `"CPRL"` |
| `tileSize` | one tile | `[width, height]` |
| `codeBlock` | `[6, 6]` | code-block width and height exponents |
| `mct` | true | the colour transform over three or more channels |
| `comment` | none | a COM marker's text |
| `codeBlockStyle` | none | Part 1 code-block style, comma-separated: `"bypass,reset,restart,causal,erterm,segmark"` |
| `decomposition` | none | Part 2 DFS: each level's split, finest first (1 both ways, 2 across, 3 down); sets `levels` |
| `subLevels`, `subLevelSplits` | none | Part 2 ADS: each level's most sub-levels (1–3), then each sub-band's split (0–3) |
| `kernel` | none | the wavelet as a Part 2 arbitrary kernel: `"rev53"`, `"irv53"`, `"irv97"` |
| `arrayMct`, `arrayMctOffsets` | none | an irreversible array component transform (with `lossless: false`): decoding matrix row by row, and offsets (default: the level shifts) |
| `nlt` | none | `"binary-complement"` (Amendment 3; changes nothing on these unsigned samples), `"gamma"` or `"table"` with `nltParams` |
| `nltParams` | none | `"gamma"`: `[E, S, T, A, B]`; `"table"`: `[dmin, dmax, ...values]` (Annex K; the samples are mapped by the curve's inverse) |
| `bypassExtension` | 0 | 1 to 3 with bypass: raw passes from an earlier bit-plane (Annex P) |
| `dcOffsets` | none | variable DC offsets (DCO, Annex B), one a channel, in place of the level shift |
| `deadZone` | 0 | with `lossless: false`, the dead-zone adjustment, -1 to below 1 (Annex C) |
| `tcq` | false | with `lossless: false`, trellis coded quantization (Annex D) |

A kept opacity channel is written as a fourth (or second) component, and the JP2 file's channel
definition box marks it as straight or premultiplied opacity, as `alpha` says.

**`jpxWrite(codestreams, options)`** writes an array of codestreams (`Uint8Array`s, such as
`encode(..., { jp2: false })` gives) into a JPX file, returned as a `Uint8Array`.

| option | default | |
|---|---|---|
| `colorSpaces` | sRGB, or greyscale below three channels | each layer's enumerated colour space |
| `fragmentSize` | none | split each codestream into fragments of at most this many bytes |
| `layers` | one a codestream | each `{ codestreams, grid, opacity, channelDefinitions, colourParams, pixelFormats }`: `codestreams` numbers or `{ codestream, xr, yr, xo, yo }`; `opacity` `"last"`, `"last-premultiplied"` or a chroma key's values; `channelDefinitions` `[channel, type, association]`s; `colourParams` `{ primaries, transfer, matrix, fullRange }` (H.273); `pixelFormats` names (`"int"`, `"mantissa"`, `"exponent"`, `"fixed:<n>"`, `"float:<n>"`, `"half"`, `"single"`) |
| `composition` | none | `{ width, height, loops, sets }`, each set `{ repeat, tick, instructions }`, each instruction any of `offset` `[x, y]`, `size` `[w, h]`, `life` `{ ticks, persist, nextUse }`, `crop` `[x, y, w, h]`, `rotation` `{ quarterTurns, flip }` |
| `extensions` | none | compositing layer extensions boxes, each `{ repeat, codestreams, groups, lifeStartMs }`, each group `{ layers, sets }`; their codestreams are the last ones given |
| `multipleCodestreams` | false | the extensions' codestreams in a multiple codestream box |
