#!/usr/bin/env python3
"""Benchmark the Native Core Tensor API and verify kernel dispatch (#605).

Builds native executables with --pipeline core, measures the full process
(startup + setup + steady state) and the same program with zero loop
iterations (startup + setup), and subtracts them to report steady-state
execution. Hand-written array loops are a separate case. SHIKI_TENSOR_TRACE
counts Tensor kernel dispatches per operation in a fresh process.

Run on a release build:
    python3 scripts/bench_tensor.py --cli target/release/shiki
    python3 scripts/bench_tensor.py --cli target/release/shiki --baseline /path/to/old/shiki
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

ROOT = Path(__file__).resolve().parents[1]


def large_setup(rows, cols, tensor=True):
    n = rows * cols
    lines = [
        "  let mut xs: Array[F64] = []",
        "  let mut ys: Array[F64] = []",
        f"  for i in 0..<{n} {{",
        "    let v = (i % 17).to_f64() * 0.25 + 1.0",
        "    xs = xs.push(v)",
        "    ys = ys.push(v * 0.5 + 0.25)",
        "  }",
    ]
    if tensor:
        lines += [
            f"  let a = Tensor[F64, {rows}, {cols}](xs)",
            f"  let b = Tensor[F64, {rows}, {cols}](ys)",
        ]
    return lines


def small_setup(rows, cols):
    n = rows * cols
    xs = [((i % 17) * 0.25 + 1.0) for i in range(n)]
    ys = [(v * 0.5 + 0.25) for v in xs]
    return [
        f"  let a = Tensor[F64, {rows}, {cols}]({xs!r})",
        f"  let b = Tensor[F64, {rows}, {cols}]({ys!r})",
    ]


def chain_source(iterations, small):
    if small:
        setup = small_setup(4, 4)
        rows, cols = 4, 4
    else:
        setup = large_setup(256, 256)
        rows, cols = 256, 256
    return "\n".join(
        [
            "fn main() effects { Console } {",
            *setup,
            "  let mut acc = 0.0",
            f"  for _ in 0..<{iterations} {{",
            "    acc += (((a + b) * a - b) / a).relu().sum()",
            "  }",
            "  println(acc)",
            "}",
        ]
    ) + "\n"


def transpose_source(iterations):
    return "\n".join(
        [
            "fn main() effects { Console } {",
            *large_setup(256, 256)[:-2],
            "  let a = Tensor[F64, 256, 256](xs)",
            "  let mut acc = 0.0",
            f"  for _ in 0..<{iterations} {{",
            "    acc += a.transpose().transpose().sum()",
            "  }",
            "  println(acc)",
            "}",
        ]
    ) + "\n"


def matmul_source(iterations):
    return "\n".join(
        [
            "fn main() effects { Console } {",
            *large_setup(32, 32)[:-2],
            "  let a = Tensor[F64, 32, 32](xs)",
            "  let b = Tensor[F64, 32, 32](ys)",
            "  let mut acc = 0.0",
            f"  for _ in 0..<{iterations} {{",
            "    acc += a.matmul(b).sum()",
            "  }",
            "  println(acc)",
            "}",
        ]
    ) + "\n"


def reduce_source(iterations):
    return "\n".join(
        [
            "fn main() effects { Console } {",
            *large_setup(256, 256)[:-2],
            "  let a = Tensor[F64, 256, 256](xs)",
            "  let mut acc = 0.0",
            f"  for _ in 0..<{iterations} {{",
            "    acc += a.sum() + a.mean() + a.max()",
            "  }",
            "  println(acc)",
            "}",
        ]
    ) + "\n"


def array_source(iterations):
    return "\n".join(
        [
            "fn main() effects { Console } {",
            *large_setup(256, 256, tensor=False),
            "  let mut acc = 0.0",
            f"  for _ in 0..<{iterations} {{",
            "    let mut s = 0.0",
            "    for i in 0..<65536 {",
            "      let x = xs[i]",
            "      let y = ys[i]",
            "      let v = (((x + y) * x - y) / x)",
            "      if v > 0.0 { s += v }",
            "    }",
            "    acc += s",
            "  }",
            "  println(acc)",
            "}",
        ]
    ) + "\n"


CASES = {
    # name: (iterations, source function, trace counts for a small trace N)
    "tensor_small_chain": (50000, lambda n: chain_source(n, True), "chain", 2),
    "tensor_large_chain": (20, lambda n: chain_source(n, False), "chain_large", 2),
    "tensor_transpose": (50, transpose_source, "transpose", 2),
    "tensor_matmul": (500, matmul_source, "matmul", 2),
    "tensor_reduce": (100, reduce_source, "reduce", 2),
    "array_large_loop": (80, array_source, "array", 1),
}


def trace_expected(kind, n):
    if kind == "chain":
        return {"from_array": 2, "add": n, "mul": n, "sub": n, "div": n, "relu": n, "sum": n}
    if kind == "chain_large":
        return {"from_array": 2, "add": n, "mul": n, "sub": n, "div": n, "relu": n, "sum": n}
    if kind == "transpose":
        return {"from_array": 1, "transpose": 2 * n, "sum": n}
    if kind == "matmul":
        return {"from_array": 2, "matmul": n, "sum": n}
    if kind == "reduce":
        return {"from_array": 1, "sum": n, "mean": n, "max": n}
    if kind == "array":
        return {}
    raise ValueError(kind)


def build(cli, folder, name, source, role, cache_root):
    folder.mkdir(parents=True, exist_ok=True)
    cache_root.mkdir(parents=True, exist_ok=True)
    src = folder / f"{name}.shiki"
    src.write_text(source, encoding="utf-8")
    exe = folder / (name + (".exe" if os.name == "nt" else ""))
    trace = folder / f"{name}.{role}.trace.jsonl"
    env = dict(
        os.environ,
        SHIKI_CACHE_DIR=str(cache_root / role),
        SHIKI_PIPELINE_TRACE=str(trace),
    )
    env.pop("SHIKI_TENSOR_TRACE", None)
    subprocess.run(
        [str(cli), "build", str(src), "--target", "native", "--pipeline", "core", "-o", str(exe)],
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        timeout=600,
    )
    line = trace.read_text(encoding="utf-8").strip().splitlines()[-1]
    route = json.loads(line)
    if route.get("actualRoute") != "core" or route.get("requestedPipeline") != "core":
        raise ValueError(f"{name}: pipeline route {route}")
    return exe, {"actualRoute": route["actualRoute"], "frontend": route["frontend"]}


def timed_run(exe, env=None, timeout=600):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [str(exe)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        check=True,
        timeout=timeout,
    )
    elapsed = (time.perf_counter_ns() - start) / 1e6
    return elapsed, result.stdout


def measure(exe, runs):
    env = {k: v for k, v in os.environ.items() if k != "SHIKI_TENSOR_TRACE"}
    # Warm the file/loader caches and discard the first two processes.
    for _ in range(2):
        timed_run(exe, env=env)
    times = []
    output = None
    for _ in range(runs):
        elapsed, data = timed_run(exe, env=env)
        if output is None:
            output = data
        elif data != output:
            raise ValueError(f"{exe}: nondeterministic output")
        times.append(elapsed)
    return statistics.median(times), output


def trace_check(cli, folder, cache_root, name, kind, n):
    source = CASES[name][1](n)
    exe, _ = build(cli, folder, f"trace_{name}", source, "trace", cache_root)
    env = dict(os.environ, SHIKI_TENSOR_TRACE="1")
    timed_run(exe, env=env)
    out = subprocess.run([str(exe)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
                         check=True, timeout=600)
    counts = {}
    for line in out.stderr.decode().splitlines():
        if line.startswith("tensor op="):
            op = line[len("tensor op="):]
            counts[op] = counts.get(op, 0) + 1
    expected = trace_expected(kind, n)
    if counts != expected:
        raise ValueError(f"{name}: tensor trace {counts} != {expected}")
    return counts


def measure_role(cli, folder, role, runs, verify_trace=True):
    cache_root = folder / f"cache-{role}"
    rows = {}
    for name, (iterations, source_fn, kind, trace_n) in CASES.items():
        source = source_fn(iterations)
        exe, route = build(cli, folder, name, source, role, cache_root)
        startup_exe, _ = build(cli, folder, name + "_startup", source_fn(0), role, cache_root)
        total_ms, output = measure(exe, runs)
        startup_ms, _ = measure(startup_exe, runs)
        execution_ms = max(0.0, total_ms - startup_ms)
        rows[name] = {
            "iterations": iterations,
            "startupMs": startup_ms,
            "totalMs": total_ms,
            "executionMs": execution_ms,
            "perIterationUs": execution_ms * 1000.0 / iterations if iterations else 0.0,
            "output": output.decode().strip(),
            "pipeline": route,
        }
        print(
            f"{role:8} {name:22} startup={startup_ms:8.3f}ms total={total_ms:9.3f}ms "
            f"withoutStartup={execution_ms:9.3f}ms perIter={rows[name]['perIterationUs']:9.3f}us",
            file=sys.stderr,
            flush=True,
        )
    # Verify that each tensor case executes the Tensor kernel the expected number of times.
    traces = {}
    if verify_trace:
        for name, (_, _, kind, trace_n) in CASES.items():
            traces[name] = trace_check(cli, folder, cache_root, name, kind, trace_n)
    return rows, traces


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", default=ROOT / "target/release/shiki", type=Path)
    parser.add_argument("--baseline", type=Path, help="older CLI for a before/after comparison")
    parser.add_argument("--runs", default=7, type=int)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    cli = args.cli.resolve()
    if not cli.is_file():
        sys.exit(f"build the CLI first: {cli} is missing")
    baseline = args.baseline.resolve() if args.baseline else None
    if baseline is not None and not baseline.is_file():
        sys.exit(f"baseline CLI is missing: {baseline}")
    report = {
        "schemaVersion": 1,
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "processor": platform.processor(),
            "cpus": os.cpu_count(),
            "python": platform.python_version(),
        },
        "runs": args.runs,
        "cli": str(cli),
    }
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        rows, traces = measure_role(cli, folder / "candidate", "candidate", args.runs)
        report["cases"] = rows
        report["trace"] = traces
        if baseline is not None:
            report["baselineCli"] = str(baseline)
            base_rows, _ = measure_role(
                baseline, folder / "baseline", "baseline", args.runs, verify_trace=False
            )
            for name, row in rows.items():
                if row["output"] != base_rows[name]["output"]:
                    raise ValueError(f"{name}: candidate and baseline outputs differ")
            report["baseline"] = base_rows
            report["speedup"] = {
                name: {
                    "total": base_rows[name]["totalMs"] / rows[name]["totalMs"],
                    "withoutStartup": (
                        base_rows[name]["executionMs"] / rows[name]["executionMs"]
                        if rows[name]["executionMs"] > 0 else None
                    ),
                }
                for name in rows
            }
    text = json.dumps(report, indent=2, sort_keys=True)
    if args.json:
        args.json.write_text(text + "\n", encoding="utf-8")
    print(text)


if __name__ == "__main__":
    main()
