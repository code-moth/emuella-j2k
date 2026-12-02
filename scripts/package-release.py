#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Packs a release build into an archive, for release.yml.

    scripts/package-release.py capi VERSION OUTDIR [NATIVE_STATIC_LIBS]
    scripts/package-release.py cli  VERSION OUTDIR

Takes what `cargo build --release` left in target/release (the C library and its header, or
the emuella-j2k binary) with LICENSE, NOTICE and a short README.txt, into
emuella-j2k-<capi|cli>-VERSION-<host triple>.zip on Windows and .tar.gz elsewhere, in OUTDIR,
and prints the archive's path. The C library's ej2k_version() is checked against VERSION by
loading the packed shared library. Standard library only, so it runs on any runner's Python.
"""

import pathlib
import platform
import shutil
import subprocess
import sys
import tarfile
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
RELEASE = ROOT / "target" / "release"
WINDOWS = platform.system() == "Windows"
MACOS = platform.system() == "Darwin"

CAPI_README = """\
emuella-j2k C library {version} ({triple})
==========================================

A JPEG 2000 and HTJ2K decoder and encoder with a C API, built from the emuella-j2k-capi-engine
crate of https://github.com/code-moth/emuella-j2k (Apache-2.0; see LICENSE and NOTICE).

{files}

Build against it:

{usage}

Linking the static library also needs these system libraries:
  {native}

ej2k_version() returns "{version}"; ej2k_abi_version() returns the ABI version, which
EMUELLA_J2K_ABI_VERSION in the header names.
"""

CLI_README = """\
emuella-j2k {version} ({triple})
================================

The emuella-j2k command: inspect, decode and encode JPEG 2000 and HTJ2K files (J2K, JP2,
JPH, JPX, MJ2), built from the emuella-j2k-tool crate of
https://github.com/code-moth/emuella-j2k (Apache-2.0; see LICENSE and NOTICE).

  emuella-j2k help              the commands
  emuella-j2k info image.jp2    what a file holds
  emuella-j2k decode image.jp2 -o image.png
  emuella-j2k encode image.png -o image.jph
"""


def host_triple():
    out = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout
    return next(line.split(":", 1)[1].strip() for line in out.splitlines()
                if line.startswith("host:"))


def copy(src, dst):
    if not src.is_file():
        sys.exit(f"::error::{src} is missing: was it built with --release?")
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)


def capi(stage, version, triple, native):
    copy(ROOT / "crates/emuella-j2k-capi-engine/include/emuella_j2k.h", stage / "include/emuella_j2k.h")
    if WINDOWS:
        files = {
            "bin/emuella_j2k_capi_engine.dll": "the shared library",
            "lib/emuella_j2k_capi_engine.dll.lib": "its import library",
            "lib/emuella_j2k_capi_engine.lib": "the static library",
        }
        sources = ["emuella_j2k_capi_engine.dll", "emuella_j2k_capi_engine.dll.lib", "emuella_j2k_capi_engine.lib"]
        usage = ("  cl /I include app.c lib\\emuella_j2k_capi_engine.dll.lib   (bin\\ on PATH to run)\n"
                 "  cl /I include app.c lib\\emuella_j2k_capi_engine.lib " + native)
        shared = "bin/emuella_j2k_capi_engine.dll"
    else:
        ext = "dylib" if MACOS else "so"
        files = {
            f"lib/libemuella_j2k_capi_engine.{ext}": "the shared library (it has no SONAME)",
            "lib/libemuella_j2k_capi_engine.a": "the static library",
        }
        sources = [f"libemuella_j2k_capi_engine.{ext}", "libemuella_j2k_capi_engine.a"]
        usage = ("  cc -I include app.c -L lib -lemuella_j2k_capi_engine   (lib/ on LD_LIBRARY_PATH to run)\n"
                 "  cc -I include app.c lib/libemuella_j2k_capi_engine.a " + native)
        shared = f"lib/libemuella_j2k_capi_engine.{ext}"
    for name, src in zip(files, sources):
        copy(RELEASE / src, stage / name)
    files = {"include/emuella_j2k.h": "the API, documented in the header", **files}
    listing = "\n".join(f"  {name:<30}  {what}" for name, what in files.items())
    (stage / "README.txt").write_text(CAPI_README.format(
        version=version, triple=triple, files=listing, usage=usage,
        native=native or "(see `cargo rustc --release -p emuella-j2k-capi-engine --lib -- "
                         "--print native-static-libs`)"), encoding="utf-8")

    # In a child process, so the library is unloaded again before the stage is removed
    # (Windows refuses to delete a loaded DLL).
    probe = ("import ctypes, sys; lib = ctypes.CDLL(sys.argv[1]); "
             "lib.ej2k_version.restype = ctypes.c_char_p; print(lib.ej2k_version().decode())")
    reported = subprocess.run([sys.executable, "-c", probe, str((stage / shared).resolve())],
                              capture_output=True, text=True, check=True).stdout.strip()
    if reported != version:
        sys.exit(f"::error::ej2k_version() reports {reported}, not {version}")
    print(f"ej2k_version() = {reported}", file=sys.stderr)


def cli(stage, version, triple):
    exe = "emuella-j2k-tool.exe" if WINDOWS else "emuella-j2k-tool"
    copy(RELEASE / exe, stage / exe)
    (stage / "README.txt").write_text(CLI_README.format(version=version, triple=triple),
                                      encoding="utf-8")


def main():
    if len(sys.argv) < 4 or sys.argv[1] not in ("capi", "cli"):
        sys.exit(__doc__)
    kind, version, outdir = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
    triple = host_triple()
    name = f"emuella-j2k-{kind}-{version}-{triple}"
    stage = outdir / "stage" / name
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    for f in ("LICENSE", "NOTICE"):
        copy(ROOT / f, stage / f)
    if kind == "capi":
        capi(stage, version, triple, sys.argv[4].strip() if len(sys.argv) > 4 else "")
    else:
        cli(stage, version, triple)

    if WINDOWS:
        archive = outdir / f"{name}.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for f in sorted(stage.rglob("*")):
                z.write(f, f.relative_to(stage.parent))
    else:
        archive = outdir / f"{name}.tar.gz"
        with tarfile.open(archive, "w:gz") as t:
            t.add(stage, arcname=name)
    shutil.rmtree(outdir / "stage")
    print(archive)


if __name__ == "__main__":
    main()
