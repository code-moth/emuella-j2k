# JPIP guide

JPIP (JPEG 2000 Interactive Protocol, ITU-T T.808 | ISO/IEC 15444-9) lets a client view part of
a large image without downloading the file. The client asks for a *window* (a frame size, which
picks the resolution, a region of it, some components and quality layers) and the server sends
only the pieces of the codestream that window needs, as *data-bins*. In a session the server
remembers what the client has, so panning and zooming bring increments only.

`emuella-j2k-jpip` is a server and a client in pure Rust (on `std` and the engine, no other
dependency). Its precise conformance notes and unimplemented features are in
[the crate README](../../crates/emuella-j2k-jpip/README.md).

## Five-minute tour with the command line

```sh
emuella-j2k encode map.ppm -o map.jp2 -p RPCL --precincts 128x128 --tiles 1024x1024 --rate 0.5,2,inf
emuella-j2k serve . --listen 127.0.0.1:8080 &
# a 512x384 overview of the whole image
emuella-j2k fetch http://127.0.0.1:8080/jpip map.jp2 -o overview.jp2 --fsiz 512,384
# then a detail: a 256x256 region of the image shown at 2048 wide, first layer only
emuella-j2k fetch http://127.0.0.1:8080/jpip map.jp2 -o detail.jp2 \
    --fsiz 2048,1536 --roff 900,600 --rsiz 256,256 --layers 1
emuella-j2k decode detail.jp2 -o detail.png --reduce <r> --area <x0,y0,x1,y1>   # as fetch printed
```

`fetch` prints the reduction and area to decode the rebuilt file with. Outside the window, the
rebuilt file decodes as zeros: only what the window needs was sent.

## Preparing images for JPIP

JPIP sends precincts, so images serve best when precincts are small and the file is easy to
navigate:

| Choice | Why |
|---|---|
| `--precincts 128x128` or `256x256` | a window needs only nearby precincts; without precincts, each resolution of a tile is one precinct |
| `--tiles 1024x1024` (optional) | tiles bound the work for a far zoom; precincts alone are usually enough |
| `-p RPCL` or `PCRL` | the server reads precincts contiguously |
| several quality layers (`--rate`) | the client can stop early for a preview |
| HTJ2K (`--ht`) | faster decoding on the client |

Any codestream works, including PPM/PPT packed headers, SOP/EPH and several tile-parts: the
server transcodes headers into its data-bins (see "What the server sends").

## The server in Rust

```rust
use std::sync::Arc;
use emuella_j2k_jpip::{Config, Server};

let server = Arc::new(Server::new("/srv/images", Config::default())?);
let handle = server.spawn(std::net::TcpListener::bind("0.0.0.0:8080")?)?;
println!("serving on {}", handle.addr);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The server is bounded everywhere: request heads (64 KiB), form bodies and queries (1 MiB),
model items, sessions (256, least recently used closed first, ten idle minutes), connections
(64), cached targets (16), response size (256 MiB), socket timeouts.

## The client in Rust

```rust
use emuella_j2k_jpip::{Client, Limits, Request, Round};

let mut client = Client::new("http://host:8080/jpip", "map.jp2", Limits::default())?;
client.want_session = true;                          // later requests send increments only
let req = Request {
    fsiz: Some((2048, 1536, Round::Down)),
    roff: Some((900, 600)),
    rsiz: Some((256, 256)),
    layers: Some(1),
    ..Request::default()
};
client.request(req.clone())?;
let view = client.cache.resolve(&req)?;              // the reduction and reference-grid area
let file = client.cache.file()?;                     // a JP2 file around the rebuilt codestream
// decode `file` with the engine at `view`'s reduction and area
# Ok::<(), Box<dyn std::error::Error>>(())
```

`Cache::codestream()` gives a bare codestream instead of the JP2 file. The cache is bounded too
(1 GiB, 2^22 bins by default).

## What you can rely on

Once a response ends with "window done", **the engine's decode of the window from the rebuilt
codestream equals its decode from the original file, sample for sample**, at the layers asked,
lossy files included. This is tested over a localhost socket on Part 1 with tiles, SOP and EPH;
HTJ2K; the 9-7 with PPM in a JP2 file; and PPT with a tile-part per resolution.

With byte-limited requests (`len`), every response leaves a decodable codestream; precincts may
then hold different numbers of layers until the window is complete.

## What the server sends

- **JPP-streams** (precinct data-bins, the default) or **JPT-streams** (whole tiles, `--jpt`).
- Main header bin, a tile header bin for every tile the window meets, the precincts the window's
  samples depend on (allowing for the wavelet's reach), and metadata-bin 0 (the file's top-level
  boxes with the codestream replaced by a placeholder).
- Headers transcoded so packet headers travel in their packets: PPM, PPT, TLM, PLM, PLT and SOP
  are left out, as the standard lets a server do.

## Not implemented

More than one codestream per target (JPX layers, `stream`, `context`); metadata-bins other than 0
and `metareq` box selection; `tpmodel`, `tpneed`, `mset`; `quality`, `align`, `wait`, rate
fields, `cap`, `pref`, `csf`; `subtarget`, `roi`, `fvsiz`, `rvoff`, `rvsiz`; extended message
forms and the `raw` type; uploads; HTTP-TCP and UDP transports; several channels per session;
targets named by path; JPT-streams of PPM codestreams (refused with 415).

## Interoperability

OpenJPEG 2.5.0's `opj_jpip_transcode` turns this server's **JPT**-streams into codestreams that
decode to the originals' samples. The same tool fails on this server's **JPP**-streams, and also
on hand-made minimal streams that follow the standard, so JPP-streams have been checked against
the text and by self-consistency only. If you have another JPIP client, reports are welcome.
