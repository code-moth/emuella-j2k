# Standards coverage

What emuella-j2k implements of each standard, at the level of features. "Decode" means the
engine; "Encode" means `engine::encode`. Clause references are to the ITU-T editions.

## ITU-T T.800 | ISO/IEC 15444-1 — Part 1, core coding system

| Feature | Decode | Encode |
|---|---|---|
| Image and tile geometry on the reference grid, any origins | ✓ | ✓ |
| Components: any number, subsampling, signed or unsigned, 1–31 bits | ✓ 1–27 bits; 28–31 only where no subband needs more than 30 magnitude bit-planes (lossless coding at those depths is refused); 32–38 refused | ✓ 1–27 bits (28–31 refused) |
| Reversible 5-3 and irreversible 9-7 wavelets, any levels | ✓ | ✓ |
| RCT and ICT colour transforms | ✓ | ✓ |
| Scalar quantization: none, derived, expounded; guard bits | ✓ | ✓ (none for 5-3, expounded for 9-7) |
| Code-blocks of any legal size; all six code-block style flags | ✓ | ✓ |
| Precincts | ✓ | ✓ |
| Quality layers | ✓ (first *n*) | ✓ (by rate or PSNR) |
| Progression orders LRCP, RLCP, RPCL, PCRL, CPRL | ✓ | ✓ |
| POC progression changes (main and tile headers) | ✓ | ✓ (main header) |
| Tile-parts, in any order | ✓ | ✓ (one, or one per resolution) |
| PPM and PPT packed packet headers | ✓ | ✓ |
| SOP and EPH | ✓ | ✓ |
| TLM, PLM, PLT | accepted (tile-parts are found by their SOT markers) | TLM |
| ROI by max-shift (RGN) | ✓ | ✓ (Part 1 blocks) |
| COM | ✓ | ✓ |
| CRG (component registration) | ignored, as decoders may | — |
| JP2 file format (Annex I): ihdr, colr (enumerated, restricted and any ICC), pclr, cmap, cdef, res | ✓ | ✓ (no pclr) |
| Decode a region, a reduction, chosen components, layers | ✓ | — |

## ITU-T T.814 | ISO/IEC 15444-15 — HTJ2K

| Feature | Decode | Encode |
|---|---|---|
| HT cleanup, SigProp and MagRef passes | ✓ | ✓ (refinement passes on request in Rust: `ht_refinement`) |
| HT code-blocks in any Part 1 structure (tiles, precincts, progressions, PPM/PPT) | ✓ | ✓ |
| HTMIX: HT and Part 1 blocks mixed in one codestream | ✓ | ✓ (smaller of the two per block) |
| CAP and Rsiz signalling | ✓ | ✓ |
| JPH file format | ✓ | ✓ |

## ITU-T T.801 | ISO/IEC 15444-2 — Part 2, extensions

| Extension (Annex) | Decode | Encode |
|---|---|---|
| Variable DC offset (B) | refused | — |
| Variable scalar quantization (C) | refused | — |
| Trellis-coded quantization (D) | refused | — |
| Visual masking (E) | refused | — |
| Downsampling factor styles, DFS (F) | ✓ (no level of type 0) | ✓ |
| Arbitrary decomposition styles, ADS (F) | ✓ (named with a DFS of the same index) | ✓ (Rust API) |
| Whole-sample symmetric kernels, ATK (G) | ✓ | ✓ (rev53, irv53, irv97) |
| Arbitrary kernels (H) | refused | — |
| Single sample overlap, code-block anchors (I) | refused | — |
| Array-based multi-component transforms, MCT/MCC/MCO/CBD (J) | ✓ irreversible decorrelation, dependency (both), stages and null components; main header, one segment each | ✓ irreversible decorrelation |
| Dependency and wavelet component transforms (J) | ✓ (5-3, 9-7 and ATK kernels, any levels and origin) | — |
| Non-linear point transform, NLT (K) | ✓ none, binary complement (main header) | ✓ binary complement |
| NLT gamma and lookup table (K) | refused | — |
| Arbitrarily shaped ROI (L) | refused | — |
| JPX file format (M) | ✓ codestreams, fragments, layers, `creg`, `opct`, composition, animation, reader requirements | ✓ |
| Precinct-dependent quantization (QPD/QPC) | refused | — |
| Block coder extensions, SXcod (P) | ✓ | ✓ (Rust API) |
| Precinct lengths in tile-part headers, RLT (A.3.14) | skipped, as PLT | — |

## ITU-T T.802 | ISO/IEC 15444-3 — Motion JPEG 2000

| Feature | Read | Write |
|---|---|---|
| MJ2 files, and QuickTime/MP4 files with `mjp2` tracks | ✓ | ✓ (MJ2) |
| Several video tracks | ✓ | ✓ |
| Field coding (`fiel`), two codestreams a frame | ✓ (woven) | ✓ |
| Edit lists, composition offsets, 64-bit chunk offsets, compact sample sizes | ✓ | edit lists of copied tracks |
| Audio and other tracks | listed; samples as stored | copied as stored |

## ITU-T T.803 | ISO/IEC 15444-4 — Conformance testing

The conformance suite (`crates/emuella-j2k/tests/conformance.rs`) runs the class 0 and class 1
codestreams and JP2 files 1–9 against their tolerances; see [Verification](verification.md).

## ITU-T T.808 | ISO/IEC 15444-9 — JPIP

Checked against the 12/2022 edition.

| Feature | Status |
|---|---|
| JPP-streams and JPT-streams, message headers, EOR | ✓ |
| Data-bins: main header, tile header, precinct, tile, metadata-bin 0 | ✓ |
| Requests: target, tid, cid, cnew, cclose, qid, fsiz (with rounding), roff, rsiz, comps, layers, len, type, model, need, metareq (`!!` only), handled; GET and POST | ✓ |
| Cache model: explicit and implicit descriptors, codestream qualifiers, sessions | ✓ |
| Responses: status codes, JPIP-* headers, Cache-Control | ✓ |
| Multiple codestreams, `context`, JPX layers | not implemented |
| Metadata-bins other than 0, `metareq` selection | not implemented |
| `tpmodel`, `tpneed`, `mset`, `quality`, `align`, `wait`, rate fields, `cap`, `pref`, `csf` | not implemented |
| `subtarget`, `roi`, `fvsiz`, `rvoff`, `rvsiz` | not implemented |
| Uploads (Annex E), HTTP-TCP and UDP transports (G, K) | not implemented |

## ICC.1 (v4.4) and ICC.1:2001-04 (v2)

| Feature | Status |
|---|---|
| Matrix/TRC: `curv` (gamma, table), `para` types 0–4 | ✓ |
| `lut8`, `lut16`, `lutAtoB` (`A2B0`–`A2B2`) with curves, matrix and CLUT | ✓ |
| Grey, RGB, CMYK, CIELAB, n-colour data; XYZ and CIELAB PCS | ✓ |
| Four rendering intents; media white point; Bradford adaptation | ✓ |
| Black-point compensation (ISO 18619) | ✓ |
| Floating-point `D2Bx` | not implemented |
| Output to profiles other than sRGB, linear sRGB, D50 XYZ | not implemented |

## Points awaiting a reviewer

Some parts were written without the standards' texts to hand. Each such point is listed in
[`docs/review/unverified-points.md`](../review/unverified-points.md); JPIP has since been checked
against its text. The one that could mislabel files the encoder writes is the Rsiz capability
bits for Part 2 decomposition and kernels.
