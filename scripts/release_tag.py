"""Validate release version tags and assemble all-or-nothing 4-target release assets."""

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
import tomllib
import zipfile
from pathlib import Path

from update_readme import check_versions

ROOT = Path(__file__).resolve().parents[1]
RELEASE_TAG_RE = re.compile(r"^v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))$")
COMMIT_SHA_RE = re.compile(r"^[0-9a-f]{40}$")
RELEASE_TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)
VSIX_NAME = "shiki-lang.vsix"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def workspace_version(base=ROOT):
    cargo = tomllib.loads((base / "Cargo.toml").read_text(encoding="utf-8"))
    version = cargo["workspace"]["package"]["version"]
    caps = json.loads((base / "capabilities.json").read_text(encoding="utf-8"))
    require(
        caps.get("version") == version,
        f"capabilities.json version {caps.get('version')!r} != Cargo.toml {version!r}",
    )
    return version


def validate_tag_ref(ref, base=ROOT, *, verify_labels=True):
    require(isinstance(ref, str) and bool(ref.strip()), "empty git ref")
    ref = ref.strip()
    if ref.startswith("refs/"):
        require(
            ref.startswith("refs/tags/"),
            f"release ref must be a tag under refs/tags/, got {ref!r}",
        )
        tag = ref.removeprefix("refs/tags/")
    else:
        tag = ref

    match = RELEASE_TAG_RE.fullmatch(tag)
    require(
        match is not None,
        f"invalid release tag {tag!r}: expected vX.Y.Z without prerelease/dev suffix",
    )
    tag_version = match.group(1)
    expected_version = workspace_version(base)
    require(
        tag_version == expected_version,
        f"release tag {tag!r} does not match workspace version {expected_version!r}",
    )
    if verify_labels:
        check_versions(base)
    return tag, expected_version


def resolve_release_context(ref, event, base=ROOT, *, verify_labels=True):
    if event == "push":
        tag, version = validate_tag_ref(ref, base, verify_labels=verify_labels)
        return {"tag": tag, "version": version, "should_publish": "true"}
    if event == "workflow_dispatch":
        version = workspace_version(base)
        if verify_labels:
            check_versions(base)
        return {"tag": f"v{version}", "version": version, "should_publish": "false"}
    raise ValueError(f"unsupported release event {event!r}")


def validate_vsix_version(vsix_path, expected_version):
    vsix_path = Path(vsix_path)
    require(vsix_path.is_file() and vsix_path.stat().st_size > 0, f"missing VSIX artifact: {vsix_path}")
    try:
        with zipfile.ZipFile(vsix_path, "r") as archive:
            try:
                raw = archive.read("extension/package.json")
            except KeyError as exc:
                raise ValueError(f"{vsix_path}: missing extension/package.json inside VSIX") from exc
    except zipfile.BadZipFile as exc:
        raise ValueError(f"{vsix_path}: invalid VSIX zip archive") from exc
    try:
        manifest = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"{vsix_path}: invalid extension/package.json JSON") from exc
    actual = manifest.get("version")
    require(
        actual == expected_version,
        f"{vsix_path}: extension/package.json version mismatch {actual!r} != {expected_version!r}",
    )
    return actual


def stage_release_assets(candidates_dir, vsix_path, output_dir, version, revision):
    candidates_dir = Path(candidates_dir)
    vsix_path = Path(vsix_path)
    output_dir = Path(output_dir)
    require(
        isinstance(revision, str) and COMMIT_SHA_RE.fullmatch(revision) is not None,
        f"expected 40-char lowercase hex commit SHA, got {revision!r}",
    )
    validate_vsix_version(vsix_path, version)

    output_dir.mkdir(parents=True, exist_ok=True)
    checksums = {}
    staged_targets = []

    for target in RELEASE_TARGETS:
        stem = f"shiki-{version}-{target}"
        zip_path = candidates_dir / f"{stem}.zip"
        sha_path = candidates_dir / f"{stem}.zip.sha256"
        meta_path = candidates_dir / f"{stem}.json"
        for path in (zip_path, sha_path, meta_path):
            require(path.is_file() and path.stat().st_size > 0, f"missing release artifact for {target}: {path}")

        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        require(meta.get("status") == "passed", f"{target}: status is {meta.get('status')!r}")
        require(meta.get("version") == version, f"{target}: version mismatch {meta.get('version')!r} != {version!r}")
        require(meta.get("target") == target, f"{target}: target mismatch {meta.get('target')!r}")
        require(meta.get("revision") == revision, f"{target}: revision mismatch {meta.get('revision')!r} != {revision!r}")
        require(meta.get("file") == zip_path.name, f"{target}: unexpected filename {meta.get('file')!r}")

        actual_sha = sha256_file(zip_path)
        require(meta.get("sha256") == actual_sha, f"{target}: metadata SHA-256 mismatch")
        expected_sha_line = f"{actual_sha}  {zip_path.name}\n"
        require(
            sha_path.read_text(encoding="utf-8") == expected_sha_line,
            f"{target}: .zip.sha256 file mismatch",
        )

        shutil.copy2(zip_path, output_dir / zip_path.name)
        shutil.copy2(sha_path, output_dir / sha_path.name)
        checksums[zip_path.name] = actual_sha
        staged_targets.append(target)

    dest_vsix = output_dir / VSIX_NAME
    shutil.copy2(vsix_path, dest_vsix)
    checksums[VSIX_NAME] = sha256_file(dest_vsix)

    sums_lines = [f"{checksums[name]}  {name}\n" for name in sorted(checksums)]
    (output_dir / "SHA256SUMS.txt").write_text("".join(sums_lines), encoding="utf-8")

    return {
        "version": version,
        "revision": revision,
        "targets": staged_targets,
        "checksums": checksums,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    check_cmd = sub.add_parser("check", help="validate release ref/tag against workspace version")
    check_cmd.add_argument("--ref", required=True)
    check_cmd.add_argument("--event", required=True)
    check_cmd.add_argument("--github-output", type=Path)

    stage_cmd = sub.add_parser("stage", help="verify and stage all 4 target archives + VSIX + SHA256SUMS.txt")
    stage_cmd.add_argument("--candidates-dir", type=Path, required=True)
    stage_cmd.add_argument("--vsix", type=Path, required=True)
    stage_cmd.add_argument("--output-dir", type=Path, required=True)
    stage_cmd.add_argument("--version", required=True)
    stage_cmd.add_argument("--revision", required=True)

    args = parser.parse_args(argv)
    if args.command == "check":
        ctx = resolve_release_context(args.ref, args.event)
        if args.github_output:
            with args.github_output.open("a", encoding="utf-8") as handle:
                for key, value in ctx.items():
                    handle.write(f"{key}={value}\n")
        print(json.dumps(ctx, sort_keys=True))
        return 0
    if args.command == "stage":
        summary = stage_release_assets(
            args.candidates_dir,
            args.vsix,
            args.output_dir,
            args.version,
            args.revision,
        )
        print(json.dumps(summary, indent=2, sort_keys=True))
        return 0
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main())
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)
