"""Time 25 paired, rustc-free development builds on a Unix host (ADR 0275)."""

import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

CLI = Path(__file__).resolve().parents[1] / "target/release/shiki"
SOURCE = """fn choose(flag: Bool, a: Int, b: Int) -> Int {
    if flag { a + b } else { a }
}
fn main() { let r = choose(false, Int.MAX, 1) }
"""


def main():
    times = {"cold": [], "warm": []}
    with tempfile.TemporaryDirectory() as root:
        work = Path(root)
        (work / "app.shiki").write_text(SOURCE, encoding="utf-8")
        tools = work / "bin"
        tools.mkdir()
        for name in ("cc", "as", "ld", "clang", "xcrun"):
            tool = Path("/usr/bin") / name
            if tool.exists():
                (tools / name).symlink_to(tool)
        env = dict(os.environ, PATH=str(tools), CC="cc")
        assert not shutil.which("rustc", path=env["PATH"])
        args = [CLI, "build", "app.shiki", "--target", "native", "--pipeline", "core", "-o", "app"]
        for i in range(25):
            env["SHIKI_CACHE_DIR"] = str(work / f"cache-{i}")
            for samples in times.values():
                start = time.perf_counter()
                subprocess.run(args, cwd=work, env=env, stdout=subprocess.DEVNULL, check=True)
                samples.append(1000 * (time.perf_counter() - start))
                subprocess.run([work / "app"], check=True)
                (work / "app").unlink()
    for label, samples in times.items():
        print(f"{label} n=25 median={statistics.median(samples):.1f} ms p95={sorted(samples)[23]:.1f} ms")


if __name__ == "__main__":
    main()
