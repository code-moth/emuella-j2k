# Getting started

This page takes you from a fresh checkout to a first decode and encode in each language. Every
command here was run on `main`.

## What you need

| To use | You need |
|---|---|
| Rust crate, CLI, C library | Rust 1.97.0 (pinned by `rust-toolchain.toml`; `rustup` installs it), a C toolchain for the C tests |
| Python package | CPython 3.10 or later, `maturin`, `numpy` (and `pytest` for the tests) |
| WebAssembly module | the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.130 exactly |

The library has no system dependencies. `rayon` is pulled in only by the `parallel` feature.

Nothing is published to crates.io or PyPI yet. Use the repository, or the Linux and Windows
packages attached to a GitHub release (see [`RELEASING.md`](../../RELEASING.md)).

```sh
git clone https://github.com/code-moth/emuella-j2k
cd emuella-j2k
cargo build --release
```

## The command line

```sh
cargo install --path crates/emuella-j2k-cli     # installs `emuella-j2k`
emuella-j2k encode photo.ppm -o photo.jph        # lossless HTJ2K in a JPH file
emuella-j2k info photo.jph                       # what is inside
emuella-j2k decode photo.jph -o back.png         # and back
emuella-j2k encode photo.png -o photo.jp2 --irreversible --rate 0.5,2,inf
emuella-j2k decode photo.jp2 -o half.png --reduce 1 --layers 2
```

The [command-line manual](cli.md) covers every command and option.

## Rust

Add the crate from the repository:

```toml
[dependencies]
emuella-j2k = { git = "https://github.com/code-moth/emuella-j2k", features = ["parallel"] }
```

Decode with the engine, which takes any file the library reads:

```rust
use emuella_j2k::engine::{self, DecodeParams};

let bytes = std::fs::read("photo.jp2")?;
let (codestream, jp2) = engine::codestream_of(&bytes)?;      // the codestream and JP2 header
let cs = engine::parse(codestream)?;
let planes = engine::decode(&cs, &DecodeParams { reduce: 1, threads: 4, ..Default::default() })?;
let planes = match &jp2 { Some(info) => engine::apply_jp2(planes, info)?, None => planes };
for p in &planes {
    println!("component {}: {}x{}, {} bits", p.component, p.width, p.height, p.precision);
}
# Ok::<(), Box<dyn std::error::Error>>(())
```

Encode an 8-bit RGB image losslessly as HTJ2K in a JPH file:

```rust
use emuella_j2k::engine::{self, EncodeComponent, EncodeParams};

let (w, h) = (640u32, 480u32);
let planes: Vec<Vec<i32>> = vec![vec![128; (w * h) as usize]; 3];
let comps: Vec<_> = planes.iter().map(|s| EncodeComponent {
    samples: s, precision: 8, signed: false, dx: 1, dy: 1,
}).collect();
let jph = engine::encode(&comps, &EncodeParams {
    width: w, height: h, ht: true, jp2: true, ..Default::default()
})?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

The [Rust guide](rust.md) explains the two APIs (the facade and the engine), features, areas,
layers, colour and containers.

## C and C++

```sh
cargo build --release -p emuella-j2k-capi
cc -I crates/emuella-j2k-capi/include app.c -L target/release -lemuella_j2k_capi -o app
```

```c
#include <emuella_j2k.h>
ej2k_image *img;
if (ej2k_decode_memory(data, size, 0, NULL, &img) != EJ2K_OK)
    fprintf(stderr, "%s\n", ej2k_last_error());
```

See the [C and C++ guide](c-api.md) for a complete program.

## Python

```sh
cd python
python3 -m venv .venv && . .venv/bin/activate
pip install maturin numpy pytest
maturin develop --release
```

```python
import emuella_j2k as j2k
image = j2k.decode("photo.jp2", reduce=1)          # numpy array, (h, w, 3) uint8
data = j2k.encode(image, format="jph")             # lossless HTJ2K
```

See the [Python guide](python.md).

## JavaScript

```sh
cd wasm
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
./build.sh && python3 -m http.server -d www 8000   # open http://localhost:8000/
```

The demo page decodes a dropped file onto a canvas. See the [JavaScript guide](javascript.md).

## Running the tests

```sh
cargo test --release --workspace                                   # default features
cargo test --release --workspace --features emuella-j2k/general    # with the engine everywhere
```

Conformance tests against the published ITU-T T.803 and OpenJPH data are skipped unless you
fetch the data (about 240 MB):

```sh
scripts/fetch-conformance-data.sh conformance-data
EMUELLA_CONFORMANCE_DATA=conformance-data \
  cargo test --release -p emuella-j2k --test conformance -- --nocapture
```

`fuzz/`, `python/` and `wasm/` are workspaces of their own; run their checks inside each.
