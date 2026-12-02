# Performance

## Decode speed

One thread, `Bretagne2.ppm` (2592×1944 RGB) encoded four ways, best of several runs on one
machine, 9 November 2026. OpenJPEG 2.5.4 was timed in process; OpenJPH's `ojph_expand` also
writes its output, which flatters emuella-j2k slightly.

| Codestream | emuella-j2k | OpenJPEG 2.5.4 | OpenJPH (no SIMD) | OpenJPH (SIMD) |
|---|---|---|---|---|
| Part 1, lossless 5-3 | 1016 ms | 1061 ms | — | — |
| Part 1, 9-7 at 20:1 | ≈ 225 ms | 285 ms | — | — |
| HTJ2K, lossless | ≈ 215 ms | — | 139 ms | 75 ms |
| HTJ2K, 9-7 | ≈ 120 ms | — | 106 ms | 58 ms |

In short: Part 1 is at parity with or ahead of OpenJPEG on one thread; HTJ2K is behind OpenJPH,
mostly in the HT block decoder and the 9-7 wavelet, and OpenJPH's SIMD paths have no equivalent
here yet. Absolute times vary a lot between machines; compare on yours.

**Threads.** Decodes scale with tiles and code-blocks: pass `threads` (or use the `parallel`
feature in the facade). Partial decodes scale with the area: a window costs roughly its share of
the tiles and code-blocks it touches, and each reduction level cuts work about fourfold.

## Encode speed

Code-blocks are coded on threads (`threads`), and the rate control's work is spread across them;
the output does not depend on the thread count. HTJ2K encodes are much faster than Part 1;
HTMIX codes each block twice.

## Measuring

`examples/decode_timing.rs` times `decode` on files written by OpenJPEG through Pillow and hashes
the output, so a change can be shown to leave samples alone:

```sh
python3 crates/emuella-j2k/examples/decode_timing_inputs.py /tmp/bench
cargo run --release -p emuella-j2k --example decode_timing -- /tmp/bench/*.j2k
```

`engine_bench` (in the engine's examples) times the engine alone. For changes to hot code the
project measures instruction counts with callgrind as well as best-of wall times, since shared
machines are noisy, and compares decodes of the test corpora against `main` before and after.

## Work in progress

Three pull requests open at the time of writing aim at the remaining gaps: branch-free MQ
decisions and a threaded wavelet in the engine (#56), HT cleanup of dense blocks without
per-sample branches (#57), and faster Part 1 coefficient coding in the encoder (#58). They are not
part of 0.1.0.
