"""ADR 0302: bootstrap the trusted workspace and verify its native fixed point."""

import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from native_measure import metadata, observed, summary
from selfhost_determinism import capture, compare, digest, raise_stack_limit

ROOT = Path(__file__).resolve().parents[1]
ENTRY = ROOT / "compiler/main.shiki"
PROGRAMS = {
    "values": (
        """fn main() effects { Console } {
  let a = [3, 1, 2].sort_by_key(fn(x: Int) { x })
  let m: Map[String, Int] = Map.new()
  let n = m.insert("foo", a[0]).get("foo").unwrap()
  println(n + 65)
  println("ab" + "cd")
}""",
        "66\nabcd\n",
    ),
    "dispatch": (
        """trait Val { fn val(self: Self) -> Int }
struct V { x: Int }
impl Val for V { fn val(self: Self) -> Int { self.x } }
fn get(v: dyn Val) -> Int { v.val() }
fn id[T](x: T) -> T { x }
enum E { A(Int), B }
fn main() effects { Console } {
  let add = fn(x: Int) { x + 1 }
  let v = V { x: add(id(41)) }
  println(match E.A(get(v)) { E.A(n) if n > 0 => n, _ => 0 })
}""",
        "42\n",
    ),
    "cleanup": (
        """fn work() -> Result[Int, String] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  let r: Result[Int, String] = Err("bad")
  let x = r?
  Ok(x)
}
fn main() effects { Console } { let r = work() }""",
        "2\n1\n",
    ),
    "modules": (None, "25\n"),
    "SHK-R002": ("fn main() { let x = 1 / 0 }", ""),
    "SHK-R003": ("fn main() { assert false }", ""),
    "SHK-R004": (
        "struct A { n: Int, invariant n > 0 }\nfn f(n: Int) -> A { A { n } }\nfn main() { let x = f(0) }",
        "",
    ),
    "SHK-R007": ("fn main() { let a = [1, 2]\n let x = a[2] }", ""),
}
NEGATIVE = {
    "SHK-T001": "fn main() { let a: Int = true }",
    "SHK-E001": "fn main() { println(1) }",
    "SHK-I003": "import a\nfn main() {}",
}
EMIT = {"emit-js": ["case.shiki", "out.mjs", "0"], "emit-wasmgc": [], "emit-wasi": []}
STAGE2_ARTIFACTS = ("core.json", "target", "program.o", "runtime.c", "compiler_host.c")
STAGE_ROOTS = {2: "s2", 3: "independent-longer-stage3"}


def require(condition, detail):
    if not condition:
        raise ValueError(str(detail))


def case(name, compiler, cwd, rust):
    def run(*args, data=b"", fail=False):
        p = subprocess.run(args, cwd=cwd, input=data, capture_output=True, check=False)
        require(
            (p.returncode > 0 if fail else p.returncode == 0),
            (args, p.returncode, p.stdout[:300], p.stderr[:800]),
        )
        return p

    src = cwd / "case.shiki"
    if name in PROGRAMS:
        source, output = PROGRAMS[name]
        if source is None:
            shutil.copytree(ROOT / "examples/modules", cwd, dirs_exist_ok=True)
            src = cwd / "main.shiki"
        else:
            src.write_text(source)
        flags = ["--target", "native", "--pipeline", "core"] if rust else ["--target", "native"]
        trap = name.startswith("SHK-")
        if rust and name == "values":
            p = run(compiler, "run", src.name)
        else:
            run(compiler, "build", src.name, *flags, "-o", "app.exe")
            p = run(cwd / "app.exe", "--format=json", fail=trap)
        require(p.stdout == output.encode(), p.stdout)
        if trap:
            d = json.loads(p.stderr)
            require(
                d["code"] == name and d["span"]["endByte"] > d["span"]["startByte"], d
            )
            return [p.returncode, output, name, d["span"]]
        require(not p.stderr, p.stderr)
        return [0, output]
    if name in NEGATIVE:
        src.write_text(NEGATIVE[name])
        (cwd / "a.shiki").write_text("module a\nimport a\n")
        p = run(compiler, "check", src.name, fail=True)
        require(re.findall(rb"SHK-[A-Z]\d+", p.stderr)[:1] == [name.encode()], p.stderr)
        return [p.returncode, name]
    if name == "test":
        src.write_text("@test fn good() { assert true }\n")
        d = json.loads(run(compiler, "test", src.name, "--format=json").stdout)
        require(d["passed"] == 1 and len(d["tests"]) == 1, d)
        del d["tests"][0]["durationMs"]
        return [0, d]
    src.write_text("fn main() {}\n")
    if name == "fmt":
        p = run(compiler, "fmt", "--check", src.name)
        return [0, p.stdout.decode(), p.stderr.decode()]
    if name == "emit-wasmgc":
        src.write_text(
            "fn main() effects { Console } { println('A'.to_int()); println(1.5 + 2.0) }"
        )
    # Stage 0 interprets the same emission entry points.
    prefix = ["run", ENTRY, "--stdin", "--"] if rust else []
    out = run(compiler, *prefix, name, *EMIT[name], data=src.read_bytes()).stdout
    marker = {"emit-js": b"\0\n", "emit-wasmgc": b"0061736d", "emit-wasi": b"0061736d"}
    require(marker[name] in out, out[:200])
    if name == "emit-wasmgc":
        host = ROOT / "crates/shiki-cli/src/backend/wasmgc/host.mjs"
        runner = f"""
            import {{ run }} from {json.dumps(host.as_uri())}
            import {{ readFileSync }} from "node:fs"
            const result = await run(readFileSync(0), {{
                jsStringBuiltins: "off",
                stdout: s => process.stdout.write(s),
                stderr: s => process.stderr.write(s)
            }})
            if (!result.ok) process.exit(1)
        """
        p = run(
            "node",
            "--input-type=module",
            "-e",
            runner,
            data=bytes.fromhex(out.decode()),
        )
        require(p.stdout == b"65\n3.5\n" and not p.stderr, (p.stdout, p.stderr))
    return [0, digest(out)]


def suite(compiler, cwd, reference=None):
    cases = {}
    errors = {}
    cwd.mkdir()
    for name in [*PROGRAMS, *NEGATIVE, "fmt", "test", *EMIT]:
        try:
            result = case(name, compiler, cwd, reference is None)
            key = digest(json.dumps(result, sort_keys=True).encode())
            if reference is not None:
                require(
                    reference.get(name) == key, (name, result, "differs from Stage 0")
                )
            cases[name] = key
        except (
            OSError,
            ValueError,
            LookupError,
            TypeError,
            subprocess.SubprocessError,
        ) as exc:
            errors[name] = str(exc)
            print(compiler, name, exc, file=sys.stderr)
    return {
        "passed": len(cases),
        "failed": len(errors),
        "cases": cases,
        "errors": errors,
    }


def parity(left, right):
    result = compare([left, right], ignore_producer=True)
    diff = None
    if not result["ok"]:
        if result["stage"] == "toolchain":
            a, b = [m["toolchain"] for m in result["builds"]]
            diff = {
                "stage": "toolchain",
                "artifact": "manifest.json",
                "context": {
                    k: [a.get(k), b.get(k)]
                    for k in a.keys() | b.keys()
                    if a.get(k) != b.get(k)
                },
            }
        else:

            def byte(side):
                value = result[side]["byte"]
                return "EOF" if value == "EOF" else f"{value:02x}"

            diff = {
                "stage": result["stage"],
                "artifact": result["file"],
                "offset": result["offset"],
                "stage2Hex": byte("left"),
                "stage3Hex": byte("right"),
                "context": [result["left"], result["right"]],
            }
    return {
        "stage2EqualsStage3": result["ok"],
        "firstDifference": diff,
        "artifacts": {
            name.replace(".", "_"): pair for name, pair in result["artifacts"].items()
        },
    }


def info(file):
    data = file.read_bytes()
    return {"bytes": len(data), "sha256": digest(data)}


def compiler_sources():
    return {
        path.name: digest(path.read_bytes())
        for path in sorted(ENTRY.parent.glob("*.shiki"))
    }


def keep_stage2_inputs(artifacts, destination):
    """Export only build.rs inputs from the capture that passed parity."""
    destination.mkdir(parents=True, exist_ok=True)
    for name in ("program.o", "runtime.c", "compiler_host.c"):
        shutil.copy2(artifacts / name, destination / name)


def rust_host():
    line = next(
        (s for s in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
         if s.startswith("host: ")),
        None,
    )
    require(line is not None, "rustc -vV did not report a host triple")
    return line.removeprefix("host: ")


def git_revision():
    rev = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    require(rev, "git rev-parse HEAD returned an empty revision")
    return rev


def keep_stage2_artifacts(artifacts, destination, host=None, revision=None):
    """Export the complete Stage 2 bundle consumed by candidate.py packaging."""
    destination.mkdir(parents=True, exist_ok=True)
    for name in STAGE2_ARTIFACTS:
        source = artifacts / name
        require(
            source.is_file() and source.stat().st_size > 0,
            f"missing or empty Stage 2 artifact: {name}",
        )
        shutil.copy2(source, destination / name)
    host = rust_host() if host is None else host
    require(host, "missing rustc host triple")
    (destination / "host").write_text(host, encoding="utf-8")
    revision = git_revision() if revision is None else revision
    require(revision, "missing git revision")
    (destination / "revision").write_text(revision, encoding="utf-8")


def keep_stage2_standalone(binary, library, destination):
    """Export the verified standalone Stage 2 executable and its sibling bridge."""
    destination.mkdir(parents=True, exist_ok=True)
    exe = "stage2.exe" if sys.platform == "win32" else "stage2"
    shutil.copy2(binary, destination / exe)
    runtime = library.with_suffix("") if library.name.endswith(".dll.lib") else library
    shutil.copy2(runtime, destination / runtime.name)


def _elapsed_ms(start_ns):
    return round((time.monotonic_ns() - start_ns) / 1_000_000)


def run_timed_cargo(label, args):
    """Run a cargo build command while streaming stderr and counting shiki-interpreter compiles."""
    start_ns = time.monotonic_ns()
    shiki_interpreter_compiles = 0
    with subprocess.Popen(
        args,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    ) as proc:
        assert proc.stderr is not None
        for line in proc.stderr:
            sys.stderr.write(line)
            sys.stderr.flush()
            if "Compiling shiki-interpreter" in line:
                shiki_interpreter_compiles += 1
        code = proc.wait()
    if code != 0:
        raise subprocess.CalledProcessError(code, args)
    return {
        "label": label,
        "args": [str(a) for a in args],
        "elapsedMs": _elapsed_ms(start_ns),
        "shikiInterpreterCompiles": shiki_interpreter_compiles,
    }


def stage0_cargo_command(release):
    """Build Stage 0 CLI, bridge library, and stage1 builder in one normal-feature pass.

    Building `stage1` as a feature-gated `[[bin]]` instead of `--example stage1`
    avoids dev-dependency feature unification, so `shiki-interpreter` and shared
    dependencies compile once instead of twice.
    """
    flags = ["--release"] if release else []
    return [
        "cargo",
        "build",
        "--locked",
        "-p",
        "shiki-cli",
        *flags,
        "--features",
        "stage1-builder",
        "--lib",
        "--bin",
        "shiki",
        "--bin",
        "stage1",
    ]


def check_core_instances(count, reviewed=False):
    """ADR 0446 operational thresholds. ADR 0265/0296 remains unconditional."""
    require(type(count) is int and count > 0, "invalid Stage 2 Core instance count")
    if count <= 7000:
        return
    detail = f"Stage 2 Core has {count:,} instances (healthy limit 7,000, hard limit 8,192)"
    print(f"::warning::{detail}", file=sys.stderr)
    require(count <= 8192, f"{detail}: hard limit exceeded")
    require(count <= 7500 or reviewed,
            f"{detail}: over 7,500. Set SHIKI_CORE_GROWTH_REVIEWED=1 only after review.")


def bootstrap(
    work,
    release,
    report,
    keep_stage1,
    keep_stage2=None,
    keep_standalone=None,
    keep_artifacts=None,
    keep_stage3=None,
    until_stage2=None,
):
    bootstrap_start = time.monotonic_ns()
    report["sources"] = compiler_sources()
    stages = report["stages"]
    host = metadata("release" if release else "debug")
    report["measurements"] = []
    timings = report["timings"] = {}

    start = time.monotonic_ns()
    cargo_builds = [
        run_timed_cargo("stage0_unified", stage0_cargo_command(release)),
    ]
    meta_start = time.monotonic_ns()
    target = Path(
        json.loads(
            subprocess.check_output(
                ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
            )
        )["target_directory"]
    )
    metadata_ms = _elapsed_ms(meta_start)
    base = target / ("release" if release else "debug")
    suffix = ".exe" if sys.platform == "win32" else ""
    lib = base / {
        "darwin": "libshiki_compiler.dylib",
        "win32": "shiki_compiler.dll.lib",
    }.get(sys.platform, "libshiki_compiler.so")
    # Candidate packaging can replace Cargo's unversioned CLI and bridge
    # while Stage 3 is compiling. Pin the exact seed and host being compared.
    copy_start = time.monotonic_ns()
    seed = work / ("stage0" + suffix)
    shutil.copy2(base / ("shiki" + suffix), seed)
    shutil.copy2(lib, work / lib.name)
    if suffix:
        shutil.copy2(lib.with_suffix(""), work / lib.with_suffix("").name)
    copy_seed_ms = _elapsed_ms(copy_start)
    lib = work / lib.name
    stage0_total_ms = _elapsed_ms(start)
    timings["stage0"] = {
        "cargoBuilds": cargo_builds,
        "shikiInterpreterCompiles": sum(b["shikiInterpreterCompiles"] for b in cargo_builds),
        "metadataMs": metadata_ms,
        "copySeedMs": copy_seed_ms,
        "totalMs": stage0_total_ms,
    }
    binaries = [seed, work / ("stage1" + suffix)]
    for i in range(2):
        if i == 1:
            start = time.monotonic_ns()
            stage1_timings_path = work / "stage1-timings.json"
            stage1_env = dict(os.environ, SHIKI_STAGE1_TIMINGS_PATH=str(stage1_timings_path))
            subprocess.run(
                [base / ("stage1" + suffix), binaries[1]],
                env=stage1_env,
                check=True,
            )
        elapsed = time.monotonic_ns() - start
        build_ms = stage0_total_ms if i == 0 else round(elapsed / 1_000_000)
        stages[f"stage{i}"] = dict(buildMs=build_ms, **info(binaries[i]))
        if i == 1:
            stage1_phases = (
                json.loads(stage1_timings_path.read_text(encoding="utf-8"))
                if stage1_timings_path.is_file()
                else None
            )
            timings["stage1"] = {"totalMs": build_ms, "phases": stage1_phases}
        if i == 0:
            stages["stage0"]["library"] = info(lib)
        print(f"Stage {i}", stages[f"stage{i}"], flush=True)
    binaries.append(native_stage(2, work, report, host, binaries, lib))

    def export_stage2():
        artifacts = work / STAGE_ROOTS[2] / "artifacts"
        if keep_stage1:
            keep_stage1.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(binaries[1], keep_stage1)
        if keep_stage2:
            keep_stage2_inputs(artifacts, keep_stage2)
        if keep_artifacts:
            keep_stage2_artifacts(artifacts, keep_artifacts)
        if keep_standalone:
            keep_stage2_standalone(binaries[2], lib, keep_standalone)

    if until_stage2:
        # The verifying job checks this Core against its own Stage 2 before testing parity.
        require(compiler_sources() == report["sources"], "compiler sources changed during bootstrap")
    else:
        verify(work, report, host, binaries, lib)
    export_start = time.monotonic_ns()
    export_stage2()
    if keep_stage3:
        keep_stage3.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(binaries[3], keep_stage3)
    timings["exportMs"] = _elapsed_ms(export_start)
    timings["totalMs"] = _elapsed_ms(bootstrap_start)
    if until_stage2:
        save_state(work, binaries, lib, report, host, until_stage2)
    print("Timings", json.dumps(timings), flush=True)


def native_stage(i, work, report, host, binaries, lib):
    """Compile the compiler with the last binary, check its Core size and return the new executable."""
    stages, timings, peak = report["stages"], report["timings"], None

    def run_build(args, check):
        nonlocal peak
        result, _, _, peak = observed(args, capture=False)
        if check:
            result.check_returncode()
        return result

    suffix = ".exe" if sys.platform == "win32" else ""
    start = time.monotonic_ns()
    root = work / STAGE_ROOTS[i]
    name = f"stage{i}" + suffix
    meta = capture(
        argparse.Namespace(
            directory=root,
            cc="clang" if suffix else "cc",
            compiler=binaries[-1],
            compiler_host=lib,
            entry=ENTRY,
            name=name,
        ),
        run_build=run_build,
    )
    report["toolchain"] = meta["toolchain"]
    elapsed = time.monotonic_ns() - start
    build_ms = round(elapsed / 1_000_000)
    stage = stages[f"stage{i}"] = dict(buildMs=build_ms, **info(root / name))
    stage["coreInstances"] = meta["coreInstances"]
    if i == 2:
        stage["coreGrowthReviewed"] = os.getenv("SHIKI_CORE_GROWTH_REVIEWED") == "1"
        check_core_instances(stage["coreInstances"], stage["coreGrowthReviewed"])
    timings[f"stage{i}"] = {
        "totalMs": build_ms,
        "compileMs": round(meta["seconds"] * 1000),
        "probeMs": max(0, build_ms - round(meta["seconds"] * 1000)),
    }
    report["measurements"].append(dict(
        host, target="native", purpose=f"stage{i-1}_to_stage{i}",
        frontend=f"stage{i-1}", requestedRoute="compiler-bootstrap",
        actualRoute=meta["toolchain"]["profile"], cache="bootstrap",
        input="compiler/main.shiki", inputSha256=digest(
            json.dumps(report["sources"], sort_keys=True).encode()),
        outputSha256=stage["sha256"], binaryBytes=stage["bytes"],
        outputVerified=None, status="unverified", warmup=0,
        buildMs=stage["buildMs"], peakRssBytes=peak,
        build=summary([elapsed]), buildConfig=meta["toolchain"]["optimization"],
    ))
    print(f"Stage {i}", stage, flush=True)
    return root / name


def verify(work, report, host, binaries, lib):
    """Build Stage 3 with Stage 2, compare them and run the conformance cases on every stage."""
    stages, timings = report["stages"], report["timings"]
    binaries.append(native_stage(3, work, report, host, binaries, lib))
    parity_start = time.monotonic_ns()
    report["parity"] = parity(*(work / STAGE_ROOTS[i] for i in (2, 3)))
    timings["parityMs"] = _elapsed_ms(parity_start)
    diff = report["parity"]["firstDifference"]
    if diff is None:
        require(stages["stage2"]["coreInstances"] == stages["stage3"]["coreInstances"],
                "Stage 2/3 Core instance counts differ")
    for row in report["measurements"]:
        row.update(outputVerified=diff is None,
                   status="verified" if diff is None else "checksum_mismatch")
    require(diff is None, f"Stage 2/3 first difference: {diff}")
    reference = None
    conformance_timings = {}
    conformance_start = time.monotonic_ns()
    for i, binary in enumerate(binaries):
        case_start = time.monotonic_ns()
        tests = suite(binary, work / f"cases{i}", reference)
        conformance_timings[f"stage{i}Ms"] = _elapsed_ms(case_start)
        stages[f"stage{i}"]["conformance"] = tests
        if i == 0:
            reference = tests["cases"]
        print(
            f"Stage {i}: {tests['passed']} passed, {tests['failed']} failed", flush=True
        )
    conformance_timings["totalMs"] = _elapsed_ms(conformance_start)
    timings["conformance"] = conformance_timings
    require(
        all(not s["conformance"]["failed"] for s in stages.values()),
        "conformance failure",
    )
    require(
        compiler_sources() == report["sources"],
        "compiler sources changed during bootstrap",
    )


def save_state(work, binaries, lib, report, host, destination):
    """Keep what `verify` needs, for another job on the same commit."""
    destination.mkdir(parents=True, exist_ok=True)
    libraries = [lib, lib.with_suffix("")] if lib.name.endswith(".dll.lib") else [lib]
    for path in [*binaries[:2], *libraries]:
        shutil.copy2(path, destination / path.name)
    shutil.copytree(work / STAGE_ROOTS[2], destination / STAGE_ROOTS[2])
    files = {p.relative_to(destination).as_posix(): info(p) for p in sorted(destination.rglob("*")) if p.is_file()}
    (destination / "state.json").write_text(json.dumps({
        "revision": git_revision(), "report": report, "host": host, "library": lib.name, "files": files,
        "binaries": [p.relative_to(work).as_posix() for p in binaries],
    }, indent=2) + "\n", encoding="utf-8")


def resume(state, work, report):
    """Rebuild Stage 2 from the saved Stage 1 so both sides of parity use this VM's tools."""
    start = time.monotonic_ns()
    saved = json.loads((state / "state.json").read_text(encoding="utf-8"))
    require(saved["revision"] == git_revision(), "the saved stages belong to another commit")
    for name, expected in saved["files"].items():
        require(info(state / name) == expected, f"the saved stages have another {name}")
        (work / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(state / name, work / name)
    # Keep the original capture for diagnostics, separate from both local builds.
    uploaded = work / "bootstrap-stage2"
    (work / STAGE_ROOTS[2]).rename(uploaded)
    binaries = [work / name for name in saved["binaries"][:2]]
    for path in binaries:
        path.chmod(0o755)  # Workflow artifacts lose the mode.
    # Only the two local builds can be marked verified by the comparison below.
    saved["report"].pop("host", None)
    report.update(saved["report"])
    report["measurements"] = []
    timings = report["timings"]
    timings["bootstrapStage2"] = timings.pop("stage2")
    host = metadata(saved["host"]["profile"])
    lib = work / saved["library"]
    binaries.append(native_stage(2, work, report, host, binaries, lib))
    for name in ("core.txt", "core.json"):
        require(
            (uploaded / "artifacts" / name).read_bytes()
            == (work / STAGE_ROOTS[2] / "artifacts" / name).read_bytes(),
            f"uploaded and rebuilt Stage 2 differ in {name}",
        )
    verify(work, report, host, binaries, lib)
    timings["verifyMs"] = _elapsed_ms(start)
    timings["totalMs"] += timings["verifyMs"]
    print("Timings", json.dumps(report["timings"]), flush=True)


def main():
    raise_stack_limit()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--keep-stage1", type=Path, help="copy verified compiler for differential tests"
    )
    parser.add_argument(
        "--keep-stage2", type=Path, help="copy verified SHIKI_STAGE2_DIR inputs"
    )
    parser.add_argument(
        "--keep-stage2-standalone",
        type=Path,
        help="copy verified standalone Stage 2 binary and bridge library",
    )
    parser.add_argument(
        "--keep-stage2-artifacts",
        type=Path,
        help="export the complete verified Stage 2 bundle for packaging",
    )
    parser.add_argument("--keep-stage3", type=Path, help="copy verified Stage 3 executable for comparison")
    split = parser.add_mutually_exclusive_group()
    split.add_argument("--until-stage2", type=Path, metavar="DIR",
                       help="stop after Stage 2 and keep the stages for --verify. Nothing is verified yet")
    split.add_argument("--verify", type=Path, metavar="DIR",
                       help="rebuild Stage 2 from Stage 1 in DIR, check its Core, then verify Stage 3 and conformance")
    parser.add_argument("--release", action="store_true")
    parser.add_argument(
        "--report", type=Path, default=Path("target/selfhost-bootstrap/report.json")
    )
    parser.add_argument(
        "--failure-artifacts",
        type=Path,
        default=Path("target/selfhost-bootstrap/failure-repro"),
    )
    args = parser.parse_args()
    args.report = args.report.absolute()
    args.failure_artifacts = args.failure_artifacts.absolute()
    if args.keep_stage3 and (args.until_stage2 or args.verify):
        parser.error("--keep-stage3 needs the whole bootstrap")
    if args.until_stage2:
        args.until_stage2 = args.until_stage2.resolve()
    if args.verify:
        args.verify = args.verify.resolve()
    if args.keep_stage1:
        args.keep_stage1 = args.keep_stage1.resolve()
    if args.keep_stage3:
        args.keep_stage3 = args.keep_stage3.resolve()
    if args.keep_stage2:
        args.keep_stage2 = args.keep_stage2.resolve()
    if args.keep_stage2_standalone:
        args.keep_stage2_standalone = args.keep_stage2_standalone.resolve()
    if args.keep_stage2_artifacts:
        args.keep_stage2_artifacts = args.keep_stage2_artifacts.resolve()
    os.chdir(ROOT)
    args.report.parent.mkdir(parents=True, exist_ok=True)
    report = {
        "schemaVersion": 1,
        "host": {
            "os": platform.system(),
            "arch": platform.machine(),
            "version": platform.release(),
            "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(),
        },
        "stages": {},
    }
    with tempfile.TemporaryDirectory(dir=args.report.parent) as tmp:
        try:
            if args.verify:
                resume(args.verify, Path(tmp), report)
            else:
                bootstrap(
                    Path(tmp),
                    args.release,
                    report,
                    args.keep_stage1,
                    args.keep_stage2,
                    args.keep_stage2_standalone,
                    args.keep_stage2_artifacts,
                    args.keep_stage3,
                    args.until_stage2,
                )
        except (
            OSError,
            ValueError,
            LookupError,
            TypeError,
            subprocess.SubprocessError,
        ) as exc:
            report["error"] = str(exc)
            print(exc, file=sys.stderr)
            args.failure_artifacts.mkdir(parents=True, exist_ok=True)
            shutil.copytree(
                tmp,
                Path(tempfile.mkdtemp(dir=args.failure_artifacts)),
                dirs_exist_ok=True,
            )
            return 1
        finally:
            args.report.write_text(json.dumps(report, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
