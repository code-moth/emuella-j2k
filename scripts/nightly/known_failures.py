#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Compare a `cargo test --no-fail-fast` log with a list of known failures.

  known_failures.py <cargo-test.log> <known.txt> [--summary <file>]

`known.txt` holds one `<test file>: <test name>` a line (`#` comments allowed), as printed
here. Exit status 1 if a test failed that is not listed, or if the log holds no test results
(a build error, say). Listed tests that now pass are reported, not failed, so the list can
shrink.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path


def failures(log: str) -> tuple[set[str], set[str], int]:
    binary, failed, passed, results = "?", set(), set(), 0
    for line in log.splitlines():
        m = re.match(r"\s*Running (\S+)", line)
        if m:
            binary = m.group(1)
            continue
        m = re.match(r"test (\S+) \.\.\. (ok|FAILED|ignored)", line)
        if m:
            key = f"{binary}: {m.group(1)}"
            (failed if m.group(2) == "FAILED" else passed).add(key)
        if line.startswith("test result:"):
            results += 1
    return failed, passed, results


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("log", type=Path)
    parser.add_argument("known", type=Path)
    parser.add_argument("--summary", type=Path)
    args = parser.parse_args()
    known = {line.strip() for line in args.known.read_text().splitlines()
             if line.strip() and not line.lstrip().startswith("#")}
    failed, passed, results = failures(args.log.read_text(errors="replace"))
    unexpected = sorted(failed - known)
    still = sorted(failed & known)
    fixed = sorted(known & passed)
    lines = [f"{results} test binaries; {len(failed)} failures: {len(still)} known, "
             f"{len(unexpected)} unexpected; {len(fixed)} known failures now pass"]
    lines += [f"- ❌ unexpected: `{k}`" for k in unexpected]
    lines += [f"- ⚠️ known: `{k}`" for k in still]
    lines += [f"- 🎉 now passes, remove from the list: `{k}`" for k in fixed]
    print("\n".join(lines))
    if args.summary:
        with args.summary.open("a") as f:
            f.write(f"## {args.known.stem}\n\n" + "\n".join(lines) + "\n\n")
    if results == 0:
        print("no test results in the log: the build or the run failed", file=sys.stderr)
        return 1
    return 1 if unexpected else 0


if __name__ == "__main__":
    sys.exit(main())
