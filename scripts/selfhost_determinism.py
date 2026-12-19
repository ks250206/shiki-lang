"""Capture or compare native Stage 1 builds. See ADR 0301."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path


def digest(data):
    return hashlib.sha256(data).hexdigest()


def capture(args):
    root = args.directory
    root.mkdir()
    driver = Path(shutil.which(args.cc) or args.cc).absolute()
    compiler = args.compiler.absolute()
    output = root / args.name
    if output.parent != root or output.name in ("artifacts", "manifest.json", ".."):
        raise ValueError("expected a plain executable filename")
    # Exclude ambient Shiki optimization switches and driver overrides.
    keys = {
        "PATH",
        "TEMP",
        "TMP",
        "TMPDIR",
        "SYSTEMROOT",
        "WINDIR",
        "PATHEXT",
        "INCLUDE",
        "LIB",
        "LIBPATH",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMDATA",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "COMSPEC",
    }
    env = {k: v for k, v in os.environ.items() if k.upper() in keys}
    env.update(LC_ALL="C", TZ="UTC")
    start = time.monotonic()
    subprocess.run(
        [
            compiler,
            "build",
            args.entry.absolute(),
            "--cc",
            driver,
            "--save-temps",
            root / "artifacts",
            "-o",
            output,
        ],
        check=True,
        env=env,
    )
    files = root / "artifacts"
    seconds = round(time.monotonic() - start, 4)
    version = subprocess.check_output([driver, "--version"], text=True, env=env)
    # Record the default linker reported by the selected C driver.
    tool = "link.exe" if sys.platform == "win32" else "ld"
    reported = subprocess.check_output(
        [driver, "-print-prog-name=" + tool], text=True, env=env
    ).strip()
    linker = Path(shutil.which(reported) or reported)
    manifest = {
        "output": output.name,
        "seconds": seconds,
        "inputs": {
            "compiler_sha256": digest(compiler.read_bytes()),
            "bridge": "shiki_emit_v1",
            "abi": json.loads((files / "core.json").read_bytes())["abi"],
            "runtime_sha256": digest((files / "runtime.c").read_bytes()),
            "target": (files / "target").read_text(),
            "driver_sha256": digest(driver.read_bytes()),
            "driver_version": version,
            "linker_sha256": digest(linker.read_bytes()) if linker.is_file() else None,
            "cargo_lock_sha256": digest(
                (Path(__file__).resolve().parents[1] / "Cargo.lock").read_bytes()
            ),
        },
    }
    (root / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


def context(data, offset):
    return {
        "line": data.count(b"\n", 0, offset) + 1,
        "byte": data[offset] if offset < len(data) else "EOF",
        "hex": data[max(0, offset - 8) : offset + 9].hex(),
    }


def compare(roots):
    manifests = [json.loads((root / "manifest.json").read_text()) for root in roots]
    for meta in manifests:
        if Path(meta["output"]).name != meta["output"] or meta["output"] in ("", ".."):
            raise ValueError("invalid executable filename in manifest")
    report = {"ok": False, "artifacts": {}, "builds": manifests}
    for stage, name in (
        ("ir", "core.txt"),
        ("ir", "core.json"),
        ("object", "program.o"),
        ("link", "executable"),
    ):
        a, b = [
            (
                root / meta["output"] if stage == "link" else root / "artifacts" / name
            ).read_bytes()
            for root, meta in zip(roots, manifests)
        ]
        report["artifacts"][name] = [
            {"bytes": len(x), "sha256": digest(x)} for x in (a, b)
        ]
        if a != b:
            offset = next(
                (i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b))
            )
            return dict(
                report,
                stage=stage,
                file=name,
                offset=offset,
                left=context(a, offset),
                right=context(b, offset),
            )
    if manifests[0]["inputs"] != manifests[1]["inputs"]:
        return dict(report, stage="inputs")
    return dict(report, ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    build = commands.add_parser("capture")
    build.add_argument("compiler", type=Path)
    build.add_argument("entry", type=Path)
    build.add_argument("directory", type=Path)
    build.add_argument("--name", default="app.exe")
    build.add_argument("--cc", default="clang" if sys.platform == "win32" else "cc")
    diff = commands.add_parser("compare")
    diff.add_argument("roots", nargs=2, type=Path)
    args = parser.parse_args()
    result = compare(args.roots) if hasattr(args, "roots") else capture(args)
    print(json.dumps(result, indent=2))
    return int(result.get("ok") is False)


if __name__ == "__main__":
    sys.exit(main())
