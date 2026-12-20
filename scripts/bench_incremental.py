"""ADR 0334. Measure fresh Stage 2 processes against private copies of the inputs."""

import argparse
import json
import os
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from selfhost_determinism import digest, raise_stack_limit

ROOT = Path(__file__).resolve().parents[1]


def measure(compiler, work, args, output, leaf, old, new, repeats):
    env = dict(os.environ, SHIKI_CACHE_DIR=str(work / "cache"), SHIKI_CACHE_TRACE="1")
    env.pop("SHIKI_NO_CACHE", None)
    env.pop("SHIKI_STAGE2_HANDOFF", None)
    original = leaf.read_bytes()
    if old not in original:
        raise ValueError(f"missing edit site in {leaf}")
    if output:
        args = [*args, "-o", output]

    def run(label, cold=False):
        flags = ["--no-cache"] if cold else []
        if output:
            (work / output).unlink(missing_ok=True)
        start = time.monotonic()
        result = subprocess.run(
            [compiler, *args, *flags],
            env=env,
            cwd=work,
            capture_output=True,
            check=False,
        )
        seconds = time.monotonic() - start
        log = result.stderr.decode()
        if result.returncode:
            raise RuntimeError(log)
        data = (work / output).read_bytes() if output else result.stdout
        hits = log.count("shiki cache hit module ")
        misses = log.count("shiki cache miss module ")
        graph = "shiki cache hit graph " in log
        print(
            json.dumps(
                {
                    "command": list(map(str, args)),
                    "phase": label,
                    "seconds": seconds,
                    "moduleHits": hits,
                    "moduleMisses": misses,
                    "graphHit": graph,
                    "sha256": digest(data) if output else None,
                    "stdout": result.stdout.decode().strip(),
                }
            ),
            flush=True,
        )
        if label in ("warm", "revert") and not graph:
            raise ValueError("expected a graph hit")
        if label == "edit" and (not hits or misses != 1):
            raise ValueError("expected just the edited module to miss")
        return digest(data), seconds

    baseline, _ = run("cold", True)
    if run("fill")[0] != baseline:
        raise ValueError("cache fill changed the result")
    warm = [run("warm") for _ in range(repeats)]
    if any(value != baseline for value, _ in warm):
        raise ValueError("warm result differs from cold")
    print(json.dumps({"warmMedianSeconds": statistics.median(t for _, t in warm)}))
    leaf.write_bytes(original.replace(old, new, 1))
    edited, _ = run("edit")
    if output and edited != run("edit-cold", True)[0]:
        raise ValueError("edited output differs from cold")
    if args[0] == "run" and edited == baseline:
        raise ValueError("editing square did not change program output")
    leaf.write_bytes(original)
    if run("revert")[0] != baseline:
        raise ValueError("reverting the edit did not restore the result")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage2", type=Path)
    parser.add_argument("--compiler-host", type=Path, help="also measure self-builds")
    args = parser.parse_args()
    compiler = args.stage2.resolve(strict=True)
    raise_stack_limit()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        shutil.copytree(ROOT / "examples/modules", root / "modules")
        for command, target, out in [
            ("check", None, None),
            ("run", "native", None),
            ("build", "native", "app.exe" if os.name == "nt" else "app"),
            ("build", "wasm", "app.wasm"),
            ("build", "js", "app.mjs"),
        ]:
            flags = ["--target", target] if target else []
            measure(
                compiler,
                root,
                [command, "modules/main.shiki", *flags],
                out,
                root / "modules/math/geometry.shiki",
                b"n * n",
                b"n * n + 1",
                3,
            )
        if args.compiler_host:
            for command in ("check", "build"):
                work = root / command
                shutil.copytree(ROOT / "compiler", work / "compiler")
                flags = [command, "compiler/main.shiki"]
                out = None
                if command == "build":
                    out = "stage3.exe" if os.name == "nt" else "stage3"
                    flags.extend(
                        [
                            "--profile",
                            "compiler-bootstrap",
                            "--compiler-host",
                            args.compiler_host.resolve(strict=True),
                        ]
                    )
                measure(
                    compiler,
                    work,
                    flags,
                    out,
                    work / "compiler/suggest.shiki",
                    b"  let width =",
                    b"  // Body-only edit\n  let width =",
                    1,
                )


if __name__ == "__main__":
    main()
