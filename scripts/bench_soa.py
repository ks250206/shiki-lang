#!/usr/bin/env python3
"""Measure a particle update as an array of structs and a struct of arrays (ADR 0109).

benchmarks/soa holds one workload written three ways: particles_aos keeps an
Array[Particle] and rebuilds every row each step, particles_soa keeps a
Soa[Particle] and replaces whole columns with bulk operations, and
particles_soa_loop runs the scalar loop of particles_aos over single column
elements. All three evaluate the same IEEE operations and print the same
bits on every target.

The interpreter runs `shiki run`; native and JavaScript run a program built
beforehand, so compilation is excluded. Run on a release build; --check is
for the Linux CI runner and --no-js skips Node.js.
"""

import argparse
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "benchmarks" / "soa"
EXPECTED = "x 8.384547353201e3 y 2.859071098655e3 mass 4.934656000000e3\n"
NAMES = ["particles_aos", "particles_soa", "particles_soa_loop"]
# Interpreter and native median limits in seconds for --check.
LIMITS = {
    "particles_aos": (10, 1),
    "particles_soa": (1, 0.25),
    "particles_soa_loop": (2, 0.5),
}


def run(args, timeout):
    start = time.perf_counter_ns()
    result = subprocess.run(args, stdout=subprocess.PIPE, timeout=timeout, check=True)
    return time.perf_counter_ns() - start, result.stdout.decode().replace("\r\n", "\n")


def median_time(args, iterations, timeout):
    # The first run warms caches (and on macOS the code-signing check).
    times = []
    for _ in range(1 + iterations):
        elapsed, stdout = run(args, timeout)
        if stdout != EXPECTED:
            raise ValueError(f"{' '.join(map(str, args))}: returned {stdout!r}")
        times.append(elapsed)
    return statistics.median(times[1:])


def measure(cli, folder, iterations, timeout, js):
    rows = {}
    for name in NAMES:
        source = ROOT / f"{name}.shiki"
        exe = folder / (name + (".exe" if os.name == "nt" else ""))
        subprocess.run(
            [cli, "build", source, "--target", "native", "-o", exe],
            stdout=subprocess.DEVNULL, check=True, timeout=600,
        )
        row = {
            "interpreterNs": median_time([cli, "run", source], iterations, timeout),
            "nativeNs": median_time([exe], iterations, timeout),
        }
        if js:
            module = folder / f"{name}.mjs"
            subprocess.run(
                [cli, "build", source, "--target", "js", "-o", module],
                stdout=subprocess.DEVNULL, check=True, timeout=600,
            )
            row["jsNs"] = median_time([js, module], iterations, timeout)
        rows[name] = row
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="target/release/shiki", type=Path)
    parser.add_argument("--iterations", default=3, type=int)
    parser.add_argument("--no-js", action="store_true")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.iterations <= 100:
        parser.error("iterations must be in 1..100")
    js = None if args.no_js else shutil.which("node")
    report = {"platform": platform.platform(), "python": platform.python_version()}
    with tempfile.TemporaryDirectory() as path:
        cases = measure(args.cli.resolve(), Path(path), args.iterations, 300, js)
    report["cases"] = cases
    # How many times faster each struct-of-arrays form is than the rows.
    report["speedupOverAos"] = {
        name: {
            target: cases["particles_aos"][target] / cases[name][target]
            for target in cases[name]
        }
        for name in NAMES[1:]
    }
    print(json.dumps(report, indent=2, sort_keys=True))
    if args.check:
        errors = []
        for name, (interp, native) in LIMITS.items():
            sample = cases[name]
            for field, limit in [("interpreterNs", interp), ("nativeNs", native)]:
                if sample[field] > limit * 1e9:
                    errors.append(f"{name} {field} exceeds {limit} s")
        if errors:
            sys.exit("\n".join(errors))


if __name__ == "__main__":
    main()
