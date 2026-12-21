"""Startup, compile and iteration timings of `shiki run|test --target jit` (ADR 0274, #473).

Each sample is a fresh process (cold start). The CLI's `SHIKI_JIT_TIMINGS` record splits one
run into the frontend (load, parse, check), lowering to verified Core IR, Cranelift code
generation and finalization, and the first execution; `SHIKI_JIT_ITERATIONS` re-runs the same
compiled `main` for warm per-iteration times without recompiling. The process wall time is
measured here around the whole process, from spawn to exit, in separate runs without the
timings record, so that writing the record is not part of it.

    python3 -B scripts/bench_jit.py [--cli target/release/shiki] [--runs 31] [--iterations 200]
        [--depth 14] [--json OUT]

Build the CLI first (`cargo build --release -p shiki-cli`). Do not compile anything else while
it runs: sub-millisecond medians are sensitive to load.
"""

import argparse
import json
import math
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def tree(depth):
    """A call tree of 2**depth leaves: checked additions, branches and direct calls only."""
    lines = ["fn leaf(flip: Bool, x: Int) -> Int { if flip { x + 1 } else { x + 2 } }"]
    lines.append("fn f0(x: Int) -> Int { leaf(true, x) + leaf(false, x) }")
    for k in range(1, depth):
        lines.append(f"fn f{k}(x: Int) -> Int {{ f{k - 1}(x) + f{k - 1}(x + 1) }}")
    lines.append(f"@test fn tree() {{ let r = f{depth - 1}(1) }}")
    lines.append(f"fn main() {{ let r = f{depth - 1}(1) }}")
    return "\n".join(lines) + "\n"


def percentile(values, q):
    """Nearest-rank percentile, the definition the CLI record uses."""
    ordered = sorted(values)
    return ordered[max(1, math.ceil(len(ordered) * q)) - 1]


def summary(values):
    return {"median": statistics.median(values), "p95": percentile(values, 0.95),
            "min": min(values), "max": max(values), "n": len(values)}


def sample(cli, args, cwd, env, record):
    timings = Path(cwd) / "timings.jsonl"
    if timings.exists():
        timings.unlink()
    base = {
        k: v
        for k, v in os.environ.items()
        if k not in {"SHIKI_PIPELINE_TRACE", "SHIKI_JIT_TIMINGS", "SHIKI_JIT_ITERATIONS",
                     "SHIKI_NATIVE_INSTRUMENT", "SHIKI_NATIVE_COUNTS", "SHIKI_NATIVE_TIMINGS"}
    }
    merged = {**base, **env}
    if record:
        merged["SHIKI_JIT_TIMINGS"] = str(timings)
    else:
        merged.pop("SHIKI_JIT_ITERATIONS", None)
    started = time.perf_counter()
    result = subprocess.run([str(cli), *args], cwd=cwd, env=merged, capture_output=True)
    wall = (time.perf_counter() - started) * 1e3
    if result.returncode != 0:
        sys.exit(f"{args} failed ({result.returncode}): {result.stderr.decode()}")
    return wall, json.loads(timings.read_text()) if record else None


def measure(cli, args, cwd, runs, env=None, records=True):
    env = env or {}
    sample(cli, args, cwd, env, False)  # warm the file cache, not the process
    walls = [sample(cli, args, cwd, env, False)[0] for _ in range(runs)]
    row = {"args": args, "processWallMs": summary(walls)}
    if not records:
        return row
    records = [sample(cli, args, cwd, env, True)[1] for _ in range(runs)]
    for field in ["frontendUs", "lowerUs", "codegenUs", "executionUs", "processUs"]:
        row[field] = summary([r[field] for r in records])
    warm = [r["iterationMedianUs"] for r in records if r["iterationMedianUs"] is not None]
    if warm:
        row["iterationMedianUs"] = summary(warm)
        row["iterationP95Us"] = summary([r["iterationP95Us"] for r in records])
        row["iterationsPerProcess"] = records[0]["iterations"]
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", type=Path, default=ROOT / "target" / "release" / "shiki")
    parser.add_argument("--runs", type=int, default=31)
    parser.add_argument("--iterations", type=int, default=200)
    parser.add_argument("--depth", type=int, default=14)
    parser.add_argument("--json", type=Path)
    a = parser.parse_args()
    cli = Path(a.cli).resolve()
    if not cli.is_file():
        sys.exit(f"build the CLI first: {cli} is missing")
    with tempfile.TemporaryDirectory() as cwd:
        Path(cwd, "tree.shiki").write_text(tree(a.depth), encoding="utf-8")
        rows = {
            "run_jit": measure(cli, ["run", "tree.shiki", "--target", "jit"], cwd, a.runs,
                               {"SHIKI_JIT_ITERATIONS": str(a.iterations)}),
            "run_jit_cold": measure(cli, ["run", "tree.shiki", "--target", "jit"], cwd, a.runs),
            "test_jit": measure(cli, ["test", "tree.shiki", "--target", "jit"], cwd, a.runs),
            "run_interpreter": measure(cli, ["run", "tree.shiki"], cwd, a.runs, records=False),
            "test_interpreter": measure(cli, ["test", "tree.shiki"], cwd, a.runs, records=False),
        }
    report = {
        "schemaVersion": 1,
        "program": f"call tree, depth {a.depth} ({2 ** a.depth} leaf calls, "
                   f"{2 ** (a.depth + 1) - 1} calls in all)",
        "cli": str(cli),
        "runs": a.runs,
        "host": {"system": platform.system(), "release": platform.release(),
                 "machine": platform.machine(), "processor": platform.processor(),
                 "cpus": os.cpu_count(), "python": platform.python_version()},
        "results": rows,
    }
    text = json.dumps(report, indent=2)
    if a.json:
        a.json.write_text(text + "\n", encoding="utf-8")
    print(text)
    print(f"\n{'case':18} {'field':20} {'median':>12} {'p95':>12}", file=sys.stderr)
    for name, row in rows.items():
        for field, value in row.items():
            if isinstance(value, dict) and "median" in value:
                print(f"{name:18} {field:20} {value['median']:12.3f} {value['p95']:12.3f}",
                      file=sys.stderr)


if __name__ == "__main__":
    main()
