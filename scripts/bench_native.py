"""Measure native build and execution independently, without timing tool setup."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
NUMERIC = """fn main() effects { Console } {
  let mut i = 0
  let mut x = 1.0
  while i < 1000000 {
    x = x * 0.999999 + 0.000003
    i += 1
  }
  println(x)
}
"""
ARRAY = """fn main() effects { Console } {
  let mut xs = [VALUES]
  let mut sum = 0
  for i in 0..<20000 {
    let j = i % xs.len()
    xs[j] += i
    sum += xs[j]
  }
  println(sum)
}
""".replace("VALUES", ", ".join(["0"] * 1024))


def timed(cmd, env):
    start = time.perf_counter_ns()
    result = subprocess.run(cmd, stdout=subprocess.PIPE, env=env, check=True)
    return (time.perf_counter_ns() - start) / 1e6, result.stdout


def bench(cli, case, repeats):
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp)
        env = dict(os.environ, SHIKI_BUILD_CACHE=str(path / "cache"))
        exe = path / ("app.exe" if os.name == "nt" else "app")
        if case == "rust":
            src = path / "hello.rs"
            src.write_text('fn main() { println!("Hello, Shiki!"); }')
            cmd = ["rustc", "--edition=2024", "-Cpanic=abort", "-Cdebuginfo=0",
                   "-Cstrip=symbols", src, "-o", exe]
            expected = b"Hello, Shiki!\n"
        else:
            src = ROOT / "examples/hello.shiki"
            if case != "hello":
                src = path / "main.shiki"
                src.write_text({"numeric": NUMERIC, "array": ARRAY}[case])
            cmd = [cli, "build", src, "--target", "native", "-o", exe]
            expected = None
        builds = [timed(cmd, env)[0] for _ in range(repeats + 1)]
        if expected is None:
            expected = subprocess.check_output([cli, "run", src], env=env)
        runs = []
        for _ in range(repeats):
            elapsed, output = timed([exe], env)
            if output != expected:
                raise ValueError(f"{case}: {output!r} != {expected!r}")
            runs.append(elapsed)
        return dict(case=case, first_ms=builds[0], rebuild_ms=median(builds[1:]),
                    run_ms=median(runs), bytes=exe.stat().st_size,
                    output=expected.decode().strip(), builds_ms=builds, runs_ms=runs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cases", nargs="*", default=["hello", "rust", "numeric", "array"])
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    for name in args.cases:
        print(json.dumps(bench(args.cli.resolve(), name, args.repeats)), flush=True)
