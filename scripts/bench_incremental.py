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


def report_package(compiler, work, modules, command):
    """One synthetic directory root, lib and N-2 leaf modules, in a private cache."""
    src = work / "src"
    src.mkdir(parents=True)
    (work / "shiki.toml").write_text(
        "[package]\nname = 'incremental'\nversion = '0.1.0'\nedition = '2026'\n"
    )
    leaves = [f"m{i}" for i in range(modules - 2)]
    for name in leaves:
        (src / f"{name}.shiki").write_text(
            f"module {name}\npub fn value() -> Int {{ 1 }}\n"
        )
    # A second, failing test ensures the single-test filter took effect.
    lib = src / "lib.shiki"
    lib.write_text(
        "module lib\n"
        + "".join(f"import {name}\n" for name in leaves)
        + "@test fn selected() { assert m0.value() > 0 }\n"
        + "@test fn other() { assert false }\n"
    )
    args = [command, "."]
    if command == "test":
        args.extend(["--filter", "selected"])
    cache = work / "cache"
    env = dict(
        os.environ, SHIKI_CACHE_DIR=str(cache), SHIKI_TEST_CACHE=str(work / "tests-cache")
    )
    for name in ["SHIKI_NO_CACHE", "SHIKI_STAGE2_HANDOFF", "SHIKI_CACHE_TRACE"]:
        env.pop(name, None)

    def run(phase, *flags):
        start = time.monotonic()
        result = subprocess.run(
            [compiler, *args, "--cache-report=json", *flags],
            env=env,
            cwd=work,
            capture_output=True,
            text=True,
        )
        seconds = time.monotonic() - start
        if result.returncode or (
            command == "test" and "1 test(s) passed" not in result.stderr
        ):
            raise RuntimeError(result.stderr)
        reports = [
            json.loads(line)["cacheReport"]
            for line in result.stderr.splitlines()
            if line.startswith('{"cacheReport":')
        ]
        if len(reports) != 1:
            raise ValueError(result.stderr)
        row = reports[0]
        print(
            json.dumps(dict(command=args, phase=phase, seconds=seconds, cacheReport=row)),
            flush=True,
        )
        return row

    cold = run("cold")
    warm = run("warm")
    leaf = src / "m0.shiki"
    leaf.write_text(leaf.read_text().replace("{ 1 }", "{ 2 }"))
    body = run("body")
    leaf.write_text(leaf.read_text() + "pub const ADDED: Int = 1\n")
    public = run("public")
    disabled = run("disabled", "--no-cache")
    for entry in (cache / "stage2-v1").iterdir():
        entry.write_bytes(b"torn")
    corrupt = run("corrupt")
    recovered = run("recovered")
    if not (
        cold["module"]["miss"] == public["module"]["miss"] == modules
        and warm["import"]["hit"] == recovered["import"]["hit"] == modules
        and body["module"]["hit"] == modules - 1
        and body["module"]["miss"] == 1
        and disabled["module"]["not_queried"] == modules
        and corrupt["module"]["restore_failed"] == modules
        and corrupt["import"]["restore_failed"] == modules
    ):
        raise ValueError("unexpected incremental report counts")
    for row in (warm, recovered):
        if command == "check":
            if row["module"]["reasons"]["not_queried"]["graph_hit"] != modules:
                raise ValueError("expected a graph hit to bypass module checks")
        elif row["module"]["hit"] != modules:
            raise ValueError("expected all test modules to hit")

    # Host translation needs replay even on an exact graph hit. The omitted
    # argument keeps the caller's table out of the cache on each pass.
    lib.write_text(
        lib.read_text().replace("m0.value()", "m0.value() + offset()")
        + "fn offset(n: Int = 1) -> Int { n }\n"
    )
    run("call-plan")
    replay = run("call-plan-warm")
    if (
        replay["module"]["hit"] != modules - 1
        or replay["module"]["reasons"]["store_skipped"]["call_plans"] != 1
    ):
        raise ValueError("expected one module with a call plan")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage2", type=Path)
    parser.add_argument("--compiler-host", type=Path, help="also measure self-builds")
    parser.add_argument(
        "--report-modules", type=int, metavar="N",
        help="only measure check and one filtered test in an N-module package",
    )
    args = parser.parse_args()
    compiler = args.stage2.resolve(strict=True)
    raise_stack_limit()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        if args.report_modules is not None:
            if args.report_modules < 3:
                parser.error("--report-modules must be at least 3")
            for command in ("check", "test"):
                report_package(compiler, root / command, args.report_modules, command)
            return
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
