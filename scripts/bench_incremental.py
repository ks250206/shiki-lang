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
        cold["module"]["miss"] == modules
        and public["module"]["miss"] == 3
        and public["module"]["hit"] == modules - 3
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
            if (
                row["module"]["reasons"]["not_queried"]["graph_hit"] != modules
                or row["adapted"]["reasons"]["not_queried"]["graph_hit"] != 1
            ):
                raise ValueError("expected a graph hit to bypass module checks")
        elif row["module"]["hit"] != modules:
            raise ValueError("expected all test modules to hit")

    # Both the call plan and the resulting positional program are reusable.
    # The entry of a passed check also has its host translations.
    lib.write_text(
        lib.read_text().replace("m0.value()", "m0.value() + offset()")
        + "fn offset(n: Int = 1) -> Int { n }\n"
    )
    run("call-plan")
    replay = run("call-plan-warm")
    if command == "check":
        complete = (
            replay["graph"]["reasons"]["hit"].get("host_replay") == 1
            and replay["module"]["reasons"]["not_queried"]["graph_hit"] == modules
        )
    else:
        complete = replay["module"]["hit"] == replay["adapted"]["hit"] == modules
    if not complete or replay["module"]["store_skipped"]:
        raise ValueError("expected complete call-plan replay")


def mixed_package(compiler, work, modules, command, legacy_run=False):
    """Fixed numerical kernels exercising the authored and rewritten programs."""
    src = work / "src"
    src.mkdir(parents=True)
    (work / "shiki.toml").write_text(
        "[package]\nname = 'kernels'\nversion = '0.1.0'\nedition = '2026'\n"
    )
    (src / "scalar.shiki").write_text(
        """module scalar
pub fn identity[T](x: T) -> T { x }
pub fn scale(x: Int, factor: Int = 2) -> Int { x * factor }
@no_alloc
pub fn square(x: Int) -> Int { x * x }
pub fn width(local s: StrView) -> Int { s.len() }
"""
    )
    (src / "traits.shiki").write_text(
        """module traits
trait Base { fn base(self: Self) -> Int }
trait Sub: Base { fn sub(self: Self) -> Int }
fn up(s: dyn Sub) -> dyn Base { s }
struct Weight { n: Int }
impl Base for Weight { fn base(self: Self) -> Int { self.n } }
pub trait Rank { fn rank(self: Self) -> Int }
fn dimensions() -> Int { 2 }
pub derive Rank for T { fn rank(self: T) -> Int { dimensions() } }
pub macro twice(x: Int) -> Int { x + x }
"""
    )
    (src / "matrix.shiki").write_text(
        """module matrix
import traits.{Rank, twice}
@derive(Rank)
struct Matrix { rows: Int }
pub fn size() -> Int { let m = Matrix { rows: 2 }; twice!(m.rank()) }
"""
    )
    leaves = [f"kernel{i}" for i in range(modules - 4)]
    for i, name in enumerate(leaves):
        (src / f"{name}.shiki").write_text(
            f"""module {name}
import scalar
fn shift(x: Int) -> Int {{ x + {i} }}
pub fn evaluate(x: Int) -> Int {{
  let copy = scalar.identity[Int]
  let y = scalar.scale(copy(shift(x)))
  scalar.square(y)
}}
@test fn positive() {{ assert evaluate(2) > 0 }}
"""
        )
    (src / "main.shiki").write_text(
        "import matrix\n"
        + "".join(f"import {name}\n" for name in leaves)
        + """fn value() -> Int { kernel0.evaluate(2) + matrix.size() }
fn main() effects { Console } { println(value()) }
@test fn selected() { assert value() > 0 }
@test fn other() { assert false }
"""
    )
    args = [command, "."]
    if command == "test":
        args.extend(["--filter", "selected"])
    if command == "run":
        args.extend(["--target", "native"])
    env = dict(
        os.environ,
        SHIKI_CACHE_DIR=str(work / "cache"),
        SHIKI_TEST_CACHE=str(work / "tests-cache"),
        SHIKI_CACHE_TRACE="1",
    )
    for name in ["SHIKI_NO_CACHE", "SHIKI_STAGE2_HANDOFF", "SHIKI_PIPELINE"]:
        env.pop(name, None)
    flags = [] if command == "run" and legacy_run else ["--cache-report=json"]
    leaf = src / "kernel0.shiki"
    for phase in ("cold", "unchanged", "body", "public"):
        if phase == "body":
            leaf.write_text(leaf.read_text().replace("x + 0", "x + 10"))
        if phase == "public":
            leaf.write_text(leaf.read_text() + "pub fn rank() -> Int { 1 }\n")
        start = time.monotonic()
        result = subprocess.run(
            [compiler, *args, *flags], env=env, cwd=work, capture_output=True, text=True
        )
        seconds = time.monotonic() - start
        log = result.stderr
        expected = "580" if phase in ("body", "public") else "20"
        if (
            result.returncode
            or command == "test" and "1 test(s) passed" not in log
            or command == "run" and result.stdout.strip() != expected
        ):
            raise RuntimeError(f"{args} {phase}: {result.stdout}\n{log}")
        reports = [
            json.loads(line)["cacheReport"]
            for line in log.splitlines()
            if line.startswith('{"cacheReport":')
        ]
        if len(reports) != len(flags):
            raise ValueError(log)
        row = reports[0] if reports else None
        total = log.count("shiki cache hit imports ") + log.count("shiki cache miss imports ")
        print(
            json.dumps(
                dict(
                    command=args,
                    phase=phase,
                    seconds=seconds,
                    graphHit="shiki cache hit graph " in log,
                    moduleHits=log.count("shiki cache hit module "),
                    moduleMisses=log.count("shiki cache miss module "),
                    modules=total,
                    cacheReport=row,
                    stdout=result.stdout.strip(),
                )
            ),
            flush=True,
        )
        # Check and test include a directory root. Only the edited kernel,
        # main and this root depend on a new declaration in kernel0.
        if total != modules + int(command != "run"):
            raise ValueError(f"unexpected module count: {total}")
        if legacy_run:
            continue
        if phase == "unchanged" and command != "test":
            if (
                row["module"]["reasons"]["not_queried"]["graph_hit"] != total
                or row["adapted"]["reasons"]["not_queried"]["graph_hit"] != 1
            ):
                raise ValueError("expected a graph hit")
            continue
        misses = dict(cold=total, unchanged=0, body=1, public=total - modules + 2)[phase]
        for stage, passes in [("module", 1), ("adapted", 2)]:
            counts = row[stage]
            if (
                counts["hit"] != passes * (total - misses)
                or counts["miss"] != passes * misses
                or counts["store_skipped"]
                or counts["restore_failed"]
            ):
                raise ValueError(f"{command} {phase} {stage}: {counts}")



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage2", type=Path)
    parser.add_argument("--compiler-host", type=Path, help="also measure self-builds")
    parser.add_argument(
        "--report-modules", type=int, metavar="N",
        help="only measure check and one filtered test in an N-module package",
    )
    parser.add_argument(
        "--mixed-modules", type=int, metavar="N",
        help="measure check, filtered test and native run on N mixed modules",
    )
    parser.add_argument(
        "--legacy-run", action="store_true",
        help="measure older compilers without reuse assertions or run reports",
    )
    args = parser.parse_args()
    compiler = args.stage2.resolve(strict=True)
    raise_stack_limit()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        if args.mixed_modules is not None:
            if args.mixed_modules < 5:
                parser.error("--mixed-modules must be at least 5")
            for command in ("check", "test", "run"):
                mixed_package(compiler, root / command, args.mixed_modules, command, args.legacy_run)
            return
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
