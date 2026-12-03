#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Cross-decoder checks of emuella-j2k against independent JPEG 2000 implementations.

Each case encodes with one implementation and decodes with another, then compares samples:
exactly for lossless codestreams, and decoder against decoder for lossy ones.

  A  emuella-j2k encodes; OpenJPEG (opj_decompress) decodes
  B  OpenJPEG (opj_compress) encodes; emuella-j2k decodes
  C  Motion JPEG 2000 through FFmpeg, both ways
  D  HTJ2K through OpenJPH (ojph_compress, ojph_expand), both ways

A tool that is not installed turns its cases into SKIP. Usage:

  interop.py --tool <emuella-j2k binary> [--work <dir>] [--json <file>] [--summary <file>]

A case may carry a known limitation (XFAIL): its failure is listed but does not fail the run,
and its passing is listed as XPASS so the limitation can be retired. Exit status 1 if any case
FAILs. Only the standard library is used.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

# --- Images ------------------------------------------------------------------------------


@dataclass
class Comp:
    width: int
    height: int
    bits: int
    signed: bool
    data: list[int] = field(repr=False)


def pattern(width: int, height: int, bits: int, signed: bool, salt: int) -> Comp:
    """Smooth structure plus noise, both extremes present, at any depth."""
    top = (1 << bits) - 1
    data = []
    for y in range(height):
        for x in range(width):
            if (x + 2 * y) % 29 == 0:
                v = top
            elif (3 * x + y) % 31 == 0:
                v = 0
            else:
                smooth = (x * 5 + y * 3 + salt * 17) % 256
                noise = ((x * 0x9E3779B1 + y * 0x85EBCA6B + salt) * 0x2545F491) >> 13
                v = ((smooth << max(bits - 8, 0)) >> max(8 - bits, 0)) ^ (noise & ((1 << max(bits - 6, 0)) - 1))
                v &= top
            data.append(v - (1 << (bits - 1)) if signed else v)
    return Comp(width, height, bits, signed, data)


def write_pgx(path: Path, c: Comp) -> None:
    size = 1 if c.bits <= 8 else 2 if c.bits <= 16 else 4
    fmt = {1: "b" if c.signed else "B", 2: "h" if c.signed else "H", 4: "i" if c.signed else "I"}[size]
    body = struct.pack(f">{len(c.data)}{fmt}", *c.data)
    path.write_bytes(f"PG ML {'-' if c.signed else '+'}{c.bits} {c.width} {c.height}\n".encode() + body)


def read_pgx(path: Path) -> Comp:
    raw = path.read_bytes()
    end = raw.index(b"\n")
    head = raw[:end].decode().replace("+", " + ").replace("-", " - ").split()
    # PG ML|LM +|- bits width height
    order = ">" if head[1] == "ML" else "<"
    signed, bits, width, height = head[2] == "-", int(head[3]), int(head[4]), int(head[5])
    size = 1 if bits <= 8 else 2 if bits <= 16 else 4
    fmt = {1: "b" if signed else "B", 2: "h" if signed else "H", 4: "i" if signed else "I"}[size]
    data = list(struct.unpack(f"{order}{width * height}{fmt}", raw[end + 1:end + 1 + width * height * size]))
    return Comp(width, height, bits, signed, data)


def write_pnm(path: Path, comps: list[Comp]) -> None:
    """PGM or PPM, 8 or 16 bits, unsigned, all components the same size."""
    c0 = comps[0]
    maxval = (1 << c0.bits) - 1
    magic = b"P5" if len(comps) == 1 else b"P6"
    fmt = "B" if maxval < 256 else "H"
    samples = [comps[k].data[i] for i in range(len(c0.data)) for k in range(len(comps))]
    path.write_bytes(magic + f"\n{c0.width} {c0.height}\n{maxval}\n".encode()
                     + struct.pack(f">{len(samples)}{fmt}", *samples))


def read_pnm(path: Path) -> list[Comp]:
    raw = path.read_bytes()
    fields, at = [], 0
    while len(fields) < 4:
        while raw[at:at + 1].isspace():
            at += 1
        if raw[at:at + 1] == b"#":
            at = raw.index(b"\n", at)
            continue
        start = at
        while not raw[at:at + 1].isspace():
            at += 1
        fields.append(raw[start:at].decode())
    at += 1
    channels = {"P5": 1, "P6": 3}[fields[0]]
    width, height, maxval = int(fields[1]), int(fields[2]), int(fields[3])
    fmt = "B" if maxval < 256 else "H"
    n = width * height * channels
    values = struct.unpack(f">{n}{fmt}", raw[at:at + n * struct.calcsize(fmt)])
    bits = maxval.bit_length()
    return [Comp(width, height, bits, False, list(values[k::channels])) for k in range(channels)]


def compare(got: list[Comp], want: list[Comp]) -> tuple[bool, str]:
    if len(got) != len(want):
        return False, f"{len(got)} components, expected {len(want)}"
    peak = 0
    for k, (g, w) in enumerate(zip(got, want)):
        if (g.width, g.height) != (w.width, w.height):
            return False, f"component {k} is {g.width}x{g.height}, expected {w.width}x{w.height}"
        peak = max(peak, max((abs(a - b) for a, b in zip(g.data, w.data)), default=0))
    return peak == 0, f"peak difference {peak}"


def within(got: list[Comp], want: list[Comp], tolerance: int) -> tuple[bool, str]:
    exact, detail = compare(got, want)
    if exact or not detail.startswith("peak"):
        return exact, detail
    peak = int(detail.rsplit(" ", 1)[1])
    return peak <= tolerance, f"{detail} (allowed {tolerance})"


# --- Running tools -----------------------------------------------------------------------


class ToolError(Exception):
    pass


def run(cmd: list[str], cwd: Path) -> None:
    result = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=600)
    if result.returncode:
        tail = (result.stderr or result.stdout).strip().splitlines()[-3:]
        raise ToolError(f"{Path(cmd[0]).name} exited {result.returncode}: {' | '.join(tail)}")


def pgx_set(directory: Path, stem: str) -> list[Comp]:
    """A decoder's PGX output: <stem>.pgx, or <stem>_0.pgx, <stem>_1.pgx, ..."""
    single = directory / f"{stem}.pgx"
    if single.exists():
        return [read_pgx(single)]
    comps, k = [], 0
    while (directory / f"{stem}_{k}.pgx").exists():
        comps.append(read_pgx(directory / f"{stem}_{k}.pgx"))
        k += 1
    if not comps:
        raise ToolError(f"no PGX output named {stem}")
    return comps


@dataclass
class Result:
    group: str
    name: str
    status: str  # PASS, FAIL, SKIP, XFAIL (a known limitation), XPASS (it no longer is)
    detail: str


class Suite:
    def __init__(self, tool: Path, work: Path):
        self.tool, self.work = tool, work
        self.results: list[Result] = []
        self.count = 0
        self.opj_d = shutil.which("opj_decompress")
        self.opj_c = shutil.which("opj_compress")
        self.ffmpeg = shutil.which("ffmpeg")
        self.ojph_c = shutil.which("ojph_compress")
        self.ojph_e = shutil.which("ojph_expand")

    def case_dir(self) -> Path:
        self.count += 1
        d = self.work / f"case{self.count:03d}"
        d.mkdir(parents=True)
        return d

    def record(self, group: str, name: str, check, known: str | None = None) -> None:
        """Run a check; `known` names a known limitation that makes failure expected. A check
        may also return a third value, the known limitation that applies to what it found."""
        try:
            outcome = check()
            ok, detail = outcome[0], outcome[1]
            if len(outcome) > 2 and outcome[2]:
                known = outcome[2]
            status = "PASS" if ok else "FAIL"
        except ToolError as error:
            status, detail = "FAIL", str(error)
        except Exception as error:  # a bug in a case is a failure, not a crash of the run
            status, detail = "FAIL", f"{type(error).__name__}: {error}"
        if known:
            status = {"PASS": "XPASS", "FAIL": "XFAIL"}[status]
            detail = f"{detail} [known: {known}]"
        self.results.append(Result(group, name, status, detail))
        print(f"{status:4}  {group}  {name}: {detail}", flush=True)

    def skip(self, group: str, name: str, why: str) -> None:
        self.results.append(Result(group, name, "SKIP", why))
        print(f"SKIP  {group}  {name}: {why}", flush=True)

    # --- emuella-j2k helpers ---

    def em_encode(self, d: Path, comps: list[Comp], out: str, args: list[str]) -> Path:
        inputs = []
        for k, c in enumerate(comps):
            write_pgx(d / f"in_{k}.pgx", c)
            inputs.append(f"in_{k}.pgx")
        run([str(self.tool), "encode", *inputs, "-o", out, "-q", *args], d)
        return d / out

    def em_decode(self, d: Path, file: str, stem: str, args: list[str] = ()) -> list[Comp]:
        run([str(self.tool), "decode", file, "-o", f"{stem}.pgx", "-q", "--raw-components", *args], d)
        return pgx_set(d, stem)

    def opj_decode(self, d: Path, file: str, stem: str) -> list[Comp]:
        run([self.opj_d, "-i", file, "-o", f"{stem}.pgx"], d)
        return pgx_set(d, stem)


# --- A: emuella-j2k encodes, OpenJPEG decodes ---------------------------------------------

W, H = 67, 45


def rgb(bits: int = 8) -> list[Comp]:
    return [pattern(W, H, bits, False, k) for k in range(3)]


A_LOSSLESS: list[tuple[str, list[str]]] = [
    ("defaults (5-3, LRCP, one tile)", []),
    ("RLCP", ["-p", "RLCP"]),
    ("RPCL with precincts", ["-p", "RPCL", "--precincts", "16x16,32x32"]),
    ("PCRL with precincts", ["-p", "PCRL", "--precincts", "32x32"]),
    ("CPRL with precincts", ["-p", "CPRL", "--precincts", "32x32"]),
    ("POC (main header)", ["--rate", "1,inf", "--poc", "0,0,2,3,3,RLCP/3,0,2,6,3,CPRL"]),
    ("SOP and EPH", ["--sop", "--eph"]),
    ("PPM", ["--packed-headers", "ppm", "--tiles", "32x32"]),
    ("PPT", ["--packed-headers", "ppt", "--tiles", "32x32"]),
    ("TLM, tile-parts by resolution", ["--tlm", "--tile-parts", "resolution", "--tiles", "32x32"]),
    ("tiles, tile origin, image origin", ["--tiles", "40x30", "--tile-origin", "3,2", "--origin", "7,5"]),
    ("32x16 code-blocks, 2 levels", ["--codeblock", "32x16", "--levels", "2"]),
    ("no decomposition", ["--levels", "0"]),
    ("no colour transform", ["--no-mct"]),
    ("one guard bit", ["--guard-bits", "1"]),
    ("style bypass", ["--style", "bypass"]),
    ("style reset", ["--style", "reset"]),
    ("style restart", ["--style", "restart"]),
    ("style causal", ["--style", "causal"]),
    ("style erterm", ["--style", "erterm"]),
    ("style segmark", ["--style", "segmark"]),
    ("every style", ["--style", "bypass,reset,restart,causal,erterm,segmark"]),
    ("ROI by max-shift", ["--roi", "10,8,40,30"]),
    ("layers by rate, lossless last", ["--rate", "0.5,2,inf"]),
    ("layers by PSNR, lossless last", ["--psnr", "30,40,inf"]),
    ("comment", ["--comment", "interop"]),
    ("HTJ2K", ["--ht"]),
    ("HTJ2K, RPCL, precincts, tiles", ["--ht", "-p", "RPCL", "--precincts", "32x32", "--tiles", "32x32"]),
    ("HTMIX", ["--mixed"]),
]

# Known limitations of the decoder on the other side, by case name.
A_KNOWN = {
    "HTMIX": "OpenJPEG 2.5.0 refuses the header; whether it lacks HTMIX or the header is at "
             "fault is unconfirmed, and no other decoder here reads HTMIX",
    "Part 2 array-based colour transform (YCbCr matrix)":
        "OpenJPEG 2.5.0 rejects the MCT/MCC segments ('Invalid multiple component "
        "transformation'); which side departs from T.801 is unconfirmed",
}

A_LOSSY: list[tuple[str, list[str]]] = [
    ("9-7 by step", ["-I", "--step", "1/64"]),
    ("9-7, layers by rate", ["-I", "--rate", "0.5,1.5"]),
    ("9-7, tiles and offsets", ["-I", "--tiles", "40x30", "--origin", "3,1"]),
    ("9-7 HTJ2K", ["-I", "--ht"]),
    ("Part 2 array-based colour transform (YCbCr matrix)",
     ["--array-mct", "1,0,1.402,1,-0.344136,-0.714136,1,1.772,0"]),
]


def group_a(s: Suite) -> None:
    g = "A emuella->OpenJPEG"
    if not s.opj_d:
        s.skip(g, "all", "opj_decompress not installed")
        return
    for name, args in A_LOSSLESS:
        def check(args=args):
            d = s.case_dir()
            src = rgb()
            s.em_encode(d, src, "x.j2k", args)
            return compare(s.opj_decode(d, "x.j2k", "opj"), src)
        s.record(g, f"lossless: {name}", check, A_KNOWN.get(name))
    for name, args in A_LOSSY:
        def check(args=args):
            d = s.case_dir()
            s.em_encode(d, rgb(), "x.j2k", args)
            return within(s.opj_decode(d, "x.j2k", "opj"), s.em_decode(d, "x.j2k", "em"), 1)
        s.record(g, f"lossy, decoders agree: {name}", check, A_KNOWN.get(name))
    for bits in (1, 2, 4, 7, 12, 16, 20, 24, 27):
        for signed in (False, True):
            def check(bits=bits, signed=signed):
                d = s.case_dir()
                src = [pattern(W, H, bits, signed, bits)]
                s.em_encode(d, src, "x.j2k", [])
                return compare(s.opj_decode(d, "x.j2k", "opj"), src)
            s.record(g, f"{bits} bits {'signed' if signed else 'unsigned'}", check)

    def subsampled(ht: bool, offset: bool):
        d = s.case_dir()
        src = [pattern(W, H, 8, False, 0), pattern((W + 1) // 2, (H + 1) // 2, 8, False, 1),
               pattern((W + 1) // 2, H, 8, False, 2)]
        s.em_encode(d, src, "x.j2k", ["--no-mct"] + (["--ht"] if ht else []))
        return compare(s.opj_decode(d, "x.j2k", "opj"), src)
    s.record(g, "subsampled 1x1, 2x2, 2x1", lambda: subsampled(False, False))
    s.record(g, "subsampled 1x1, 2x2, 2x1, HTJ2K", lambda: subsampled(True, False))
    for ext, args in ((".jp2", []), (".jp2", ["--display-dpi", "300"]), (".jph", [])):
        def check(ext=ext, args=args):
            d = s.case_dir()
            src = rgb()
            s.em_encode(d, src, "x" + ext, args)
            return compare(s.opj_decode(d, "x" + ext, "opj"), src)
        s.record(g, f"container {ext} {' '.join(args)}".strip(), check)
    for name in ("Part 2 ATK kernel", "Part 2 DFS decomposition", "Part 2 NLT", "JPX composition"):
        s.skip(g, name, "OpenJPEG does not decode it; no independent decoder in this suite")


# --- B: OpenJPEG encodes, emuella-j2k decodes ---------------------------------------------


def write_raw(path: Path, comps: list[Comp]) -> str:
    """OpenJPEG's raw input (big-endian, a component after another) and its -F description."""
    size = 1 if comps[0].bits <= 8 else 2
    with path.open("wb") as f:
        for c in comps:
            fmt = ("b" if c.signed else "B") if size == 1 else ("h" if c.signed else "H")
            f.write(struct.pack(f">{len(c.data)}{fmt}", *c.data))
    first = comps[0]
    subs = ":".join(f"{first.width // c.width if c.width else 1}x{first.height // c.height if c.height else 1}"
                    for c in comps)
    return f"{first.width},{first.height},{len(comps)},{first.bits},{'s' if first.signed else 'u'}@{subs}"


B_LOSSLESS: list[tuple[str, list[str]]] = [
    ("defaults", []),
    ("RLCP", ["-p", "RLCP"]),
    ("RPCL with precincts", ["-p", "RPCL", "-c", "[32,32],[16,16]"]),
    ("PCRL with precincts", ["-p", "PCRL", "-c", "[32,32]"]),
    ("CPRL with precincts", ["-p", "CPRL", "-c", "[32,32]"]),
    ("POC", ["-r", "4,1", "-POC", "T0=0,0,1,3,3,RLCP/T0=3,0,2,6,3,CPRL"]),
    ("SOP and EPH", ["-SOP", "-EPH"]),
    ("PLT", ["-PLT"]),
    ("TLM, tiles", ["-TLM", "-t", "32,32"]),
    ("tile-parts by resolution", ["-t", "32,32", "-TP", "R"]),
    ("tile-parts by layer", ["-t", "32,32", "-r", "4,1", "-TP", "L"]),
    ("tile-parts by component", ["-t", "32,32", "-TP", "C"]),
    ("tiles 48x40, 5 resolutions", ["-t", "48,40", "-n", "5"]),
    ("image offset", ["-d", "7,5"]),
    ("code-blocks 16x16, every style", ["-b", "16,16", "-M", "63"]),
    ("ROI", ["-ROI", "c=0,U=8"]),
    ("layers, lossless last", ["-r", "20,5,1"]),
    ("two guard bits less", ["-GuardBits", "1"]),
    ("JP2 output", ["-OutFor", "JP2"]),
]


def group_b(s: Suite) -> None:
    g = "B OpenJPEG->emuella"
    if not (s.opj_c and s.opj_d):
        s.skip(g, "all", "opj_compress or opj_decompress not installed")
        return

    def encode_raw(d: Path, comps: list[Comp], out: str, args: list[str]) -> None:
        spec = write_raw(d / "in.raw", comps)
        run([s.opj_c, "-i", "in.raw", "-F", spec, "-o", out, *args], d)

    for name, args in B_LOSSLESS:
        def check(args=args):
            d = s.case_dir()
            src = rgb()
            out = "x.jp2" if "JP2" in args else "x.j2k"
            encode_raw(d, src, out, args)
            return compare(s.em_decode(d, out, "em"), src)
        s.record(g, f"lossless: {name}", check)

    def lossy(args):
        d = s.case_dir()
        encode_raw(d, rgb(), "x.j2k", ["-I", *args])
        return within(s.em_decode(d, "x.j2k", "em"), s.opj_decode(d, "x.j2k", "opj"), 1)
    for name, args in (("9-7 rate layers", ["-r", "40,20,10"]), ("9-7 PSNR layers", ["-q", "30,35,40"]),
                       ("9-7 tiles", ["-r", "10", "-t", "32,32"])):
        s.record(g, f"lossy, decoders agree: {name}", lambda args=args: lossy(args))

    def subsampled():
        d = s.case_dir()
        src = [pattern(64, 44, 8, False, 0), pattern(32, 22, 8, False, 1), pattern(32, 22, 8, False, 2)]
        encode_raw(d, src, "x.j2k", ["-mct", "0"])
        return compare(s.em_decode(d, "x.j2k", "em"), src)
    s.record(g, "subsampled 4:2:0", subsampled)

    s.skip(g, "Part 2 array-based colour transform",
           "opj_compress 2.5.0 ignores -m, so it writes no MCT/MCC; no independent writer here")

    # OpenJPEG's PGX reader changes some depths (1 bit becomes 8, signed loses a bit) and does
    # not give back its own input past 16 bits, so these compare the two decoders on whatever
    # it wrote, and name the depth SIZ states.
    for bits in (1, 5, 12, 16, 20, 24, 27, 28, 29, 30, 31):
        for signed in (False, True):
            def check(bits=bits, signed=signed):
                d = s.case_dir()
                write_pgx(d / "in.pgx", pattern(W, H, bits, signed, bits))
                run([s.opj_c, "-i", "in.pgx", "-o", "x.j2k"], d)
                ssiz = (d / "x.j2k").read_bytes()[42]
                depth = (ssiz & 0x7F) + 1
                stated = f"SIZ {'signed' if ssiz & 0x80 else 'unsigned'} {depth} bits"
                known = ("the engine refuses subbands of more than 30 magnitude bit-planes, which "
                         "lossless coding needs from 28 bits") if depth >= 28 else None
                try:
                    ok, detail = within(s.em_decode(d, "x.j2k", "em"), s.opj_decode(d, "x.j2k", "opj"), 0)
                except ToolError as error:
                    ok, detail = False, str(error)
                return ok, f"{stated}; {detail}", known
            s.record(g, f"{bits}-bit {'signed' if signed else 'unsigned'} input", check)

    def derived():
        # OpenJPEG writes expounded steps; rewrite QCD to the derived style (its first step
        # only) and check that both decoders read the same image from it.
        d = s.case_dir()
        write_pgx(d / "in.pgx", pattern(W, H, 8, False, 3))
        run([s.opj_c, "-i", "in.pgx", "-o", "x.j2k", "-I", "-r", "10"], d)
        cs = bytearray((d / "x.j2k").read_bytes())
        at = 2
        while True:
            marker, length = struct.unpack(">HH", cs[at:at + 4])
            if marker == 0xFF90:
                raise ToolError("no QCD in the main header")
            if marker == 0xFF5C:
                break
            at += 2 + length
        sqcd = cs[at + 4]
        if sqcd & 0x1F != 2:
            raise ToolError(f"QCD style {sqcd & 0x1F}, expected expounded")
        segment = bytes([0xFF, 0x5C]) + struct.pack(">H", 5) + bytes([(sqcd & 0xE0) | 1]) + cs[at + 5:at + 7]
        (d / "derived.j2k").write_bytes(bytes(cs[:at]) + segment + bytes(cs[at + 2 + length:]))
        return within(s.em_decode(d, "derived.j2k", "em"), s.opj_decode(d, "derived.j2k", "opj"), 1)
    s.record(g, "derived quantization (QCD rewritten)", derived)


# --- C: Motion JPEG 2000 through FFmpeg -----------------------------------------------------


def group_c(s: Suite) -> None:
    g = "C MJ2/FFmpeg"
    if not s.ffmpeg:
        s.skip(g, "all", "ffmpeg not installed")
        return
    frames = [[pattern(48, 32, 8, False, 10 * f + k) for k in range(3)] for f in range(4)]

    def ffmpeg_frames(d: Path, file: str) -> list[list[Comp]]:
        run([s.ffmpeg, "-v", "error", "-i", file, "-f", "rawvideo", "-pix_fmt", "rgb24", "out.rgb"], d)
        raw = (d / "out.rgb").read_bytes()
        size = 48 * 32 * 3
        return [[Comp(48, 32, 8, False, list(raw[i * size + k:(i + 1) * size:3])) for k in range(3)]
                for i in range(len(raw) // size)]

    def emuella_to_ffmpeg():
        d = s.case_dir()
        names = []
        for i, f in enumerate(frames):
            write_pnm(d / f"f{i}.ppm", f)
            names.append(f"f{i}.ppm")
        run([str(s.tool), "mj2", "pack", *names, "-o", "x.mj2", "-q"], d)
        got = ffmpeg_frames(d, "x.mj2")
        if len(got) != len(frames):
            return False, f"{len(got)} frames, expected {len(frames)}"
        for i, (a, b) in enumerate(zip(got, frames)):
            ok, detail = compare(a, b)
            if not ok:
                return False, f"frame {i}: {detail}"
        return True, f"{len(frames)} frames exact"
    s.record(g, "emuella-j2k packs, FFmpeg decodes", emuella_to_ffmpeg)

    def ffmpeg_to_emuella():
        d = s.case_dir()
        raw = b"".join(bytes(v for i in range(48 * 32) for v in (f[0].data[i], f[1].data[i], f[2].data[i]))
                       for f in frames)
        (d / "in.rgb").write_bytes(raw)
        run([s.ffmpeg, "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "48x32", "-r", "25",
             "-i", "in.rgb", "-c:v", "jpeg2000", "-pred", "1", "-pix_fmt", "rgb24", "x.mov"], d)
        out = d / "frames"
        out.mkdir()
        run([str(s.tool), "decode", "x.mov", "--frames", "frames", "-f", "ppm", "-q"], d)
        got = [read_pnm(p) for p in sorted(out.iterdir())]
        if len(got) != len(frames):
            return False, f"{len(got)} frames, expected {len(frames)}"
        for i, (a, b) in enumerate(zip(got, frames)):
            ok, detail = compare(a, b)
            if not ok:
                return False, f"frame {i}: {detail}"
        return True, f"{len(frames)} frames exact"
    s.record(g, "FFmpeg writes QuickTime with JPEG 2000, emuella-j2k decodes", ffmpeg_to_emuella)


# --- D: HTJ2K through OpenJPH ----------------------------------------------------------------


def group_d(s: Suite) -> None:
    g = "D HTJ2K/OpenJPH"
    if not (s.ojph_c and s.ojph_e):
        s.skip(g, "all", "ojph_compress or ojph_expand not installed")
        return
    src = rgb()

    def emuella_to_ojph(args):
        d = s.case_dir()
        s.em_encode(d, src, "x.j2c", ["--ht", *args])
        run([s.ojph_e, "-i", "x.j2c", "-o", "out.ppm"], d)
        return compare(read_pnm(d / "out.ppm"), src)
    for name, args in (("lossless", []), ("lossless, RPCL, precincts", ["-p", "RPCL", "--precincts", "32x32"]),
                       ("lossless, tiles", ["--tiles", "32x32"])):
        s.record(g, f"emuella-j2k encodes, OpenJPH decodes: {name}", lambda args=args: emuella_to_ojph(args))

    def emuella_to_ojph_lossy():
        d = s.case_dir()
        s.em_encode(d, src, "x.j2c", ["--ht", "-I"])
        run([s.ojph_e, "-i", "x.j2c", "-o", "out.ppm"], d)
        return within(read_pnm(d / "out.ppm"), s.em_decode(d, "x.j2c", "em"), 1)
    s.record(g, "emuella-j2k encodes 9-7, decoders agree", emuella_to_ojph_lossy)

    def ojph_to_emuella(args, exact):
        d = s.case_dir()
        write_pnm(d / "in.ppm", src)
        run([s.ojph_c, "-i", "in.ppm", "-o", "x.j2c", *args], d)
        got = s.em_decode(d, "x.j2c", "em")
        if exact:
            return compare(got, src)
        run([s.ojph_e, "-i", "x.j2c", "-o", "out.ppm"], d)
        return within(got, read_pnm(d / "out.ppm"), 1)
    for name, args, exact in (("lossless", ["-reversible", "true"], True),
                              ("lossless, RPCL", ["-reversible", "true", "-prog_order", "RPCL"], True),
                              ("lossless, tiles", ["-reversible", "true", "-tile_size", "{32,32}"], True),
                              ("9-7", ["-qstep", "0.02"], False)):
        s.record(g, f"OpenJPH encodes, emuella-j2k decodes: {name}",
                 lambda args=args, exact=exact: ojph_to_emuella(args, exact))


# --- Main ------------------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--tool", required=True, type=Path, help="the emuella-j2k command-line binary")
    parser.add_argument("--work", type=Path, help="working folder (default: a temporary one)")
    parser.add_argument("--json", type=Path, help="write every result here")
    parser.add_argument("--summary", type=Path, help="append a Markdown table here")
    args = parser.parse_args()
    tool = args.tool.resolve()
    with tempfile.TemporaryDirectory(prefix="emuella-interop-") as temporary:
        work = args.work.resolve() if args.work else Path(temporary)
        work.mkdir(parents=True, exist_ok=True)
        s = Suite(tool, work)
        for group in (group_a, group_b, group_c, group_d):
            group(s)
    counts = {k: sum(r.status == k for r in s.results) for k in ("PASS", "FAIL", "SKIP", "XFAIL", "XPASS")}
    line = (f"{counts['PASS']} passed, {counts['FAIL']} failed, {counts['XFAIL']} known limitations, "
            f"{counts['XPASS']} known limitations now passing, {counts['SKIP']} skipped")
    print(f"\n{line}")
    if args.json:
        args.json.write_text(json.dumps([r.__dict__ for r in s.results], indent=1))
    if args.summary:
        with args.summary.open("a") as f:
            f.write(f"## Interoperability\n\n{line}\n\n| | Group | Case | Detail |\n|---|---|---|---|\n")
            for r in s.results:
                mark = {"PASS": "✅", "FAIL": "❌", "SKIP": "⏭️", "XFAIL": "⚠️", "XPASS": "🎉"}[r.status]
                f.write(f"| {mark} | {r.group} | {r.name} | {r.detail.replace('|', '/')} |\n")
    return 1 if counts["FAIL"] else 0


if __name__ == "__main__":
    sys.exit(main())
