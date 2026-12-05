# Limits, untrusted input and errors

JPEG 2000 files say how large their images are, how many tiles and components they have, and
how many bytes follow. A hostile file can claim anything. emuella-j2k is built to be run on files
from the internet: sizes a file states are checked before memory is taken, every limit can be
set by the caller, decodes can be stopped, and refusals are errors, never aborts.

## The rules the library follows

- **No allocation on a file's word alone.** Memory a header asks for is reserved fallibly; when
  it cannot be had the decode fails with a limit error rather than aborting the process.
- **No reading past the data.** Every length is checked against the bytes present; a short file
  is `Truncated`, not undefined behaviour.
- **No guessing.** A valid feature the decoder does not implement is `Unsupported`, naming it;
  where the code was unsure of the standard's text it refuses rather than guesses.
- **No panics across language boundaries.** The C API reports internal failures as
  `EJ2K_ERR_INTERNAL`; Python raises exceptions; JavaScript throws `Error`.
- **Bounded work in container code.** JPX rendering has `max_samples` and `max_work`; animation
  unrolling stops at `MAX_STEPS`; the JPIP server and client cap every buffer and count.

## Limits you set

| Limit | Rust (engine) | Rust (facade) | C | Python | JS | CLI |
|---|---|---|---|---|---|---|
| samples delivered | `DecodeParams::max_samples` | `DecodeLimits::max_output_samples` (default 256 Mi) | `max_samples` | `max_samples=` | `maxSamples` (default 64 Mi) | `--max-samples` |
| threads | `threads` | `parallel` feature | `threads` | `threads=` | — (one) | `--threads` |
| stop | `decode_stoppable` + `AtomicBool`, or `decode_with_stop` + a function | — | `ej2k_stop_*` | — | — | — |
| JPX render work | `RenderOptions::max_samples`, `max_work` | — | — | — | — | — |
| JPIP | `Config`, `Limits` | — | — | — | — | `serve --max-*` |

Choose `max_samples` from the memory you can spare: the engine holds 4 bytes per sample, plus
working space for the tiles being decoded.

For a service decoding untrusted uploads, a reasonable starting point is: a sample limit that
fits your memory budget per request, one or two threads per request, a stop flag or stop
function tied to a timeout, and the reduction or area you actually need (decoding a thumbnail with `reduce` costs a
fraction of the full decode).

## Error kinds

All interfaces report the same kinds:

| Kind | Engine (`engine::Error`) | C status | Python | JS message prefix | Meaning |
|---|---|---|---|---|---|
| truncated | `Truncated` | `EJ2K_ERR_TRUNCATED` | `TruncatedError` (a `CorruptError`) | `truncated:` | data ends early |
| corrupt | `Corrupt` | `EJ2K_ERR_CORRUPT` | `CorruptError` | `corrupt:` | data breaks the standard |
| unsupported | `Unsupported` | `EJ2K_ERR_UNSUPPORTED` | `UnsupportedError` | `unsupported:` | valid, but not implemented |
| limit | `Limit` | `EJ2K_ERR_LIMIT` | `LimitError` | `past a limit:` | a limit (yours, or memory) would be passed |
| request | `Request` | `EJ2K_ERR_REQUEST` | `RequestError` | `request:` | the request does not fit the file |
| stopped | `Stopped` | `EJ2K_ERR_STOPPED` | — | — | the stop flag was raised |
| argument | — | `EJ2K_ERR_ARGUMENT` | `ValueError`, `TypeError` | — | a bad argument to the call |
| internal | — | `EJ2K_ERR_INTERNAL` | `J2kError` | — | a bug: please report it |

The facade has its own structured `J2kError` (`InvalidParameter`, `InvalidInput`, `Source`,
`TruncatedInput`, `Unsupported`, `BufferTooSmall`, `LimitExceeded`, `InternalInvariant`), marked
`#[non_exhaustive]`: match the variants, not the messages, and keep a wildcard arm.

Messages are meant for people and may change between releases; match on kinds.

## Fuzzing

Seven fuzz targets live in `fuzz/` (a workspace of its own):

| Target | Exercises |
|---|---|
| `engine_decode` | the engine's whole decode, with `apply_jp2` and `apply_icc` |
| `engine_options` | decode with options the input chooses: reduction, layers, components, area, threads |
| `encode_round_trip` | the encoder on an image and options the input chooses; lossless must come back exactly |
| `facade_decode` | the facade's `decode` |
| `icc_transform` | an ICC profile, bare or in a JP2 file, parsed and applied for the chosen intent and output |
| `jpip_request` | the JPIP request parser, its round trip, and the server's answer |
| `jpip_stream` | a hostile JPIP stream into a bounded cache, rebuilt and decoded |

```sh
cd fuzz && cargo +nightly fuzz run engine_decode                        # libFuzzer
cd fuzz && cargo run --release --no-default-features --example smoke -- 60 <seed folders>
```

CI runs each target for 20 seconds on stable by random mutation of the test data; `fuzz.yml`
runs libFuzzer by hand. Smoke runs of hundreds of thousands of inputs per target found no
panics. Inputs that once failed are kept in `fuzz/regressions/` and replayed by the tests.
