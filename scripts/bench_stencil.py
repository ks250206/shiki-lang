#!/usr/bin/env python3
"""Measure closure-heavy and whole-array stencil programs (issue #137, ADR 0090).

benchmarks/stencil holds two workloads, each written twice: with a closure
that reads the grid (cavity, diffusion2d) and with whole-array operations
(cavity_bulk, diffusion2d_bulk). cavity_elementwise writes the bulk form with
the elementwise operators of ADR 0107. Every form evaluates the same IEEE
operations in the same order, so all four targets and NumPy print the same bits.

--baseline CLI also runs the closure forms with an older CLI and reports the
speedups. --reference runs the NumPy versions (and a pure Python loop for
diffusion2d) and needs NumPy, e.g. `uv run --with numpy python3 ...`.
Native compilation is excluded from the times. Run on a release build;
--check is for the Linux CI runner.
"""

import argparse
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "benchmarks" / "stencil"
CAVITY = "psi -5.950955997272e-2 w -9.485547127511e-1\n"
DIFFUSION = "center 3.865297755944e-4 edge 1.945631296764e-4\n"
# Expected stdout, interpreter and native median limits in seconds.
CASES = {
    "cavity": (CAVITY, 8, 0.5),
    "cavity_bulk": (CAVITY, 1, 0.5),
    "cavity_elementwise": (CAVITY, 1, 0.5),
    "diffusion2d": (DIFFUSION, 1.5, 0.25),
    "diffusion2d_bulk": (DIFFUSION, 0.5, 0.25),
}
# Cases an older CLI can run (no bulk array methods).
BASELINE = ["cavity", "diffusion2d"]


def run(args, timeout):
    start = time.perf_counter_ns()
    result = subprocess.run(args, stdout=subprocess.PIPE, timeout=timeout, check=True)
    return time.perf_counter_ns() - start, result.stdout.decode().replace("\r\n", "\n")


def median_time(args, iterations, timeout, expected):
    # The first run warms caches (and on macOS the code-signing check).
    times = []
    for _ in range(1 + iterations):
        elapsed, stdout = run(args, timeout)
        if stdout != expected:
            raise ValueError(f"{' '.join(map(str, args))}: returned {stdout!r}")
        times.append(elapsed)
    return statistics.median(times[1:])


def measure(cli, folder, names, iterations, timeout):
    rows = {}
    for name in names:
        expected = CASES[name][0]
        source = ROOT / f"{name}.shiki"
        exe = folder / (name + (".exe" if os.name == "nt" else ""))
        subprocess.run(
            [cli, "build", source, "--target", "native", "-o", exe],
            stdout=subprocess.DEVNULL, check=True, timeout=600,
        )
        rows[name] = {
            "interpreterNs": median_time([cli, "run", source], iterations, timeout, expected),
            "nativeNs": median_time([exe], iterations, timeout, expected),
        }
    return rows


def sci(x):
    """Rust's `{:.12e}`: no exponent padding or plus sign."""
    mantissa, exponent = f"{x:.12e}".split("e")
    return f"{mantissa}e{int(exponent)}"


def numpy_cavity(steps=1500):
    """cavity.shiki with array slices; rows are y, columns are x."""
    import numpy as np

    n, nu, dt, lid = 31, 0.01, 0.004, 1.0
    h = 1.0 / (n - 1)
    psi = np.zeros((n, n))
    w = np.zeros((n, n))
    for _ in range(steps):
        v = w.copy()
        v[0, :] = -2.0 * psi[1, :] / (h * h)
        v[n - 1, :] = -2.0 * psi[n - 2, :] / (h * h) - 2.0 * lid / h
        v[1:-1, 0] = -2.0 * psi[1:-1, 1] / (h * h)
        v[1:-1, n - 1] = -2.0 * psi[1:-1, n - 2] / (h * h)
        u = (psi[2:, 1:-1] - psi[:-2, 1:-1]) / (2.0 * h)
        vy = -(psi[1:-1, 2:] - psi[1:-1, :-2]) / (2.0 * h)
        east, west = v[1:-1, 2:], v[1:-1, :-2]
        north, south = v[2:, 1:-1], v[:-2, 1:-1]
        dwx = (east - west) / (2.0 * h)
        dwy = (north - south) / (2.0 * h)
        lap = (east + west + north + south - 4.0 * v[1:-1, 1:-1]) / (h * h)
        w = w.copy()
        w[1:-1, 1:-1] = v[1:-1, 1:-1] + dt * (nu * lap - u * dwx - vy * dwy)
        for _ in range(4):
            fresh = psi.copy()
            fresh[1:-1, 1:-1] = 0.25 * (
                psi[1:-1, 2:] + psi[1:-1, :-2] + psi[2:, 1:-1] + psi[:-2, 1:-1]
                + h * h * w[1:-1, 1:-1]
            )
            psi = fresh
    c = n // 2
    return f"psi {sci(psi[c, c])} w {sci(w[c, c])}\n"


def numpy_diffusion2d(steps=1000):
    import numpy as np

    n, r = 64, 0.2
    u = np.zeros((n, n))
    u[n // 2, n // 2] = 1.0
    for _ in range(steps):
        lap = u[:-2, 1:-1] + u[1:-1, :-2] - 4.0 * u[1:-1, 1:-1] + u[1:-1, 2:] + u[2:, 1:-1]
        u = u.copy()
        u[1:-1, 1:-1] = u[1:-1, 1:-1] + r * lap
    c = n // 2
    return f"center {sci(u[c, c])} edge {sci(u[c, c + 20])}\n"


def python_diffusion2d(steps=1000):
    n, r = 64, 0.2
    u = [0.0] * (n * n)
    u[n // 2 + (n // 2) * n] = 1.0
    for _ in range(steps):
        v = u.copy()
        for j in range(1, n - 1):
            for i in range(1, n - 1):
                k = i + j * n
                lap = u[k - n] + u[k - 1] - 4.0 * u[k] + u[k + 1] + u[k + n]
                v[k] = u[k] + r * lap
        u = v
    c = n // 2 + (n // 2) * n
    return f"center {sci(u[c])} edge {sci(u[c + 20])}\n"


def reference(iterations):
    import numpy as np

    results = {"numpyVersion": np.__version__}
    for fn, expected, count in [
        (numpy_cavity, CAVITY, iterations),
        (numpy_diffusion2d, DIFFUSION, iterations),
        (python_diffusion2d, DIFFUSION, 1),
    ]:
        times = []
        for _ in range(count):
            start = time.perf_counter_ns()
            out = fn()
            times.append(time.perf_counter_ns() - start)
            if out != expected:
                raise ValueError(f"{fn.__name__}: got {out!r}")
        results[fn.__name__ + "Ns"] = statistics.median(times)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="target/release/shiki", type=Path)
    parser.add_argument("--baseline", type=Path, help="older CLI for the closure forms")
    parser.add_argument("--iterations", default=3, type=int)
    parser.add_argument("--reference", action="store_true")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.iterations <= 100:
        parser.error("iterations must be in 1..100")
    report = {"platform": platform.platform(), "python": platform.python_version()}
    with tempfile.TemporaryDirectory() as path:
        folder = Path(path)
        report["cases"] = measure(args.cli.resolve(), folder, CASES, args.iterations, 120)
        if args.baseline:
            base = folder / "baseline"
            base.mkdir()
            before = measure(args.baseline.resolve(), base, BASELINE, 1, 600)
            report["baseline"] = before
            # Each form against the closure form on the older CLI.
            report["speedup"] = {
                case: {
                    target: before[name][target] / report["cases"][case][target]
                    for target in ["interpreterNs", "nativeNs"]
                }
                for name in BASELINE
                for case in [name, name + "_bulk", name + "_elementwise"]
                if case in report["cases"]
            }
    if args.reference:
        report["referenceNs"] = reference(args.iterations)
    print(json.dumps(report, indent=2, sort_keys=True))
    if args.check:
        errors = []
        for name, (_, interp, native) in CASES.items():
            sample = report["cases"][name]
            for field, limit in [("interpreterNs", interp), ("nativeNs", native)]:
                if sample[field] > limit * 1e9:
                    errors.append(f"{name} {field} exceeds {limit} s")
        if errors:
            sys.exit("\n".join(errors))


if __name__ == "__main__":
    main()
