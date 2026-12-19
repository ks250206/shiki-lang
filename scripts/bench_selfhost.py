"""ADR 0302. Measure std.geometry and the portable WasmGC host."""

import gzip
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / "target/release/shiki"
SRC = ROOT / "crates/shiki-cli/tests/wasmgc/std/geometry.shiki"


def measure(*args):
    times = []
    for _ in range(11):
        start = time.perf_counter()
        data = subprocess.check_output([CLI, *args])
        times.append((time.perf_counter() - start) * 1000)
    print(args[0], args[-1], "median/p95 ms", statistics.median(times), max(times))
    return data


def sizes(label, paths):
    data = [p.read_bytes() for p in paths]
    print(
        label,
        "raw/gzip",
        sum(map(len, data)),
        sum(len(gzip.compress(d, compresslevel=9, mtime=0)) for d in data),
    )


def main():
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "geometry.wasm"
        measure("build", SRC, "--target", "wasm-gc", "-o", out)
        if measure("run", SRC) != measure("run", SRC, "--target", "wasm-gc"):
            raise ValueError("geometry outputs differ")
        sizes("geometry.wasm", [out])
        base = ROOT / "crates/shiki-cli/src/backend"
        sizes("host.mjs", [base / "wasmgc/host.mjs"])
        sizes(
            "host with imports",
            [*sorted((base / "wasmgc").glob("*.mjs")), base / "javascript/fmath.mjs"],
        )


if __name__ == "__main__":
    main()
