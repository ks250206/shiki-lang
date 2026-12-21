#!/usr/bin/env python3
"""Measure the four checked Shiki programs, excluding native compilation.

Only --reference needs NumPy. --profile-only can run against a pre-suite CLI.
Run on a release build; --check is for the Linux CI runner.
"""

import argparse
import json
import platform
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import native_measure

ROOT = Path(__file__).resolve().parents[1] / "benchmarks" / "arrays"
# Expected stdout, interpreter and Cranelift/shiki-rt native median limits in
# seconds (ADR 0314). Leave headroom for shared runners; allocation limits catch
# smaller regressions.
CASES = {
    "poisson": ("iterations 7502 center 0.07164069578168059\n", 45, 8.0),
    "diffusion": ("0.008919700054532733\n", 0.6, 0.5),
    "matmul": ("100624769\n", 0.9, 0.5),
    "dijkstra": ("20846\n", 3.5, 1.0),
    # ADR 0072: small temporary arrays, a tuple return and short inner loops.
    "md": ("U/N -3.875693 K/N 0.107106\n", 12, 2.0),
}


def command(*args, timeout=180):
    result = subprocess.run(args, stdout=subprocess.PIPE, timeout=timeout, check=True)
    return result.stdout.decode().replace("\r\n", "\n")


def profile(cli, folder):
    """Same initialization, isolating aliasing, COW detaches and dispatch."""
    base = (ROOT / "poisson.shiki").read_text(encoding="utf8")
    cases = {
        "init": "",
        "share": "for j in 0..<50 { let v = u }",
        "detach": "for j in 0..<50 { let mut v = u; v[1] += 1.0; u = v }",
        "scalar": "for j in 0..<50 { for k in 0..<9801 { change += 1.0 } }",
        "loads": "for j in 0..<50 { for k in 0..<9801 { change += u[k] } }",
        "writes": "for j in 0..<50 { for k in 0..<9801 { u[k] += 1.0 } }",
        "poisson": None,
    }
    if base.count("  while") != 1 or base.count("20000") != 1:
        raise ValueError("update the controlled variants for the new Poisson workload")
    profile = {}
    for name, body in cases.items():
        source = (
            base.replace("20000", "50")
            if body is None
            else base.split("  while")[0] + body + "\n  println(u[1] + change)\n}\n"
        )
        path = folder / f"{name}.shiki"
        path.write_text(source, encoding="utf8")
        o = json.loads(command(cli, "profile", path))
        profile[name] = {"timeNs": o["runNs"], **o["allocations"]["run"]}
    return profile


def measure(cli, folder, iterations, check):
    suite = json.loads(command(
        cli, "bench", "--suite", "arrays", "--format", "json",
        "--iterations", str(iterations), timeout=100 * (iterations + 1)
    ))
    samples = {row["name"]: row for row in suite["cases"]}
    if samples.keys() != CASES.keys() or len(suite["cases"]) != len(CASES):
        raise ValueError("unexpected benchmark suite")
    for name, (expected, _, _) in CASES.items():
        if samples[name]["stdout"] != expected:
            raise ValueError(f"{name}: interpreter returned {samples[name]['stdout']!r}")
        # Preserve the historical process samples (including startup and
        # bundled runners). No auto observation enters the direct AOT series.
        source = ROOT / f"{name}.shiki"
        row, exe = native_measure.build(
            cli, source, expected.encode(), folder / name, "auto", "cold",
            "array_process", native_measure.metadata(cli.parent.name)
        )
        samples[name]["nativeMeasurement"] = row
        if not exe.is_file():
            raise ValueError(f"{name}: {row['status']} {row['reason']}")
        for i in range(1 + max(3, iterations)):
            if not native_measure.execute(row, exe, expected.encode(), warmup=i == 0,
                                          timeout=30 if check else 600):
                raise ValueError(f"{name}: {row['status']} {row['reason']}")
        samples[name]["nativeSamplesNs"] = row["process"]["samplesNs"]
        samples[name]["nativeMedianNs"] = row["process"]["medianNs"]
    return samples


def python_poisson(n):
    h = 1 / (n - 1)
    u = [0.0] * (n * n)
    it, change = 0, 1.0
    while change > 1.0e-6 and it < 20000:
        v = u.copy()
        change = 0.0
        for j in range(1, n - 1):
            for i in range(1, n - 1):
                k = j * n + i
                v[k] = 0.25 * (u[k-1] + u[k+1] + u[k-n] + u[k+n] + h*h*1.0)
                d = abs(v[k] - u[k])
                if d > change:
                    change = d
        u = v
        it += 1
    return it, u[(n // 2) * n + n // 2]


def numpy_poisson(n):
    import numpy as np

    h = 1 / (n - 1)
    u = np.zeros((n, n))
    it, change = 0, 1.0
    while change > 1.0e-6 and it < 20000:
        v = u.copy()
        v[1:-1, 1:-1] = 0.25 * (
            u[1:-1, :-2] + u[1:-1, 2:] + u[:-2, 1:-1] + u[2:, 1:-1] + h*h*1.0
        )
        change = np.abs(v - u).max()
        u = v
        it += 1
    return it, float(u[n // 2, n // 2])


def numpy_md(steps=20):
    """benchmarks/arrays/md.shiki with all pairs at once (NumPy idiom)."""
    import numpy as np

    n, spacing = 216, 1.2
    box = 6 * spacing
    i = np.arange(3 * n)
    c, k = i // 3, i % 3
    idx = np.where(k == 0, c % 6, np.where(k == 1, (c // 6) % 6, c // 36))
    x = ((idx + 0.5) * spacing).reshape(n, 3).astype(float)
    v = (((i * 37) % 101) / 101.0 - 0.5).reshape(n, 3)
    upper = np.triu_indices(n, 1)

    def forces(x):
        d = (x[None, :, :] - x[:, None, :])[upper]
        d = d - box * np.round(d / box)
        r2 = (d * d).sum(1)
        inside = r2 < 6.25
        s6 = np.where(inside, 1.0 / r2**3, 0.0)
        g = np.where(inside, 24 * (2 * s6 * s6 - s6) / r2, 0.0)
        f = np.zeros((n, 3))
        np.subtract.at(f, upper[0], g[:, None] * d)
        np.add.at(f, upper[1], g[:, None] * d)
        return f, (4 * (s6 * s6 - s6))[inside].sum()

    dt = 0.004
    f, pot = forces(x)
    for _ in range(steps):
        v += 0.5 * dt * f
        x += dt * v
        f, pot = forces(x)
        v += 0.5 * dt * f
    return pot / n, 0.5 * (v * v).sum() / n


def reference():
    import numpy as np

    results = {"numpyVersion": np.__version__}
    for fn, count in [(numpy_poisson, 3), (python_poisson, 1)]:
        times = []
        for _ in range(count):
            start = time.perf_counter_ns()
            it, center = fn(101)
            times.append(time.perf_counter_ns() - start)
            if f"iterations {it} center {center}\n" != CASES["poisson"][0]:
                raise ValueError(f"{fn.__name__}: got {it}, {center}")
        results[fn.__name__] = times
    times = []
    for _ in range(3):
        start = time.perf_counter_ns()
        pot, kin = numpy_md()
        times.append(time.perf_counter_ns() - start)
        # Summation order differs from the scalar loop: compare the rounded output.
        if f"U/N {pot:.6f} K/N {kin:.6f}\n" != CASES["md"][0]:
            raise ValueError(f"numpy_md: got {pot}, {kin}")
    results["numpy_md"] = times
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="target/release/shiki", type=Path)
    parser.add_argument("--iterations", default=1, type=int)
    parser.add_argument("--reference", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--profile-only", action="store_true")
    mode.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.iterations <= 10000:
        parser.error("iterations must be in 1..10000")
    report = {"platform": platform.platform(), "python": platform.python_version()}
    with tempfile.TemporaryDirectory() as path:
        folder = Path(path)
        report["profiles"] = profile(args.cli, folder)
        if not args.profile_only:
            report["cases"] = measure(args.cli, folder, args.iterations, args.check)
    if args.reference:
        report["referenceNs"] = reference()
    print(json.dumps(report, indent=2, sort_keys=True))
    if args.check:
        errors = []
        for name, (_, interp, native) in CASES.items():
            sample = report["cases"][name]
            for field, limit in [("medianNs", interp), ("nativeMedianNs", native)]:
                if sample[field] > limit * 1e9:
                    errors.append(f"{name} {field} exceeds {limit} s")
        p = report["profiles"]
        if p["poisson"]["bytes"] > 24_000_000 or p["poisson"]["count"] > 100_000:
            errors.append("Poisson exceeded allocation budget")
        if p["writes"]["bytes"] - p["init"]["bytes"] > 100_000:
            errors.append("unique writes allocated over 100 KB")
        if p["detach"]["bytes"] - p["init"]["bytes"] > 5_000_000:
            errors.append("50 shared writes allocated over 5 MB")
        if errors:
            sys.exit("\n".join(errors))


if __name__ == "__main__":
    main()
