"""Issue #618: compare prototype object layouts on identical inputs.

Every design is the same C source built with another -DDESIGN. Counters come
from a separate build, so no timed binary carries them. See README.md.
"""
import argparse
import hashlib
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from native_measure import metadata  # noqa: E402

DESIGNS = ["v3-separate", "v3-inline", "typed80", "typed40", "slots40"]
BASE = "v3-inline"
# workload, mode, n, uses the atomic (SHIKI_PARALLEL) build
CASES = [
    ("point", "dyn", 200_000, 0), ("point", "direct", 200_000, 0),
    ("churn", "dyn", 400_000, 0), ("churn", "direct", 400_000, 0),
    ("tree", "dyn", 16, 0), ("tree", "direct", 16, 0), ("chain", "dyn", 4, 0),
    ("view", "dyn", 1_000_000, 0), ("text", "dyn", 200_000, 0), ("map", "dyn", 60_000, 0),
    ("mixed", "dyn", 100_000, 0), ("mixed", "direct", 100_000, 0),
    ("shared", "dyn", 100_000, 0), ("shared", "dyn", 100_000, 1),
]
DIRECT = ["direct_point", "direct_point_sum", "direct_leaf", "direct_branch", "direct_mixed"]


def label(case):
    name, mode, _, atomic = case
    return name + ("/direct" if mode == "direct" else "") + ("/atomic" if atomic else "")


def compile_all(work, cc):
    jobs = []
    for i, design in enumerate(DESIGNS, 1):
        for kind, flags in (("time", ["-DNDEBUG"]), ("atomic", ["-DNDEBUG", "-DSHIKI_PARALLEL"]),
                            ("count", ["-DCOUNT"])):
            out = work / f"{design}-{kind}"
            jobs.append([cc, "-std=c99", "-O3", "-Wall", "-Wextra", "-Werror",
                         "-Wno-unused-function", f"-DDESIGN={i}", *flags,
                         HERE / "proto.c", "-pthread", "-o", out])
    with ThreadPoolExecutor(3) as pool:
        list(pool.map(lambda args: subprocess.run(args, check=True), jobs))


def run(exe, case, preload):
    env = dict(os.environ)
    if preload:
        env["LD_PRELOAD"] = preload
    p = subprocess.run([exe, "run", *map(str, case[:3])], env=env, capture_output=True, check=True)
    return json.loads(p.stdout)


def code_bytes(exe):
    """Machine code of the statically typed constructors and readers."""
    out = subprocess.run(["nm", "-S", "--defined-only", exe], capture_output=True, text=True)
    sizes = {f[3]: int(f[1], 16) for line in out.stdout.splitlines() if len(f := line.split()) == 4}
    return {name: sizes[name] for name in DIRECT if name in sizes}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=15)
    parser.add_argument("--cc", default="cc")
    parser.add_argument("--preload", help="another allocator, e.g. libjemalloc.so.2")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    host = metadata("prototype")
    host["compiler"] = subprocess.run([args.cc, "--version"], capture_output=True,
                                      text=True, check=True).stdout.splitlines()[0]
    host["allocator"] = args.preload or " ".join(platform.libc_ver())
    host["loadBefore"] = os.getloadavg()
    digest = hashlib.sha256()  # gitSha alone does not identify an edited tree
    for name in ("layout.h", "objects.h", "structures.h", "proto.c"):
        digest.update((HERE / name).read_bytes())
    host["prototypeSha256"] = digest.hexdigest()
    rows = {}
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        compile_all(work, args.cc)
        for design in DESIGNS:
            subprocess.run([work / f"{design}-count", "check"], check=True, stdout=subprocess.DEVNULL)
        code = {d: code_bytes(work / f"{d}-time") for d in DESIGNS}
        for case in CASES:
            counts = {d: run(work / f"{d}-count", case, args.preload) for d in DESIGNS}
            if len({r["sum"] for r in counts.values()}) != 1:
                raise SystemExit(f"{label(case)}: results differ between designs")
            rows[label(case)] = {
                d: dict(counts={k: v for k, v in r.items() if not k.endswith("Ns")
                                and not k.startswith("rss")}, samples=[], rssKiB=[])
                for d, r in counts.items()}
        # One discarded round, then rotate both the direction and the first
        # design: no layout always runs right after the same neighbour.
        for i in range(args.rounds + 1):
            order = DESIGNS[i % 5:] + DESIGNS[:i % 5]
            for case in (CASES if i % 2 else reversed(CASES)):
                for design in (order if i % 2 else reversed(order)):
                    r = run(work / f"{design}-{'atomic' if case[3] else 'time'}", case, args.preload)
                    row = rows[label(case)][design]
                    if r["sum"] != row["counts"]["sum"]:
                        raise SystemExit(f"{label(case)} {design}: wrong result")
                    if i:
                        row["samples"].append([r["buildNs"], r["useNs"], r["dropNs"]])
                        row["rssKiB"].append(r["rssPeakKiB"] - r["rssBaseKiB"])
    host["loadAfter"] = os.getloadavg()
    for row in rows.values():
        for r in row.values():
            totals = [sum(s) for s in r["samples"]]
            r["cpuNs"] = dict(median=statistics.median(totals), min=min(totals), max=max(totals),
                              phases=[statistics.median(p) for p in zip(*r["samples"])])
            r["rssKiB"] = statistics.median(r["rssKiB"])
    report = dict(schemaVersion=1, issue=618, host=host, rounds=args.rounds,
                  codeBytes=code, workloads=rows)
    if args.json:
        args.json.write_text(json.dumps(report) + "\n")
    show(report)


def show(report):
    def table(title, value, form):
        print(f"\n{title}\n| input | " + " | ".join(DESIGNS) + " |\n|---|" + "---:|" * 5)
        for name, row in report["workloads"].items():
            base = value(row[BASE])
            print(f"| {name} | " + " | ".join(
                form(value(row[d])) + (f" ({value(row[d]) / base - 1:+.0%})" if base and d != BASE else "")
                for d in DESIGNS) + " |")
    print(json.dumps(report["host"]))
    table("CPU ms, median", lambda r: r["cpuNs"]["median"], lambda v: f"{v / 1e6:.2f}")
    table("CPU ms, min", lambda r: r["cpuNs"]["min"], lambda v: f"{v / 1e6:.2f}")
    table("Peak requested KiB", lambda r: r["counts"]["peak"], lambda v: f"{v / 1024:.0f}")
    table("Peak usable KiB", lambda r: r["counts"]["peak_usable"], lambda v: f"{v / 1024:.0f}")
    table("Peak RSS over baseline KiB", lambda r: r["rssKiB"], lambda v: f"{v:.0f}")
    table("Payload bytes written + copied, KiB",
          lambda r: r["counts"]["written"] + r["counts"]["copied"], lambda v: f"{v / 1024:.0f}")
    table("Allocator requests", lambda r: r["counts"]["requests"], str)
    print("\nMachine code bytes: " + json.dumps(report["codeBytes"]))
    for name, row in report["workloads"].items():
        c = row[BASE]["counts"]
        print(f"{name}: objects={c['objects']} retains={c['retains']} releases={c['releases']}")


if __name__ == "__main__":
    main()
