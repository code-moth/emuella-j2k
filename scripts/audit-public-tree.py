#!/usr/bin/env python3
"""Fail closed when excluded private-release material enters the public tree."""

from __future__ import annotations

import os
import hashlib
import json
import re
import sys
from pathlib import Path, PurePosixPath

import tomllib

sys.dont_write_bytecode = True

from public_tree_policy import (  # noqa: E402
    contains_public_openjph_identifier,
    content_policy_errors,
    exception_configuration_errors,
    openjph_provenance_errors,
)
from workspace_dependency_policy import dependency_policy_errors  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_COMPONENTS = {
    ".git",
    ".local",
    ".smoogle",
    ".pytest_cache",
    ".ruff_cache",
    "benchmark-output",
    "target",
    "third_party",
}
FORBIDDEN_PATH_TERMS = (
    "kakadu",
    "hayro-jpeg2000",
    "openjpeg-data",
    "exec-plans",
    "prompts",
    "standards",
)
# A binary or otherwise unapproved public-tree file may be admitted only by an
# exact repository-relative path and a reviewed SHA-256. Add an entry only
# when a source-tree payload has been explicitly approved.
PUBLIC_TREE_HASH_EXCEPTIONS: dict[PurePosixPath, str] = {
    # Reviewed standalone helper metadata; no extension-wide VERSION allowance.
    PurePosixPath("scripts/documentation-route/VERSION"):
        "59854984853104df5c353e2f681a15fc7924742f9a2e468c29af248dce45ce03",
    # Test codestreams, JPX/MJ2 files and fuzz regression inputs, approved by the
    # repository owner on 3 December 2026. Each is pinned to its exact bytes: a
    # regenerated file needs its hash updated here.
    PurePosixPath("crates/emuella-j2k-codestream/tests/data/irreversible_gray8.j2k"):
        "ddcc7b560c863d85084c79ff1f5e44d9f5107c70db5c4bad0bd6ec790cc52f47",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/gray16.j2k"):
        "17f5916e524dff7aa7abce7646e4f7c8b6e3b78c53e0a9bd0bde8ecb843ef1b0",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/gray8.j2k"):
        "636b9131df60326985f4dee81457113145dd5bbf98a07006e2149af9228fed56",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/gray8.jp2"):
        "ca6883c0a939b2b68444ced596f4ab58dbd1db595178d721a6e9b3be5dc90998",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/ht_gray8.j2c"):
        "391e67c26aad4cd217362f36e6e86012e4fdcdeff56751d220b2ac40e8b81c6a",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/ht_gray8.jph"):
        "120d4db1242ecaeb432fe7cfa396d4bb700375881abfaed6f2a8fc5f397aa4c6",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/ht_lossy8.j2c"):
        "4db6bb86ade5746a4b05760ae1208c8d8acf395ff315385d03679f5e88224ceb",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/ht_rgb8.jph"):
        "d30ea9c05b3cc57455a769704c3168a158378bc9ac22fe63813302911993c8ed",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/ht_signed12.j2c"):
        "bfc74280eb13798b3799bb6ac9420266ca25e661f7c576710510bf77d3166758",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/rgb8.j2k"):
        "f35c9af78742e8a70031205a606ad6a9b7b1adb7ec89e1f85efb7f6042ec9420",
    PurePosixPath("crates/emuella-j2k-core/tests/data/general/signed12.j2k"):
        "52af3ee3917e585dd79712b3f39b9493a3fd7a91a4514f40eceec5a553ff2c74",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/cb16.j2k"):
        "0b513ecff261ddb4c3153c7ab9038aae86e7a5f840de4eb0e2cced3589cccb0b",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/compose_animation.jpx"):
        "cc1bc16c9be228c8d6e282d4fa3e8f00db334940765fd33c45b4a55e5e77cbf9",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/compose_creg.jpx"):
        "7cf0322e0a838311dbc3d711d4ddcd1a2d19736bf44236ab0c1937595e9e2edd",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/compose_crop.jpx"):
        "55811ffd0417addd6bcd5373b2f24f5df3a6ee4267634330806f013408f5b9ce",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/compose_opacity.jpx"):
        "fba67cd259181b0c23eccb1d37cd1e7bc2571388d58626101abd33b83b7c3848",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/cprl.j2k"):
        "a4f765abbfade322b7ee4aa1993437c14e5aff82c23b72560a35af9b2fd24416",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/gray_53.j2k"):
        "d4cf3284b669f68f08709a808bd67570bed315125201a4691fb3e086984aeb8f",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/gray_97.j2k"):
        "7ba0b4464d724f7f637894bd68263d172d86771096fdfdb4064b357681ce4a51",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_gray.j2c"):
        "fbef7fe18db40a8c5d7e10e4d502b337147bf69ceb4acc85e1e8f011a8774352",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_gray_lossy.j2c"):
        "42b3106e88a9301b0767b405a09ae066edf8f5682c1c03436f523f195e531e2a",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_pcrl.j2c"):
        "e5b58c9a4251405ecdf03b225fe8b0efffe325bb688a51bf069554924717afc8",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_rgb.j2c"):
        "bf05aa85be436f03e96342857072a6d1a8c768bd7c36968e77f109acda52b867",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_rgb_lossy.j2c"):
        "769a4c36420259c2773d1e1a336ad2c7f5ea16ea7dad1a4c31c69031cf0d6102",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_tiles.j2c"):
        "14386ddfa96b886baab57981bcbdd44a2040ccb67af80357a3c49f392199d890",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/ht_u16.j2c"):
        "92b149cafc3e2a084c674d80a44c3d604fa678dc603b4aaa847e2c7074281dd6",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/layers.j2k"):
        "68e4e765c02283aee09383b0e3466ee09cb7714f5af6e324ffe00e51a7751938",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/mj2_fields_audio.mj2"):
        "7304ee6abcd6e99059513096806393c5ad632227bc83c78e3c52c1e91d1be65c",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/nlt_mixed_ht.j2c"):
        "762d3a18763746f0ac88d21cab67b09904697e38761f1cb0e9a389dcf33985be",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/nlt_signed.j2k"):
        "ed4ed28b7d0b81a98630d45ef434395e49dc81533ce20ff57515bc1e81269bed",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/offset_tiles.j2k"):
        "4bd5d0fe9a8786878575a75a104c72306c61536dabfd522685afa1c37162f9a9",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/precincts.j2k"):
        "61a8dee56fd9fbc4661c9f3bd82d0f5bd5f050d1f8d1d6f41e44b1952b8d72a3",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/rgb_53.j2k"):
        "b3cf481cd7ce85e00d16a4491cc2af391e25c273b01051a08006f318c8c96ba0",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/rgb_97.j2k"):
        "c9e06625ae7d2da934bb94a459849ddf17ea71d6b1aaaaba788517e566d379e1",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/rgb_nomct.j2k"):
        "b3cf481cd7ce85e00d16a4491cc2af391e25c273b01051a08006f318c8c96ba0",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/rgba_53.j2k"):
        "19a9eb11e74b639cfacd859eae367405e2b3ef7e6c01a62b3ad306b5c1df4f95",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/rpcl.j2k"):
        "0068cb642230ffa89d395707913d299f7a49ce5dded4921458cabc8ceec59c72",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/signed.j2k"):
        "8826c742e9d29ae2c560cc3f094afbfcad25efef7408c13fbdefa728101b7d7f",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_all.j2k"):
        "af42fdcb5cb7dec2f75d76c5d014365de3d2e240ab9d7ca251b9be930e09afab",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_bypass.j2k"):
        "d178ea9050e5016006aa29f203ac17721e4f6e5838743d7d1ec85ce91625585e",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_bypass_layers.j2k"):
        "170ead6681b2c752b3eaf832bdd5947aa04e3a6dac79b7a34e9bb0a3f42a7580",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_causal.j2k"):
        "862c8f6ceec9d8afba4086fb49fc6123e541f34fa0d9f7b17d463a0dcef09a03",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_pterm.j2k"):
        "ee706163370641199714d243a8f3212d57eefaa45a6291d7a155f6b6d71a916e",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_reset.j2k"):
        "5239b1c88c473fc044fd0a5715bce0f18004bb35de10e3ae6200769674885d95",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_segsym.j2k"):
        "9566d7030195902d09e5a44f3176f33a5bc854a310df1d3c9702a9ad7d70ab5a",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/style_term.j2k"):
        "26c48f2d75273a30cecfe35ed5ac66c5fdaff03658d398a2b1b9a329d084bfec",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/tiles.j2k"):
        "84055ea1a5adc09a920f4c0587188009ea5f36230a8a44b93dba35c9f3a48e63",
    PurePosixPath("crates/emuella-j2k-engine/tests/data/u16_97.j2k"):
        "054d25d64ec8b5031c5781792d47838f82522611fe08730e06ad4fb0cdc1766e",
    PurePosixPath("fuzz/regressions/engine_decode/compose-empty-channel"):
        "7febe1f926a12de03e0531dc333be711cce73ad5b17e8c7110d8f8eb824ec53a",
    PurePosixPath("fuzz/regressions/engine_options/precincts-past-memory"):
        "992b2ee35b7a4b3c9e37608512dceeea87d46785df0540c42a43a4f0a6ac52b2",
    PurePosixPath("fuzz/regressions/facade_decode/plane-past-memory"):
        "ddf8bac0c676c062e7c2a04183a10e6ebf76a7ea02a4ae269fc1bc3f3ae98a08",
    PurePosixPath("fuzz/smoke-findings/encode_round_trip-current"):
        "c08e926be5f2d5bea48e0419dc9f7524852e0008b1183d132b0e7f1f44efe063",
    PurePosixPath("fuzz/smoke-findings/engine_decode-current"):
        "365d38e1ad54491dabb86ccbf7e8c8b920343933125f38b3cbce59e01e5f1239",
    PurePosixPath("fuzz/smoke-findings/engine_options-current"):
        "de27b19ee8289c81086927b735026e8401e1fdac0db3ac279cd7247864827319",
    PurePosixPath("fuzz/smoke-findings/facade_decode-current"):
        "4e37c444ffc984bacbccd778992813388de55297b49b0a83c4abf8f7777d7d71",
}
ABSOLUTE_PRIVATE_PATH = re.compile(r"/(?:home|nvme|opt)/(?:[^\s`\"']+/)+")
OLD_PROJECT_IDENTIFIER = re.compile(
    r"(?<!emuella-)\bj2k(?:[-_.\s]?rs)\b", re.IGNORECASE
)
OLD_TESTDATA_ENVIRONMENT = re.compile(r"\bEMU_TESTDATA_(?:ROOT|CACHE)\b")
STALE_FIXTURE_SURFACE = re.compile(
    r"\b(?:FixtureBacked|fixture_backed|fixture_transfer_applied|FixtureReplay|"
    r"decode_htj2k_openjph_fixture|decode_htj2k_openjph_reference|"
    r"is_htj2k_openjph_reference_fixture|OPENJPEG_DATA_)\w*\b"
)
EMPTY_BYTE_ARRAY_CONSTANT = re.compile(
    r"\bconst\s+[A-Z][A-Z0-9_]*\s*:\s*&\[u8\]\s*=\s*&\[\s*\]\s*;"
)
REPOSITORY_URL = "https://github.com/emuella/emuella-j2k"
HOSTED_CI = os.environ.get("GITHUB_ACTIONS") == "true"


def files() -> tuple[list[Path], list[Path], list[Path]]:
    result: list[Path] = []
    forbidden_directories: list[Path] = []
    symbolic_link_directories: list[Path] = []
    for directory, names, filenames in os.walk(ROOT):
        relative_directory = Path(directory).relative_to(ROOT)
        names[:] = sorted(names)
        for name in names:
            relative = relative_directory / name
            if name in FORBIDDEN_COMPONENTS and relative != Path(".git"):
                forbidden_directories.append(relative)
            if (ROOT / relative).is_symlink():
                symbolic_link_directories.append(relative)
        names[:] = [
            name
            for name in names
            if name not in FORBIDDEN_COMPONENTS
            and not (ROOT / relative_directory / name).is_symlink()
        ]
        for filename in sorted(filenames):
            relative = relative_directory / filename
            # Linked Git worktrees use a root .git administrative file rather
            # than the directory used by a primary checkout. Neither belongs
            # to the public source tree being audited.
            if relative == Path(".git"):
                continue
            result.append(relative)
    return result, forbidden_directories, symbolic_link_directories


def documentation_payload_errors(root: Path) -> list[str]:
    errors: list[str] = []
    helper = root / "scripts/documentation-route"
    try:
        record = json.loads((helper / ".documentation-route.json").read_text())
        names = {"LICENSE", "README.md", "VERSION", "adopt.py", "documentation_route.py",
                 "test_adopt.py", "test_documentation_route.py"}
        if (set(record) != {"schema_version", "source_commit", "version", "files"}
                or record["schema_version"] != 1 or not isinstance(record["files"], dict)
                or set(record["files"]) != names
                or not isinstance(record["source_commit"], str)
                or re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", record["source_commit"]) is None
                or not isinstance(record["version"], str)
                or (helper / "VERSION").read_text() != record["version"] + "\n"):
            errors.append("standalone documentation helper provenance record is invalid")
        else:
            for name, expected in record["files"].items():
                if hashlib.sha256((helper / name).read_bytes()).hexdigest() != expected:
                    errors.append(f"standalone documentation helper managed bytes differ: {name}")
    except (OSError, ValueError, TypeError, KeyError):
        errors.append("standalone documentation helper provenance is unavailable")
    return errors


def main() -> int:
    errors = documentation_payload_errors(ROOT)
    rust_sources: dict[PurePosixPath, str] = {}
    third_party = ""
    paths, forbidden_directories, symbolic_link_directories = files()
    errors.extend(
        f"forbidden path component: {relative}" for relative in forbidden_directories
    )
    errors.extend(
        f"public tree contains a symbolic-link directory: {relative}"
        for relative in symbolic_link_directories
    )
    policy_paths = {PurePosixPath(relative.as_posix()) for relative in paths}
    errors.extend(
        exception_configuration_errors(policy_paths, PUBLIC_TREE_HASH_EXCEPTIONS)
    )
    for relative in paths:
        absolute = ROOT / relative
        policy_path = PurePosixPath(relative.as_posix())
        lowered = relative.as_posix().lower()
        if FORBIDDEN_COMPONENTS.intersection(relative.parts):
            errors.append(f"forbidden path component: {relative}")
        if any(term in lowered for term in FORBIDDEN_PATH_TERMS):
            errors.append(f"forbidden path term: {relative}")
        if absolute.is_symlink():
            errors.append(f"public tree contains a symbolic link: {relative}")
            continue
        if not absolute.is_file():
            errors.append(f"public tree contains a non-regular file: {relative}")
            continue
        try:
            content = absolute.read_bytes()
        except OSError as error:
            errors.append(f"cannot read public file {relative}: {error}")
            continue
        policy_errors = content_policy_errors(
            policy_path,
            content,
            hash_exceptions=PUBLIC_TREE_HASH_EXCEPTIONS,
        )
        errors.extend(policy_errors)
        if policy_errors or policy_path in PUBLIC_TREE_HASH_EXCEPTIONS:
            continue
        text = content.decode("utf-8")
        if relative.suffix == ".rs":
            rust_sources[policy_path] = text
        if relative == Path("THIRD_PARTY.md"):
            third_party = text
        if ABSOLUTE_PRIVATE_PATH.search(text):
            errors.append(f"absolute private path in {relative}")
        if relative != Path("scripts/audit-public-tree.py"):
            if OLD_PROJECT_IDENTIFIER.search(text):
                errors.append(f"old project identifier in {relative}")
            if OLD_TESTDATA_ENVIRONMENT.search(text):
                errors.append(f"old testdata environment variable in {relative}")
            if relative.suffix == ".rs" and STALE_FIXTURE_SURFACE.search(text):
                errors.append(f"stale external-fixture API or state in {relative}")
            if relative.suffix == ".rs" and EMPTY_BYTE_ARRAY_CONSTANT.search(text):
                errors.append(f"empty byte-array fixture placeholder in {relative}")
            if relative.suffix == ".rs" and contains_public_openjph_identifier(text):
                errors.append(f"external-codec name in public Rust API: {relative}")

    errors.extend(openjph_provenance_errors(rust_sources, third_party))
    errors.extend(dependency_policy_errors(ROOT))

    cargo = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    workspace = cargo.get("workspace", {})
    workspace_package = workspace.get("package", {})
    if workspace_package.get("repository") != REPOSITORY_URL:
        errors.append("workspace repository URL is missing or incorrect")
    if workspace_package.get("homepage") != REPOSITORY_URL:
        errors.append("workspace homepage URL is missing or incorrect")
    if "crates/emuella-j2k" not in workspace.get("members", []):
        errors.append("primary emuella-j2k facade is not a workspace member")
    if "crates/emuella-j2k-codestream/fuzz" not in workspace.get("exclude", []):
        errors.append("nested fuzz workspace is not explicitly excluded from the root")

    top_level_manifests = set((ROOT / "crates").glob("*/Cargo.toml"))
    all_crate_manifests = set((ROOT / "crates").glob("**/Cargo.toml"))
    fuzz_manifest_path = ROOT / "crates/emuella-j2k-codestream/fuzz/Cargo.toml"
    nested_manifests = all_crate_manifests - top_level_manifests
    if nested_manifests != {fuzz_manifest_path}:
        unexpected = sorted(path.relative_to(ROOT) for path in nested_manifests)
        errors.append(f"unreviewed nested Cargo manifests: {unexpected}")

    for manifest_path in sorted(top_level_manifests):
        manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        package = manifest.get("package", {})
        expected_name = manifest_path.parent.name
        if package.get("name") != expected_name:
            errors.append(
                f"Cargo package/path name mismatch: {manifest_path.relative_to(ROOT)}"
            )
        if package.get("repository") != {"workspace": True}:
            errors.append(f"Cargo package does not inherit repository: {expected_name}")
        if package.get("homepage") != {"workspace": True}:
            errors.append(f"Cargo package does not inherit homepage: {expected_name}")

    fuzz = tomllib.loads(fuzz_manifest_path.read_text(encoding="utf-8"))
    fuzz_package = fuzz.get("package", {})
    if fuzz_package.get("name") != "emuella-j2k-codestream-fuzz":
        errors.append("fuzz package name is missing or incorrect")
    if fuzz_package.get("license") != "Apache-2.0":
        errors.append("fuzz package does not declare its Apache-2.0 source licence")
    if fuzz_package.get("repository") != REPOSITORY_URL:
        errors.append("fuzz package repository URL is missing or incorrect")
    if fuzz_package.get("homepage") != REPOSITORY_URL:
        errors.append("fuzz package homepage URL is missing or incorrect")
    if fuzz_package.get("publish") is not False:
        errors.append("fuzz package must remain unpublished")
    if not (fuzz_manifest_path.parent / "LICENSE-APACHE-2.0").is_file():
        errors.append("fuzz package does not include its declared Apache-2.0 licence")
    if fuzz.get("workspace") != {}:
        errors.append("fuzz package is not an explicit nested workspace")
    fuzz_dependencies = fuzz.get("dependencies", {})
    expected_fuzz_paths = {
        "emuella-j2k-codestream": "..",
        "emuella-j2k-container": "../../emuella-j2k-container",
        "emuella-j2k-ht": "../../emuella-j2k-ht",
    }
    for dependency, expected_path in expected_fuzz_paths.items():
        specification = fuzz_dependencies.get(dependency, {})
        if specification.get("path") != expected_path:
            errors.append(f"fuzz dependency path is missing or incorrect: {dependency}")
        if specification.get("version") != workspace_package.get("version"):
            errors.append(
                f"fuzz dependency version is missing or incorrect: {dependency}"
            )
    if fuzz_dependencies.get("libfuzzer-sys") != "0.4":
        errors.append("fuzz package libfuzzer-sys dependency is missing or unreviewed")

    fuzz_lock_path = fuzz_manifest_path.parent / "Cargo.lock"
    fuzz_gitignore = (fuzz_manifest_path.parent / ".gitignore").read_text(
        encoding="utf-8"
    )
    if "Cargo.lock" in fuzz_gitignore.splitlines():
        errors.append("fuzz workspace lockfile is ignored")
    if not fuzz_lock_path.is_file():
        errors.append("fuzz workspace has no independent Cargo.lock")
    else:
        fuzz_lock = tomllib.loads(fuzz_lock_path.read_text(encoding="utf-8"))
        locked_packages = {
            package.get("name"): package.get("version")
            for package in fuzz_lock.get("package", [])
        }
        if locked_packages.get("libfuzzer-sys") is None:
            errors.append("fuzz lockfile does not contain libfuzzer-sys")
    fuzz_deny_path = fuzz_manifest_path.parent / "deny.toml"
    if not fuzz_deny_path.is_file():
        errors.append("fuzz workspace has no dedicated cargo-deny policy")
    else:
        fuzz_deny = tomllib.loads(fuzz_deny_path.read_text(encoding="utf-8"))
        if "NCSA" not in fuzz_deny.get("licenses", {}).get("allow", []):
            errors.append(
                "fuzz cargo-deny policy does not acknowledge libFuzzer's NCSA licence"
            )

    facade = tomllib.loads(
        (ROOT / "crates/emuella-j2k/Cargo.toml").read_text(encoding="utf-8")
    )
    if facade.get("package", {}).get("name") != "emuella-j2k":
        errors.append("primary facade package is not named emuella-j2k")
    if facade.get("package", {}).get("documentation") != "https://docs.rs/emuella-j2k":
        errors.append("primary facade documentation URL is missing or incorrect")

    cli = tomllib.loads(
        (ROOT / "crates/emuella-j2k-cli/Cargo.toml").read_text(encoding="utf-8")
    )
    if [target.get("name") for target in cli.get("bin", [])] != ["emuella-j2k"]:
        errors.append("CLI executable is not named emuella-j2k")

    python = tomllib.loads(
        (ROOT / "crates/emuella-j2k-python/pyproject.toml").read_text(encoding="utf-8")
    )
    if python.get("project", {}).get("name") != "emuella-j2k":
        errors.append("Python distribution is not named emuella-j2k")
    if python.get("build-system", {}).get("requires") != ["maturin>=1.14.1,<2"]:
        errors.append("Python distribution does not pin the reviewed Maturin range")
    if python.get("project", {}).get("license") != "Apache-2.0 AND BSD-2-Clause":
        errors.append("Python distribution does not declare its combined SPDX licence")
    expected_python_license_files = [
        "LICENSE-APACHE-2.0",
        "LICENSE-OPENJPH-BSD-2-CLAUSE",
        "NOTICE",
        "THIRD_PARTY.md",
        "THIRD_PARTY_DEPENDENCIES.md",
        "THIRD_PARTY_LICENSES/**/*",
    ]
    if python.get("project", {}).get("license-files") != expected_python_license_files:
        errors.append(
            "Python distribution licence-file inventory is missing or reordered"
        )
    python_root = ROOT / "crates/emuella-j2k-python"
    legacy_python_openjpeg_license = python_root / "LICENSE-OPENJPEG-BSD-2-CLAUSE"
    if legacy_python_openjpeg_license.exists():
        errors.append("Python distribution retains the obsolete OpenJPEG licence file")
    for license_file in expected_python_license_files[:5]:
        if not (python_root / license_file).is_file():
            errors.append(
                f"Python distribution licence file is missing: {license_file}"
            )
    python_dependency_licenses = python_root / "THIRD_PARTY_LICENSES"
    if not python_dependency_licenses.is_dir() or not any(
        path.is_file() for path in python_dependency_licenses.rglob("*")
    ):
        errors.append("Python runtime dependency licence inventory is empty")
    for legal_file in ("NOTICE", "THIRD_PARTY.md"):
        legal_text = (python_root / legal_file).read_text(encoding="utf-8")
        if "OpenJPEG" in legal_text:
            errors.append(
                f"Python distribution retains obsolete OpenJPEG provenance: {legal_file}"
            )
    if python.get("tool", {}).get("maturin", {}).get("module-name") != "emuella_j2k":
        errors.append("Python import module is not named emuella_j2k")

    if "EMUELLA_J2K_HT_BACKEND" not in (
        ROOT / "crates/emuella-j2k-accel/src/lib.rs"
    ).read_text(encoding="utf-8"):
        errors.append("codec environment-variable namespace is missing")

    ci_workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    source_gate = (ROOT / "scripts/check-source.sh").read_text(encoding="utf-8")
    full_gate = (ROOT / "scripts/check-full-runtime.sh").read_text(encoding="utf-8")
    ci_contract = ci_workflow + source_gate + full_gate
    if not ci_workflow.startswith("name: emuella-j2k CI\n"):
        errors.append("CI workflow display name is not branded")
    if "python3 scripts/test-public-tree-policy.py" not in ci_contract:
        errors.append("hosted CI does not test the fail-closed public-file policy")
    if "python3 scripts/test-package-legal-policy.py" not in ci_contract:
        errors.append("hosted CI does not test canonical package legal files")
    if "python3 scripts/test-layer2-decoded-pixel-canary.py" not in ci_contract:
        errors.append("hosted CI does not test the decoded-pixel Layer 2 runner")
    if "python3 scripts/test-layer2-derived-set.py" not in ci_contract:
        errors.append("hosted CI does not test the derived-set Layer 2 runner")
    if "python3 scripts/check-facade-public-api.py" not in full_gate:
        errors.append("canonical gate does not check the facade public API snapshot")
    if "python3 scripts/test-facade-public-api.py" not in full_gate:
        errors.append("canonical gate does not test the facade public API snapshot check")
    if "uses: EmbarkStudios/cargo-deny-action@v2" not in ci_workflow:
        errors.append("hosted CI does not enforce cargo-deny policy")
    if "python3 scripts/generate-binary-dependency-notices.py --check" not in ci_contract:
        errors.append("hosted CI does not verify binary dependency notices")
    if (
        "manifest-path: ./ci-verification/source/crates/emuella-j2k-codestream/fuzz/Cargo.toml"
        not in ci_workflow
    ):
        errors.append("hosted CI does not audit the fuzz dependency graph")
    if "--config ci-verification/source/crates/emuella-j2k-codestream/fuzz/deny.toml" not in ci_workflow:
        errors.append("hosted CI does not apply the fuzz-specific dependency policy")
    if (
        "cargo check \\\n  --manifest-path crates/emuella-j2k-codestream/fuzz/Cargo.toml"
        not in ci_contract
    ):
        errors.append("hosted CI does not compile the locked fuzz workspace")
    if (
        "cargo clippy \\\n  --manifest-path crates/emuella-j2k-codestream/fuzz/Cargo.toml"
        not in ci_contract
    ):
        errors.append("hosted CI does not lint the locked fuzz workspace")

    release_workflow = (ROOT / ".github/workflows/release-dry-run.yml").read_text(
        encoding="utf-8"
    )
    if not release_workflow.startswith("name: emuella-j2k release dry run\n"):
        errors.append("release workflow display name is not branded")
    if "python3 scripts/test-public-tree-policy.py" not in release_workflow:
        errors.append("release workflow does not test the public-file policy")
    if "python3 scripts/test-package-legal-policy.py" not in release_workflow:
        errors.append("release workflow does not test canonical package legal files")
    if "cargo package --workspace --locked" not in release_workflow:
        errors.append("release workflow does not perform locked workspace packaging")
    if "python3 scripts/check-package-contents.py" not in release_workflow:
        errors.append("release workflow does not inspect packaged crate contents")
    if 'python3 -m pip install --disable-pip-version-check "maturin==1.14.1"' not in (
        release_workflow
    ):
        errors.append("release workflow does not install the reviewed Maturin version")
    if "sh scripts/check-python-distributions.sh" not in release_workflow:
        errors.append("release workflow does not verify Python distributions")
    if "sh scripts/package-cli-binary.sh" not in release_workflow:
        errors.append("release workflow does not verify the prebuilt CLI distribution")
    if "python3 scripts/generate-binary-dependency-notices.py --check" not in (
        release_workflow
    ):
        errors.append("release workflow does not verify binary dependency notices")
    if "uses: actions/upload-artifact@v7" not in release_workflow:
        errors.append("release workflow does not preserve release evidence")
    if "--allow-dirty" in release_workflow or "--no-verify" in release_workflow:
        errors.append("release workflow weakens Cargo package verification")

    local_check = (ROOT / "scripts/check.sh").read_text(encoding="utf-8") + source_gate + full_gate
    if "python3 scripts/test-public-tree-policy.py" not in local_check:
        errors.append("local checks do not test the fail-closed public-file policy")
    if "python3 scripts/test-package-legal-policy.py" not in local_check:
        errors.append("local checks do not test canonical package legal files")
    if "python3 scripts/test-layer2-decoded-pixel-canary.py" not in local_check:
        errors.append("local checks do not test the decoded-pixel Layer 2 runner")
    if "python3 scripts/test-layer2-derived-set.py" not in local_check:
        errors.append("local checks do not test the derived-set Layer 2 runner")
    if (
        "--manifest-path crates/emuella-j2k-codestream/fuzz/Cargo.toml"
        not in local_check
    ):
        errors.append("local checks do not audit the fuzz dependency graph")
    if "--config crates/emuella-j2k-codestream/fuzz/deny.toml" not in local_check:
        errors.append("local checks do not apply the fuzz-specific dependency policy")
    if "python3 scripts/generate-binary-dependency-notices.py --check" not in (
        local_check
    ):
        errors.append("local checks do not verify binary dependency notices")

    for archive_auditor in (
        "scripts/check-package-contents.py",
        "scripts/check-python-distributions.py",
        "scripts/check-cli-distribution.py",
    ):
        auditor_text = (ROOT / archive_auditor).read_text(encoding="utf-8")
        if "content_policy_errors" not in auditor_text:
            errors.append(
                f"completed-archive auditor does not apply public-file policy: "
                f"{archive_auditor}"
            )

    if (ROOT / ".git").exists() and not HOSTED_CI:
        errors.append("staging tree contains .git")
    if errors:
        print("public-tree audit failed:", file=sys.stderr)
        for error in errors:
            print(f"- {error}", file=sys.stderr)
        return 1
    print(f"public-tree audit passed: {len(paths)} files")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
