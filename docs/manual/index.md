# emuella-j2k documentation

emuella-j2k is a JPEG 2000 and HTJ2K codec written in Rust (Apache-2.0). It decodes and encodes
Part 1, HTJ2K and mixed (HTMIX) codestreams, reads and writes JP2, JPH, JPX and Motion JPEG 2000
files, converts ICC-coloured images to sRGB, and serves and fetches images over JPIP. You can use
it from Rust, C, C++, Python, JavaScript (WebAssembly) or the `emuella-j2k` command.

## Start here

| If you want to… | Read |
|---|---|
| Know what the library does and does not do | [Overview: scope and limits](../overview.md) |
| Build it and run a first decode and encode | [Getting started](getting-started.md) |
| See what is new in this release | [Release notes 0.1.0](../release-notes/0.1.0.md) · [CHANGELOG](../../CHANGELOG.md) |

## Manuals

| Manual | For |
|---|---|
| [Command-line manual](cli.md) | `emuella-j2k info`, `decode`, `encode`, `mj2`, `jpx`, `serve`, `fetch` |
| [Rust programmer's guide](rust.md) | The `emuella-j2k` crate: the facade, the engine, containers, colour |
| [C and C++ guide](c-api.md) | `libemuella_j2k_capi` and `emuella_j2k.h` |
| [Python guide](python.md) | The `emuella_j2k` package over numpy |
| [JavaScript guide](javascript.md) | `emuella-j2k-wasm` in browsers, workers and Node.js |
| [JPIP guide](jpip.md) | Serving and fetching windows of images over HTTP |
| [Encoding guide](encoding-guide.md) | Choosing wavelets, layers, block coders, progressions and tiles |
| [Colour and presentation](colour.md) | Palettes, channel definitions, sYCC, ICC profiles |
| [Containers: JP2, JPH, JPX, MJ2](containers.md) | Files, movies, compositing and animation |
| [Limits, untrusted input and errors](limits-and-errors.md) | Running the decoder safely on hostile files |

## Reference

| Document | Contents |
|---|---|
| [Architecture](../reference/architecture.md) | The crates, the routes and the engine, how a decode is dispatched |
| [Standards coverage](../reference/coverage.md) | Clause-level support for Parts 1, 2, 3, 9 and 15 |
| [Format support](../reference/format-support.md) | Every format and feature, its limits, and what verifies it |
| [Verification](../reference/verification.md) | Conformance results, black-box comparisons, fuzzing |
| [Performance](../reference/performance.md) | Measured speeds and how to measure your own |
| [FAQ and glossary](../reference/faq.md) | Short answers and the JPEG 2000 vocabulary used in these pages |

## Other documents in the repository

- [`README.md`](../../README.md): the dense technical summary these pages expand on.
- [`RELEASING.md`](../../RELEASING.md): how packages are built and a release is made.
- [`PROVENANCE.md`](../../PROVENANCE.md), [`THIRD_PARTY.md`](../../THIRD_PARTY.md), `LICENSE`, `NOTICE`,
  `LICENSES/`: where the source came from and on what terms.
- [`docs/review/unverified-points.md`](../review/unverified-points.md): points written without the
  standards' texts, for a reviewer to confirm.
- Per-component READMEs: [`crates/emuella-j2k-jpip`](../../crates/emuella-j2k-jpip/README.md),
  [`python/`](../../python/README.md), [`wasm/`](../../wasm/README.md).

These pages describe `main` as of 12 November 2026 (version 0.1.0). Where a page and the code
disagree, the code is right and the page is a bug: please open an issue.
