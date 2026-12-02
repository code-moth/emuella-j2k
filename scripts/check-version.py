#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Checks that the release's version is the same everywhere, and prints it.

    scripts/check-version.py [TAG]

The workspace's version (Cargo.toml, [workspace.package]) is the release's. Every workspace
crate must inherit it, the workspace's own dependencies must ask for it, the C API's
ej2k_version() must report the crate's version, and the Python package (python/Cargo.toml,
which pyproject.toml's dynamic version comes from) must carry it. With a tag (v1.2.3 or
refs/tags/v1.2.3), the tag must name it too. Exits 1, with every mismatch listed, otherwise.

No third-party modules and no tomllib: the runners' Python may be older than 3.11, and the
files read here are plain enough for a line reader.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def sections(path):
    """{section: {key: raw value}} for a TOML file's `key = value` lines."""
    out, current = {}, ""
    for line in path.read_text(encoding="utf-8").splitlines():
        line = re.sub(r"\s+#[^\"]*$", "", line).strip()
        if line.startswith("#"):
            continue
        if m := re.fullmatch(r"\[\s*([^\]]+?)\s*\]", line):
            current = m.group(1)
            out.setdefault(current, {})
        elif m := re.fullmatch(r"([A-Za-z0-9_.-]+)\s*=\s*(.+)", line):
            out.setdefault(current, {})[m.group(1)] = m.group(2).strip()
    return out


def string(raw):
    m = re.fullmatch(r'"([^"]*)"', raw or "")
    return m.group(1) if m else None


def main():
    errors = []
    root = sections(ROOT / "Cargo.toml")
    version = string(root.get("workspace.package", {}).get("version"))
    if not version or not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", version):
        sys.exit(f"Cargo.toml: no MAJOR.MINOR.PATCH version in [workspace.package] ({version!r})")

    # Every member inherits the workspace's version.
    root_text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    members_block = re.search(r"members\s*=\s*\[(.*?)\]", root_text, re.S)
    members = re.findall(r'"(crates/[^"]+)"', members_block.group(1) if members_block else "")
    for member in members:
        package = sections(ROOT / member / "Cargo.toml").get("package", {})
        if package.get("version.workspace") != "true" and string(package.get("version")) != version:
            errors.append(f"{member}/Cargo.toml: version is not the workspace's ({version})")

    # The workspace's dependencies on its own crates ask for that version.
    for name, raw in root.get("workspace.dependencies", {}).items():
        if "path" in raw:
            m = re.search(r'version\s*=\s*"([^"]+)"', raw)
            if not m or m.group(1) not in (version, f"={version}"):
                errors.append(f"Cargo.toml: [workspace.dependencies] {name} asks for "
                              f"{m.group(1) if m else 'no version'}, not {version}")

    # The C API reports the crate's version, so it follows the workspace's.
    capi = ROOT / "crates/emuella-j2k-capi-engine/src/lib.rs"
    if capi.exists():
        text = capi.read_text(encoding="utf-8")
        body = re.search(r"fn ej2k_version\(\)[^{]*\{(.*?)\n\}", text, re.S)
        if not body or 'env!("CARGO_PKG_VERSION")' not in body.group(1):
            errors.append(f"{capi.relative_to(ROOT)}: ej2k_version() does not return "
                          "CARGO_PKG_VERSION")

    # The Python package: its own workspace, so its version is written out.
    python = ROOT / "python"
    if python.is_dir():
        py_version = string(sections(python / "Cargo.toml").get("package", {}).get("version"))
        if py_version != version:
            errors.append(f"python/Cargo.toml: version {py_version}, not {version}")
        project = sections(python / "pyproject.toml").get("project", {})
        if "version" in project and string(project["version"]) != version:
            errors.append(f"python/pyproject.toml: version {project['version']}, not {version}")
        elif "version" not in project and '"version"' not in project.get("dynamic", ""):
            errors.append("python/pyproject.toml: no version, static or dynamic")

    if len(sys.argv) > 1 and sys.argv[1]:
        tag = sys.argv[1].removeprefix("refs/tags/")
        if tag != f"v{version}":
            errors.append(f"tag {tag} does not name the workspace's version (v{version})")

    for e in errors:
        print(f"::error::{e}", file=sys.stderr)
    if errors:
        sys.exit(1)
    print(version)


if __name__ == "__main__":
    main()
