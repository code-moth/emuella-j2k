// SPDX-License-Identifier: Apache-2.0
// A check of the WebAssembly build in Node.js, built with `TARGET=nodejs OUT_DIR=pkg-node
// ./build.sh`: encode and decode round trips, info, an error, and each file named decoded.
// node smoke.cjs [file...]
'use strict';
const assert = require('assert');
const fs = require('fs');
const w = require('./pkg-node/emuella_j2k_wasm.js');

const [width, height] = [61, 37];
const rgba = new Uint8Array(width * height * 4).map((_, i) => (i * 7 + (i >> 5)) & 255);
for (const options of [{}, { ht: true }, { alpha: true, jp2: false }, { ht: true, alpha: true }]) {
  const file = w.encode(rgba, width, height, options);
  const image = w.decode(file, {});
  assert.strictEqual(image.width, width);
  assert.strictEqual(image.channels, options.alpha ? 4 : 3);
  const want = options.alpha ? rgba : rgba.filter((_, i) => i % 4 !== 3);
  assert.deepStrictEqual(image.data, want, `lossless round trip with ${JSON.stringify(options)}`);
  const about = w.info(file);
  assert.strictEqual(about.htj2k, !!options.ht);
  assert.strictEqual(about.kind, options.jp2 === false ? 'codestream' : options.ht ? 'JPH' : 'JP2');
}
const grey = new Uint16Array(width * height).map((_, i) => (i * 37) & 4095);
const deep = w.encode(grey, width, height, { bitDepth: 12, lossless: false, layers: [0.5, 2] });
assert.strictEqual(w.info(deep).layers, 2);
const half = w.decode(deep, { reduce: 1, layers: 1 });
assert.ok(half.data instanceof Uint16Array);
assert.deepStrictEqual([half.width, half.height, half.bitDepth], [31, 19, 12]);
assert.strictEqual(w.decodeToImageData(deep, {}).data.length, width * height * 4);
assert.throws(() => w.decode(new Uint8Array([1, 2, 3]), {}), /neither a codestream/);
assert.throws(() => w.decode(deep, { maxSamples: 10 }), /past a limit/);
assert.throws(() => w.decode(deep, { reduce: 'x' }), /must be a number/);
console.log('round trips: ok');

let failed = 0;
for (const path of process.argv.slice(2)) {
  try {
    const image = w.decode(fs.readFileSync(path), {});
    console.log(`${path}: ${image.width}x${image.height}x${image.channels}, ${image.bitDepth} bits`);
  } catch (e) {
    console.log(`${path}: ${e.message}`);
    if (!/^unsupported/.test(e.message)) failed++;
  }
}
process.exit(failed ? 1 : 0);
