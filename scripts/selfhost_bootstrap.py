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
        d = json.loads(run(compiler, "test", src.name, "--format=json").stderr)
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


def keep_stage2_artifacts(artifacts, destination, host=None):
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


def keep_stage2_standalone(binary, library, destination):
    """Export the verified standalone Stage 2 executable and its sibling bridge."""
    destination.mkdir(parents=True, exist_ok=True)
    exe = "stage2.exe" if sys.platform == "win32" else "stage2"
    shutil.copy2(binary, destination / exe)
    runtime = library.with_suffix("") if library.name.endswith(".dll.lib") else library
    shutil.copy2(runtime, destination / runtime.name)


def bootstrap(
    work,
    release,
    report,
    keep_stage1,
    keep_stage2=None,
    keep_standalone=None,
    keep_artifacts=None,
):
    report["sources"] = compiler_sources()
    stages = report["stages"]
    host = metadata("release" if release else "debug")
    measurements = report["measurements"] = []
    peak = None

    def run_build(args, check):
        nonlocal peak
        result, _, _, peak = observed(args, capture=False)
        if check:
            result.check_returncode()
        return result

    flags = ["--release"] if release else []
    start = time.monotonic_ns()
    cargo = ["cargo", "build", "--locked", "-p", "shiki-cli", *flags]
    subprocess.run([*cargo, "--bin", "shiki", "--example", "stage1"], check=True)
    # Match the library-only build selected by the Stage 0 builder.
    subprocess.run([*cargo, "--lib"], check=True)
    target = Path(
        json.loads(
            subprocess.check_output(
                ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
            )
        )["target_directory"]
    )
    base = target / ("release" if release else "debug")
    suffix = ".exe" if sys.platform == "win32" else ""
    lib = base / {
        "darwin": "libshiki_compiler.dylib",
        "win32": "shiki_compiler.dll.lib",
    }.get(sys.platform, "libshiki_compiler.so")
    roots = [work / "s2", work / "independent-longer-stage3"]
    # Candidate packaging can replace Cargo's unversioned CLI and bridge
    # while Stage 3 is compiling. Pin the exact seed and host being compared.
    seed = work / ("stage0" + suffix)
    shutil.copy2(base / ("shiki" + suffix), seed)
    shutil.copy2(lib, work / lib.name)
    if suffix:
        shutil.copy2(lib.with_suffix(""), work / lib.with_suffix("").name)
    lib = work / lib.name
    binaries = [seed, work / ("stage1" + suffix)]
    for i in range(4):
        if i == 1:
            start = time.monotonic_ns()
            subprocess.run(
                [base / "examples" / ("stage1" + suffix), binaries[1]], check=True
            )
        if i >= 2:
            start = time.monotonic_ns()
            root = roots[i - 2]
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
            binaries.append(root / name)
            report["toolchain"] = meta["toolchain"]
        elapsed = time.monotonic_ns() - start
        stages[f"stage{i}"] = dict(buildMs=round(elapsed / 1_000_000), **info(binaries[i]))
        if i >= 2:
            stage = stages[f"stage{i}"]
            measurements.append(dict(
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
        if i == 0:
            stages["stage0"]["library"] = info(lib)
        print(f"Stage {i}", stages[f"stage{i}"], flush=True)
    report["parity"] = parity(*roots)
    diff = report["parity"]["firstDifference"]
    for row in measurements:
        row.update(outputVerified=diff is None,
                   status="verified" if diff is None else "checksum_mismatch")
    require(diff is None, f"Stage 2/3 first difference: {diff}")
    reference = None
    for i, binary in enumerate(binaries):
        tests = suite(binary, work / f"cases{i}", reference)
        stages[f"stage{i}"]["conformance"] = tests
        if i == 0:
            reference = tests["cases"]
        print(
            f"Stage {i}: {tests['passed']} passed, {tests['failed']} failed", flush=True
        )
    require(
        all(not s["conformance"]["failed"] for s in stages.values()),
        "conformance failure",
    )
    require(
        compiler_sources() == report["sources"],
        "compiler sources changed during bootstrap",
    )
    if keep_stage1:
        keep_stage1.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(binaries[1], keep_stage1)
    if keep_stage2:
        keep_stage2_inputs(roots[0] / "artifacts", keep_stage2)
    if keep_artifacts:
        keep_stage2_artifacts(roots[0] / "artifacts", keep_artifacts)
    if keep_standalone:
        keep_stage2_standalone(binaries[2], lib, keep_standalone)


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
    if args.keep_stage1:
        args.keep_stage1 = args.keep_stage1.resolve()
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
            bootstrap(
                Path(tmp),
                args.release,
                report,
                args.keep_stage1,
                args.keep_stage2,
                args.keep_stage2_standalone,
                args.keep_stage2_artifacts,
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
