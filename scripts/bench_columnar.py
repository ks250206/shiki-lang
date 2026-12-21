#!/usr/bin/env python3
"""Profile ks250206/benchmarks-shiki@5c9e6c6 db-benchmark/db_benchmark.shiki.

Run with the original file, a release host CLI and a Stage 2 compiler. Native
Core doesn't expose Clock, so bracket the same statements with console markers
and measure receipt in the parent. Do full output comparisons outside timing.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import time

SOURCE = "3d849fbe4648f9ca4de91654f9511dd8183590199c8d99570e29090eda0c7f69"
PHASES = [
    "generate", "pack+validate+dims", "null_count",
    "Q1 group", "Q1 sum", "Q2 group", "Q2 mean", "Q3 group",
    "Q3 sum", "Q3 mean", "Q3 count", "Q4 max+sort", "J1", "J2",
    "extract", "mask", "gather", "filtered mean",
]
VERIFY = '''
  println(q1.strings("id1")?.values)
  println(q1.ints("v1")?.values)
  println(q2.floats("v3")?.values)
  println(q3_sum.strings("id3")?.values)
  println(q3_sum.ints("v1")?.values)
  println(q3_mean.floats("v3")?.values)
  println(q3_cnt.ints("v1")?.values)
  println(q4_sorted.strings("id1")?.values)
  println(q4_sorted.floats("v3")?.values)
  println(f1.floats("v3")?.values)
  println(j1.floats("w1")?.values)
  println(j2.floats("w2")?.values)
  println(filtered.ints("v1")?.values)
'''


def instrument(source):
    if hashlib.sha256(source.encode()).hexdigest() != SOURCE:
        raise ValueError("expected db_benchmark.shiki at 5c9e6c6")
    source = source.replace("async fn main", "fn main").replace("Async, Clock, Console", "Console")
    source = source.replace("fn build_fact_table(n: Int) -> Result[data.DataFrame, String] {",
                            "fn build_fact_table(n: Int) -> Result[data.DataFrame, String] effects { Console } {")
    source = re.sub(r"  let t\w+ = await Clock.*", '  println("start")', source)
    source = re.sub(r"  let \w+_ms = .*Clock.*", "", source)
    source = re.sub(r'\w+_ms.to_fixed\(2\).unwrap\(\)', '""', source)
    split = '  println("split")\n  println("start")\n'
    for line in ["  data.frame([", "  let q1 =", "  let q2 =", "  let q3_sum =",
                 "  let q3_mean =", "  let q3_cnt =", "  let mut mask =",
                 "  let filtered =", "  let f1 ="]:
        source = source.replace(line, split + line, 1)
    return source.replace("  // Q1: sum", '  println("start")\n  println(df.floats("v3")?.null_count())\n  // Q1: sum')


def measure(command, threads):
    mac = sys.platform == "darwin"
    timer = ["/usr/bin/time", "-l"] if mac else ["/usr/bin/time", "-f", "%M maximum resident"]
    start = time.monotonic()
    samples = []
    output = bytearray()
    mark = None
    with subprocess.Popen(timer + command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env=dict(os.environ, SHIKI_DATA_THREADS=threads)) as proc:
        for line in proc.stdout:
            now = time.monotonic()
            if line == b"start\n":
                mark = now
            elif mark is not None:
                samples.append((now - mark) * 1000)
                mark = None
            output.extend(line)
        report = proc.stderr.read().decode()
        if proc.wait() or len(samples) != len(PHASES):
            raise RuntimeError(report)
    rss = int(re.search(r"(\d+)\s+maximum resident", report)[1]) / (1048576 if mac else 1024)
    return output, samples + [(time.monotonic() - start) * 1000, rss]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--host", default="target/release/shiki")
    parser.add_argument("--stage2", required=True)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    body = instrument(args.source.read_text())
    with tempfile.TemporaryDirectory() as folder:
        for verify in [False, True]:
            path = Path(folder) / ("verify.shiki" if verify else "time.shiki")
            path.write_text(body.replace("  Ok(())", VERIFY + "  Ok(())") if verify else body)
            native = path.with_suffix("")
            subprocess.run([args.stage2, "build", path, "--target", "native", "--pipeline",
                            "core", "--explain", "-o", native], check=True)
            expected = None
            for mode in ["interpreter", "1", "4"]:
                command = ([args.host, "run", "--pipeline", "legacy", "--target", "interpreter", path]
                           if mode == "interpreter" else [native])
                results = []
                for _ in range(1 if verify else args.runs):
                    if verify:
                        output = subprocess.check_output(command, env=dict(os.environ, SHIKI_DATA_THREADS=mode))
                    else:
                        output, row = measure(command, mode)
                        results.append(row)
                    if expected is None:
                        expected = output
                    if output != expected:
                        raise RuntimeError(f"output mismatch for {mode}")
                if verify:
                    print(mode, len(output), hashlib.sha256(output).hexdigest())
                else:
                    values = [round(statistics.median(col), 2) for col in zip(*results)]
                    print(mode, dict(zip(PHASES + ["total ms", "peak MiB"], values)), flush=True)


if __name__ == "__main__":
    main()
