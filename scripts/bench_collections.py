#!/usr/bin/env python3
"""Measure Map and Set self-updates (issue #115) on the interpreter and native.

`m = m.insert(..)`, `m = m.remove(..)`, `s = s.insert(..)` and
`s = s.remove(..)` must update the variable's own storage, so each workload
is linear in its size. Besides the median times this reports how each
workload scales from n/4 to n: about 4x is linear, about 16x is quadratic.
Run on a release build; native compilation is excluded from the times.
"""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "benchmarks" / "collections"
# Expected stdout for the checked-in size.
CASES = {
    "map_accumulate": "575828121\n",
    "map_remove": "1799997\n",
    "set_update": "3070000\n",
    "map_nested": "50751\n",
}
# Limit for the n/4 -> n time ratio in --check. Linear is about 4.
MAX_RATIO = 8.0


def run(args, timeout):
    start = time.perf_counter_ns()
    result = subprocess.run(args, stdout=subprocess.PIPE, timeout=timeout, check=True)
    return time.perf_counter_ns() - start, result.stdout.decode().replace("\r\n", "\n")


def scaled(source, factor):
    lines = [line for line in source.splitlines() if line.strip().startswith("let n = ")]
    if len(lines) != 1:
        raise ValueError("each workload declares its size once as `let n = ...`")
    n = int(lines[0].split("=")[1])
    return source.replace(lines[0], lines[0].replace(str(n), str(n // factor)))


def median_time(args, iterations, timeout, expected=None):
    times = []
    for _ in range(1 + iterations):
        elapsed, stdout = run(args, timeout)
        if expected is not None and stdout != expected:
            raise ValueError(f"{' '.join(map(str, args))}: returned {stdout!r}")
        times.append(elapsed)
    return statistics.median(times[1:])


def measure(cli, folder, iterations, timeout):
    rows = {}
    for name, expected in CASES.items():
        source = (ROOT / f"{name}.shiki").read_text(encoding="utf8")
        row = {}
        for label, text, want in [("full", source, expected), ("quarter", scaled(source, 4), None)]:
            path = folder / f"{name}_{label}.shiki"
            path.write_text(text, encoding="utf8")
            exe = folder / (f"{name}_{label}" + (".exe" if os.name == "nt" else ""))
            subprocess.run(
                [cli, "build", path, "--target", "native", "-o", exe],
                stdout=subprocess.DEVNULL, check=True, timeout=600,
            )
            row[f"interpreter_{label}_ns"] = median_time([cli, "run", path], iterations, timeout, want)
            row[f"native_{label}_ns"] = median_time([exe], iterations, timeout, want)
        for target in ["interpreter", "native"]:
            row[f"{target}_ratio"] = row[f"{target}_full_ns"] / max(row[f"{target}_quarter_ns"], 1)
        rows[name] = row
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="target/release/shiki")
    parser.add_argument("--iterations", type=int, default=3)
    parser.add_argument("--format", choices=["text", "json"], default="text")
    parser.add_argument("--check", action="store_true", help="fail on superlinear scaling")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        rows = measure(Path(args.cli).resolve(), Path(tmp), args.iterations, 120)
    if args.format == "json":
        print(json.dumps({"suite": "collections", "cases": rows}, indent=2))
    else:
        print(f"{'case':16} {'interp n':>10} {'ratio':>6} {'native n':>10} {'ratio':>6}")
        for name, r in rows.items():
            print(
                f"{name:16} {r['interpreter_full_ns'] / 1e6:8.1f}ms {r['interpreter_ratio']:6.2f}"
                f" {r['native_full_ns'] / 1e6:8.1f}ms {r['native_ratio']:6.2f}"
            )
    if args.check:
        slow = [
            f"{name} {target} x{r[f'{target}_ratio']:.1f}"
            for name, r in rows.items()
            for target in ["interpreter", "native"]
            if r[f"{target}_ratio"] > MAX_RATIO
        ]
        if slow:
            sys.exit("superlinear Map/Set updates: " + ", ".join(slow))


if __name__ == "__main__":
    main()
