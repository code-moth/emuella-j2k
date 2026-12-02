# Releasing emuella-j2k

The packages are built by `.github/workflows/release.yml` on PelionForge's self-hosted Linux
and Windows runners (there is no macOS runner), started by hand only. Run on a tag's ref it makes
a **draft** GitHub release; nothing goes to PyPI or crates.io.

1. **Version.** On a branch, set the new version in `Cargo.toml` (`[workspace.package]` and
   the `[workspace.dependencies]` entries of the workspace's own crates) and in
   `python/Cargo.toml` (`pyproject.toml` takes it from there). Refresh `Cargo.lock` and
   `python/Cargo.lock` (`cargo update -w`; in `python/`, `cargo update -p emuella-j2k-python`).
   `python3 scripts/check-version.py v<version>` must print the version.
2. **CI.** Open the pull request, run `ci.yml` on it, and merge it once it reports
   CI PASSED.
3. **Rehearsal.** `gh workflow run release.yml --ref main` and check that every job passes
   and the `packages` artifact holds, for Linux and Windows, a wheel, the C library and the
   command (and the sdist), with `SHA256SUMS`.
4. **Tag.** On the merged commit of `main`: `git tag -a v<version> -m "emuella-j2k <version>"`
   and `git push origin v<version>` (pushing starts nothing), then
   `gh workflow run release.yml --ref v<version>`. That run checks the tag against the
   versions, builds and tests everything again, and makes a draft release of the tag with the
   packages.
   If a runner was offline, rerun the failed jobs; a rerun of `draft release` replaces the
   release's files.
5. **Review and publish.** In the draft: check the files and `SHA256SUMS` (download one
   package and `sha256sum -c --ignore-missing SHA256SUMS`), write the notes (what changed
   since the last tag), and publish it by hand.

Not done by the workflow, for a person to decide: signing or notarising the binaries, and
publishing to PyPI or crates.io. The Linux wheel is manylinux2014 (zig links it against
glibc 2.17).
