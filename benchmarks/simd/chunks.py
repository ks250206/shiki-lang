"""Build and measure the four Native variants of chunks.shiki (ADR 0327)."""
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import time

CLI = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/shiki").resolve()
DIR = Path(sys.argv[2] if len(sys.argv) > 2 else "target/benchmarks/simd-chunks").resolve()
DIR.mkdir(parents=True, exist_ok=True)
SOURCE = Path(__file__).with_suffix(".shiki").read_text().split("fn main()")[0]
WIDTHS = (1, 3, 4, 5, 1023, 1024, 1025)
HEIGHT = 128
ENV = dict(os.environ, SHIKI_DATA_THREADS="4")
ENV.pop("SHIKI_DATA_GRAIN_NS", None)
ENV.pop("SHIKI_NATIVE_COUNTS", None)


def build(name, body):
    path = DIR / f"{name}.shiki"
    path.write_text(SOURCE + "fn main() effects { Console } {\n" + body + "\n}\n")
    exe = DIR / name
    subprocess.run([CLI, "build", path, "--target", "native", "--pipeline", "core",
                    "-o", exe], env=ENV, stdout=subprocess.DEVNULL, check=True)
    return exe


def measure(exe):
    run = subprocess.run([exe], capture_output=True, check=True,
                         env=dict(ENV, SHIKI_NATIVE_COUNTS="full"))
    (DIR / f"{exe.name}.counts").write_bytes(run.stderr)
    counts = {key: int(n) for key, n in re.findall(r"(\w+_count)=(\d+)", run.stderr.decode())}
    assert counts["alloc_count"] == counts["free_count"]
    assert counts["release_count"] == counts["alloc_count"] + counts["retain_count"]
    samples = []
    for _ in range(5):
        start = time.perf_counter_ns()
        out = subprocess.check_output([exe], env=ENV)
        samples.append((time.perf_counter_ns() - start) / 1e6)
        assert out == run.stdout
    return (f'{statistics.median(samples):.3f} / {counts["alloc_count"]:,} / '
            f'{counts["worker_count"] or 1}')


print("| Kernel | Width | Scalar | Parallel | SIMD | Parallel + SIMD |")
print("|---|---:|---:|---:|---:|---:|")
for width in WIDTHS:
    setup = f"  let w = {width}\n  let a = pixels(w * {HEIGHT})\n"
    for kernel, sobel in (("Threshold", "false"), ("Sobel", "true")):
        name = f"{kernel}-{width}"
        init = setup + f"  let sobel = {sobel}\n"
        compare = init + """  let ref = image(a, w, sobel, false, false)
  let tol = if sobel { 0.000000000001 } else { 0.0 }
  println(ref.len() == a.len()
    && matches_image(ref, image(a, w, sobel, true, false), tol)
    && matches_image(ref, image(a, w, sobel, false, true), tol)
    && matches_image(ref, image(a, w, sobel, true, true), tol))"""
        check = build(name + "-verify", compare)
        assert subprocess.check_output([check], env=ENV) == b"true\n"
        results = []
        for lanes in ("false", "true"):
            for parallel in ("false", "true"):
                body = init + f"  let out = image(a, w, sobel, {parallel}, {lanes})\n"
                body += "  println(out.len())\n  println(out[out.len() / 2 + w / 2])"
                results.append(measure(build(f"{name}-{parallel}-{lanes}", body)))
        print("|", kernel, "|", width, "|", " | ".join(results), "|", flush=True)
