# SPDX-License-Identifier: Apache-2.0
"""Writes the codestream fixtures the crate's tests read from this folder.

    python3 make_fixtures.py

`irreversible_gray8.j2k`: one 8-bit component, 320 x 192, a deterministic pattern, coded by
OpenJPEG through Pillow with the irreversible 9-7 wavelet, three decomposition levels, one
tile, 64 x 64 code-blocks. It stands in for a fixture the public snapshot left out.
"""
import pathlib
from PIL import Image

HERE = pathlib.Path(__file__).parent
W, H = 320, 192
pixels = bytes(((3 * x) // 16 + (7 * x) % 13 + y // 8 + (x * y) % 7) % 256
               for y in range(H) for x in range(W))
Image.frombytes("L", (W, H), pixels).save(
    HERE / "irreversible_gray8.j2k", "JPEG2000", irreversible=True,
    num_resolutions=4, codeblock_size=(64, 64), no_jp2=True)
