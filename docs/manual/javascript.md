# JavaScript guide (WebAssembly)

`emuella-j2k-wasm` compiles the engine to WebAssembly with wasm-bindgen. It decodes, describes
and encodes JPEG 2000 and HTJ2K in browsers, web workers and Node.js, with no plugin and no
server round trip. It reads bare codestreams and JP2, JPH, JPX and Motion JPEG 2000 files, and
writes JPX files of several codestreams (`jpxWrite`). The
option tables are in [`wasm/README.md`](../../wasm/README.md); this page shows how to use it.

## Building

```sh
cd wasm
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked    # must match Cargo.toml's pin
./build.sh                                    # www/pkg/ for browsers (ES module)
TARGET=nodejs OUT_DIR=pkg-node ./build.sh     # pkg-node/ for Node.js (require)
```

The `wasm.yml` workflow (run by hand) builds the same and keeps `www/` with `pkg/` as an
artifact.

## Showing a JPEG 2000 image on a canvas

```js
import init, { decodeToImageData, info } from './pkg/emuella_j2k_wasm.js';
await init();

const bytes = new Uint8Array(await (await fetch('scan.jp2')).arrayBuffer());
console.log(info(bytes));                            // kind, size, components, layers, levels, jp2 boxes…
const image = decodeToImageData(bytes, { reduce: 1 });
const canvas = document.querySelector('canvas');
canvas.width = image.width; canvas.height = image.height;
canvas.getContext('2d').putImageData(image, 0, 0);
```

`decodeToImageData` gives 8-bit RGBA: grey, grey+alpha, RGB, RGBA, sYCC (converted to RGB) and
CMYK (converted where the file says CMYK) are all shown. Wider samples are scaled to 8 bits.

## Decoding in a worker

The module runs on one thread. Decode in a worker so the page stays responsive:

```js
// worker.js
import init, { decode } from './pkg/emuella_j2k_wasm.js';
const ready = init();
onmessage = async ({ data: { bytes, options } }) => {
  await ready;
  try {
    const img = decode(bytes, options);           // { width, height, channels, bitDepth, data, … }
    postMessage(img, [img.data.buffer]);
  } catch (e) {
    postMessage({ error: e.message });            // "corrupt: …", "unsupported: …", "past a limit: …"
  }
};
```

```js
// page.js
const worker = new Worker('worker.js', { type: 'module' });
worker.postMessage({ bytes, options: { reduce: 2, layers: 1 } });
```

`decode` keeps full precision: `data` is a `Uint8Array` (≤ 8 bits, unsigned), `Uint16Array`
(≤ 16 bits) or `Int32Array` (signed or deeper), channels interleaved. Subsampled channels are
repeated to the finest channel's size. `precisions`, `signed`, `colorSpace` and `alpha` describe
the channels.

## Options worth knowing

| Option | Use |
|---|---|
| `reduce` | thumbnails and zoom levels: each step halves the size and the work |
| `layers` | progressive quality: decode one layer first, then all |
| `area` | `[x0, y0, x1, y1]` at full resolution: decode only what is on screen |
| `index` | a JPX codestream or an MJ2 frame |
| `field` | one field of an interlaced MJ2 frame |
| `raw` | skip the JP2 palette and channel definitions |
| `maxSamples` | the default 67,108,864 protects the page's memory; 0 removes the limit |

## Encoding from a canvas

```js
import { encode } from './pkg/emuella_j2k_wasm.js';
const { data, width, height } = ctx.getImageData(0, 0, w, h);
const jph = encode(data, width, height, { ht: true });                         // lossless HTJ2K
const jp2 = encode(data, width, height, { lossless: false, layers: [0.5, 2] }); // lossy, two layers
const withAlpha = encode(data, width, height, { alpha: true });                // RGBA, alpha marked
download(new Blob([jph], { type: 'image/jph' }), 'canvas.jph');
```

Encoding takes `Uint8Array`, `Uint8ClampedArray` (an `ImageData`'s `data`) or `Uint16Array`
samples. Without `alpha`, the fourth channel of RGBA input is dropped. With `alpha`, it is kept
and the JP2 file's channel definitions mark it as straight (`true`, `"straight"`) or
premultiplied (`"premultiplied"`) opacity. Every Part 2 coding option of the engine is an
`encode` option too (`decomposition`, `subLevels`, `kernel`, `arrayMct`, `dcOffsets`,
`deadZone`, `tcq`, `nlt` with `nltParams`, `bypassExtension`).

## Writing a JPX file

```js
import { encode, jpxWrite } from './pkg/emuella_j2k_wasm.js';
const background = encode(bg.data, bg.width, bg.height, { jp2: false });
const logo = encode(lg.data, lg.width, lg.height, { jp2: false, alpha: true });
const jpx = jpxWrite([background, logo], {
  layers: [{ codestreams: [0] }, { codestreams: [1], opacity: 'last' }],
  composition: { width: bg.width, height: bg.height, sets: [
    { instructions: [{ offset: [0, 0] }, { offset: [16, 16] }] },
  ] },
});
```

`jpxWrite` also takes `colorSpaces`, `fragmentSize`, layer `channelDefinitions`,
`colourParams` (H.273) and `pixelFormats`, instruction `size`, `life`, `crop` and `rotation`,
compositing layer `extensions` and `multipleCodestreams`; see the README's table.

## Node.js

```js
const { decode, encode } = require('./pkg-node/emuella_j2k_wasm.js');
const fs = require('fs');
const img = decode(new Uint8Array(fs.readFileSync('in.jp2')), {});
fs.writeFileSync('out.jph', encode(img.data, img.width, img.height, { ht: true, channels: img.channels }));
```

## The demo page

`wasm/www/` is a dependency-free page: drop a file to see `info`, the image, and controls for
reduction, layers, JPX codestream or MJ2 frame and raw components, with the decode time.
"Encode what is shown" re-encodes the canvas as JP2 or JPH.

```sh
cd wasm && ./build.sh && python3 -m http.server -d www 8000
```

## Limits

- One thread; no SharedArrayBuffer is needed.
- WebAssembly memory is at most 4 GiB and the engine holds 32-bit samples, hence `maxSamples`.
- ICC profiles are reported by `info` but not applied.
