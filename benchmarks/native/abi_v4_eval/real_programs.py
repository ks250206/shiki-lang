"""Issue #618: how much of a real AOT program's cost depends on object layout?

Builds each input once with the shipped compiler (forced core route), keeps its
program.o and runtime.c, then links that same program.o against rewritten
copies of the runtime (variants.py). Output must equal the expected text for
every variant. Two clocks are reported and must not be mixed up: `mainNs` is
elapsed time in main() (CLOCK_MONOTONIC, printed by the program), `cpuNs` is
user + system CPU time of the whole process (wait4). With --stage2 the input is the self-hosted compiler itself.

Shipped code loads scalar fields at 48 * k, so typed payloads need their own
program.o. --typed DIR names target/release of a scratch checkout with
typed_codegen.patch applied; it adds the `packed-` variants, and `codegen-h80`
as the control for the patch itself.
"""
import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from variants import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from native_measure import metadata  # noqa: E402

FLAGS = ["-std=gnu11", "-O3", "-DNDEBUG", "-DSHIKI_EXPECTED_ABI=3", "-g0", "-fno-ident",
         "-fno-strict-aliasing", "-w"]
ANY = ["h80", "h72", "h96", "h112", "h144", "codegen-h80", "packed-h80", "packed-h72"]
# Programs whose CLIF never loads from a Header may also move its fields. Their
# typed code is static (8 * k, no stride load), so it has no unpacked control.
FREE = [v for v in ANY if v != "codegen-h80"] + ["h48", "packed-h48"]
REPEAT = {"adt": 40}  # runs per sample: this program takes 0.3 ms
INPUTS = {
    "trees": ("benchmarks/native/fixed_adt/trees.shiki", b"34282027\n", FREE),
    "adt": ("benchmarks/native/baseline/adt.shiki", b"502500\n", ANY),
    # Supplementary and chosen to favour smaller objects: a large live tree.
    "live": ("benchmarks/native/abi_v4_eval/live_tree.shiki", b"171798691840\n", FREE),
}

def capture(cli, source, folder, static=False):
    """Build with a cc wrapper that keeps the linker inputs."""
    tools = folder / "tools"
    tools.mkdir(parents=True)
    cc = tools / "cc"
    cc.write_text('#!/bin/sh\nfor a in "$@"; do case "$a" in *program.o|*runtime.c) '
                  f'cp -f "$a" "{folder}/";; esac; done\nexec /usr/bin/cc "$@"\n')
    cc.chmod(0o755)
    env = dict(os.environ, PATH=f"{tools}:{os.environ['PATH']}",
               **({"SHIKI_EVAL_STATIC": "1"} if static else {}),
               SHIKI_CACHE_DIR=str(folder / "cache"), SHIKI_BUILD_CACHE=str(folder / "cache"))
    subprocess.run([cli, "build", source, "--target", "native", "--pipeline", "core",
                    "-o", folder / "shipped"], env=env, check=True, stdout=subprocess.DEVNULL)
    return folder / "program.o", (folder / "runtime.c").read_text()


def typed(variant):
    return variant.startswith(("packed-", "codegen-"))


def emit(release, core, folder):
    """The scratch code generator's program.o for an existing core.json."""
    folder.mkdir()
    shutil.copy(core, folder / "core.json")
    (folder / "deterministic").touch()
    code = ("import ctypes,sys;p=sys.argv[2];l=ctypes.CDLL(sys.argv[1]);f=l.shiki_emit_v1;"
            "f.argtypes=[ctypes.POINTER(ctypes.c_int64),ctypes.c_size_t];f.restype=ctypes.c_int64;"
            "sys.exit(int(f((ctypes.c_int64*len(p))(*map(ord,p)),len(p))))")
    subprocess.run([sys.executable, "-c", code, release / "libshiki_compiler.so", folder],
                   check=True)
    return folder / "program.o"


def link(folder, obj, source, variant, extra=None):
    out = folder / variant
    out.mkdir()
    (out / "runtime.c").write_text(patch(source, variant))
    main, libs = out / "runtime.c", []
    if extra:  # the self-hosted compiler includes runtime.c from its host shim
        main = out / "compiler_host.c"
        main.write_bytes((extra / "compiler_host.c").read_bytes())
        library = extra / "libshiki_compiler.so"
        libs = [library, f"-Wl,-rpath,{library.parent.resolve()}"]
    subprocess.run(["cc", *FLAGS, "-c", main, "-o", out / "runtime.o"], check=True)
    subprocess.run(["cc", obj, out / "runtime.o", *libs, "-lm", "-lpthread", "-o", out / "app"],
                   check=True)
    return out / "app"


def execute(args, env=None, cwd=None):
    full = dict(os.environ, SHIKI_NATIVE_TIMINGS="1", **(env or {}))
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic_ns()
        with subprocess.Popen(args, env=full, cwd=cwd, stdout=out, stderr=err) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        wall = time.monotonic_ns() - start
        out.seek(0)
        err.seek(0)
        stdout, stderr = out.read(), err.read().decode(errors="replace")
    if child.returncode:
        raise SystemExit(f"{args}: exit {child.returncode}\n{stderr[-2000:]}")
    timing = re.search(r"shiki_main_ns=(\d+)", stderr)
    peak = re.search(r"image_peak_bytes=(\d+)", stderr)
    return stdout, dict(  # mainNs and wallNs are elapsed, cpuNs is CPU time
        cpuNs=int((usage.ru_utime + usage.ru_stime) * 1e9), wallNs=wall,
        mainNs=int(timing[1]) if timing else None,
        rssKiB=int(peak[1]) // 1024 if peak and int(peak[1]) else usage.ru_maxrss), stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--stage2", type=Path,
                        help="captured Stage 2 artifacts (selfhost_determinism.py capture)")
    parser.add_argument("--source", default="compiler/main.shiki", help="what Stage 2 checks")
    parser.add_argument("--typed", type=Path, help="target/release with typed_codegen.patch applied")
    parser.add_argument("--variants", help="comma-separated subset")
    parser.add_argument("--inputs", default="trees,adt,live")
    parser.add_argument("--jobs", type=int, default=1,
                        help="run this many variants at once, for peak RSS only: timings of "
                             "concurrent runs are not comparable")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    report = dict(schemaVersion=1, issue=618, host=metadata("release"), flags=FLAGS,
                  loadBefore=os.getloadavg(), rounds=args.rounds, jobs=args.jobs, inputs={})
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)

        def pick(names):
            chosen = args.variants.split(",") if args.variants else names
            return [v for v in names if v in chosen and (args.typed or not typed(v))]

        def links(folder, objects, source, names, extra=None):
            with ThreadPoolExecutor(3) as pool:
                return dict(zip(names, pool.map(
                    lambda v: link(folder, objects[typed(v)], source, v, extra), names)))

        def build(path, folder, names):
            obj, source = capture(args.cli.resolve(), ROOT / path, folder)
            objects = {False: obj}
            if args.typed:
                objects[True], same = capture(args.typed.resolve() / "shiki", ROOT / path,
                                              folder / "typed", names is FREE)
                if same != source:
                    raise SystemExit(f"{path}: --typed was built from another runtime")
            return links(folder, objects, source, pick(names))
        jobs = {}  # name -> (expected, {variant: argv}, cwd)
        if args.stage2:
            objects = {False: args.stage2 / "program.o"}
            if args.typed:
                objects[True] = emit(args.typed.resolve(), args.stage2 / "core.json", work / "typed")
            apps = links(work, objects, (args.stage2 / "runtime.c").read_text(), pick(ANY), args.stage2)
            # `check` prints little, so compare the Core text each variant emits too.
            for path, _, _ in INPUTS.values():
                texts = {execute([a, "build", path, "--target", "native", "--pipeline", "core",
                                  "--emit", "core"], cwd=ROOT)[0] for a in apps.values()}
                if len(texts) != 1 or len(texts.pop()) < 1000:
                    raise SystemExit(f"stage2 variants emit different Core for {path}")
            jobs[f"stage2-check {args.source}"] = (None, {v: [a, "check", args.source] for v, a in apps.items()}, ROOT)
        else:
            wanted = args.inputs.split(",")
            for name, (path, expected, names) in INPUTS.items():
                if name not in wanted:
                    continue
                apps = build(path, work / name, names)
                jobs[name] = (expected, {v: [a] for v, a in apps.items()}, None)
        for name, (expected, runs, cwd) in jobs.items():
            report["inputs"][name] = measure(name, expected, runs, cwd, args.rounds, args.jobs)
    report["loadAfter"] = os.getloadavg()
    if args.json:
        args.json.write_text(json.dumps(report) + "\n")
    show(report)


def measure(name, expected, runs, cwd, rounds, jobs):
    rows = {v: dict(samples=[]) for v in runs}
    reference = expected
    with ThreadPoolExecutor(jobs) as pool:  # counters and correctness, one untimed run
        counted = list(pool.map(lambda argv: execute(argv, {"SHIKI_NATIVE_COUNTS": "full"}, cwd),
                                runs.values()))
    for variant, (out, _, err) in zip(runs, counted):
        if reference is None:
            reference = out
        if out != reference:
            raise SystemExit(f"{name} {variant}: output differs")
        line = re.search(r"native_counts (.*)", err)
        rows[variant]["counts"] = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", line[1])} if line else None
    names = list(runs)
    for i in range(rounds + (jobs == 1)):  # the first sequential round is a warm-up
        k = i % len(names)
        order = names[k:] + names[:k]
        if i % 2:
            order.reverse()

        def once(variant):
            total = []
            for _ in range(REPEAT.get(name, 1)):
                out, sample, _ = execute(runs[variant], None, cwd)
                if out != reference:
                    raise SystemExit(f"{name} {variant}: output differs")
                total.append(sample)
            return {k: total[0][k] and statistics.median(t[k] for t in total) for k in sample}
        with ThreadPoolExecutor(jobs) as pool:
            for variant, sample in zip(order, pool.map(once, order)):
                if i or jobs > 1:
                    rows[variant]["samples"].append(sample)
    for row in rows.values():
        for key in ("cpuNs", "mainNs", "rssKiB"):
            values = [s[key] for s in row["samples"] if s[key] is not None]
            row[key] = dict(median=statistics.median(values), min=min(values), max=max(values)) if values else None
    return rows


def show(report):
    for name, rows in report["inputs"].items():
        base = rows["h80"]
        print(f"\n{name}\n| variant | elapsed main ms, median (min) | process CPU ms, median (min) | RSS KiB | calloc B | objects |"
              "\n|---|---:|---:|---:|---:|---:|")
        for variant, row in rows.items():
            cells = []
            for key in ("mainNs", "cpuNs"):
                v, b = row[key], base[key]
                cells.append("-" if not v else f"{v['median'] / 1e6:.1f} ({v['min'] / 1e6:.1f}) "
                             f"{v['median'] / b['median'] - 1:+.1%} / {v['min'] / b['min'] - 1:+.1%}")
            rss = row["rssKiB"]["median"]
            counts = row["counts"] or {}
            print(f"| {variant} | {cells[0]} | {cells[1]} | {rss:.0f} {rss / base['rssKiB']['median'] - 1:+.1%} | "
                  f"{counts.get('calloc_bytes', 0)} | {counts.get('alloc_count', 0)} |")
    if report.get("jobs", 1) > 1:
        print("variants ran concurrently: timings are inconclusive, use peak RSS only")
    print("load", report["loadBefore"], report["loadAfter"])


if __name__ == "__main__":
    main()
