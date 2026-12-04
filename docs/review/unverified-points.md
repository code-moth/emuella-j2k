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
Checked again the same day against the second edition, ITU-T T.801 (06/2021) | ISO/IEC
15444-2:2021, which consolidates Cor. 3 (2005), Amd. 2 (2005), Cor. 4 (2006), Amd. 4 (2012)
and Amd. 3 (2013); those five were read too. Where this list says "2021", the text is the
second edition's. Figures F.11, F.13, F.14 and Table F.2, and Annex J's equations, are
unchanged from 2002 in every point below, so readings of them that were open stay open
unless Annex O's examples settle them.

- [x] ✗ **Rsiz capability bits** (Table A.2): arbitrary decomposition (DFS, ADS) is 0x0020,
      arbitrary kernels (ATK) 0x0040, whole-sample symmetric kernels 0x0080, multiple
      component transforms 0x0100, non-linear point transforms 0x0200. The encoder wrote
      0x0080 for a decomposition, 0x0020 for a kernel and no NLT bit, so codestreams
      written before this fix mis-declare their capabilities. **Fixed:** it now writes 0x0020,
      0x00c0 (our kernels are ATK and whole-sample symmetric), 0x0100 and 0x0200. The
      committee draft had them right.
- [x] ✓ NLT marker segment layout (Lnlt, Cnlt, BDnlt, Tnlt; Table A.41), Cnlt = 65535 meaning
      "all components" (Table A.42), BDnlt's depth and sign (Table A.43).
- [x] ✓ NLT type 3 (binary complement) formula `min(-2^(b-1) - z - 1, -1)` for z < 0, identity
      otherwise (K.2.3 of Amd. 3 and of 2021; Tnlt 3 in Table A.44, Lnlt = 6 as for Tnlt 0).
      K.2.3 also requires BDnlt to equal the input's depth and sign (BDcbd, or Ssiz without
      a component transform). **Checked:** the decoder compares it with CBD's depth, else
      SIZ's, and now refuses a mismatch as corrupt (it said unsupported).
- [x] ⚠ **NLT gamma (Tnlt 1) and LUT (Tnlt 2): decoded** (K.2.1.2, K.2.2; Tables A.45,
      A.46). BDnlt is the depth and sign of the samples they give (A.3.10, K.1.3); types 0
      and 3 must keep the input's (K.2.3), the others need not, and the decoded plane takes
      BDnlt's (past 31 bits refused). Gamma: five 8.16 fixed-point parameters (E, S, A not
      zero), K-4 with Cor. 4's Aₛ = (f_y / f_z^E)·A (checked against K-2), K-5 per sample.
      Table: Npoints − 1, Dmin and Dmax over 2³² − 1, PTval 1–32 (1, 2 or 4 bytes a value),
      K-7 to K-9. Readings:
      - **K-3 prints f = 2^b − 1 for signed and unsigned alike.** Read for signed as
        2^(b−1) − 1, the largest value, which K.2.1's "normalized such that the maximum value
        … is +1" asks for; unsigned stays 2^b − 1.
      - Table A.46 says the Npoints field holds points − 1, with that many + 1 values
        (twice); A-7's length counts one fewer. The segment's length is checked against
        Table A.46's count.
      - An input at Dmax (no D_(k+1) above it) takes the last value. Results are rounded to
        the nearest, ties to even, and clamped to BDnlt's range (no rounding is stated).
      - NLT in tile-part headers (A.3.10) is read from a tile's first tile-part only (a
        later one is corrupt, as for the other Part 2 segments), with A.3.10's precedence:
        tile per component, tile all, main per component, main all. A tile's NLT that would
        give another depth or sign than the main header's is refused: a plane has one.
- [x] ✗ Quantization style numbers (Table A.12): variable deadzone is 3 to 5 and trellis-coded
      9 and 10; 6 to 8 are reserved, not Part 2 styles. **Fixed:** 6 to 8 are now refused as
      corrupt, the others still as unsupported.
- [x] ✓ QPD/QPC marker codes 0xFF5A/0xFF5B (Table A.19, A.3.11, A.3.12).
- [x] ✗ COD/COC Scod bits as SSO / code-block anchor flags (Table A.5): only Scod bits 3 and 4
      are defined, as the anchor offsets zx and zy (Annex I.2); bits 5 to 7 stay reserved.
      Single sample overlap is not a Scod bit: Rsiz bit 4 (0x0010) adds a 16-bit field to
      SPcod/SPcoc after the transform (Tables A.7, A.11). **Fixed:** the decoder now refuses
      a Part 2 Rsiz with the SSO bit set, which it would otherwise have misread, and still
      refuses Scod bits 3 to 7 and Scoc bits 1 to 7.
- [x] ✓ ATK layout (Tables A.27, A.28): Satk's index, Coeff_Typ, Filt_Cat, WT_Typ, minit and
      Exten bits; Katk only when irreversible; Oatks absent for WS filters; Eatks and Batks
      only when reversible. The encoder and decoder agree with it.
- [x] ? DFS's Sdfs (Table A.25) is listed as 16 bits, but Equation A-2 (Ldfs = 4 + ⌈Idfs/4⌉)
      only adds up with 8. We write and read 16 bits, as Kakadu writes and OpenJPH reads.
      **2021 leaves this as it was** (16 bits, values 0–15, A-2 unchanged); its minimum Ldfs
      of 5 fits 16 bits with Idfs = 0. Keep 16.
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
        the indices wrap. **Partly settled by Annex O (2021):** the FBI decomposition
        (Figure O.15, Table O.1: NL = 5, dθ = 2321, dS = 11101111111111111) reads every
        dS element yet fails the figure's literal closing check, so that check cannot be
        meant as drawn; it and the SPACL decomposition (Figure O.31: NL = 4, dθ = 21) reuse
        dθ's last entry for later levels. Both are now tests in `decomp.rs`
        (`the_fbi_decomposition`, `the_spacl_decomposition`) and pass. Neither has a dR or dS
        short enough to tell `i ≥ I − 1` from "used up", so that reading stays open.
      - ✓ LEV_S reads dS for a split's sub-bands from the last (HH, LH, HL), as Figure F.13's
        `j = J − 1` down and the worked example need. **Confirmed by Figure O.15:** level 2's
        first dS element (0) leaves a2HH whole and splits a2HL and a2LH.
      - Packet and QCD order: each split's sub-bands from j = 0, depth first (F.2.4's O() after
        its reversal).
      - Table F.2 gives ⌈x/2⌉ for high bands' sizes; the interleave of Figure F.22 places them
        from ⌊u/2⌋, which the engine follows. Table F.2's ⌈·⌉ for H rows looks like a
        misprint.
      - Figure F.14 labels the second level's high band a2XH; its dR of 2 and Table F.5 make
        it a2HX. 2021 repeats the label in F.14 and in Figure O.1, but draws it as a tall
        band right of a3XL/a3XH, which is a horizontal split's high band: HX.
      - Derived quantization (style 1) with DFS or ADS: E-5 with F.2.4's n_b, counted from
        the lowest band (ε_b = ε_0 − (n_LL − n_b)), refused where that is a half-level.
- [ ] Annex J's dependency and wavelet-based transforms, and stages, are decoded from the
      text (`markers.rs`, `tile.rs`), checked against the annex's equations worked
      independently in `tests/component_transforms.rs`, but against no independent
      codestream (Kakadu's would be the one to try). Readings and slips to confirm:
      - J.3.1.2.1 gives oᵢ = 1 where no offset array is named; read as 0, as for every other
        transform. (Still oᵢ = 1 in 2021.)
      - J-16 (forward reversible dependency, informative) writes C₂ from W₁ and adds the
        prediction; Figure J.12 subtracts it from Wⱼ. Only the inverse (J-15) is used.
        (Unchanged in 2021.)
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
- [x] ⚠ **SERM, the reversible decorrelation transform (J.3.1.1.3, J-4 to J-6). Decoded.**
      (N + 1)·N integer coefficients, row by row; row l (l < N) changes component N − 1 − l
      by −⌊S_l / t_l(N−1−l)⌋, S_l = Σ_{i ≠ N−1−l} t_li·P_i + t_l(N−1−l)/2; row N changes
      component N − 1 to sgn(t)·(P − ⌊S_N/|t|⌋), then the offsets. Index 0 is the identity.
      Scales must be powers of 2 (row N's ± one), else corrupt. Exact integer arithmetic
      (i128, ⌊(2S + t)/(2t)⌋). Readings:
      - J-4 prints ⌊S₁/t₁(N−1−l)⌋; read as ⌊S_l/t_l(N−1−l)⌋.
      - J-5 prints its sum to i = N − 1, which takes in the scale's own coefficient; read
        to N − 2, as the forward J-8 is, the only reading that reproduces O.3.2's steps.
      - **O.3.2 disagrees with J-5 on one rounding.** Its inverse array [119 603 256;
        −5 256 −178; 256 −420 145; −105 605 −256] and J-4 reproduce its intermediate
        values (66, 87, 136), but J-5 as printed (+|t|/2 = +128) then gives W₂ = **84**, where
        the example says 83: its figures round the last step with −128 (S₀ = 38227 is the
        sum minus 128; it also prints 105 for −105 and +|−256|/2). J-5 and J-8 as printed
        invert each other exactly, so the decoder follows J-5 and gives (136, 87, 84). The
        test pins both facts. Worth checking against Kakadu.
      - MCT, MCC and MCO in a tile's first tile-part header override the main header's
        (A.3.7–A.3.9; MCT by Imct's low ten bits, Cor. 4); MCT and MCC series (Zmct/Ymct,
        Zmcc/Ymcc/Qmcc) are joined in Z order within one header. **Done.** A tile whose MCO
        turns the transform on or off against the main header is decoded, each tile's
        components level shifted by its own stages (J.2.1). **Done.**
      - CBD with another count than SIZ (A.3.6, J.2.1) is **decoded**: the image's
        components are the last stage's first Ncbd at CBD's depths, each the size of its
        collection's first input that is not null (J.2.3.1 requires a collection's inputs to
        be one size; the size of an output is not stated). A null output within SIZ's count
        reads as zeros that component's size; past it, it has no size and is refused. A tile
        whose MCO states no stage where Ncbd differs from Csiz is refused (J.2.1 makes the
        jth image component the jth codestream one there). `Header::components` is the
        image's; `Codestream::codestream_components()` is SIZ's.
      - **Fixed:** the codestream's components are dequantized and level shifted at SIZ's
        depth (J.2.1: SIZ states the codestream components'); CBD's depths were used, which
        mis-scaled irreversible codings whose CBD depth differs from SIZ's.
- [x] ✓ **DCO (A.3.1, Tables A.20–A.21, Annex B). Decoded.** Sdco 0 to 3: 8-bit unsigned,
      16-bit signed, big-endian IEEE 32- and 64-bit floats (Cor. 4); one offset a component;
      one DCO a header; a tile's first tile-part DCO outranks the main header's. B-1: each
      sample I' = I + Oᵢ in place of Part 1's level shift, after Part 1's colour transform
      (Figure B.1). A fractional offset is added before rounding to the nearest, ties to even,
      then the output range clamps (B.2's note allows rounding and clipping). DCO with Part
      2's multiple component transform is corrupt (A.3.1 "shall not"). Not written by the
      encoder. Reading: the Rsiz DCO bit is not required, as for the other Part 2 markers.
- [x] ⚠ **Variable scalar quantization (Annex C; Tables A.12–A.15). Decoded.** Styles 3 (the
      LL band's num_nz and step, 32 bits; steps derived by E-5, nz_b = nz₀ by C-2), 4 (one
      num_nz, then a 16-bit step a band) and 5 (num_nz and step a band, 32 bits each); nz =
      num_nz / 2^15 (C-1). A dead-zone with a reversible transform is corrupt ("shall only be
      used with irreversible filters"). TCQ (styles 9 and 10) stays refused. Reading:
      - **C-3 prints − nz_b for negative coefficients as well as positive** (2002 and 2021
        alike). Taken literally it pulls positive reconstructions towards zero and pushes
        negative ones away, which neither C.1's symmetric dead-zone of 2(1 − nz_b)Δ_b nor
        C-4's quantizer, sign(a)·⌊(|a| + nz_b·Δ_b)/Δ_b⌋, allows. Read symmetrically:
        (q̄ − r·2^(M_b−N) + nz_b)·Δ_b for q̄ < 0. Worth checking against Kakadu.
- [x] ⚠ **Trellis coded quantization (Annex D; Table A.12 styles 9 and 10). Decoded.** Steps
      as Part 1's (9 derived, 10 expounded); Δ of D-1 is half Part 1's step. A block decoded
      to its last cleanup pass takes D.4.1's full reconstruction: Tables D.3–D.5 over the
      block in Part 1's scan order (D.2), A1's ±1 negation undone, Figure D.2's levels (A0:
      (2q − 1)Δ above zero, 2qΔ below; A1: 2qΔ above, (2q + 1)Δ below), r = 1/8 for |q| ≤ 2
      and 0 otherwise (D.4.1's "reasonable setting"). Other blocks take D.4.2's: Part 1's
      reconstruction with q's lowest bit cleared where decoded. Refused: with a reversible
      transform (corrupt), with HT blocks or a region of interest (unsupported: Annex D
      describes neither). Readings:
      - Figure D.2's index rows are misprinted ("−3 −1 −1" and "0 0" where the sequence runs
        −3 −2 −1 and 0 1; D2's last Q reads 6 for 5 in Figure D.1); the levels and Figure D.1
        settle them.
      - Table D.3's r is printed "01,25"; read as 0.125.
- [x] ⚠ **Visual masking (VMS, A.3.2, Annex E). Decoded.** Main header and a tile's first
      tile-part header, A.3.2's precedence (tile per component > tile all > main per
      component > main all). E-4 with E-5 and E-6 between dequantization and the inverse
      wavelet, sub-band by sub-band from minlevel up, in raster order; Figure E.3's causal
      neighbourhood (win_width rows above, 2·win_width + 1 wide, and win_width to the left),
      shrunk to the sub-band and, with respect_block_boundaries, to the code-block. The
      engine's coefficients and steps are the standard's over gain_b (its steps leave the gain
      out), so gain_b drops out of E-4 and E-6. Refused: α = 0 (corrupt: E-4 raises to 1/α), a
      reversibly coded component (unsupported: Annex E is for irreversible filters).
      Readings:
      - A.3.2 says Lvms is "fixed at 7 bytes"; Table A.22 says 9. Seven bytes of fields plus
        the length field's two is 9: both read as one.
      - An empty neighbourhood (|φ| = 0, as for a band's first coefficient) gives w = 1.
      - Cvms reserved range: Table A.23 prints 16 394–65 354; read as 16 384–65 534, as for
        Cnlt.
- [ ] Not implemented yet: ROI shapes (L).
- [ ] New in the consolidated text:
      - Rsiz (Table A.2): 0x0400 arbitrary shaped ROI, 0x0800 precinct-dependent
        quantization (which widens SOT's TPsot and TNsot to 16 bits, Tables A.3/A.4, though
        Lsot stays 10 there: a misprint one way or the other), and the top two bits `11`
        for "Part 2 capabilities extended by CAP". **Done:** 0x0400 is refused by name (it was
        ignored); 0x0800 is read, with QPD and QPC (below).
      - **QPD and QPC (A.3.11, A.3.12) decoded.** Readings:
        - PLqpd and PLqpc are read as one byte: A-8 and A-10's lengths count one byte
          (Lqpd = 5 + n for no quantization with a one-byte PPqpd), though Tables A.47 and
          A.48 print 16 bits.
        - The extended SOT (A.2.2) is read with Lsot 12, its fields' length; Table A.3
          prints Lsot 10. Lsot 10 is read as Part 1's SOT even where Rsiz states 0x0800.
        - SPqpd/SPqpc index the level's sub-bands in F.2.4's order, from 0. Derived
          quantization (styles 1, 3, 9) in QPD or QPC is refused as unsupported: what a
          level's own derivation starts from is not stated.
        - A.3.11's precedence: tile QPC > tile QPD > tile QCC > tile QCD > main QPC > main
          QPD; a tile's QCD or QCC sets the main header's QPD and QPC aside for its
          components. QPD and QPC in any tile-part are read. A precinct index past the
          level's precincts is corrupt; a level past the tile-component's is ignored.
        - Visual masking with precinct quantization is refused (VMS takes one step a band).
      - Scod bit 5 (Table A.5): block coder extensions, a 16-bit SXcod after SPcod (Figure
        A.1bis, Table A.11bis, Annex P, from Amd. 4; Ccap2 bit 15). SXcod 1, 2, 3 start the
        raw SP/MR passes at the 2nd, 3rd or 4th significant bit-plane instead of the 5th,
        terminating the CP before. **Done, decoded and encoded:** raw from coding pass 1, 4
        or 7 (Part 1's 10); the first codeword segment ends there, then raw pairs and
        cleanups alternate as in Part 1. SXcod applies to every component under its COD,
        COC's included ("the applicable COD", P.2). The encoder writes Rsiz 0xC000 and a CAP
        with Pcap bit 30 and Ccap2 0x8000. Readings to confirm, ideally against Kakadu: that
        SXcod sits after the precinct sizes (Figure A.1bis puts it after SPcod) and that a
        COC inherits its COD's SXcod. No independent codestream was available.
      - SSO: Tables A.7 and A.11 make the SSO field 16 bits; A.2.3's prose still says 8.
        Refused either way today; the decoder's comment and the entry above now say 16.
      - RLT (0xFF94, A.3.14): precinct lengths in tile-part headers, informational like PLT.
        **Done:** skipped in tile-part headers, as PLT is.

## T.801 Annex M (JPX) — engine `jpx.rs`, `compose.rs`

Checked on 4 December 2026 against T.801 (06/2021) M.11 with Cor. 3, Cor. 4 and Amd. 3.

- [x] ✓ `opct` box (M.11.7.6, Table M.34): Otyp 0/1/2; NCH and CVᵢ only for Otyp 2; each CVᵢ
      in whole bytes, sign-extended. NCH shall equal the layer's channel count. **Fixed:** the
      writer refuses a chroma key with fewer values than channels (it accepted them); the
      reader still accepts fewer.
- [x] ✓ `creg` box (M.11.7.7, Table M.35): XS, YS 16 bits; CDN 16; XR, YR, XO, YO 8 each;
      XO < XS and YO < YS. ✓ Layer size: the intersection of the scaled, offset
      codestreams "grown out" to whole registration grid points.
- [x] ✗ **`inst` box ITYP bits** (Table M.38): XO/YO 0x0001, WIDTH/HEIGHT 0x0002,
      LIFE/NEXT-USE/PERSIST **0x0008**, crop 0x0020, ROT 0x0040 (Amd. 3, Table M.40bis);
      0x0004 is reserved. The engine read and wrote LIFE as 0x0004. **Fixed:** 0x0008 both
      ways, 0x0004 refused. ROT **done** (see below). ✓ PERSIST as LIFE's top bit, LIFE 2³¹−1 a pause
      without end, REPT 65535 without end, NEXT-USE as described.
- [x] ✗ `copt`: Cor. 3 renames LOOP to **GREPT**: repeats *after* the first showing (0 = shown
      once), 255 without end. **Fixed:** `Composition::repeats` gives the count, and `jpx
      info` says "shown n times"; the scene holds one showing, which callers repeat.
- [x] ✗ **Reader requirements features** (Table M.14 as replaced by Cor. 4, same in 2021).
      Cor. 4: "Writers shall not include" deprecated features. The writer emits deprecated
      8, 12, 18, 19, 20, 22, 24, 27, 29, 31, 45 and 46. 25 means "Animation" and should be
      listed with 26 when the first layer does not cover the area, not replaced by it. sYCC
      has no feature (70 is deprecated). Other features now defined: 62 non-square samples,
      71 e-sYCC, 72 Part 2 baseline, 80–82 pixel formats, 84 block coder extensions, 86
      HTJ2K (T.814) codestreams. **Fixed:** no deprecated feature written; 25 with 26.
- [x] ✗ `ftyp` MinV shall be 1 in a JPX file (M.8, Cor. 4); the writer put 0. **Fixed.**
- [x] ✗ `colr` APPROX 0 is illegal in a JPX file (M.11.7.2); the writer's enumerated `colr`
      boxes put 0. **Fixed:** 1 (accurate).
- [x] Choices: the render area's background is application defined (M.5, M.11.10), so
      transparent black stands; resampling for registration and scaling is not specified
      (nearest stands). Instructions without LIFE persist (PERSIST's default is true).
- [x] ✓ `pxfm` (M.11.7.8, Figure M.23bis, Table M.35bis): N, then (Cnᵢ, Fᵢ) 16 bits each.
      **Done, read and written:** integer 0x0000, mantissa 0x1000 (V = m·2^(e−136)),
      exponent 0x2000, fixed 0x3fff-masked (f fractional bits), float 0x4000-masked (m
      mantissa bits; e = channel bits − 1 − m, bias 2^(e−1) − 1, IEEE 60559 subnormals,
      infinities, NaN); other codes refused as unsupported. In the JP2 header or a layer
      header, the layer's taking precedence. Features 80–82 (Table M.15). Half floats with
      NLT type 3 round-trip exactly. Choices: the renderer draws non-integer channels as
      intensities, MAXᵢ = 1.0 (Table M.24bis), MIN 0, clamped, NaN as 0; a mantissa takes
      the exponent channel associated with its colour, else the one associated with the
      whole image (association 0); the count N is not checked against the layer's channels
      on reading. No independent file was available.
- [x] ✓ `colr` METH 5 (M.11.7.3.4, Table M.28bis): COLPRIMS, TRANSFC, MATCOEFFS 16 bits each,
      then VIDFRNG in the top bit of a last byte. **Done, read and written.** The text gives
      no rreq feature for it. H.273's (1, 13, 0, full) is read as sRGB and (1, 13, 5 or 6,
      full) as sYCC, from H.273's tables rather than T.801.
- [x] ✓ ROT (Tables M.40, M.40bis): ITYP 0x0040, 32 bits after the crop fields; low
      nibble 1–4 turns 0°/90°/180°/270° clockwise, bit 4 flips left to right after turning;
      applied after cropping, before scaling. **Done, read and written.** Readings: ROT 0
      ("the codestream's orientation", which a JPEG 2000 codestream does not state) is drawn
      unturned; 0x10 (flip, turn unstated) flips unturned; the writer always states the turn
      (1–4). No rreq feature names ROT. Checked against layers turned by hand.
- [x] ✓ `j2cx`/`j2ci` (M.11.23–24): `j2ci` first (Ncs, Ltbl, 32 bits each), then `jp2c`,
      `ftbl` or nested `j2cx`; the count must equal Ncs. **Done, read** (codestreams numbered
      after the top-level ones, in file order; nesting to depth 8; Ltbl not used). Not written.
- [x] ✓ `jclx`/`jlxi` (M.11.21–22): `jlxi` first (M, C, L, T, F, then LIFE-START only when
      T ≠ 0), then C `jpch`, then groups of `jplh` followed by `inst`; only the last group may
      lack instructions. **Done, read:** M = 0 resolved from Ctotal in the last box;
      codestream headers and layers replicated and numbered as M.11.21 says; Cmap applied to
      `creg` indices; registration in all layers or none; threads rendered by
      `JpxScene::presentation`/`render_frame`. Up to 65,535 codestreams and layers (`creg`'s
      16 bits). Not written. Readings to confirm, ideally against Kakadu:
      - **Cmap's domain.** The text has an original index c in [Cprev, Cprev + C), but its
        formula Cmap(r, c) = Cprev − Ctop + r·C + c (c ≥ Ctop) and Lmap both read c as
        numbered right after the top-level headers. The two agree for the first extension
        box only. Followed: the formula, c in [Ctop, Ctop + C); others refused as corrupt.
        Amd. 3 has the same text.
      - **Lrefg.** Its "procedure ... given below" is not in the text. Read: a thread's
        instructions take its group's layers replica by replica (r = 0..M, then j = 1..Lg),
        as M.5.3.2.2's "next unused layer" does.
      - **Backgrounds.** A thread's frame is drawn over what the composition's frames
        persist ("inherits") and its own earlier frames', no other thread's. Fjclx is
        reported, not enforced. **LIFE-START** (M.11.22) cuts short the duration
        `render` and `render_frame` give: the composition's frames end at the first
        extension with threads' LIFE-START, an extension's thread frames (starting at its
        own) at the next one's; frames starting at or after it are given 0 ms; a frame without
        end is given what is left. The composition's loops are not unrolled against it.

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
