# SPDX-License-Identifier: Apache-2.0
"""Writes the inputs `decode_timing` times, by OpenJPEG through Pillow, into a folder.

    python3 decode_timing_inputs.py <folder>

A 2048 x 2048 gray image and a 1024 x 1024 RGB one, of a pattern with edges and texture,
each reversible (5-3) and irreversible (9-7), five decomposition levels, 64 x 64 code-blocks,
one tile; the gray image also in 512 x 512 tiles, 9-7 at 10:1, 40:1 and 100:1, and 5-3 at 20:1.
"""
import pathlib
import sys

from PIL import Image


def pattern(w, h, phase=0):
    return bytes(
        ((3 * x) // 16 + (7 * x + phase) % 13 + y // 8 + ((x ^ y) & 31) + (x * y) % 7) % 256
        for y in range(h) for x in range(w))


def main(folder):
    out = pathlib.Path(folder)
    out.mkdir(parents=True, exist_ok=True)
    gray = Image.frombytes("L", (2048, 2048), pattern(2048, 2048))
    rgb = Image.merge("RGB", [Image.frombytes("L", (1024, 1024), pattern(1024, 1024, p))
                              for p in (0, 4, 9)])
    common = dict(num_resolutions=6, codeblock_size=(64, 64), no_jp2=True)
    gray.save(out / "gray2048_53.j2k", "JPEG2000", **common)
    gray.save(out / "gray2048_97.j2k", "JPEG2000", irreversible=True, **common)
    for rate in (10, 40, 100):
        gray.save(out / f"gray2048_97_rate{rate}.j2k", "JPEG2000", irreversible=True,
                  quality_mode="rates", quality_layers=[rate], **common)
    gray.save(out / "gray2048_53_rate20.j2k", "JPEG2000",
              quality_mode="rates", quality_layers=[20], **common)
    gray.save(out / "gray2048_53_tiles512.j2k", "JPEG2000", tile_size=(512, 512), **common)
    rgb.save(out / "rgb1024_53.j2k", "JPEG2000", **common)
    rgb.save(out / "rgb1024_97.j2k", "JPEG2000", irreversible=True, **common)


if __name__ == "__main__":
    main(sys.argv[1])
