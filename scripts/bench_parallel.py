#!/usr/bin/env python3
"""Compare the array-worker scheduler of issue #614 with an earlier revision.

  python3 scripts/bench_parallel.py phases --base d5cf2c8
  python3 scripts/bench_parallel.py programs --base-stage BASE.exe --stage NEW.exe

`phases` builds benchmarks/parallel/phases.c against both revisions' C
runtime and prints one Markdown row per input: fixed is the base, tuned the
working tree, and +pool replaces thread creation by parked threads that are
never reset (a lower bound for a persistent pool). `programs` builds the
Shiki programs next to it with two Stage 1 compilers and runs them.
Run on an idle host. Needs a built shiki-rt for the generated case.inc.
"""
import argparse
import ctypes
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
BENCH = ROOT / "benchmarks/parallel"
RUNTIME = "crates/shiki-rt/c"


def run(*args, **options):
    done = subprocess.run(args, text=True, capture_output=True, **options)
    if done.returncode:
        raise SystemExit(f"{' '.join(args)}: {done.stdout}{done.stderr}")
    return done.stdout


def compile_phases(tmp, base, cc):
    old = tmp / "base"
    old.mkdir()
    for path in run("git", "ls-tree", "--name-only", base, RUNTIME + "/", cwd=ROOT).split():
        (old / Path(path).name).write_text(run("git", "show", f"{base}:{path}", cwd=ROOT))
    tables = max(ROOT.glob("target/*/build/shiki-rt*/**/case.inc"), key=lambda p: p.stat().st_mtime)
    out = {}
    for name, runtime, pool in [("fixed", old, 0), ("fixed+pool", old, 1),
                                ("tuned", ROOT / RUNTIME, 0), ("tuned+pool", ROOT / RUNTIME, 1)]:
        exe = tmp / name
        run(cc, "-O2", "-std=c99", "-w", *(["-DPOOL"] if pool else []), "-I", str(runtime),
            "-I", str(tables.parent), str(BENCH / "phases.c"), "-o", str(exe), "-lm", "-pthread")
        out[name] = exe
    source = (ROOT / RUNTIME / "columnar.c").read_text()
    low = source.replace("DF_GRAIN = 65536", "DF_GRAIN = 2048")
    assert low != source
    (tmp / "columnar_low.c").write_text(low)
    out["columnar"] = tmp / "columnar"
    run(cc, "-O2", "-std=c99", "-w", "-I", str(ROOT / RUNTIME), "-I", str(tables.parent), "-I", str(tmp),
        str(BENCH / "columnar_split.c"), "-o", str(out["columnar"]), "-lm", "-pthread")
    return out


def at_once(exe, n, cost, cpus):
    return sample(exe, n, cost, cpus, env={"SHIKI_DATA_GRAIN_NS": "0"})


def sample(exe, n, cost, cpus, skew=0, env=None):
    # About a quarter of a second of serial work, between 40 and 1000 calls.
    calls = min(1000, max(40, int(2.5e8 / (n * (1 + cost) + 2e5))))
    text = run(str(exe), str(n), str(cost), str(cpus), str(calls), str(skew),
               env=dict(os.environ, SHIKI_DATA_THREADS=str(cpus), **(env or {})))
    return {k: float(v) for k, v in re.findall(r"(\w+)=([\d.]+)", text)}


def phases(options):
    with tempfile.TemporaryDirectory() as directory:
        exes = compile_phases(Path(directory), options.base, options.cc)
        columnar = exes.pop("columnar")
        full = os.cpu_count()
        print(f"\nBreak-even on {full} CPUs, p50 (p99) in us, helper threads started per call\n")
        print("| elements | rounds | serial | " + " | ".join(exes) + " | tuned merge, split at once |")
        print("| --: | --: | --: |" + " --: |" * (len(exes) + 1))
        for cost in (0, 30, 1000):
            for n in (16, 512, 4096, 65536) + ((1048576,) if cost < 1000 else ()):
                row = [sample(exes["fixed"], n, cost, 1)] + [sample(e, n, cost, full) for e in exes.values()]
                row.append(at_once(exes["tuned"], n, cost, full))
                cells = [f"{r['wall_p50']:.1f} ({r['wall_p99']:.1f})"
                         + (f" {r['threads']:.1f}t" if i else "") for i, r in enumerate(row)]
                print(f"| {n} | {cost} | " + " | ".join(cells) + " |", flush=True)
        print("\nPhases, p50 in us; busy and CPU are sums over threads, peak RSS in MiB\n")
        keys = ["wall_p50", "prepare", "spawn", "compute", "wait", "merge", "busy", "cpu_us", "peak", "parts", "rss_mib"]
        print("| input | build | " + " | ".join(keys) + " |\n| --- | --- |" + " --: |" * len(keys))
        for n, cost in ((512, 0), (65536, 0), (65536, 30), (4096, 1000), (65536, 1000)):
            for name, exe in exes.items():
                r = sample(exe, n, cost, full)
                print(f"| {n} x {cost} | {name} | " + " | ".join(f"{r[k]:.1f}" for k in keys) + " |", flush=True)
        print("\nCore budgets and uneven elements, p50 in us\n")
        print("| input | build | " + " | ".join(f"{c} CPUs" for c in (1, 2, 4, 8, full)) + " |")
        print("| --- | --- |" + " --: |" * 5)
        for label, n, cost, skew in (("65536 x 30", 65536, 30, 0), ("4096 x 1000", 4096, 1000, 0),
                                     ("4096 x 0..2000", 4096, 1000, 1)):
            for name in ("fixed", "tuned"):
                row = [sample(exes[name], n, cost, c, skew)["wall_p50"] for c in (1, 2, 4, 8, full)]
                print(f"| {label} | {name} | " + " | ".join(f"{v:.0f}" for v in row) + " |", flush=True)
        print("\nSHIKI_DATA_GRAIN_NS, p50 (CPU) in us\n")
        grains = (2500, 5000, 10000, 20000, 40000)
        print("| input | " + " | ".join(map(str, grains)) + " |\n| --- |" + " --: |" * len(grains))
        for n, cost in ((4096, 30), (512, 1000), (65536, 30), (4096, 1000)):
            row = [sample(exes["tuned"], n, cost, full, env={"SHIKI_DATA_GRAIN_NS": str(g)}) for g in grains]
            print(f"| {n} x {cost} | " + " | ".join(f"{r['wall_p50']:.0f} ({r['cpu_us']:.0f})" for r in row) + " |", flush=True)
        print("\nColumnar with 1 and 4 threads and no minimum length, p50 in us\n")
        print("| rows | group 1 | group 4 | count 1 | count 4 | join 1 | join 4 |\n| --: |" + " --: |" * 6)
        one, four = ([line.split() for line in run(str(columnar), t).splitlines()] for t in "14")
        for a, b in zip(one, four):
            print("| " + " | ".join([a[0]] + [v for pair in zip(a[1:], b[1:]) for v in pair]) + " |")


# Name, body of main, and what the printed numbers mean.
SCENARIOS = {
    # 2000 sections that are too light to split.
    "light x 2000": """  let xs = (0..<1024).collect()
  let start = await now()
  let mut sum = 0
  for r in 0..<2000 { sum = (sum + total(xs.par_map(fn(x: Int) { x + r }))) % 1000000007 }
  println(sum)
  println(await now() - start)""",
    "standalone": """  let (sum, ns) = await compute(20000, 40)
  println(sum)
  println(ns)""",
    # Sections of 8 elements around sections of 4096.
    "nested 8 x 4096": """  let start = await now()
  let mut sum = 0
  for _ in 0..<20 { sum = (sum + grid(8, 4096)) % 1000000007 }
  println(sum)
  println(await now() - start)""",
    "4 tasks compute": """  let start = await now()
  let parts = await Task.all([1, 2, 3, 4], 4, fn(i: Int) { compute(20000, 10) })
  println(parts.iter().fold(0, fn(a: Int, p: (Int, Int)) { a + p.0 }))
  println(await now() - start)""",
    "traffic alone": """  let late = await traffic(150)
  println(late.len())
  println(0)
  for xs in late { for x in xs { println(x) } }""",
    "traffic + compute": """  let ((sum, ns), late) = await Task.zip(compute(20000, 60), traffic(150))
  println(sum)
  println(ns)
  for xs in late { for x in xs { println(x) } }""",
    # One long section under a time limit: how long after 20 ms it returns.
    "cancel after 20 ms": """  let xs = (0..<400000).collect()
  let start = await now()
  println((await Task.timeout(20, section(xs))).is_err())
  println(await now() - start - 20000000)""",
}


def quantile(values, q):
    values = sorted(values)
    return values[min(len(values) - 1, int(q * len(values)))]


def programs(options):
    source = (BENCH / "programs.shiki").read_text()
    full = os.cpu_count()
    print(f"\n{full} CPUs. Medians of {options.runs} runs\n")
    print("| scenario | data, async threads | build | ms | late p50 / p99 us | CPU ms | peak RSS MiB | peak threads |")
    print("| --- | --- | --- | --: | --: | --: | --: | --: |")
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        for index, (name, body) in enumerate(SCENARIOS.items()):
            if options.only not in name:
                continue
            exes = {}
            for build, stage in (("base", options.base_stage), ("tuned", options.stage)):
                folder = tmp / f"{build}{index}"
                folder.mkdir()
                (folder / "main.shiki").write_text(
                    f"{source}\nasync fn main() effects {{ Async, Clock, Console }} {{\n{body}\n}}\n")
                run(str(Path(stage).resolve()), "build", "main.shiki", "--target", "native",
                    "--pipeline", "core", "-o", "main", cwd=folder)
                exes[build] = folder / "main"
            answers = set()
            for data, workers in ((1, 1), (2, 2), (4, 4), (8, 8), (full, full)):
                if options.quick and data not in (2, full):
                    continue
                env = dict(os.environ, SHIKI_DATA_THREADS=str(data), SHIKI_ASYNC_WORKERS=str(workers))
                rows = {build: ([], [], [], [], []) for build in exes}
                # The builds alternate, so that other load on the host meets both.
                for turn in range(options.runs + 1):
                    for build, exe in exes.items():
                        wall, late, cpu, rss, threads = rows[build]
                        with subprocess.Popen([exe], stdout=subprocess.PIPE, text=True, env=env) as child:
                            # Count threads in a run of its own, which is not timed.
                            most = None if turn else watch(child)
                            lines = child.stdout.read().split("\n")
                            _, status, use = os.wait4(child.pid, 0)
                            child.returncode = status
                        assert status == 0
                        if most:
                            threads.append(most())
                            continue
                        answers.add(lines[0])
                        wall.append(int(lines[1]) / 1e6)
                        late.append([int(x) / 1e3 for x in lines[2:] if x])
                        cpu.append((use.ru_utime + use.ru_stime) * 1e3)
                        rss.append(use.ru_maxrss / (1 << 20 if os.uname().sysname == "Darwin" else 1 << 10))
                for build, (wall, late, cpu, rss, threads) in rows.items():
                    delay = " / ".join(f"{statistics.median(quantile(xs, q) for xs in late):.0f}"
                                       for q in (.5, .99)) if late[0] else "-"
                    print(f"| {name} | {data}, {workers} | {build} | {statistics.median(wall):.1f} | {delay} | "
                          f"{statistics.median(cpu):.0f} | {max(rss):.1f} | {max(threads)} |", flush=True)
            assert len(answers) == 1, (name, answers)


def thread_count(pid):
    """Threads of a process, 0 when it has ended."""
    if os.uname().sysname != "Darwin":
        try:
            return int(re.search(r"Threads:\s*(\d+)", Path(f"/proc/{pid}/status").read_text())[1])
        except (OSError, TypeError):
            return 0
    info = (ctypes.c_int32 * 24)()  # struct proc_taskinfo; pti_threadnum is word 21
    size = ctypes.CDLL(None).proc_pidinfo(pid, 4, ctypes.c_uint64(0), info, ctypes.sizeof(info))
    return info[21] if size == ctypes.sizeof(info) else 0


def watch(child):
    """Sample the thread count until the child ends."""
    most = [1]

    def sampler():
        while count := thread_count(child.pid):
            most[0] = max(most[0], count)
            time.sleep(0.001)
    thread = threading.Thread(target=sampler, daemon=True)
    thread.start()

    def finish():
        thread.join(1)
        return most[0]
    return finish


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mode", choices=["phases", "programs"])
    parser.add_argument("--base", default="d5cf2c8")
    parser.add_argument("--cc", default="cc")
    parser.add_argument("--base-stage", help="Stage 1 compiler of the base revision (example stage1)")
    parser.add_argument("--stage", help="Stage 1 compiler of the working tree")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--only", default="", help="scenarios whose name contains this text")
    parser.add_argument("--quick", action="store_true", help="only 2 threads and all CPUs")
    arguments = parser.parse_args()
    {"phases": phases, "programs": programs}[arguments.mode](arguments)
