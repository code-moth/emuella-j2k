# Points to check against the standards' texts

Parts of this repository were written while the standards' texts could not be downloaded
(ITU and ISO sites were blocked from the machine doing the work). Each point below was written
from memory, from drafts or previews, or by matching another implementation's outputs as a
black box. Each needs a person with the text to confirm or correct it. Where the code was
unsure, it refuses an input (`Unsupported`) rather than guess, so most errors here would show
as refusals or wrong metadata, not wrong pixels — except where noted.

Mark each item ✓ (confirmed), ✗ (wrong: open an issue) or ? (not found in the text).

## ITU-T T.803 | ISO/IEC 15444-4 (conformance) — `crates/emuella-j2k/tests/conformance.rs`

- [ ] The PAE/MSE tolerances per codestream and per component, Tables C.1, C.4, C.6, C.7 and
      G.1 (2024 edition), as transcribed into the test. Read through a web reader; checked
      twice, never against the PDF.
- [ ] Class 0 references compared as the top-left window of component 0 before the inverse
      colour transform, at the reference's bit depth (the test's reading of what class 0 means).

## ITU-T T.801 | ISO/IEC 15444-2 (Part 2) — engine `markers.rs`, `encode.rs`, `tile.rs`

Checked on 4 December 2026 against ITU-T T.801 (08/2002), identical to ISO/IEC 15444-2:2003.
That edition predates the later corrigenda and amendments, which this review has not seen.

- [x] ✗ **Rsiz capability bits** (Table A.2): arbitrary decomposition (DFS, ADS) is 0x0020,
      arbitrary kernels (ATK) 0x0040, whole-sample symmetric kernels 0x0080, multiple
      component transforms 0x0100, non-linear point transforms 0x0200. The encoder wrote
      0x0080 for a decomposition, 0x0020 for a kernel and no NLT bit, so codestreams
      written before this fix mis-declare their capabilities. **Fixed:** it now writes 0x0020,
      0x00c0 (our kernels are ATK and whole-sample symmetric), 0x0100 and 0x0200. The
      committee draft had them right.
- [x] ✓ NLT marker segment layout (Lnlt, Cnlt, BDnlt, Tnlt; Table A.41), Cnlt = 65535 meaning
      "all components" (Table A.42), BDnlt's depth and sign (Table A.43).
- [ ] ? NLT type 3 (binary complement) formula `min(-2^(b-1) - z - 1, -1)` (from the Amd 3:2015
      sample pages). **Affects samples.** Not in the 2002 text, which defines Tnlt 0 to 2
      only (Table A.44); it needs Amendment 3 or a later edition.
- [x] ✗ Quantization style numbers (Table A.12): variable deadzone is 3 to 5 and trellis-coded
      9 and 10; 6 to 8 are reserved, not Part 2 styles. **Fixed:** 6 to 8 are now refused as
      corrupt, the others still as unsupported.
- [x] ✓ QPD/QPC marker codes 0xFF5A/0xFF5B (Table A.19, A.3.11, A.3.12).
- [x] ✗ COD/COC Scod bits as SSO / code-block anchor flags (Table A.5): only Scod bits 3 and 4
      are defined, as the anchor offsets zx and zy (Annex I.2); bits 5 to 7 stay reserved.
      Single sample overlap is not a Scod bit: Rsiz bit 4 (0x0010) adds an 8-bit field to
      SPcod/SPcoc after the transform (Tables A.7, A.11). **Fixed:** the decoder now refuses
      a Part 2 Rsiz with the SSO bit set, which it would otherwise have misread, and still
      refuses Scod bits 3 to 7 and Scoc bits 1 to 7.
- [x] ✓ ATK layout (Tables A.27, A.28): Satk's index, Coeff_Typ, Filt_Cat, WT_Typ, minit and
      Exten bits; Katk only when irreversible; Oatks absent for WS filters; Eatks and Batks
      only when reversible. The encoder and decoder agree with it.
- [x] ? DFS's Sdfs (Table A.25) is listed as 16 bits, but Equation A-2 (Ldfs = 4 + ⌈Idfs/4⌉)
      only adds up with 8. We write and read 16 bits, as Kakadu writes and OpenJPH reads.
      Check a later edition.
- [ ] ADS (Annex F) is implemented from the text, decoder and encoder (`decomp.rs`,
      `tile.rs`, `dwt.rs`), and checked only against itself and Figure F.14 / Table F.5's worked
      example: no independent ADS codestream was available. Readings to confirm, ideally
      against Kakadu's output:
      - One index names both markers: a COD/COC levels byte of 0x81–0xFF (Table A.9) takes
        NL and dR from the DFS of that index and dθ and dS from the ADS of that index (a
        tile's ADS, else the main header's), in either header. A tile-part COD/COC naming an
        ADS with no DFS of its index is refused, since nothing then gives NL. The encoder
        writes DFS 1 and ADS 1 in the main header, with COCs naming 1 in the main header and in
        each tile's first tile-part header.
      - Figure F.11's index wrap-around: read as "once the array is used up, use the last
        level's entries again", as Figure F.14's example needs (the figure's literal
        `i ≥ I − 1` would give its third level the second's split). A dS with elements no
        level reads is refused, in place of the figure's final check, which cannot hold once
        the indices wrap.
      - LEV_S reads dS for a split's sub-bands from the last (HH, LH, HL), as Figure F.13's
        `j = J − 1` down and the worked example need.
      - Packet and QCD order: each split's sub-bands from j = 0, depth first (F.2.4's O() after
        its reversal).
      - Table F.2 gives ⌈x/2⌉ for high bands' sizes; the interleave of Figure F.22 places them
        from ⌊u/2⌋, which the engine follows. Table F.2's ⌈·⌉ for H rows looks like a
        misprint.
      - Figure F.14 labels the second level's high band a2XH; its dR of 2 and Table F.5 make
        it a2HX.
      - Derived quantization (style 1) with DFS or ADS: E-5 with F.2.4's n_b, counted from
        the lowest band (ε_b = ε_0 − (n_LL − n_b)), refused where that is a half-level.
- [ ] Annex J's dependency and wavelet-based transforms, and stages, are decoded from the
      text (`markers.rs`, `tile.rs`), checked against the annex's equations worked
      independently in `tests/component_transforms.rs`, but against no independent
      codestream (Kakadu's would be the one to try). Readings and slips to confirm:
      - J.3.1.2.1 gives oᵢ = 1 where no offset array is named; read as 0, as for every other
        transform.
      - J-16 (forward reversible dependency, informative) writes C₂ from W₁ and adds the
        prediction; Figure J.12 subtracts it from Wⱼ. Only the inverse (J-15) is used.
      - Offsets: added after each collection's transform (decorrelation, wavelet), or to
        its inputs before prediction (dependency, J-11). Where MCO names any stage, no
        component is level shifted (J.2.1). **Behaviour change:** before, an array-based
        transform's offsets stood in for the level shifts of the components they named and
        other components were shifted as usual (OpenJPEG's reading); an unsigned component
        no offset names now gets no shift.
      - Each stage reads the previous stage's components and writes a new set; a component
        no collection writes is null (zeros). Before, collections ran in place one after
        another.
      - The wavelet-based transform's subbands use the standard's normalization (1/K on the
        highs), unlike the spatial transform's, where the engine folds the subband gain in.
- [ ] Not implemented yet: DCO (Annex B), variable scalar and TCQ quantization (C, D),
      visual masking (E), NLT gamma and table types (K), ROI shapes (L), the reversible
      decorrelation component transform (J.3.1.1.3).

## T.801 Annex M (JPX) — engine `jpx.rs`, `compose.rs`

- [ ] `opct` box: OTyp values 0/1/2, NCH and chroma-key value sizes. **Affects compositing.**
- [ ] `creg` box: XS, YS, then per codestream CDN, XR, YR, XO, YO, and their sizes.
      **Affects compositing.**
- [ ] `inst` box: ITYP bits; LIFE's persistence flag as bit 31; LIFE 0x7FFFFFFF meaning
      forever; REPT 65535 meaning repeat forever; NEXT-USE semantics. `copt` LOOP 255 =
      forever.
- [ ] Reader requirements standard feature numbers (Table M.14) — taken from Kakadu's public
      API documentation: 8–11 opacity, 17–33 compositing/animation/scaling, 45–61 colour spaces.
- [ ] Choices the text may settle: layer size as the codestreams' intersection rounded out,
      nearest sampling for registration, transparent black canvas, instructions without
      timing persisting in one frame, no frames without instructions.

## ITU-T T.808 | ISO/IEC 15444-9 (JPIP) — `crates/emuella-j2k-jpip` — **checked against the text**

Checked on 12 November 2026 against Rec. ITU-T T.808 (12/2022) | ISO/IEC 15444-9:2023,
supplied by the user. Results:

- [x] **Message header** (A.2.1, Table A.1): Bin-ID bit 7 extension, bits 6–5 `01`/`10`/`11`
      (`00` prohibited), bit 4 last byte of bin, bits 3–0 the identifier's top bits;
      in-class identifier of 7k−3 bits (A.2.3). Absent Class/CSn carry over from the previous
      message, and are 0 before the first; ours states both in each response's first message,
      which is valid under either reading. ✓
- [x] **Class numbers** 0, 1, 2, 4, 5, 6, 8 with Aux exactly on the odd ones (A.2.2, Table A.2). ✓
- [x] **EOR**: header 0x00, reason byte, VBAS body length (D.3); reasons 1–7 and 0xFF as we
      have them (Table D.2); `len` counts message headers and bodies, not the EOR (C.6.1, D.3). ✓
- [x] **Precinct identifier** `I = t + (c + s·num_components)·num_tiles`, with `s` counting
      precincts from the lowest resolution up, raster order within each (A.3.2.1, Eq. A-1). ✓
- [x] **Placeholder box** (A.3.6.3, Table A.3): LBox (never 1), `phld`, Flags, OrigID, OrigBH,
      EquivID, EquivBH, CSID, NCS; truncation after the last used field allowed. Our Flags = 4
      (`…01xx`: one incremental codestream, CSID) with OrigID/EquivID unused is valid. ✓
- [x] **Header bin contents** (A.3.3, A.3.5, A.3.2.1 NOTE): the text's main header bin holds
      every main-header marker segment but SOT/SOD/EOC; tile header bins every tile-part marker
      segment but SOT (SOD optional, POC removable); with packed headers, PPM/PPT stay in the
      header bins and precinct bins hold bodies only. **Ours differs**, but the NOTE to A.3.2.1
      lets a server transcode the image transparently so as to avoid packed headers: our JPP
      data-bins describe such a transcoded codestream (packet headers back with their packets,
      SOP and the length/pointer markers TLM, PLM, PLT, which would be wrong for it, left out).
      Valid if documented as such; COD's SOP flag only says SOP *may* be used, so leaving SOP
      out is consistent. → Document in the crate README (follow-up PR).
- [x] **`model`** (C.8.1): `Hm`, `H`, `P`, `T`, `M` with an id or `*`; `:n` bytes or `:Ln`
      layers (precincts); `-` is subtractive: `-P23:10` removes all but the first 10 bytes
      (ours ✓). **Differences to fix:** the codestream qualifier is its own item,
      `[` ranges `]` with `a`, `a-b`, `a-` separated by `;` (ours reads only `[n]`, and writes
      `[n]` glued to the next item); `*` is allowed in stateless requests only; a wildcard
      with an amount (`-P*:L3`) must keep the amount (ours treats it as all or nothing).
- [x] **`fsiz`** rounding (C.4.2, Table C.1): round-down default; round-up; closest by area,
      ties to the larger — ours ✓. `roff`/`rsiz` scaling (C.4.1, Eq. C-2: offsets floored,
      ends ceiled) — ours ✓. r is not limited by the number of DWT levels (ours stops at the
      smallest resolution: minor).
- [x] **Empty regions** (C.4.3, C.4.4): an `roff` past the frame or a zero `rsiz` is an empty
      region: answer without precinct/tile/tile-header messages (main header and metadata
      optional), not an error. **Ours answers 400: fix.**
- [x] **Response fields** (D.2.5–7): `JPIP-fsiz`/`rsiz`/`roff` sent when the served value
      differs from the request. ✓ (`JPIP-qid` must echo `qid` when given — check ours.)
- [x] **`cclose`** (C.3.4): the server completes its response on a channel before closing it;
      `*` with `cid` closes all of the session's channels. Check ours answers with a complete
      response (EOR) rather than an empty body.
- [ ] OpenJPEG's `opj_jpip_transcode` reads our JPT-streams but crashes on all our
      JPP-streams: still unexplained (the transcoded-image header bins above are a candidate).

## ITU-T T.802 | ISO/IEC 15444-3 (Motion JPEG 2000) and ISO/IEC 14496-12 — engine `mj2.rs`

- [ ] `fiel` order values: 1 and 6 for top/bottom field stored first (T.802); QuickTime's 9
      and 14 read as top/bottom first.
- [ ] Sample entry height for two-field tracks: we write the frame's (fields summed); `ihdr`
      gets the field codestream's size.
- [ ] `ctts` version 0 read as signed offsets.

## Black-point compensation (Adobe's BPC paper / ISO 18619) — engine `icc.rs`

The scaling formula and the v4 perceptual reference black follow the published description;
three detection rules were fitted to littleCMS's outputs (black box) and need review:

- [ ] The measured black point is used as measured, except when it comes from `bkpt`.
- [ ] The `bkpt` tag is used for relative colorimetric on v2 profiles.
- [ ] A CMYK profile's darkest colour is taken as all inks at 100%, not ink-limited.

## ICC (ICC.1:2010 / v4.4, ICC.1:2001-04) — engine `icc.rs`

Written from the ICC specifications, which are public; listed here only for completeness:
results agree with littleCMS within 1 code value on 28 profiles.
