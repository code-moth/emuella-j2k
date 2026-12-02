# emuella-j2k-jpip

JPIP, the JPEG 2000 Interactive Protocol (ITU-T T.808 | ISO/IEC 15444-9), for emuella-j2k: a
server that answers a request for a window of an image (a region at a resolution, some
components, some quality layers) with the data-bins that window needs, and a client that keeps
the data-bins it receives and rebuilds from them a codestream the engine decodes. Pure Rust on
`std` and `emuella-j2k-engine`, no other dependency. Project-authored from T.808 (see
`PROVENANCE.md`).

```rust,no_run
use std::sync::Arc;
use emuella_j2k_jpip::{Client, Config, Limits, Request, Round, Server};

// Serve a directory on an ephemeral port.
let server = Arc::new(Server::new("images", Config::default())?);
let handle = server.spawn(std::net::TcpListener::bind("127.0.0.1:0")?)?;

// Ask for a 64 by 48 region of the half-resolution image, in a session.
let mut client = Client::new(&format!("http://{}/jpip", handle.addr), "photo.jp2", Limits::default())?;
client.want_session = true;
let req = Request {
    fsiz: Some((1024, 768, Round::Down)),
    roff: Some((100, 80)),
    rsiz: Some((64, 48)),
    ..Request::default()
};
client.request(req.clone())?;
let view = client.cache.resolve(&req)?; // the reduction and reference-grid area to decode
let file = client.cache.file()?;        // a JP2 file around the rebuilt codestream
# Ok::<(), Box<dyn std::error::Error>>(())
```

The command line has it as `emuella-j2k serve <file-or-directory>` and
`emuella-j2k fetch <url> <target> -o <file> [--fsiz w,h --roff x,y --rsiz w,h --comps --layers --len]`.
Without `--fsiz`, `fetch` first asks for the headers (a request without `fsiz` brings no image
data, T.808 C.4.2) and then for the full frame.

## What is implemented

**Streams (Annex A).** JPP-streams and JPT-streams: message headers with the Bin-ID VBAS (class
and codestream fields left out where they repeat; the first message of a response states both),
Msg-Offset and Msg-Length, Aux read for the extended classes; end-of-response messages. Data-bins
(see "The transcoded codestream" below for what the header and precinct bins hold):

- main header (class 6, A.3.5);
- tile headers (class 2, A.3.3), sent for every tile a window meets, empty ones included;
- precincts (class 0), in-class identifier `t + (c + s × components) × tiles` (A.3.2.1, Eq. A-1)
  with `s` counted over the tile-component's resolutions from the lowest, in raster order;
- tiles (class 4, JPT-stream, A.3.4): the tile's tile-parts as they stand;
- metadata-bin 0 (class 8, A.3.6): a JP2 family file's top-level boxes, each contiguous
  codestream box replaced by a placeholder box naming its codestream; empty for a raw
  codestream, and sent in every response either way (A.3.6.1).

**Requests (Annex C).** `target`, `tid`, `cid`, `cnew` (http), `cclose`, `qid`, `fsiz` (with
`round-down`, `round-up`, `closest`), `roff`, `rsiz`, `comps`, `layers`, `len`, `type`
(`jpp-stream`, `jpt-stream`), `model`, `need`, `metareq` (metadata-only `!!` honoured; the box
selection is not read: metadata-bin 0 is always sent whole), `handled`, by GET or by a POST
form body. The other fields of C.1.2 are answered as the conformance notes say; a field C.1.2
does not define, or one given twice, is refused (D.1.3.4, C.1.3).

**Cache model (Annex B, C.8).** Stateless requests carry their cache model in `model` (or
`need`); sessions keep one on the server, updated with every response and with the requests'
`model`. Explicit descriptors `Hm`, `H<n>`, `P<n>`, `T<n>`, `M<n>`, `*` for a whole class (a
wildcard keeps its amount: `-P*:L3`), `:<bytes>`, `:L<layers>` for precincts, a leading `-`;
implicit descriptors `t`, `c`, `r`, `p` with an index, `*` or a range and `:L<layers>`;
codestream qualifiers as items of their own, `[a;b-c;d-]` (the older `[n]Hm` glued form is
still read). A server only sends what the model says the client lacks, so repeated or
overlapping requests get increments only, and a byte-limited request (`len`) resumes where the
last stopped.

**Responses (Annex D).** Status 200 with the stream (`image/jpp-stream` or `image/jpt-stream`),
`JPIP-tid`, `JPIP-cnew: cid=…,path=…,transport=http`, `JPIP-qid`, and `JPIP-fsiz`, `JPIP-roff`,
`JPIP-rsiz`, `JPIP-layers`, `JPIP-comps`, `JPIP-len` where the window served differs from the
one asked; 400, 404, 415, 501 and 503 with a text body otherwise. Response order: main header,
metadata-bin 0, the tile headers of the tiles the window meets, then the precincts' packets
layer by layer. EOR: window done, byte limit reached (`len`), or response limit reached (the
server's own cap).

**Which precincts.** For each tile the region meets and each component the decode needs (the
three of the colour transform together, all of them under Part 2's array transform), the
region is taken down the resolutions: at each level, the high-pass coefficients and the
low-pass coefficients within the wavelet synthesis's reach of it (two samples for the 5-3, four
for the 9-7, the lifting steps' sum for an ATK kernel), and every precinct of each resolution
those coefficients fall in. The engine's `tile_layout` and `tile_packets` give the geometry and
the packets; `TileLayout::packet_lengths` splits a precinct data-bin's prefix into whole packets.

**The client.** A data-bin cache (pieces past a gap kept until joined), requests over HTTP/1.1
(Content-Length or chunked), sessions, and `Cache::codestream`: the main header bin, then for
each tile with a complete header bin one tile-part of SOT, the header bin, SOD and every packet
of the tile in its order, the precinct bin's own where the bin holds it whole and an empty packet
where not (EPH after it where the tile uses EPH). Tiles held only as tile data-bins are their
whole tile-parts. `Cache::file` puts the codestream back in metadata-bin 0's placeholder.

**Bounds.** Server: request heads of 64 KiB, form bodies of 1 MiB, queries of 1 MiB,
model fields of 131,072 items, model items naming bins the target lacks dropped, wildcards and implicit descriptors standing for 2^22 bins a
request, sessions (256,
least recently used closed first, ten idle minutes), connections (64), targets kept (16), file
size, response size (256 MiB), socket timeouts. Client: bytes cached (1 GiB), bins (2^22),
offsets in a bin (2^32), pieces past a gap (64 a bin), response size, socket timeouts. Two fuzz
targets in `fuzz/`: `jpip_request` (the request parser, its round trip, and the server's answer)
and `jpip_stream` (a hostile stream into a bounded cache, rebuilt and decoded).

## What equality holds

The tests (`tests/end_to_end.rs`, a server on a localhost socket, and in process for random
windows) check, on Part 1 lossless with tiles, SOP and EPH; HTJ2K lossless; the 9-7 with PPM in a
JP2 file; and one component with PPT and a tile-part a resolution:

- Once a response for a window has ended with "window done", the engine's decode of the window
  (the same `area`, `reduce` and components) from the rebuilt codestream is **sample for sample
  the engine's decode of the same window from the original file**, at the layers asked: decoded
  to those layers, and, from a cache that held nothing before, decoded to every layer (the cache
  holds no layer past those asked for the window's precincts). This holds for the lossy files
  too: the samples of the window depend only on the code-blocks of the precincts sent.
- Samples outside the window are not compared: precincts the window does not need decode as zero.
- A cache filled by byte-limited responses (`len`) rebuilds a decodable codestream after every
  response; once the window is done its samples equal the direct decode. In between, each
  precinct decodes from the whole packets it holds: precincts may differ in how many layers they
  have, so the image is not that of any single layer count.
- JPT-streams rebuild the tiles the window meets whole; the window's samples equal the direct
  decode at every layer.
- `Cache::file` gives back the JP2 file's boxes: the JP2 header the engine reads from it equals
  the original's.

A black-box cross-check: OpenJPEG 2.5.0's `opj_jpip_transcode` (Ubuntu's
`libopenjpip-dec-server`) turned this server's JPT-streams, of codestreams written by
`emuella-j2k` and by `opj_compress`, into codestreams that `opj_decompress` decodes to the
originals' samples, whole and for a window. The same tool aborts (an assertion in its precinct
count) or crashes on this server's JPP-streams, and does so on hand-made variants too: with
SOD or SOT or COD in the tile header bin, with precincts in any order or none at all, with
extended precinct messages, with metadata-bin 0 first; even a stream of the main header, an
empty metadata-bin 0 and an empty tile header bin (which A.3.3 asks a server to send for a
tile with an empty header) fails. Leaving the tile header bin out, it writes a codestream
with every resolution discarded. Checked against the text, our streams follow A.2 and A.3, so
JPP-streams are checked by self-consistency only.

## Not implemented

More than codestream 0 (`stream` other than 0, `context`, JPX compositing layers; `model`
items of other codestreams are passed over); `metareq`'s box selection and metadata-bins other
than 0 (no boxes are split out behind placeholders other than the codestream's); `tpmodel`,
`tpneed`, `mset`; `quality`, `align`, `wait`, `srate`, `drate`, `mctres`, `cap`, `pref`, `csf`;
`subtarget`, `roi`, `fvsiz`, `rvoff`, `rvsiz`; the extended message forms (`ptype=ext`,
`ttype=ext`) and the `raw` return type; uploads (Annex E); HTTP-TCP and UDP transports
(Annexes G, K); more than one channel a session; the target named by the request's path
rather than `target`; JPT-streams of codestreams with PPM (refused with 415).

## Conformance notes

Checked against Rec. ITU-T T.808 (12/2022) | ISO/IEC 15444-9:2023.

**Streams (Annex A).**
- A.2.1, A.2.2: Bin-ID bit 7 extension, bits 6–5 `01`/`10`/`11` (never `00`), bit 4 the
  last byte of the bin, bits 3–0 the identifier's top bits; Aux on the odd classes only. The
  first message of each response states its class and codestream.
- A.2.3: in-class identifiers of 7k−3 bits.
- A.3.2.1: precinct identifiers by Eq. A-1, `s` from the lowest resolution, raster order.
- A.3.3: a tile header bin is sent for every tile a window meets, even when empty.
- A.3.6.1: metadata-bin 0 in every response, empty for a raw codestream.
- A.3.6.3: the placeholder has Flags 4 (one incremental codestream, CSID), OrigID and
  EquivID unused, an EquivBH of zeros and the box truncated after CSID, as A.3.6.3 allows.
- D.3: the EOR message ends every response but a `len=0` one; reason codes 1–7 and 255;
  `len` counts message headers and bodies, not the EOR (C.6.1).

**The transcoded codestream (A.3.2–A.3.5).** The JPP header and precinct data-bins are those
of the served codestream transcoded, transparently to the client, so as to avoid packed
packet headers, which the NOTE to A.3.2.1 allows: one tile-part a tile, packet headers in
their packets, no SOP marker segments, and no pointer or length marker segments.

- Main header bin (A.3.5): every marker segment of the main header from SOC, except TLM,
  PLM and PPM.
- Tile header bins (A.3.3): every marker segment of the tile's tile-part headers, except SOT
  (excluded by A.3.3), SOD (optional there), PLT and PPT. POC is kept (A.3.3 NOTE 1 lets a
  server keep or drop it).
- Precinct bins (A.3.2.1): the precinct's packets, layer 0 on, each with its header (taken
  back from PPM or PPT where the original packed it) and without SOP: the contiguous bytes
  the precinct has in a CPRL, PCRL or RPCL codestream.

PPM and PPT go because their headers are in the packets. TLM, PLM and PLT go because a pointer
or length marker is valid only where it matches the codestream's bytes, and those of the
transcoded codestream differ (tile-parts rebuilt one a tile, headers moved into packets, SOP
dropped); a client rebuilds the tile-parts itself and needs none of them. Every marker kept
stays valid: COD's SOP flag only allows SOP (T.800 Table A.13), EPH stays after each packet
header where COD asks for it, and the progression (COD, POC) orders the packets a client puts
back from the precinct bins. JPT tile bins (A.3.4) are the original tile-parts unchanged.

**Requests and responses (Annexes C, D, F).**
- C.1.3, D.1.3.4: a field given twice, or one C.1.2 does not define: 400.
- C.2.4, D.2.2: `JPIP-tid` whenever `tid` is given or in a session; a request whose `tid`
  differs from the target's, `0` included, has its `model` and `need` disregarded.
- C.3.3, D.2.3: `cnew` naming `http` opens a session (one channel); without `http` the
  request is served as if `cnew` were absent. In a session `cnew` is ignored.
- C.3.4: `cclose` completes the response, EOR included, then closes; `*` with `cid` closes
  the session; channels of different sessions, or `*` without `cid`: 400. Status 200.
- C.3.5, D.2.4: `qid` echoed as `JPIP-qid` (errors included); in a channel, a request waits
  for the `qid`s before it, up to the connection timeout; errors still count (D.1.4).
- C.4.1, C.4.2: `r` is not bounded by the DWT levels: a frame smaller than the smallest
  resolution is the frame of Eq. C-1 for that `r` (sent as `JPIP-fsiz`), served with the
  smallest resolution's data. Table C.1's rounding, `closest` ties to the larger.
- C.4.2: without `fsiz`, no image data or tile headers: the main header and metadata only.
- C.4.3, C.4.4: `roff`/`rsiz` without `fsiz`: 400. An empty region (`roff` at or past the
  frame, a zero `rsiz`) gets the main header and metadata-bin 0 (the server's choice under
  C.4.3/C.4.4) and no tile, tile header or precinct message, EOR "window done".
- C.4.8, D.2.11: components the image lacks are disregarded; none left is an empty
  window as above. `JPIP-comps` where the decode needs more components than asked (the
  colour transform's three, all under Part 2's array transform).
- C.4.13, D.2.15: `JPIP-layers` where fewer layers exist than asked.
- C.5.1: `metareq`'s metadata-only (`!!`) leaves out the main header and image data.
- C.6.1, D.2.18: `len=0` answers headers only, no body; a limit too small for any message
  gets `JPIP-len` with one that lets the first through.
- C.7.3, D.1.3.6: `jpp-stream`, `jpt-stream` (also as `image/…` media types); a session keeps
  the type of its earlier responses when a request names none; nothing servable: 415.
- C.8.1: `model` as described above; in a session, wildcards, index ranges and qualifiers of
  more than one codestream: 400. Wildcards and implicit descriptors of a stateless request
  apply to every bin they name, which serves the window as their restriction to it would.
- C.8.4: `need` only statelessly and without `model`: everything held, then the bins named
  taken away.
- D.1.3.8: a `cid` naming no channel: 503.
- D.2.19, D.2.24, D.2.26: `quality` answered `JPIP-quality: -1`, `align=yes`
  `JPIP-align: no`, `handled` with `JPIP-handled`.
- F.4.3.3: responses in or opening a session carry `Cache-Control: no-cache`. F.4.4: bodies
  have a Content-Length.
