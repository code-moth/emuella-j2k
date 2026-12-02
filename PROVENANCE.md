# Source provenance

This repository was assembled as a new public snapshot from an explicit
file-level allowlist. It does not contain the private development repository's
Git history, Git objects, refs, reflogs, submodules, ignored working files, or
historical test corpus.

Project-authored Rust source was selected from a privately retained frozen
snapshot, renamed to the Emuella project namespace, and reviewed for embedded
fixture payloads and private-path dependencies. Public documentation,
automation, legal files, the CLI adapter, and the self-contained test and
fixture-generation crate were created for this public snapshot.

The classic Tier-1 arithmetic coder and coefficient-context implementation in
`emuella-j2k-tier1` was subsequently rewritten as project-authored Rust from
the normative ISO/IEC 15444-1:2024 model. It does not retain codec-derived MQ
encoder/decoder control flow, packed probability contexts, coefficient-state
bit layouts, or context lookup tables. The exact standard clauses, controlled
retrieval revisions, implementation choices, and qualification evidence are
recorded in `docs/tier1-implementation.md`.

OpenJPH-derived material is not relicensed as Apache-2.0. Its exact files,
upstream revision, hashes, licence, and modification summary are recorded in
`THIRD_PARTY.md` and `LICENSES/OpenJPH-BSD-2-Clause.txt`.

That OpenJPH file set is the repository's complete approved source-derived JPEG
2000 implementation exception. All other JPEG 2000 implementation material is
governed as project-authored under `CONTRIBUTING.md`. Any proposal to expand or
change the OpenJPH-derived file set or its pinned inputs requires prior explicit
human approval and a new copyright, licence, provenance, and architectural
review.

Standards citations identify the normative authority behind implementation
decisions without redistributing specification content. Public project
artefacts may preserve exact interoperability identifiers and cite standards
locations, but do not reproduce or closely transcribe specification prose,
page transcriptions, tables, figures, diagrams, examples, images, or rendered
equations.

Historical conformance, interoperability, and benchmark data is intentionally
absent. Optional external corpus integration belongs in the separately
versioned `emuella-testdata` catalogue and must retain each pack's own terms.

## The engine

This repository was kept for a time inside another, private repository (its `j2k/`
folder) and moved here on 4 November 2026 with the history of its files there.

`crates/emuella-j2k-engine` (5 November 2026) is project-authored from the normative models of
ISO/IEC 15444-1 and ISO/IEC 15444-15. It contains no source-derived JPEG 2000 implementation
material: its HT block decoder reads the standard's CxtVLC table as `emuella-j2k-ht` already
holds it, its Part 1 block decoder is written from Annex D, and its block encoding goes through
`emuella-j2k-tier1` and `emuella-j2k-ht`'s existing interfaces. OpenJPEG 2.5.4 and OpenJPH were used as black boxes only, decoding and
encoding test data to compare with; the arithmetic order the engine follows to give OpenJPEG's
samples (described in its crate documentation) was matched by those comparisons.

`crates/emuella-j2k-cli` (the `emuella-j2k` command, 11 November 2026) is project-authored. Its
image file readers and writers (PNM and PAM, PGX, and PNG through the `png` crate, MIT or
Apache-2.0) and its main-header summary are written from the formats' own definitions. OpenJPEG's
`opj_decompress`, OpenJPH's `ojph_expand` and FFmpeg were run as black boxes only, to decode the
files it writes and compare with its own decodes; their source and their command-line text
were not consulted.

`crates/emuella-j2k-jpip` (11 November 2026) is project-authored from ITU-T T.808 |
ISO/IEC 15444-9 as its authors know it (the Recommendation's text was not at hand; the points to
check against it are listed in the crate's README), with the engine's `layout` module
(`tile_layout`, `tile_packets`, `main_header_bin`) written for it over the engine's own packet
reader. No other JPIP implementation's source was read: not OpenJPEG's (OpenJPIP), not
Kakadu's, and not the upstream repository's `emuella-jpip` crate. OpenJPEG 2.5.0's
`opj_jpip_transcode` and `opj_decompress` (Ubuntu packages) were run as black boxes only, on
streams this server wrote, to compare samples.

The JPIP crate (and the CLI's `serve` and `fetch`) were then checked against the text of
Rec. ITU-T T.808 (12/2022) | ISO/IEC 15444-9:2023, supplied by the user, and brought into
line with it (11 November 2026): the crate's README has conformance notes by clause. Comments
cite clause numbers; the Recommendation's text is not reproduced. OpenJPEG's
`opj_jpip_transcode` and `opj_server` were again run as black boxes only, on hand-varied
JPP-streams, without reading their source.

`crates/emuella-j2k-capi` (11 November 2026), the C API and its header, is project-authored
over the engine's own Rust API; no other library's C API was read or followed.

`crates/emuella-j2k-engine/src/icc.rs` (the ICC colour engine, 11 November 2026) is
project-authored from the ICC's specifications (ICC.1:2001-04 for version 2 profiles, ICC.1:2010
and ICC.1:2022 for version 4) and from IEC 61966-2-1 for sRGB; the Bradford matrix and the
colour spaces' primaries and white points are the published constants. littleCMS 2, through
Pillow's `ImageCms`, was run as a black box only, converting test images through profiles to
compare with; its source was not consulted. The profiles its tests build are written by the
tests themselves; the fuzz target's seeds by `fuzz/src/lib.rs`.

`crates/emuella-j2k-core/src/general.rs` and the `general` features, which route requests to the
engine, are Apache-2.0 like the rest of the repository.
The fixtures in `crates/emuella-j2k-core/tests/data/general` were written by OpenJPEG and
OpenJPH. The engine's own in `crates/emuella-j2k-engine/tests/data` are
written by its `make_fixtures.py` through Pillow (OpenJPEG) and OpenJPH, except `nlt_signed.j2k`
and `nlt_mixed_ht.j2c`, which the engine's own encoder writes (its test rewrites them with
`EMUELLA_WRITE_SEEDS=1`).

The engine's Part 2 non-linear point transform (NLT) and its refusals of the Part 2 features it
does not read (11 November 2026) are project-authored from public descriptions of
ITU-T T.801 | ISO/IEC 15444-2: the committee draft of 7 December 2000 (WG 1 N2000) for the
marker codes and fields, and the published sample of ISO/IEC 15444-2:2004/Amd 3:2015 for the
binary complement (Tnlt 3). Kakadu's public usage examples were read as data only, to judge
which extensions encoders write.

Two of the crates' tests read inputs the public snapshot had left out, empty. One now encodes
its own with the crate's encoder; the other reads
`crates/emuella-j2k-codestream/tests/data/irreversible_gray8.j2k`, written by OpenJPEG through
Pillow by `make_fixtures.py` beside it.

Only the library crates were copied. `CONTRIBUTING.md` and the `docs/` files named above and in
the code are upstream's, at github.com/emuella/emuella-j2k.
