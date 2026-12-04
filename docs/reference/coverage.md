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

Read from the second edition, T.801 (06/2021), with its amendments and corrigenda. Where the
text is misprinted or leaves a choice open, the reading taken is listed in
[`docs/review/unverified-points.md`](../review/unverified-points.md).

| Extension (Annex) | Decode | Encode |
|---|---|---|
| Variable DC offset, DCO (B) | ✓ main and tile-part headers, all four Sdco types | ✓ 16-bit integers, or 32-bit floats past them |
| Variable scalar quantization (C) | ✓ styles 3–5 | ✓ one adjustment for every band (style 4) |
| Trellis-coded quantization (D) | ✓ styles 9 and 10, full and approximate reconstruction | ✓ D.3's Viterbi search (style 10) |
| Visual masking, VMS (E) | ✓ main and tile-part headers | — |
| Downsampling factor styles, DFS (F) | ✓ (no level of type 0) | ✓ |
| Arbitrary decomposition styles, ADS (F) | ✓ (named with a DFS of the same index) | ✓ |
| Whole-sample symmetric kernels, ATK (G) | ✓ | ✓ (rev53, irv53, irv97) |
| Arbitrary kernels (H) | refused | — |
| Single sample overlap, code-block anchors (I) | refused | — |
| Multiple component transforms, MCT/MCC/MCO (J): decorrelation (irreversible and reversible, SERM), dependency (both), wavelet-based (5-3, 9-7, ATK) | ✓ stages and null components; main and tile-part headers (a tile may turn the transform on or off); segments in series | ✓ irreversible decorrelation |
| Component bit depths, CBD (A.3.6, J.2.1) | ✓ including more or fewer image components than SIZ | ✓ |
| Non-linear point transform, NLT (K): none, gamma, lookup table, binary complement | ✓ main and tile-part headers | ✓ gamma, table and binary complement (main header) |
| Arbitrarily shaped ROI (L) | refused | — |
| JPX file format (M) | ✓ codestreams, fragments, multiple codestream boxes, layers, `creg`, `opct`, H.273 colour (`colr` method 5), pixel formats (rendered), composition with crop and rotation, animation, compositing layer extensions with LIFE-START, reader requirements | ✓ the same |
| Precinct-dependent quantization, QPD/QPC (A.3.11–12), with the extended SOT | ✓ | — |
| Block coder extensions, SXcod (P) | ✓ | ✓ |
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

Some parts were first written without the standards' texts to hand. Each such point is listed
in [`docs/review/unverified-points.md`](../review/unverified-points.md). JPIP has since been
checked against its text, and Part 2 against T.801 (06/2021) and its amendments; what remains
there are readings of misprints and of places the text leaves open, which no independent
implementation (such as Kakadu) has yet confirmed.
