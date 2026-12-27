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


def windows_linker(linker, driver, env):
    # Git's link.exe creates hard links. Clang may also report a bare name.
    if linker.is_file() and "Git" not in str(linker):
        return linker
    vswhere = r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
    try:
        paths = subprocess.check_output(
            [vswhere, "-latest", "-products", "*", "-find",
             r"VC\Tools\MSVC\*\bin\Hostx64\x64\link.exe"],
            text=True, env=env,
        ).splitlines()
    except (OSError, subprocess.CalledProcessError):
        paths = []
    for path in map(Path, paths):
        if path.is_file():
            return path
    fallback = driver.with_name("lld-link.exe")
    return fallback if fallback.is_file() else None


def capture(args, run_build=subprocess.run):
    root = args.directory
    root.mkdir()
    driver = Path(shutil.which(args.cc) or args.cc).absolute()
    compiler = args.compiler.absolute()
    output = root / args.name
    if output.parent != root or output.name in ("artifacts", "manifest.json", ".."):
        raise ValueError("expected a plain executable filename")
    # Probe the toolchain separately. The build itself inherits all noise.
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
    profile = []
    if args.compiler_host:
        host = args.compiler_host.resolve(strict=True)
        profile = ["--profile", "compiler-bootstrap", "--compiler-host", host]
        library = host.with_suffix("") if host.name.endswith(".dll.lib") else host
        shutil.copyfile(library, root / library.name)
    start = time.monotonic()
    run_build(
        [
            compiler,
            "build",
            args.entry.absolute(),
            *profile,
            "--cc",
            driver,
            "--save-temps",
            root / "artifacts",
            "-o",
            output,
        ],
        check=True,
    )
    files = root / "artifacts"
    seconds = round(time.monotonic() - start, 4)
    bridge = files / "bridge.sha256"
    if args.compiler_host:
        # On Windows the linker consumes the import library, the compiler loads the DLL.
        bridge.write_text(digest(library.read_bytes()))
    elif not bridge.exists():
        # Native stages load the bridge shipped beside the compiler.
        name = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll"}.get(
            sys.platform, "libshiki_compiler.so"
        )
        bridge.write_text(digest(compiler.resolve().with_name(name).read_bytes()))
    version = subprocess.check_output([driver, "--version"], text=True, env=env)
    # Record the default linker reported by the selected C driver.
    tool = "link.exe" if sys.platform == "win32" else "ld"
    reported = subprocess.check_output(
        [driver, "-print-prog-name=" + tool], text=True, env=env
    ).strip()
    linker = Path(shutil.which(reported) or reported)
    if sys.platform == "win32":
        linker = windows_linker(linker, driver, env)
    sdk = None
    if sys.platform == "darwin":
        def xcrun(*args):
            return subprocess.check_output(["xcrun", *args], env=env, text=True).strip()

        sdk = xcrun("--show-sdk-version")
        if driver.parent == Path("/usr/bin"):
            driver = Path(xcrun("--find", driver.name))
        if linker == Path("/usr/bin/ld"):
            linker = Path(xcrun("--find", "ld"))
    request = json.loads((files / "core.json").read_bytes())
    manifest = {
        "output": output.name,
        "coreInstances": len(request["core"]["functions"]),
        "seconds": seconds,
        "producer": {"compiler_sha256": digest(compiler.read_bytes())},
        "toolchain": {
            "sdk_version": sdk,
            "bridge_sha256": bridge.read_text(),
            "optimization": request["optimization"],
            "profile": request["profile"],
            "host_abi": request["host_abi"],
            "prelude_sha256": next(
                (digest(text.encode()) for path, text in request["sources"] if path == "<prelude>"),
                None,
            ),
            # The binary host leaves this marker only on explicit capture.
            "bridge": "SHKC-1" if (files / "capture").is_file() else "shiki_emit_v1",
            "abi": request["abi"],
            "runtime_sha256": digest((files / "runtime.c").read_bytes()),
            "target": (files / "target").read_text(),
            "driver_sha256": digest(driver.read_bytes()),
            "driver_version": version,
            "linker_sha256": digest(linker.read_bytes()) if linker is not None else None,
            "cargo_lock_sha256": digest(
                (Path(__file__).resolve().parents[1] / "Cargo.lock").read_bytes()
            ),
        },
    }
    if args.compiler_host:
        manifest["toolchain"]["compiler_host_sha256"] = digest(
            (files / "compiler_host.c").read_bytes()
        )
        if host != library:
            manifest["toolchain"]["import_library_sha256"] = digest(host.read_bytes())
    (root / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


def context(data, offset):
    return {
        "line": data.count(b"\n", 0, offset) + 1,
        "byte": data[offset] if offset < len(data) else "EOF",
        "hex": data[max(0, offset - 8) : offset + 9].hex(),
    }


def compare(roots, ignore_producer=False):
    manifests = [json.loads((root / "manifest.json").read_text()) for root in roots]
    for meta in manifests:
        if Path(meta["output"]).name != meta["output"] or meta["output"] in ("", ".."):
            raise ValueError("invalid executable filename in manifest")
    report = {"ok": False, "artifacts": {}, "builds": manifests}
    if manifests[0]["toolchain"] != manifests[1]["toolchain"]:
        return dict(report, stage="toolchain")
    for stage, name in (
        ("ir", "core.txt"),
        ("ir", "core.json"),
        ("object", "program.o"),
        ("runtime-object", "runtime.o"),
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
    if not ignore_producer and manifests[0]["producer"] != manifests[1]["producer"]:
        return dict(report, stage="producer")
    return dict(report, ok=True)


def raise_stack_limit():
    """Give child compilers more main-thread stack where the hard limit permits."""
    if os.name != "posix":
        return
    import resource

    try:
        soft, hard = resource.getrlimit(resource.RLIMIT_STACK)
        if soft == resource.RLIM_INFINITY:
            return
        target = 64 * 1024 * 1024
        if hard != resource.RLIM_INFINITY:
            target = min(target, hard)
        if soft < target:
            resource.setrlimit(resource.RLIMIT_STACK, (target, hard))
    except (ValueError, OSError):
        pass


def main():
    raise_stack_limit()
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    build = commands.add_parser("capture")
    build.add_argument("compiler", type=Path)
    build.add_argument("--compiler-host", type=Path)
    build.add_argument("entry", type=Path)
    build.add_argument("directory", type=Path)
    build.add_argument("--name", default="app.exe")
    build.add_argument("--cc", default="clang" if sys.platform == "win32" else "cc")
    diff = commands.add_parser("compare")
    diff.add_argument("roots", nargs=2, type=Path)
    diff.add_argument("--ignore-producer", action="store_true")
    args = parser.parse_args()
    result = compare(args.roots, args.ignore_producer) if hasattr(args, "roots") else capture(args)
    print(json.dumps(result, indent=2))
    return int(result.get("ok") is False)


if __name__ == "__main__":
    sys.exit(main())
