# Architecture

## The workspace

```text
emuella-j2k  (public: the facade, and `engine` re-exported under `general`)
├── emuella-j2k-core         the facade's implementation and the routes
│   ├── emuella-j2k-codestream   route pipelines
│   │   ├── emuella-j2k-tier1        Part 1 block coding
│   │   ├── emuella-j2k-ht           HTJ2K block coding ── emuella-j2k-accel
│   │   ├── emuella-j2k-transform    DWT, quantization ─── emuella-j2k-accel
│   │   └── emuella-j2k-container    JP2/JPH boxes
│   └── emuella-j2k-engine   (with `general`)
└── emuella-j2k-engine       general decoder, encoder, JP2/JPX/MJ2, ICC, compositing
    ├── emuella-j2k-tier1
    └── emuella-j2k-ht           (the HT CxtVLC tables)

emuella-j2k-jpip ── engine        emuella-j2k-capi ── engine
emuella-j2k-cli ── emuella-j2k, emuella-j2k-jpip
python/ ── emuella-j2k (engine)  wasm/ ── engine   fuzz/ ── everything
```

| Crate | Role | Public? |
|---|---|---|
| `emuella-j2k` | The facade: typed decode/encode API, re-exports the engine as `emuella_j2k::engine` | **yes** |
| `emuella-j2k-engine` | The general decoder and the encoder; JP2, JPX, MJ2; ICC; JPX compositing; packet geometry | **yes** (via the facade) |
| `emuella-j2k-jpip` | JPIP server and client | **yes** |
| `emuella-j2k-capi` | C ABI over the engine | **yes** (C) |
| `emuella-j2k-cli` | the `emuella-j2k` binary | **yes** (command) |
| `emuella-j2k-core` | the facade's implementation and its routes | internal |
| `emuella-j2k-codestream` | codestream parsing and the routes' decode pipelines | internal |
| `emuella-j2k-container` | JP2/JPH boxes for the routes | internal |
| `emuella-j2k-tier1` | Part 1 block coding (MQ coder, contexts) | internal |
| `emuella-j2k-ht` | HTJ2K block coding; includes OpenJPH-derived files (BSD-2-Clause) | internal |
| `emuella-j2k-transform` | wavelet and quantization for the routes | internal |
| `emuella-j2k-accel` | the architecture-specific acceleration boundary (SIMD) | internal |
| `python/`, `wasm/`, `fuzz/` | bindings and fuzzing, each its own Cargo workspace | — |

Internal crates can change their API in any release; depend only on `emuella-j2k` (and
`emuella-j2k-jpip` for JPIP).

## Two decoders: routes and the engine

The workspace holds two decoders, for historical and practical reasons.

**The routes** (in `-core` and `-codestream`) came with the upstream project. Each route admits
a specific *profile* (for example, a raw single-tile HTJ2K codestream with no precincts) and
decodes it along a specialised path, with caller-owned output and reusable workspaces. Inputs
outside every route's profile are refused.

**The engine** (`-engine`) was written in this repository to decode *everything* in Parts 1 and
15. It reads a codestream through a `Source`, indexes tile-parts by their SOT markers, and for a
request (area, reduction, components, layers) decodes only the code-blocks that contribute:

```text
Source ─▶ main header + SOT index ─▶ tiles the area meets ─▶ packets (layers ≤ L)
       ─▶ code-blocks (Part 1: own MQ/EBCOT decoder; HT: own HT decoder over -ht's tables)
       ─▶ dequantization (scalar, variable dead-zone, TCQ; per precinct with QPD/QPC)
       ─▶ visual masking ─▶ inverse DWT (5-3, 9-7, ATK; DFS, ADS) over the area's reach
       ─▶ inverse RCT/ICT, or Part 2's component transform stages ─▶ level shift or DCO
       ─▶ NLT ─▶ planes ─▶ apply_jp2 ─▶ ICC
```

Its arithmetic deliberately follows OpenJPEG's (lifting order and band scaling of the 9-7, step
sizes without the band gain, dequantisation by half the step, the ICT in single precision,
rounding half to even before the DC shift) so that its samples are OpenJPEG's.

### Dispatch in the facade

With the `general` feature (default), the facade's decode calls choose:

| Input | Goes to | Why |
|---|---|---|
| irreversible (9-7) | engine | its samples match OpenJPEG's; the routes' differ by one in places (14 of 54 files) |
| whole reversible Part 1 image | engine | faster, and all 40 agree |
| reversible HTJ2K | routes | as fast either way |
| partial decode, reversible wavelet | routes | the engine would decode more than the region |
| anything the routes refuse | engine | |
| rendered palette, sYCC with `cdef`, ICC colour | engine | the routes refuse these |

## The encoder

`engine::encode` takes component planes and `EncodeParams`:

```text
planes ─▶ NLT's inverse ─▶ DC shift or DCO ─▶ MCT (RCT/ICT/array) ─▶ forward DWT per tile
       ─▶ quantization (scalar, variable dead-zone, or TCQ's Viterbi search)
       ─▶ code-blocks on threads (Part 1, HT, or both for HTMIX; ROI shift)
       ─▶ rate control (PCRD-opt to rates or PSNRs) ─▶ layers ─▶ packets in progression order
       ─▶ codestream (SOP/EPH, PPM/PPT, TLM, tile-parts) ─▶ JP2/JPH boxes
```

Rate control keeps each Part 1 block's truncation points on its convex hull and picks a slope per
layer; HT blocks are kept whole in one layer, or cut by depth on the hull where every layer has a
rate.

## Bindings

The C API, Python and WebAssembly all wrap the engine directly, not the facade, so they decode
every file the engine does. The CLI uses the engine for decoding and encoding and the JPIP crate
for `serve` and `fetch`.

## Where the code came from

See [`PROVENANCE.md`](../../PROVENANCE.md) and [`THIRD_PARTY.md`](../../THIRD_PARTY.md). In short:
project-authored Apache-2.0 code throughout, except the OpenJPH-derived HTJ2K files in `-ht`,
which keep their BSD-2-Clause licence and notices. Changing those files needs prior human
approval. OpenJPEG, OpenJPH, FFmpeg and littleCMS were used only as black-box references.
