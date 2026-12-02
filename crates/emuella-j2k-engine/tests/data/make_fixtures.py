# SPDX-License-Identifier: Apache-2.0
"""Writes the engine's test codestreams and what OpenJPEG decodes from them.

    python3 make_fixtures.py <ojph_compress> <opj_dump> <opj_compress>

Part 1 files by OpenJPEG through Pillow, and by `opj_compress` for the code-block styles
Pillow cannot ask for; HTJ2K files by OpenJPH's `ojph_compress`; all of one pattern; `expected.txt` holds, for each file and request (full, a reduction, one layer),
the FNV-1a hash of OpenJPEG's samples as `opj_dump` writes them (every component's samples as
little-endian i32, one after the other), from OpenJPEG 2.5.4 built without -ffast-math.
"""
import pathlib, subprocess, sys, tempfile
import numpy as np
from PIL import Image

HERE = pathlib.Path(__file__).parent
OJPH, OPJ, OPJ_COMPRESS = sys.argv[1], sys.argv[2], sys.argv[3]
W, H = 67, 45

def pattern(p=0):
    y, x = np.mgrid[0:H, 0:W]
    return (((3 * x) // 4 + (7 * x + p) % 13 + y * 2 + ((x ^ y) & 31)) % 256).astype(np.uint8)

g = Image.fromarray(pattern())
rgb = Image.merge("RGB", [Image.fromarray(pattern(p)) for p in (0, 4, 9)])
rgba = Image.merge("RGBA", [Image.fromarray(pattern(p)) for p in (0, 4, 9, 2)])
g16 = Image.frombytes("I;16", (W, H), (pattern().astype("<u2") * 257).tobytes())
part1 = {
    "gray_53": (g, {}), "gray_97": (g, dict(irreversible=True)),
    "rgb_53": (rgb, {}), "rgb_97": (rgb, dict(irreversible=True)), "rgb_nomct": (rgb, dict(mct=0)),
    "rgba_53": (rgba, {}), "u16_97": (g16, dict(irreversible=True)), "signed": (g, dict(signed=True)),
    "tiles": (g, dict(tile_size=(32, 16))), "offset_tiles": (g, dict(offset=(5, 3), tile_size=(32, 32), tile_offset=(1, 1))),
    "layers": (rgb, dict(irreversible=True, quality_mode="rates", quality_layers=[40, 10, 1])),
    "precincts": (g, dict(precinct_size=(32, 32), num_resolutions=3)), "cb16": (g, dict(codeblock_size=(16, 16))),
    "rpcl": (rgb, dict(progression="RPCL", precinct_size=(32, 32), num_resolutions=3)),
    "cprl": (rgb, dict(progression="CPRL", precinct_size=(32, 32), num_resolutions=3)),
}
for name, (im, opts) in part1.items():
    im.save(HERE / f"{name}.j2k", "JPEG2000", no_jp2=True, **opts)
with tempfile.TemporaryDirectory() as d:
    d = pathlib.Path(d)
    (d / "g.pgm").write_bytes(b"P5\n%d %d\n255\n" % (W, H) + pattern().tobytes())
    (d / "g16.pgm").write_bytes(b"P5\n%d %d\n65535\n" % (W, H) + (pattern().astype(">u2") * 257 + 3).tobytes())
    (d / "rgb.ppm").write_bytes(b"P6\n%d %d\n255\n" % (W, H) + np.stack([pattern(p) for p in (0, 4, 9)], -1).tobytes())
    ht = {
        "ht_gray": ["-i", d / "g.pgm"], "ht_gray_lossy": ["-i", d / "g.pgm", "-reversible", "false", "-qstep", "0.01"],
        "ht_u16": ["-i", d / "g16.pgm"], "ht_rgb": ["-i", d / "rgb.ppm"],
        "ht_rgb_lossy": ["-i", d / "rgb.ppm", "-reversible", "false", "-qstep", "0.02"],
        "ht_tiles": ["-i", d / "g.pgm", "-tile_size", "{32,16}", "-image_offset", "{3,5}"],
        "ht_pcrl": ["-i", d / "rgb.ppm", "-prog_order", "PCRL", "-precincts", "{32,32},{16,16}", "-num_decomps", "3"],
    }
    for name, args in ht.items():
        subprocess.run([OJPH, "-o", HERE / f"{name}.j2c", *map(str, args)], check=True, capture_output=True)
    # Each code-block style (-M: 1 bypass, 2 reset, 4 terminate each pass, 8 vertically causal,
    # 16 predictable termination, 32 segmentation symbols), some quantized, some in layers.
    styles = {
        "style_bypass": (["-M", "1"], "g.pgm"), "style_reset": (["-M", "2"], "rgb.ppm"),
        "style_term": (["-M", "4", "-r", "8,2,1"], "g.pgm"), "style_causal": (["-M", "8", "-I"], "rgb.ppm"),
        "style_pterm": (["-M", "20"], "g16.pgm"), "style_segsym": (["-M", "32", "-I", "-r", "20,5"], "g.pgm"),
        "style_all": (["-M", "63", "-r", "10,3,1"], "rgb.ppm"), "style_bypass_layers": (["-M", "1", "-r", "6,2,1"], "g16.pgm"),
    }
    for name, (args, src) in styles.items():
        subprocess.run([OPJ_COMPRESS, "-i", d / src, "-o", HERE / f"{name}.j2k", "-b", "16,16", *args],
                       check=True, capture_output=True)

def fnv(b):
    h = 0xcbf29ce484222325
    for x in b:
        h = ((h ^ x) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return h

lines = []
for f in sorted(HERE.glob("*.j2[kc]")):
    for label, extra in (("full", []), ("reduce1", ["1"]), ("layers1", ["0", "1"])):
        with tempfile.NamedTemporaryFile() as t:
            subprocess.run([OPJ, t.name, str(f), *extra], check=True)
            raw = pathlib.Path(t.name).read_bytes()
        lines.append(f"{f.name} {label} {fnv(raw.partition(b'\n\n')[2]):016x}")
(HERE / "expected.txt").write_text("\n".join(lines) + "\n")
print(len(lines), "expectations")
