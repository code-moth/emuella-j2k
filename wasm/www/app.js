// SPDX-License-Identifier: Apache-2.0
// The demo page: emuella-j2k's WebAssembly build decoding a dropped file onto a canvas, and
// encoding what is shown. Built by wasm-bindgen --target web into ./pkg (see ../README.md).
import init, { decodeToImageData, encode, info } from './pkg/emuella_j2k_wasm.js';

const $ = (id) => document.getElementById(id);
const status = (text, error = false) => {
  $('status').textContent = text;
  $('status').className = error ? 'error' : '';
};

let bytes = null;
let name = 'image';
let shown = null;

function options() {
  const o = { reduce: Number($('reduce').value), raw: $('raw').checked };
  if ($('layers').value !== '') o.layers = Number($('layers').value);
  if (!$('index-label').hidden) o.index = Number($('index').value);
  return o;
}

function fill(select, count, first, label) {
  const keep = select.value;
  select.replaceChildren(first);
  for (let i = 1; i <= count; i++) {
    const o = document.createElement('option');
    o.value = String(label(i).value);
    o.textContent = label(i).text;
    select.append(o);
  }
  if ([...select.options].some((o) => o.value === keep)) select.value = keep;
}

function describe() {
  const index = $('index-label').hidden ? undefined : Number($('index').value);
  const about = info(bytes, { index });
  $('info').textContent = JSON.stringify(about, null, 2);
  const levels = about.levels ?? 0;
  const full = new Option('0 (full size)', '0');
  fill($('reduce'), levels, full, (i) => ({
    value: i,
    text: `${i} (${Math.ceil(about.width / 2 ** i)}×${Math.ceil(about.height / 2 ** i)})`,
  }));
  fill($('layers'), about.layers ?? 0, new Option('all', ''), (i) => ({ value: i, text: String(i) }));
  return about;
}

function show() {
  if (!bytes) return;
  try {
    const t0 = performance.now();
    const image = decodeToImageData(bytes, options());
    const ms = performance.now() - t0;
    const canvas = $('canvas');
    canvas.width = image.width;
    canvas.height = image.height;
    canvas.getContext('2d').putImageData(image, 0, 0);
    shown = image;
    $('encode').disabled = false;
    status(`${name}: ${image.width}×${image.height}, decoded in ${ms.toFixed(1)} ms`);
  } catch (e) {
    status(`${name}: ${e.message}`, true);
  }
}

function load(file) {
  name = file.name;
  file.arrayBuffer().then((buffer) => {
    bytes = new Uint8Array(buffer);
    $('reduce').value = '0';
    $('layers').value = '';
    $('index').value = '0';
    $('index-label').hidden = true;
    try {
      const about = describe();
      if (about.count > 1) {
        $('index-label').hidden = false;
        $('index').max = String(about.count - 1);
        $('index-name').textContent = about.kind === 'MJ2' ? 'Frame' : 'Codestream';
      }
    } catch (e) {
      $('info').textContent = '–';
      status(`${name}: ${e.message}`, true);
      return;
    }
    show();
  });
}

function encodeShown() {
  if (!shown) return;
  const ht = $('enc-ht').checked;
  const o = { lossless: $('enc-lossless').checked, ht, alpha: $('enc-alpha').checked };
  const bpp = Number($('enc-bpp').value);
  if ($('enc-bpp').value !== '' && bpp > 0) o.layers = [bpp];
  try {
    const t0 = performance.now();
    const out = encode(shown.data, shown.width, shown.height, o);
    const ms = performance.now() - t0;
    const link = $('download');
    if (link.href) URL.revokeObjectURL(link.href);
    link.href = URL.createObjectURL(new Blob([out], { type: ht ? 'image/jph' : 'image/jp2' }));
    link.download = name.replace(/\.[^.]*$/, '') + (ht ? '.jph' : '.jp2');
    link.hidden = false;
    $('enc-status').textContent = `${out.length.toLocaleString()} bytes in ${ms.toFixed(1)} ms`;
  } catch (e) {
    $('enc-status').textContent = e.message;
  }
}

const drop = $('drop');
drop.addEventListener('click', () => $('file').click());
drop.addEventListener('keydown', (e) => (e.key === 'Enter' || e.key === ' ') && $('file').click());
$('file').addEventListener('change', () => $('file').files[0] && load($('file').files[0]));
drop.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.add('over'); });
drop.addEventListener('dragleave', () => drop.classList.remove('over'));
drop.addEventListener('drop', (e) => {
  e.preventDefault();
  drop.classList.remove('over');
  if (e.dataTransfer.files[0]) load(e.dataTransfer.files[0]);
});
for (const id of ['reduce', 'layers', 'raw']) $(id).addEventListener('change', show);
$('index').addEventListener('change', () => {
  try { describe(); show(); } catch (e) { status(e.message, true); }
});
$('encode').addEventListener('click', encodeShown);

init().then(() => status('Ready: drop a file.'), (e) => status(`Cannot load the decoder: ${e}`, true));
