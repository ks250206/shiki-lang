"""Build the Shiki fixture, run the checks and the measurements of ADR 0365.

python3 benchmarks/component_helper_eval/run.py --shiki target/release/shiki [--json FILE]

Needs Cargo and a `shiki` built from this repository. Everything it writes
stays in this directory's target/, apart from --json.
"""
import argparse
import hashlib
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "target" / "fixtures"
EXE = ".exe" if os.name == "nt" else ""


def run(args, **kw):
    done = subprocess.run([str(a) for a in args], cwd=HERE, capture_output=True, text=True, encoding="utf-8", **kw)
    if done.returncode:
        sys.exit(f"FAIL {' '.join(map(str, args))}\n{done.stdout[-6000:]}\n{done.stderr[-6000:]}")
    return done.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--shiki", type=Path, required=True)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--no-bench", action="store_true", help="only the pass/fail checks")
    args = parser.parse_args()
    shiki = args.shiki.resolve()
    if not shiki.is_file():
        shiki = shiki.with_name(shiki.name + EXE)
    if not shiki.is_file():
        sys.exit(f"FAIL no such file: {args.shiki}")

    OUT.mkdir(parents=True, exist_ok=True)
    component = OUT / "shapes.component.wasm"
    run([shiki, "build", HERE / "fixtures" / "shapes.shiki", "--target", "component", "-o", component])
    data = component.read_bytes()

    # The machine may be shared: few jobs, and one test at a time.
    env = {**os.environ, "SHIKI_SHAPES": str(component)}
    env.setdefault("CARGO_BUILD_JOBS", "3")
    env.setdefault("RAYON_NUM_THREADS", "2")
    helper = HERE / "target" / "release" / f"shiki-component-helper{EXE}"
    # Alone first: the features of the test dependencies change its size.
    run(["cargo", "build", "--release", "--locked", "--bins"], env=env)
    size = helper.stat().st_size
    run(["cargo", "build", "--release", "--locked", "--bins", "--example", "bench"], env=env)
    tests = {}
    for name, target in (("unit", ["--lib"]), ("values", ["--test", "values"]), ("limits", ["--test", "limits"])):
        text = run(["cargo", "test", "--release", "--locked", *target, "--", "--test-threads=1", "--nocapture"], env=env)
        passed = int(re.search(r"test result: ok\. (\d+) passed; 0 failed; 0 ignored", text)[1])
        lines = [line for line in text.splitlines() if line and not re.match(r"running |test result|ok$", line)]
        tests[name] = {"passed": passed, "observed": lines}
        print(f"PASS {name}: {passed} tests")

    result = {
        "platform": {"system": platform.platform(), "machine": platform.machine(), "cpus": os.cpu_count()},
        "rustc": run(["rustc", "--version"]).strip(),
        "handshake": re.search(r'HANDSHAKE: &str = "(.+)"', (HERE / "src" / "lib.rs").read_text(encoding="utf-8"))[1],
        "component": {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()},
        "sizes": {"helper": size, "shiki": shiki.stat().st_size},
        "tests": tests,
    }
    if not args.no_bench:
        result["bench"] = json.loads(run([HERE / "target" / "release" / "examples" / f"bench{EXE}", helper], env=env))
        starts = []
        for _ in range(20):
            begin = time.perf_counter()
            run([shiki, "--version"])
            starts.append((time.perf_counter() - begin) * 1000)
        result["shiki_version_p50_ms"] = round(statistics.median(starts), 1)
    text = json.dumps(result, indent=2, ensure_ascii=False) + "\n"
    if args.json:
        args.json.write_text(text, encoding="utf-8", newline="\n")
    else:
        print(text)


if __name__ == "__main__":
    main()
