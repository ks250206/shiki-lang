#!/usr/bin/env python3
"""Native ABI v4 measurement companion for #801. See ADR 0441."""
import argparse
import concurrent.futures
import json
import os
import shutil
import statistics
import tempfile
from pathlib import Path

import bench_v012 as b

WATCH = ("Maze::Generator", "Etc::CacheSimulation", "Etc::NeuralNet",
         "Etc::TextRaytracer", "CLBG::Nbody", "Binarytrees::Arena")
TIMEOUT = 300
SCHEMA_KIND = "v013-abiv4-baseline"


def configs(input_name):
    return {cfg["name"]: cfg for cfg in json.loads((b.ARENA_DIR / input_name).read_text())}


def task_dir(work, name, input_name):
    folder = work / input_name / name.replace("::", "_")
    folder.mkdir(parents=True, exist_ok=True)
    shutil.copy(b.ARENA_DIR / "policy.json", folder)
    (folder / "task.json").write_text(json.dumps([configs(input_name)[name]], indent=2) + "\n")
    return folder


def arena_run(exe, folder, name, cpus, *, go=False, counts=False, timeout=TIMEOUT):
    args = ["task.json"] if go else ["--policy", "policy.json", "--", "task.json"]
    extra = {} if go else {"SHIKI_NATIVE_COUNTS": "full"} if counts else {"SHIKI_NATIVE_TIMINGS": "1"}
    result, _, wall, rss = b.observed(
        ["taskset", "-c", cpus, str(exe), *args], cwd=folder,
        env=b._exec_env(extra=extra), timeout=timeout,
    )
    if result.timed_out and not go:
        return dict(timedOut=True, timeoutSeconds=timeout, seconds=None, wallNs=None)
    ok, times, _ = b.parse_langarena_output(result.stdout.decode(), [name])
    stderr = result.stderr.decode(errors="replace")
    if result.returncode or not ok:
        raise RuntimeError(f"{name} failed: {result.stdout!r} {stderr[-500:]}")
    row = dict(timedOut=False, seconds=times[name], wallNs=wall)
    if counts:
        row["counts"] = b.parse_native_counts(stderr)
        if not row["counts"]:
            raise RuntimeError(f"missing counters for {name}")
    elif not go:
        row["peakRssBytes"] = b.parse_image_peak_bytes(stderr, rss)
    return row


def measure_task(work, name, cpus, exe, go_exe=None):
    folder = task_dir(work, name, "run.js")
    s = arena_run(exe, folder, name, cpus)
    row = dict(cpus=cpus, timedOut=s["timedOut"], shikiSeconds=s["seconds"],
               shikiWallMedianNs=s["wallNs"], shikiPeakRssBytes=s.get("peakRssBytes"))
    if s["timedOut"]:
        row["timeoutSeconds"] = TIMEOUT
    if go_exe:
        g = arena_run(go_exe, folder, name, cpus, go=True)
        row.update(goSeconds=g["seconds"], goWallMedianNs=g["wallNs"],
                   ratioVsGo=None if s["timedOut"] else round(s["seconds"] / g["seconds"], 4))
    print(name, row, flush=True)
    (folder / "result.json").write_text(json.dumps(row))
    return row


def pair(i):
    return f"{2*i},{2*i+1}"


def before(work, exe):
    with concurrent.futures.ThreadPoolExecutor(len(WATCH)) as pool:
        jobs = [pool.submit(measure_task, work, n, pair(i), exe) for i, n in enumerate(WATCH)]
        return {n: job.result() for n, job in zip(WATCH, jobs)}


def measure_arena(work, cli, reference, *, serial=False):
    b.verify_pinned_checkout(reference, b.LANGARENA_PINNED_SHA)
    if (reference / "run.js").read_bytes() != (b.ARENA_DIR / "run.js").read_bytes():
        raise ValueError("LangArena inputs differ")
    go = b._build_go(".", reference / "golang", work / "go-arena")
    meta, exe = b._build_shiki_core(cli, b.ARENA_DIR / "main.shiki", work / "core")
    meta["goSha256"] = b.file_digest(go)
    (work / "meta.json").write_text(json.dumps(meta))
    names = list(configs("run.js"))
    matrix = [n for n in names if n.startswith("Matmul::")]
    if serial:
        # ADR 0446. Include process startup and warmup in the same 300 s limit.
        for name in names:
            measure_task(work, name, "0-15" if name in matrix else pair(0), exe, go)
        return
    # Start long tasks first. Keep each Shiki/Go pair on the same cores.
    history = json.loads((b.ROOT / "benchmarks/v012/baseline-a.json").read_text())
    prior = history["suites"]["langarena"]["inputs"]["run.js"]["tasks"]
    pending = iter(sorted((n for n in names if n not in WATCH and n not in matrix),
                          key=lambda n: prior[n]["shikiSeconds"], reverse=True))

    def worker(i):
        measure_task(work, WATCH[i], pair(i), exe, go)
        for name in pending:
            measure_task(work, name, pair(i), exe, go)

    with concurrent.futures.ThreadPoolExecutor(len(WATCH)) as pool:
        list(pool.map(worker, range(len(WATCH))))
    for name in matrix:
        measure_task(work, name, "0-15", exe, go)


def measure_external(work, cli, reference):
    # Reserve four physical cores for the external suite, including Go.
    os.sched_setaffinity(0, range(12, 16))
    b.verify_pinned_checkout(reference, b.EXTERNAL_PINNED_SHA)
    module = b._load_external_module(reference)
    for bench in module.BENCHMARKS:
        for rows in ([100_000, 1_000_000] if bench.suite == "1brc" else [None]):
            key = bench.slug if rows != 1_000_000 else "onebrc_million"
            print("Measuring", key, flush=True)
            data = b.measure_external(
                cli, work / key, external_dir=reference, program_filter=bench.name,
                warmup=1, iterations=3, attribute=True, perf_stat=False, timeout=TIMEOUT,
                allow_unpinned=False, extra_env=None, onebrc_rows=rows,
            )
            row = data["programs"][bench.name]
            if not row["countsVerified"] or not row["counts"]:
                raise ValueError(f"invalid counters for {key}")
            print(key, row["ratioVsGo"], flush=True)
            (work / f"{key}.json").write_text(json.dumps(row))


def parse_perf_report(text, limit=5):
    """Parse perf report -F overhead,symbol -t '|' (self samples only)."""
    symbols = []
    for line in text.splitlines():
        value, sep, symbol = line.partition("|")
        if not sep or not symbol.strip():
            continue
        try:
            percent = float(value.strip().removesuffix("%"))
        except ValueError:
            continue
        if 0 < percent <= 100:
            symbols.append(dict(selfPercent=percent, symbol=b.sanitize_text(symbol.strip())))
    return sorted(symbols, key=lambda s: -s["selfPercent"])[:limit]


def perf_record(cmd, cwd, timeout=TIMEOUT):
    """Keep samples transient. No event counts or estimates enter this result."""
    perf = shutil.which("perf")
    if not perf:
        return dict(status="unavailable", reason="perf not found")
    env = b._exec_env(extra={"LC_ALL": "C"})
    with tempfile.TemporaryDirectory() as tmp:
        data = str(Path(tmp) / "perf.data")
        record = [perf, "record", "-e", "cycles:u", "-o", data, "--", *cmd]
        report = [perf, "report", "--stdio", "--no-children", "-i", data,
                  "-F", "overhead,symbol", "-t", "|"]
        for phase, args in (("record", record), ("report", report)):
            result, _, _, _ = b.observed(args, cwd=cwd, env=env, timeout=timeout)
            if result.returncode:
                err = result.stderr.decode(errors="replace")
                reason = "timeout" if result.timed_out else "command failed"
                if "Access to performance monitoring" in err or "Permission denied" in err:
                    reason = "cycles:u access denied"
                return dict(status="unavailable", phase=phase, reason=reason, exitCode=result.returncode)
        symbols = parse_perf_report(result.stdout.decode(errors="replace"))
        if not symbols:
            return dict(status="unavailable", reason="no parseable self samples")
        return dict(status="measured", symbols=symbols)


def read(path):
    return json.loads(path.read_text())


def arena_summary(rows):
    timeouts = [name for name, row in rows.items() if row["timedOut"]]
    ratios = [r["ratioVsGo"] for r in rows.values() if not r["timedOut"]]
    if not all(r and r > 0 for r in ratios):
        raise ValueError("missing ratio")
    wall_ratios = [(r["timeoutSeconds"] * 1e9 if r["timedOut"] else r["shikiWallMedianNs"])
                   / r["goWallMedianNs"] for r in rows.values()]
    return dict(allTaskWallGeomeanFloorVsGo=b.geometric_mean(wall_ratios), taskCount=len(rows),
                completedTaskCount=len(ratios), timedOutTasks=timeouts,
                geomeanRatioVsGo=b.geometric_mean(ratios), tasks=rows)


def compare_v012(rows):
    """Use the same completed tasks and the same wall-time censoring rule on both hosts."""
    previous = read(b.ROOT / "benchmarks/v012/baseline-a.json")
    old = previous["suites"]["langarena"]["inputs"]["run.js"]["tasks"]
    if old.keys() != rows.keys():
        raise ValueError("LangArena task sets differ from baseline A")
    common = [n for n in rows if not rows[n]["timedOut"] and not old[n]["timedOut"]]
    return dict(
        commonCount=len(common),
        previousCommonRatio=b.geometric_mean([old[n]["ratioVsGo"] for n in common]),
        currentCommonRatio=b.geometric_mean([rows[n]["ratioVsGo"] for n in common]),
        previousWallFloor=arena_summary(old)["allTaskWallGeomeanFloorVsGo"],
        newTimeouts={n: old[n]["shikiWallMedianNs"] / 1e9 for n in rows
                     if rows[n]["timedOut"] and not old[n]["timedOut"]},
    )


def load_suites(work, reference):
    names = configs("run.js")
    rows = {n: read(work / "arena/run.js" / n.replace("::", "_") / "result.json") for n in names}
    baseline = {n: read(work / "v3/run.js" / n.replace("::", "_") / "result.json") for n in WATCH}
    old_build = read(work / "v3/meta.json")
    old_build.setdefault("gitSha", None)
    la = dict(build=read(work / "arena/meta.json"), inputs={"run.js": arena_summary(rows)},
              beforeAbiV4=dict(build=old_build, tasks=baseline), comparisonV012=compare_v012(rows))
    ext = work / "external"
    b.verify_pinned_checkout(reference, b.EXTERNAL_PINNED_SHA)
    programs = {p.name: read(ext / f"{p.slug}.json") for p in b._load_external_module(reference).BENCHMARKS}
    if len(rows) != 50 or len(programs) != 11:
        raise ValueError("unexpected suite size")
    external = dict(warmup=1, iterations=3, programs=programs, programCount=len(programs),
                    geomeanRatioVsGo=b.geometric_mean([p["ratioVsGo"] for p in programs.values()]),
                    onebrcMillion=read(ext / "onebrc_million.json"))
    for p in [*programs.values(), external["onebrcMillion"]]:
        p["attribution"] = b.classify_bottlenecks(p["counts"], p["shikiWall"]["medianNs"] / 1e6)
    return dict(langarena=la, external=external)


def profile_arena(work, name, row, instrumented, cpu):
    exe = work / "core/app"
    folder = task_dir(work, name, "run.js")
    wall = row["shikiWallMedianNs"]
    run = None
    if wall:
        run = arena_run(instrumented, folder, name, cpu, counts=True, timeout=600)
    if run is None or run["timedOut"]:
        # A timeout yields no complete process counters. Re-measure *both*
        # binaries on the smaller input, never mix test.js counts with run.js time.
        folder = task_dir(work, name, "test.js")
        wall = arena_run(exe, folder, name, cpu)["wallNs"]
        run = arena_run(instrumented, folder, name, cpu, counts=True)
    if not wall or run["timedOut"]:
        raise RuntimeError(f"no matched attribution sample for {name}")
    # Profile the same input as the counters, skipping known full-size timeouts.
    cmd = [str(exe), "--policy", "policy.json", "--", "task.json"]
    perf_folder = folder
    sample = perf_record(cmd, perf_folder)
    if sample.get("reason") == "timeout" and folder.parent.name == "run.js":
        perf_folder = task_dir(work, name, "test.js")
        sample = perf_record(cmd, perf_folder)
    sample["input"] = perf_folder.parent.name
    return dict(input=folder.parent.name, counts=run["counts"], instrumentedWallNs=run["wallNs"],
                counterEstimate=b.classify_bottlenecks(run["counts"], wall / 1e6), perfRecord=sample)


def timeout_comparison(work, suites):
    """Diagnostic only. Never substitute these times for censored run.js rows."""
    run = suites["langarena"]["inputs"]["run.js"]
    small = {}
    for name in run["timedOutTasks"]:
        if name not in WATCH:
            continue
        folder = task_dir(work / "supplement", name, "test.js")
        samples = {"v3": [], "v4": []}
        for i in range(3):
            for abi in (("v3", "v4") if i % 2 == 0 else ("v4", "v3")):
                exe = work / ("v3/app" if abi == "v3" else "arena/core/app")
                sample = arena_run(exe, folder, name, run["tasks"][name]["cpus"])
                if sample["timedOut"]:
                    raise RuntimeError(f"{name} timed out on test.js")
                samples[abi].append(sample["seconds"])
        small[name] = samples
    (work / "small.json").write_text(json.dumps(small))


def profile(work, cli, reference, suites):
    timeout_comparison(work, suites)
    ranking = b.rank_slowest_vs_go({"suites": suites}, top_n=15)
    arena = work / "arena"
    meta, inst = b._build_shiki_core(cli, b.ARENA_DIR / "main.shiki", arena / "counts", instrumented=True)
    programs = {p.name: p for p in b._load_external_module(reference).BENCHMARKS}

    def collect(i, item):
        name = item["workload"]
        print("Profiling", name, flush=True)
        if item["suite"] == "external":
            p = programs[name]
            exe = work / "external" / p.slug / "external" / p.slug / "shiki-core/app"
            args = (["--policy", p.policy, "--"] if p.policy else []) + p.args
            sample = perf_record([str(exe), *args], reference / p.suite)
            data = dict(input="external", counts=item["counts"],
                        counterEstimate=item["attribution"], perfRecord=sample)
        else:
            row = suites["langarena"]["inputs"]["run.js"]["tasks"][name]
            data = profile_arena(arena, name, row, inst, str(i))
        print("Profiled", name, data["input"], flush=True)
        (work / f"profile-{i}.json").write_text(json.dumps(dict(workload=name, **data)))

    with concurrent.futures.ThreadPoolExecutor(15) as pool:
        results = [pool.submit(collect, i, row) for i, row in enumerate(ranking)]
        for future in results:
            future.result()
    (work / "profiles-build.json").write_text(json.dumps(meta))


def assemble(work, cli, stage2, reference, external):
    suites = load_suites(work, external)
    suites["langarena"]["countsBuild"] = read(work / "profiles-build.json")
    suites["langarena"]["timeoutTestJsSeconds"] = read(work / "small.json")
    ranking = b.rank_slowest_vs_go({"suites": suites}, top_n=15)
    profiles = []
    for i, item in enumerate(ranking):
        data = read(work / f"profile-{i}.json")
        if data["workload"] != item["workload"]:
            raise ValueError("profile does not match ranking")
        profiles.append(dict(rank=i+1, ratioVsGo=item["ratioVsGo"], timedOut=item["timedOut"], **data))
    b.verify_pinned_checkout(reference, b.LANGARENA_PINNED_SHA)
    prov = b.collect_provenance(cli, stage2, reference, external)
    prov["env"]["CARGO_BUILD_JOBS"] = os.environ.get("CARGO_BUILD_JOBS")
    prov.update(companionSha256=b.file_digest(Path(__file__)), buildProfile="release",
                perfVersion=b._cmd_first_line(["perf", "--version"]),
                perfEventParanoid=b._cmd_first_line(["cat", "/proc/sys/kernel/perf_event_paranoid"]))
    settings = dict(timeoutSeconds=TIMEOUT, langarenaIterations=1, langarenaWorkers=len(WATCH),
                    externalCpus="12-15", perfEvent="cycles:u", perfChildren=False)
    return b.sanitize_obj(dict(schemaKind=SCHEMA_KIND, schemaVersion=b.SCHEMA_VERSION,
                               label="baseline-abiv4", provenance=prov,
                               settings=settings, suites=suites, topSlowestVsGo=profiles))


def render(report):
    prov = report["provenance"]
    ext = report["suites"]["external"]
    la = report["suites"]["langarena"]
    run = la["inputs"]["run.js"]
    profiles = report["topSlowestVsGo"]
    lines = [
        "# Native ABI v4 baseline · #801",
        "",
        f"**External 11** {ext['geomeanRatioVsGo']:.2f}× Go · "
        f"**LangArena** {run['geomeanRatioVsGo']:.2f}× Go "
        f"({run['completedTaskCount']}/50 completed, {len(run['timedOutTasks'])} timeouts).",
        "",
        f"Stage 2 Native Core, release `{prov['gitSha']}`. {prov['osSummary']}, {prov['cpu']}. "
        f"{prov['goVersion']}, {prov['rustcVersion']}, {prov['ccVersion']}.",
        "",
        "See [ADR 0441](../../specification/0441-native-abiv4-baseline-and-perf-attribution.md) "
        "for CPU assignment, limitations and reproduction. [JSON samples and counters](baseline-abiv4.json).",
        "",
        "## External programs",
        "",
        f"Reference `{prov['externalSha'][:12]}`. Median of three runs after one warmup. "
        "Ratios above 1 favor Go. SciMark uses Go/Shiki MFLOPS. "
        "The million-row extension is excluded from the geometric mean.",
        "",
        "| Program | Shiki ms | Go ms | Ratio | Allocs | RC ops | CoW bytes | Estimated unexplained |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    programs = {**ext["programs"], "1brc/onebrc (1M)": ext["onebrcMillion"]}
    for name, p in programs.items():
        raw, der = p["counts"]["raw"], p["counts"]["derived"]
        label = name + " (100k)" if name == "1brc/onebrc" else name
        lines.append(f"| {label} | {p['shikiWallMs']:.3f} | {p['goWallMs']:.3f} | {p['ratioVsGo']:.2f}× "
                     f"| {raw['alloc_count']:,} | {der['rc_ops']:,} | {der['cow_bytes']:,} "
                     f"| {p['attribution']['shares']['unexplained_compute']:.3%} |")
    sci = programs["scimark/scimark"]
    lines += ["", "### SciMark 2.0", "", "| Kernel | Shiki MFLOPS | Go MFLOPS | Go/Shiki |",
              "| --- | ---: | ---: | ---: |"]
    for name, p in {**sci["kernels"], "Composite": sci}.items():
        lines.append(f"| {name} | {p['shikiMflops']:.2f} | {p['goMflops']:.2f} | {p['ratioVsGo']:.2f}× |")
    lines += ["", "## LangArena `run.js`", "",
              f"Reference `{prov['langarenaSha'][:12]}`. One checksum-verified internal time per completed task "
              "after built-in warmup. Timeout applies to the entire process. "
              "Only completed pairs enter the internal-time geometric mean.", "",
              f"Across all 50 tasks, the **process wall time** geometric mean has a lower bound of "
              f"approximately {run['allTaskWallGeomeanFloorVsGo']:.2f}× Go. This uses 300 s for each "
              "timeout and includes warmup and startup for both languages.", ""]
    notes = prov.get("measurementNotes", {})
    if "matmul" in notes:
        lines += [notes["matmul"], ""]
    if not la["beforeAbiV4"]["build"].get("gitSha"):
        lines += ["The ABI v3 column uses a pre-existing compiler binary whose build commit was unrecorded.", ""]
    lines += ["| Task | ABI v3 s (subset) | ABI v4 s | Go s | v4 / Go | v4 peak MiB |",
              "| --- | ---: | ---: | ---: | ---: | ---: |"]

    def seconds(row):
        if row is None:
            return "—"
        return "TIMEOUT (300 s)" if row["timedOut"] else f"{row['shikiSeconds']:.3f}"

    for name, row in run["tasks"].items():
        before_row = la["beforeAbiV4"]["tasks"].get(name)
        ratio = "—" if row["timedOut"] else f"{row['ratioVsGo']:.2f}×"
        peak = row["shikiPeakRssBytes"]
        rss = f"{peak/2**20:.1f}" if peak else "—"
        lines.append(f"| {name} | {seconds(before_row)} | {seconds(row)} | {row['goSeconds']:.3f} "
                     f"| {ratio} | {rss} |")
    if comparison := la.get("comparisonV012"):
        lines += ["", "### Comparison with [v0.12 baseline A](../v012/baseline-a.md)", "",
                  f"Across the {comparison['commonCount']} tasks completed in both runs, the internal-time "
                  f"geometric mean changed from {comparison['previousCommonRatio']:.2f}× to "
                  f"{comparison['currentCommonRatio']:.2f}× Go. The all-50 process wall-time lower bound "
                  f"changed from {comparison['previousWallFloor']:.2f}× to "
                  f"{run['allTaskWallGeomeanFloorVsGo']:.2f}× Go.", ""]
        for name, previous_wall in comparison["newTimeouts"].items():
            previous_abi = la["beforeAbiV4"]["tasks"].get(name)
            versions = "both ABI v3 and ABI v4" if previous_abi and previous_abi["timedOut"] else "ABI v4"
            lines.append(f"- `{name}` completed in {previous_wall:.3f} s on the Ryzen 7 8745H in v0.12 "
                         f"but hit the 300 s process limit under {versions} on this host.")
        lines += ["", "Baseline A ran unpinned. This run used six workers pinned to CPU pairs on a different host. "
                  "The comparison cannot isolate the effect of the ABI."]
    if la["timeoutTestJsSeconds"]:
        lines += ["", "### Timed-out cases on smaller inputs", "",
                  "Diagnostic `test.js` medians of three internal times. Excluded from all ratios above.", ""]
        if "diagnostic" in notes:
            lines += [notes["diagnostic"], ""]
        lines += ["| Task | ABI v3 s | ABI v4 s |", "| --- | ---: | ---: |"]
        for name, samples in la["timeoutTestJsSeconds"].items():
            lines.append(f"| {name} | {statistics.median(samples['v3']):.3f} "
                         f"| {statistics.median(samples['v4']):.3f} |")
    lines += ["", "## Top 15 · runtime counter estimates", "",
              "Timeouts first, then descending slowdown. Shares use matching uninstrumented process wall time. "
              "The unexplained share includes computation and any uncounted cost. "
              "A capped row exceeded the wall budget before scaling. Smaller inputs are labeled.", "",
              "| # | Task | Input | Allocs | RC ops | CoW bytes | Heap | RC | Copy | Frame | Opcode/sync | Unexplained | Capped |",
              "| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |"]
    for p in profiles:
        raw, der = p["counts"]["raw"], p["counts"]["derived"]
        estimate = p["counterEstimate"]
        shares = " | ".join(f"{estimate['shares'][key]:.2%}" for key in (
            "heap_alloc", "rc_traffic", "cow_copy", "frame_init", "opcode_sync", "unexplained_compute"))
        lines.append(f"| {p['rank']} | {p['workload']} | {p['input']} | {raw['alloc_count']:,} "
                     f"| {der['rc_ops']:,} | {der['cow_bytes']:,} | {shares} | {'yes' if estimate['capped'] else 'no'} |")
    lines += ["", "## Hardware profiles · `perf record`", "",
              f"{prov['perfVersion'] or 'perf missing'}, `perf_event_paranoid={prov['perfEventParanoid']}`. "
              "Only measured self samples appear here.", ""]
    reasons = {p["perfRecord"].get("reason") for p in profiles}
    if len(reasons) == 1 and None not in reasons:
        lines.append(f"All {len(profiles)} profiles unavailable ({reasons.pop()}). No hot symbols measured.")
        return "\n".join(lines) + "\n"
    lines += ["| Workload | Perf input | Top symbols (self %) or reason unavailable |", "| --- | --- | --- |"]
    for p in profiles:
        perf = p["perfRecord"]
        value = perf.get("reason") or ", ".join(f"{s['symbol']} ({s['selfPercent']:.2f}%)"
                                               for s in perf["symbols"])
        lines.append(f"| {p['workload']} | {perf.get('input', p['input'])} | {value.replace('|', '&#124;')} |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("before", "arena", "arena-serial", "external", "profile", "report"))
    parser.add_argument("--cli", type=Path, default=Path("target/release/shiki"))
    parser.add_argument("--stage2", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True, help="fresh scratch directory shared by all phases")
    parser.add_argument("--out", type=Path, default=Path("benchmarks/v013/baseline-abiv4"))
    args = parser.parse_args()
    cli, stage2 = args.cli.resolve(strict=True), args.stage2.resolve(strict=True)
    os.environ["SHIKI_STAGE2_BIN"] = str(stage2)
    work = args.work.resolve()
    reference = work / "LangArena"
    external = work / "benchmarks-shiki"
    if args.phase == "before":
        folder = work / "v3"
        meta, exe = b._build_shiki_core(cli, b.ARENA_DIR / "main.shiki", folder)
        meta.update(cliSha256=b.file_digest(cli), stage2Sha256=b.file_digest(stage2),
                    bridgeSha256=b.file_digest(stage2.with_name("libshiki_compiler.so")))
        (folder / "meta.json").write_text(json.dumps(meta))
        before(folder, exe)
    elif args.phase in ("arena", "arena-serial"):
        measure_arena(work / "arena", cli, reference, serial=args.phase == "arena-serial")
    elif args.phase == "external":
        measure_external(work / "external", cli, external)
    elif args.phase == "profile":
        profile(work, cli, external, load_suites(work, external))
    else:
        report = assemble(work, cli, stage2, reference, external)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.with_suffix(".json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
        args.out.with_suffix(".md").write_text(render(report))


if __name__ == "__main__":
    main()
