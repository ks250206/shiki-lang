#!/usr/bin/env python3
"""Integrated Native benchmarks: a deterministic gate and full measurements (#620, ADR 0369).

  check           routes, output, diagnostics and structural metrics. Reads no clock, for pull requests
  record          interleaved timings with an A/A control, memory, builds and HTTP, scheduled or local
  compare         two reports: exact for structure, only a hint to measure again for times
  update-budgets  write the structural metrics of this platform to benchmarks/regression/budgets.json

    export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2
    python3 -B scripts/bench_regression.py check --json check.json
    python3 -B scripts/bench_regression.py record --json record.json --markdown record.md
    python3 -B scripts/bench_regression.py record --baseline-cli OLD/shiki --baseline-stage2 OLD/stage2

See benchmarks/README.md for the rules and for what to do when a check fails.
"""
import argparse
import http.client
import json
import os
import platform
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from pathlib import Path

import bench_policy as policy
import bench_stage2_native
import native_measure
from native_measure import ROOT, digest, file_digest, metadata
from selfhost_determinism import capture

FOLDER = ROOT / "benchmarks/regression"
EXE = ".exe" if os.name == "nt" else ""
SCHEMA = 1
# The compiler has at most 8192 instances (ADR 0265, ADR 0296).
COMPILER = "compiler/main.shiki"
# How a status of native_measure is reported. The route has its own verdict (#591).
FAILURES = {"unrecorded": "route_missing", "legacy_fallback": "fallback", "legacy": "fallback",
            "rejected": "route_refused", "unsupported": "route_refused", "build_failed": "build_failed",
            "checksum_mismatch": "output_mismatch", "execution_failed": "execution_failed",
            "timeout": "timeout", "unverified": "not_executed"}
# These passes have their own variable (ADR 0333).
NATIVE_PASSES = {"slot-sync", "value-ops", "option-repr", "simd"}
# `record` measures these besides the cases. --case selects them by name.
WHOLE = ("cli-check", "self-build", "web")
ROUTE_FAILURES = {"route_missing", "fallback", "route_refused", "wrong_frontend"}


def read_json(path):
    """Standard JSON only: no NaN or Infinity, and no key twice, as a bad merge would leave it."""
    def refuse(text):
        raise ValueError(f"{text} is not JSON")

    def unique(pairs):
        if len(dict(pairs)) != len(pairs):
            raise ValueError("repeated key")
        return dict(pairs)
    try:
        return json.loads(path.read_text(encoding="utf-8"), parse_constant=refuse, object_pairs_hook=unique)
    except (OSError, ValueError) as exc:
        raise policy.PolicyError(f"{path.name}: {exc}") from exc


def relative(path):
    return Path(os.path.relpath(path, ROOT)).as_posix()


# --- Cases ----------------------------------------------------------------------------------------

@dataclass
class Case:
    id: str
    source: Path
    stdout: bytes
    group: str
    issues: list
    gate: bool = True
    scale: str = "full"
    args: list = field(default_factory=list)
    directory: Path | None = None
    mask: list = field(default_factory=list)
    scheduled: bool = False

    def normalize(self, output):
        """Replace the parts of the output that are times. Everything else has to match exactly."""
        text = output.decode("utf-8", "replace")
        for pattern, value in self.mask:
            text = re.sub(pattern, value, text, flags=re.M)
        return text.encode()


def load_suite(path=FOLDER / "suite.json"):
    data = read_json(path)
    if data["schemaVersion"] != SCHEMA:
        raise policy.PolicyError("suite.json: unknown schemaVersion")
    cases, seen = [], set()
    for group in data["groups"]:
        shared = dict(group=group["id"], gate=group.get("gate", True))
        if "cases" in group:
            rows = [(ROOT / c["source"], c, (ROOT / c["stdoutFile"]).read_text(encoding="utf-8")
                     if "stdoutFile" in c else c["stdout"]) for c in group["cases"]]
        else:
            manifest = ROOT / group["manifest"] if "manifest" in group else None
            rows = [(source, {}, stdout) for source, stdout in
                    bench_stage2_native.inputs(group.get("suite"), manifest).items()]
        for source, row, stdout in rows:
            source = source.resolve()
            if source in seen:  # A manifest may repeat an input of another one.
                continue
            seen.add(source)
            cases.append(Case(
                relative(source).removeprefix("benchmarks/").removesuffix(".shiki"), source, stdout.encode(),
                issues=row.get("issues", group.get("issues", [])), scale=row.get("scale", "full"),
                args=row.get("args", []), mask=row.get("mask", []),
                directory=ROOT / row["directory"] if "directory" in row else None,
                scheduled=relative(source) in data["scheduled"], **shared))
    return cases, data


def select(cases, wanted, everything):
    rows = [c for c in cases if (everything or c.gate or wanted) and
            (not wanted or any(w in c.id or w == c.group for w in wanted))]
    if not rows and not (everything and any(w in name for w in wanted for name in WHOLE)):
        raise SystemExit("no case is selected")
    return rows


# --- Compilers ------------------------------------------------------------------------------------

@dataclass
class Arm:
    name: str
    cli: Path
    stage2: Path | None
    revision: str | None
    disabled: str = ""

    def env(self):
        # None removes the variable: a baseline must not reach the Stage 2 of the current arm.
        # A `stage0` from the shell of the user must not reach any arm.
        env = {"SHIKI_STAGE2_BIN": str(self.stage2) if self.stage2 else None, "SHIKI_FRONTEND": "stage2"}
        passes = [p for p in self.disabled.split(",") if p]
        for name, chosen in (("SHIKI_OPT_DISABLE", [p for p in passes if p not in NATIVE_PASSES]),
                             ("SHIKI_NATIVE_OPT_DISABLE", [p for p in passes if p in NATIVE_PASSES])):
            if chosen:
                env[name] = ",".join(chosen)
        return env

    def full_env(self):
        return {k: v for k, v in {**native_measure.clean_env(), **self.env()}.items() if v is not None}

    def record(self):
        return dict(revision=self.revision, cliSha256=file_digest(self.cli),
                    stage2Sha256=file_digest(self.stage2) if self.stage2 else None, disabledPasses=self.disabled)


def git(*args):
    try:
        return subprocess.check_output(["git", *args], cwd=ROOT, stderr=subprocess.DEVNULL, text=True).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def current_arm(args):
    stage2 = args.stage2 or os.environ.get("SHIKI_STAGE2_BIN")
    for path in filter(None, (args.cli, stage2)):
        if not Path(path).is_file():
            raise SystemExit(f"no compiler at {path}. See benchmarks/README.md")
    return Arm("current", args.cli.resolve(), Path(stage2).resolve() if stage2 else None,
               args.revision or git("rev-parse", "HEAD"))


def platform_key():
    machine = platform.machine().lower()
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    return system + "-" + {"amd64": "x86_64", "aarch64": "arm64"}.get(machine, machine)


def first_line(*command):
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=60)
        return (done.stdout or done.stderr).splitlines()[0].strip()
    except (OSError, IndexError, subprocess.TimeoutExpired):
        return None


def load_now():
    """Load average, or the share of busy CPU time during one second on Windows."""
    if hasattr(os, "getloadavg"):
        return {"loadAverage": list(os.getloadavg())}
    import ctypes

    def times():
        idle, kernel, user = (ctypes.c_uint64() for _ in range(3))
        ctypes.windll.kernel32.GetSystemTimes(*map(ctypes.byref, (idle, kernel, user)))
        return idle.value, kernel.value + user.value  # Kernel time includes idle time.
    (idle, total), _, (idle2, total2) = times(), time.sleep(1), times()
    return {"busyShare": round(1 - (idle2 - idle) / max(total2 - total, 1), 3)}


def pin(cpus):
    """Restrict this process and its children to some CPUs, such as the fast cores of a hybrid CPU."""
    first, _, last = cpus.partition("-")
    chosen = set(range(int(first), int(last or first) + 1))
    if hasattr(os, "sched_setaffinity"):
        os.sched_setaffinity(0, chosen)
    elif sys.platform == "win32":
        import ctypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.GetCurrentProcess.restype = ctypes.c_void_p
        kernel.SetProcessAffinityMask.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
        if not kernel.SetProcessAffinityMask(kernel.GetCurrentProcess(), sum(1 << i for i in chosen)):
            raise SystemExit(f"--cpus {cpus}: {ctypes.WinError(ctypes.get_last_error())}")
    else:
        raise SystemExit("--cpus is not available on this system")


def host(args):
    status = git("status", "--porcelain")
    return dict(metadata(args.cli.resolve().parent.name), platformKey=platform_key(),
                dirty=None if status is None else bool(status), rustc=first_line("rustc", "-V"),
                cc=first_line(os.environ.get("CC") or ("clang" if os.name == "nt" else "cc"), "--version"),
                python=platform.python_version(), dataThreads=os.environ["SHIKI_DATA_THREADS"],
                cpus=getattr(args, "cpus", None), order="interleaved")


def shown(command, work):
    """A command without private paths."""
    text = [str(c) for c in command]
    for path, name in ((str(work or ""), "WORK"), (str(ROOT), "."), (str(Path.home()), "~")):
        # Either kind of slash may have been typed on Windows.
        for form in {path, path.replace("\\", "/")} - {""}:
            text = [t.replace(form, name) for t in text]
    return [t.replace("\\", "/") for t in text]


def explain(row):
    """Why a build or run failed. Without a route, only the diagnostic of the compiler tells the cause."""
    lines = [line for line in row.get("diagnostic", "").splitlines() if line and not line.startswith("shiki cache ")]
    return "; ".join(dict.fromkeys([str(row["reason"]), *lines]))[-600:]


def failure_kind(row):
    # The program ran and printed the right output, but not its counters or times.
    if row["status"] == "unrecorded" and row["executionStatus"] == "verified":
        return "missing_metric"
    return FAILURES[row["status"]]


def own_cache(folder):
    """Variables that keep a build apart from the cache of the user."""
    return {"SHIKI_CACHE_DIR": str(folder), "SHIKI_BUILD_CACHE": str(folder)}


# --- Deterministic checks -------------------------------------------------------------------------

def core_functions(arm, source, work, cache, timeout):
    """Number of instances in the Core that Stage 2 compiled. None if it cannot be read."""
    folder = work / "temps"
    command = [arm.cli, "build", source, "--target", "native", "--pipeline", "core", "--save-temps", folder,
               "-o", work / ("temps-app" + EXE)]
    result, *_ = native_measure.observed(command, {**arm.full_env(), **own_cache(cache)}, timeout)
    if result.returncode or not (folder / "core.json").is_file():
        return None
    return len(json.loads((folder / "core.json").read_text(encoding="utf-8"))["core"]["functions"])


def structure_of(row, functions):
    counts = row.get("counts") or {}
    values = {k: counts.get(k) for k in policy.STRUCTURE}
    kinds = ("malloc", "calloc", "realloc")
    for name, unit in (("requests", "_count"), ("requested_bytes", "_bytes")):
        parts = [counts.get(k + unit) for k in kinds]
        values[name] = None if None in parts else sum(parts)
    return dict(values, core_functions=functions)


def probe(case, arm, work, info, timeout, caches=None):
    """Routes, output and structure of one case. Every defect becomes one failure with a kind.

    `caches` holds one cache for each kind of build, so that the cases share the compiled C runtime. `core`
    and `auto` never share one: the second build would only copy the first."""
    failures = []

    def fail(kind, detail):
        failures.append(dict(case=case.id, kind=kind, detail=str(detail)[-600:]))

    def built(folder, requested, purpose):
        cache = (caches or work) / f"cache-{folder}"
        row, exe = native_measure.build(
            arm.cli, case.source, case.stdout, work / folder, requested, "shared", purpose, info, timeout=timeout,
            extra_env={**arm.env(), **own_cache(cache)})
        if row["status"] == "unverified" and row["frontend"] != "stage2":
            row.update(status="unsupported", reason=f"frontend {row['frontend']}")
        if row["status"] == "unverified":
            run(row, exe)
        if row["status"] != "verified":
            fail(failure_kind(row), f"--pipeline {requested}: {explain(row)}")
        return row, exe

    def run(row, exe):
        return native_measure.execute(row, exe, case.stdout, timeout=timeout, args=case.args, cwd=case.directory,
                                      normalize=case.normalize)

    routes = {}
    for requested, purpose in (("core", "build"), ("auto", "reachability")):
        row, exe = built(requested, requested, purpose)
        routes[requested] = dict(actualRoute=row["actualRoute"], frontend=row["frontend"], status=row["status"],
                                 binarySha256=file_digest(exe) if exe.is_file() else None)
        if requested == "core":
            size = row["binaryBytes"]
    if len({r["binarySha256"] for r in routes.values()}) != 1 and not failures:
        fail("route_difference", "core and auto built different executables")
    measured, unstable = {}, []
    if not failures:
        row, exe = built("counts", "core", "counts")
        # Both runs have to succeed on their own. `built` has reported a failure of the first one.
        first = row.pop("counts", None)
        if first and not run(row, exe):
            fail(failure_kind(row), f"second counted run: {explain(row)}")
        if not failures:
            second = row["counts"]
            measured = structure_of(row, core_functions(arm, case.source, work, (caches or work) / "cache-temps", timeout))
            unstable = sorted(k for k in first.keys() | second.keys() if first.get(k) != second.get(k))
            measured["binary_bytes"] = size
            if case.scheduled:
                # Threads claim work by the clock. Two equal runs would be luck.
                measured = {k: v for k, v in measured.items() if k in policy.SCHEDULED}
            elif unstable:
                fail("unstable", ", ".join(unstable))
            # Without these two, no run can show that it leaks nothing. A scheduled case has no budget for them.
            absent = {"alloc_count", "free_count"} - (first.keys() & second.keys())
            for name in sorted({k for k, v in measured.items() if v is None} | (first.keys() ^ second.keys()) | absent):
                fail("missing_metric", name)
            for counts in (first, second):
                if not absent and counts["alloc_count"] != counts["free_count"]:
                    fail("leak", f"alloc_count {counts['alloc_count']}, free_count {counts['free_count']}")
                    break
            # A counter that depends on the scheduler has no budget. It must not reach one by accident.
            measured = {k: v for k, v in measured.items() if k not in unstable and not (
                k in ("requests", "requested_bytes") and any(u.split("_")[0] in ("malloc", "calloc", "realloc")
                                                             for u in unstable))}
    return dict(case=case.id, group=case.group, issues=case.issues, scale=case.scale,
                inputSha256=file_digest(case.source), routes=routes, structure=measured, unstable=unstable,
                failures=failures)


def diagnose(row, arm, work, info, timeout):
    """One program that has to fail, with its exact messages and exit status."""
    source = ROOT / row["source"]
    failures = []

    def fail(kind, detail):
        failures.append(dict(case=row["source"], kind=kind, detail=str(detail)[-600:]))

    def expect(command, env):
        env = {k: v for k, v in env.items() if k != "SHIKI_DIAGNOSTIC_FORMAT"}
        result, *_ = native_measure.observed(command, {**env, "SHIKI_BACKTRACE": "0"}, timeout)
        # The trace of the cache shares stderr with the diagnostics.
        stderr = "".join(line for line in result.stderr.decode(errors="replace").splitlines(keepends=True)
                         if not line.startswith("shiki cache "))
        got = (result.returncode, plain(result.stdout.decode(errors="replace"), source), plain(stderr, source))
        # Exit 1 is an ordinary error. A panic, a trap of the compiler and a signal all have other codes.
        want = (1, row["stdout"], row["stderr"])
        if result.timed_out:
            fail("timeout", f"{row['phase']} exceeded {timeout} s")
        elif got != want:
            fail("diagnostic_mismatch", f"got {got}, expected {want}")
        return result

    if row["phase"] == "build":
        # The launcher turns a Stage 2 that was ended by a signal into exit 1, so ask Stage 2 itself as well.
        for i, compiler in enumerate(c for c in (arm.cli, arm.stage2) if c):
            folder = work / str(i)
            folder.mkdir(parents=True)
            exe = folder / ("app" + EXE)
            result = expect([compiler, "build", source, "--target", "native", "--pipeline", "core", "-o", exe],
                            {**arm.full_env(), **own_cache(folder / "cache"), "SHIKI_CACHE_TRACE": "1"})
            if exe.exists():
                fail("diagnostic_mismatch", "the rejected program has an executable")
            if not failures and not re.search(rb"^shiki cache miss graph build ", result.stderr, re.M):
                fail("wrong_frontend", "Stage 2 did not read the program")
    else:
        record, exe = native_measure.build(arm.cli, source, row["stdout"].encode(), work / "app", "core", "cold",
                                           "build", info, timeout=timeout, extra_env=arm.env())
        # `unverified` means exit 0, a new executable and one trace of the Core route.
        if record["status"] != "unverified" or record["frontend"] != "stage2":
            fail("route_refused" if record["status"] == "unverified" else FAILURES[record["status"]],
                 explain(record) if record["reason"] else f"frontend {record['frontend']}")
        else:
            expect([exe], native_measure.clean_env())
    return dict(source=row["source"], phase=row["phase"], failures=failures)


def plain(text, source):
    text = text.replace("\r\n", "\n")
    for path in (str(source), source.as_posix(), relative(source)):
        text = text.replace(path, source.name)
    return text


def load_budgets(path):
    if os.path.lexists(path):
        return policy.check_budgets(read_json(path))
    return dict(schemaVersion=SCHEMA, units=policy.STRUCTURE, platforms={}, tolerance={
        "count": {"percent": 1, "absolute": 16}, "bytes": {"percent": 1, "absolute": 4096}})


def apply_budgets(rows, budgets, key, complete, allow_missing):
    failures, notes = [], []
    if key not in budgets["platforms"]:
        text = f"no budget for {key}: structural metrics are recorded but not checked"
        (notes if allow_missing else failures).append(
            text if allow_missing else dict(case="*", kind="no_budget", detail=text))
        return failures, notes
    known = budgets["platforms"][key]
    for row in rows:
        if row["failures"]:
            continue
        budget = known["cases"].get(row["case"])
        if budget is None:
            failures.append(dict(case=row["case"], kind="no_budget", detail="no entry"))
        elif budget["inputSha256"] != row["inputSha256"]:
            failures.append(dict(case=row["case"], kind="stale_budget", detail="the source has changed"))
        else:
            bad, more = policy.check_structure(row["case"], row["structure"], budget["metrics"],
                                               budgets["tolerance"], budgets["units"])
            failures += bad
            notes += more
    if complete:
        for name in known["cases"].keys() - {r["case"] for r in rows}:
            failures.append(dict(case=name, kind="stale_budget", detail="the case does not exist"))
    return failures, notes


def verdicts(report):
    """Separate answers. A pass of the routes says nothing about cost, and the other way round."""
    kinds = {f["kind"] for f in report["failures"]}
    routes = [r for row in report["cases"] for r in row["routes"].values()]
    core = sum(r["actualRoute"] == "core" and r["frontend"] == "stage2" for r in routes)
    fallback = sum(r["actualRoute"] in ("legacy", "legacy_fallback") for r in routes)
    structure = {"structure_regression", "no_budget", "stale_budget", "missing_metric", "unit_mismatch", "leak",
                 "unstable"}
    return dict(
        routes=dict(ok=not kinds & ROUTE_FAILURES and core == len(routes), core=core, total=len(routes),
                    fallback=fallback),
        output=dict(ok=not kinds - ROUTE_FAILURES - structure - {"diagnostic_mismatch"}),
        diagnostics=dict(ok=not any(r["failures"] for r in report["diagnostics"]), total=len(report["diagnostics"])),
        structure=dict(ok=not kinds & structure, checked=report["budgeted"]))


def check(args):
    cases, suite = load_suite()
    chosen, arm, info = select(cases, args.case, args.all), current_arm(args), host(args)
    key, budgets = info["platformKey"], load_budgets(args.budgets)
    report = dict(schemaVersion=SCHEMA, mode="check", host=info, compilers={"current": arm.record()},
                  timeoutSeconds=args.timeout, budgeted=key in budgets["platforms"], cases=[], diagnostics=[])
    with tempfile.TemporaryDirectory(prefix="shiki-620-") as tmp:
        # Nothing here is timed, so the cases may share the machine.
        with ThreadPoolExecutor(args.jobs) as pool:
            report["cases"] += pool.map(
                lambda job: probe(job[1], arm, Path(tmp) / str(job[0]), info, args.timeout,
                                  Path(tmp)), enumerate(chosen))
            report["diagnostics"] += pool.map(
                lambda job: diagnose(job[1], arm, Path(tmp) / f"d{job[0]}", info, args.timeout),
                enumerate([] if args.case else suite["diagnostics"]))
    failures = [f for row in report["cases"] + report["diagnostics"] for f in row["failures"]]
    gated = {c.id for c in chosen if c.gate}
    more, notes = apply_budgets([r for r in report["cases"] if r["case"] in gated], budgets, key,
                                not args.case, args.allow_missing_budget)
    report.update(failures=failures + more, notes=notes)
    report["verdicts"] = verdicts(report)
    return report


def update_budgets(args):
    report = read_json(args.report) if args.report else check(args)
    if report["mode"] != "check":
        raise SystemExit("--report needs a report of check")
    # Everything but the comparison with the old budgets has to pass.
    blocking = [f for row in report["cases"] + report["diagnostics"] for f in row["failures"]]
    if blocking:
        raise SystemExit("refusing to record budgets from a failed check:\n" + describe(blocking))
    budgets = load_budgets(args.budgets)
    gated = {c.id for c in load_suite()[0] if c.gate}
    entry = budgets["platforms"].setdefault(report["host"]["platformKey"], {"cases": {}})
    known = {} if not args.case else entry["cases"]
    known.update({r["case"]: dict(inputSha256=r["inputSha256"], metrics=r["structure"])
                  for r in report["cases"] if r["case"] in gated})
    entry.update(revision=report["compilers"]["current"]["revision"], cc=report["host"]["cc"],
                 rustc=report["host"]["rustc"], cases=dict(sorted(known.items())))
    write_json(args.budgets, policy.check_budgets(budgets))
    print(f"{len(known)} budgets for {report['host']['platformKey']}")


# --- Measurements ---------------------------------------------------------------------------------

def order(arms, i):
    """Rotate, then rotate backwards: every arm takes every position equally often in 2 * len(arms) rounds."""
    at = i % len(arms)
    rows = arms[at:] + arms[:at]
    return rows[::-1] if i // len(arms) % 2 else rows


def fields(case, info, **more):
    return dict(dict(case=case.id, scale=case.scale, target="native", frontend="stage2", route="core",
                     threads=info["dataThreads"], cache="none", inputSha256=file_digest(case.source),
                     expectedSha256=digest(case.stdout)), **more)


def add_series(rows, failures, **values):
    """A sample that is no measurement is a failure of its arm, not of the whole report."""
    try:
        rows.append(policy.series(**values))
    except policy.PolicyError as exc:
        failures.append(dict(case=values["case"], arm=values["arm"], kind="invalid_sample", detail=str(exc)))


def time_case(case, arms, work, info, args):
    """Build each arm, verify it, then run the arms in turn. A failed arm has no timing at all."""
    jobs, failures, commands = {}, [], {}
    builds = {(a.name, cache): [] for a in arms for cache in ("cold", "warm")}
    for i in range(args.build_rounds):
        for arm in order(arms, i):
            for cache in ("cold", "warm"):
                if arm.name in jobs and jobs[arm.name][0]["status"] != "unverified":
                    continue
                row, exe = native_measure.build(
                    arm.cli, case.source, case.stdout, work / f"{arm.name.replace(' ', '-')}-{i}", "core", cache,
                    "timing", info, timeout=args.timeout, extra_env=arm.env())
                if row["status"] == "unverified" and row["frontend"] != "stage2":
                    row.update(status="unsupported", reason=f"frontend {row['frontend']}")
                jobs[arm.name] = (row, exe)
                builds[arm.name, cache].append((row["build"]["medianNs"], row["build"]["peakRssBytes"]))
    for name, (row, _) in jobs.items():
        if row["status"] != "unverified":
            failures.append(dict(case=case.id, arm=name, kind=failure_kind(row), detail=explain(row)))
    commands["build"] = ["shiki", "build", relative(case.source), "--target", "native", "--pipeline", "core",
                         "-o", "app"]
    commands["run"] = ["app", *case.args]
    by_name = {a.name: a for a in arms}
    for warmup, rounds in ((True, args.warmup), (False, args.rounds)):
        for i in range(rounds):
            for arm in order(arms, i):
                row, exe = jobs[arm.name]
                if row["status"] not in ("unverified", "verified"):
                    continue
                if not native_measure.execute(row, exe, case.stdout, warmup=warmup, timeout=args.timeout,
                                              args=case.args, cwd=case.directory, normalize=case.normalize):
                    failures.append(dict(case=case.id, arm=arm.name, kind=failure_kind(row), detail=explain(row)))
    rows = []
    for name, (row, exe) in jobs.items():
        if row["status"] != "verified":
            continue
        base = fields(case, info, arm=name, settings=row.get("buildConfig"), binaryBytes=row["binaryBytes"],
                      binarySha256=file_digest(exe), revision=by_name[name].revision, warmup=row["warmup"],
                      rssSource=row["rssSource"])
        samples = row["samples"]
        add_series(rows, failures, metric="main", unit="ns", kind="aot-run",
                   samples=[s["executionNs"] for s in samples], **base)
        add_series(rows, failures, metric="process", unit="ns", kind="aot-process",
                   samples=[s["processNs"] for s in samples], **base)
        if all(s["peakRssBytes"] for s in samples):
            add_series(rows, failures, metric="peak_rss", unit="bytes", kind="aot-process",
                       samples=[s["peakRssBytes"] for s in samples], **base)
        for cache in ("cold", "warm"):
            times, memory = zip(*builds[name, cache])
            built = {**base, "cache": cache, "rssSource": info["rssSource"]}
            add_series(rows, failures, metric="build", unit="ns", kind="build-" + cache, samples=list(times), **built)
            if info["rssSource"] == "wait4" and all(memory):
                add_series(rows, failures, metric="peak_rss", unit="bytes", kind="build-" + cache,
                           samples=list(memory), **built)
    return rows, failures, commands


def checked_by_stage2(stderr, cache):
    """`check` writes no route trace. Only Stage 2 asks the cache for the program (ADR 0334), and it saves
    the answer only if it finished the check itself instead of handing it to Stage 0."""
    asked = re.findall(rb"^shiki cache miss graph check ([0-9a-f]{64})\r?$", stderr, re.M)
    return any(path.is_file() for key in asked for path in cache.rglob(key.decode()))


def time_check(arms, work, info, args):
    """`shiki check` of the compiler. It generates no code, so it is not a build time."""
    rows, failures, samples = [], [], {a.name: [] for a in arms}
    source = ROOT / COMPILER
    command = ["check", COMPILER]
    for i in range(args.check_rounds):
        for arm in order(arms, i):
            cache = work / f"{i}-{arm.name.replace(' ', '-')}"
            env = {**arm.full_env(), **own_cache(cache), "SHIKI_CACHE_TRACE": "1"}
            result, _, wall, rss = native_measure.observed([arm.cli, "check", source], env, args.timeout * 5)
            if result.returncode or result.timed_out:
                failures.append(dict(case=COMPILER, arm=arm.name, kind="timeout" if result.timed_out else "check_failed",
                                     detail=result.stderr.decode(errors="replace")[-600:]))
                return rows, failures, ["shiki", *command]
            if not checked_by_stage2(result.stderr, cache):
                failures.append(dict(case=COMPILER, arm=arm.name, kind="wrong_frontend",
                                     detail="Stage 2 did not finish the check"))
                return rows, failures, ["shiki", *command]
            samples[arm.name].append((wall, rss))
    sources = compiler_digest()
    for arm in arms:
        base = dict(case=COMPILER, arm=arm.name, scale="full", target="none", frontend="stage2", route="check",
                    threads=info["dataThreads"], cache="cold", inputSha256=sources, expectedSha256=digest(b""),
                    revision=arm.revision, rssSource=info["rssSource"])
        got = samples[arm.name]
        add_series(rows, failures, metric="check", unit="ns", kind="cli-check", samples=[w for w, _ in got], **base)
        if info["rssSource"] == "wait4" and got and all(r for _, r in got):
            add_series(rows, failures, metric="peak_rss", unit="bytes", kind="cli-check",
                       samples=[r for _, r in got], **base)
    return rows, failures, ["shiki", *command]


def time_self_build(arms, work, info, args):
    """Stage 2 compiles the compiler, with the command of selfhost_bootstrap.py. `current` has to reproduce itself."""
    rows, failures, samples, outputs = [], [], {a.name: [] for a in arms}, {}
    work.mkdir(parents=True, exist_ok=True)
    library = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll.lib"}.get(
        sys.platform, "libshiki_compiler.so")
    for i in range(args.self_build_rounds):
        for arm in order(arms, i):
            measured = []

            def run_build(command, check, i=i, arm=arm, measured=measured):
                env = {**arm.full_env(), **own_cache(work / f"cache-{i}-{arm.name.replace(' ', '-')}")}
                result, _, wall, rss = native_measure.observed(command, env, args.timeout * 5)
                measured.append((wall, rss))
                if result.timed_out or result.returncode:
                    raise RuntimeError("timeout" if result.timed_out else result.stderr.decode(errors="replace")[-600:])

            folder = work / f"{i}-{arm.name.replace(' ', '-')}"
            try:
                meta = capture(argparse.Namespace(
                    directory=folder, cc="clang" if EXE else "cc", compiler=arm.stage2, entry=ROOT / COMPILER,
                    compiler_host=arm.cli.parent / library, name="stage3" + EXE), run_build=run_build)
            except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
                failures.append(dict(case=COMPILER, arm=arm.name, kind="timeout" if str(exc) == "timeout" else "build_failed",
                                     detail=str(exc)))
                return rows, failures
            output = file_digest(folder / meta["output"])
            size = (folder / meta["output"]).stat().st_size
            shutil.rmtree(folder, ignore_errors=True)
            # Another revision builds these sources into something else than itself, but always into the same.
            want = file_digest(arm.stage2) if arm.name in ("current", "control") else outputs.get(arm.name, (output,))[0]
            if output != want:
                failures.append(dict(case=COMPILER, arm=arm.name, kind="no_fixed_point",
                                     detail=f"built {output[:12]}, expected {want[:12]}"))
                return rows, failures
            outputs[arm.name] = output, size, meta["toolchain"]
            samples[arm.name] += measured
    for arm in arms:
        if arm.name in outputs:
            output, size, toolchain = outputs[arm.name]
            base = dict(case=COMPILER, arm=arm.name, scale="full", target="native", frontend="stage2",
                        route="compiler-bootstrap", threads=info["dataThreads"], cache="cold",
                        inputSha256=compiler_digest(), expectedSha256=digest(b""), revision=arm.revision,
                        settings=dict(profile=toolchain["profile"], optimization=toolchain["optimization"]),
                        outputSha256=output, binaryBytes=size, rssSource=info["rssSource"])
            add_series(rows, failures, metric="self_build", unit="ns", kind="self-build",
                       samples=[w for w, _ in samples[arm.name]], **base)
            if all(r for _, r in samples[arm.name]):
                add_series(rows, failures, metric="peak_rss", unit="bytes", kind="self-build",
                           samples=[r for _, r in samples[arm.name]], **base)
    return rows, failures


def compiler_digest():
    return digest(b"".join(p.read_bytes().replace(b"\r\n", b"\n") for p in sorted((ROOT / "compiler").glob("*.shiki"))))


# --- HTTP -----------------------------------------------------------------------------------------

ENDPOINTS = {"/plaintext": ("text/plain", b"Hello, World!"),
             "/json": ("application/json", b'{"message":"Hello, World!"}')}


def fetch(connection, path):
    connection.request("GET", path)
    response = connection.getresponse()
    return response.status, (response.getheader("content-type") or "").split(";")[0].strip(), response.read()


def verify_server(port):
    """The answers have to be right before the server is loaded. Returns the first wrong one."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        for path, (kind, body) in ENDPOINTS.items():
            for _ in range(2):  # The second request reuses the connection.
                got = fetch(connection, path)
                if got != (200, kind, body):
                    return f"{path}: got {got}, expected {(200, kind, body)}"
        if (status := fetch(connection, "/missing")[0]) != 404:
            return f"/missing: got {status}, expected 404"
    except (OSError, http.client.HTTPException) as exc:
        return f"{type(exc).__name__}: {exc}"
    finally:
        connection.close()
    return None


def load_server(port, path, connections, seconds):
    """Closed loop with one thread per connection. Every answer is compared, and errors are counted."""
    want, latencies, errors = (200, *ENDPOINTS[path]), [], [0]
    lock, begin = threading.Lock(), time.perf_counter()
    stop = begin + seconds

    def client():
        mine, bad = [], 0
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        while (start := time.perf_counter()) < stop:
            try:
                ok = fetch(connection, path) == want
            except Exception:  # Whatever it is, this request failed. A dead thread would hide it.
                ok = False
                connection.close()
            if ok:
                mine.append((time.perf_counter() - start) * 1000)
            else:
                bad += 1
        connection.close()
        with lock:
            latencies.extend(mine)
            errors[0] += bad
    threads = [threading.Thread(target=client) for _ in range(connections)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return summarize_load(latencies, errors[0], time.perf_counter() - begin)


def summarize_load(latencies, errors, seconds):
    xs = sorted(latencies)

    def rank(q):
        return xs[max(0, -(-len(xs) * q // 100) - 1)] if xs else None
    return dict(throughput=len(xs) / seconds, p50=rank(50), p99=rank(99),
                error_rate=errors / (errors + len(xs)) if errors + len(xs) else 1.0)


def serve(exe, folder, visit):
    """Start the server on a free port, wait until it listens and always end it."""
    with socket.socket() as probe_socket:
        probe_socket.bind(("127.0.0.1", 0))
        port = probe_socket.getsockname()[1]
    address = f"127.0.0.1:{port}"
    (folder / "policy.json").write_text(json.dumps({"listen": [address]}), encoding="utf-8")
    with tempfile.TemporaryFile() as err, subprocess.Popen(
            [exe, "--policy", folder / "policy.json", "--", address], env=native_measure.clean_env(),
            stdout=subprocess.DEVNULL, stderr=err) as server:
        try:
            deadline = time.monotonic() + 30
            while True:
                try:
                    socket.create_connection(("127.0.0.1", port), 0.2).close()
                    return visit(port)
                except OSError:
                    if server.poll() is not None or time.monotonic() > deadline:
                        err.seek(0)
                        return dict(error="did not start: " + err.read().decode(errors="replace")[-500:])
                    time.sleep(0.05)
        finally:
            native_measure.kill(server)
            server.wait()


def time_web(suite, arms, work, info, args):
    source = ROOT / suite["web"]["source"]
    case = Case(relative(source).removeprefix("benchmarks/").removesuffix(".shiki"), source,
                json.dumps({k: [200, t, b.decode()] for k, (t, b) in ENDPOINTS.items()}).encode(), "web",
                suite["web"]["issues"])
    exes, failures = {}, []
    samples = {(a.name, p): [] for a in arms for p in ENDPOINTS}
    for arm in arms:
        row, exe = native_measure.build(arm.cli, source, b"", work / arm.name.replace(" ", "-"), "core", "cold", "build", info,
                                        timeout=args.timeout, extra_env=arm.env())
        if row["status"] != "unverified" or row["frontend"] != "stage2":
            failures.append(dict(case=case.id, arm=arm.name, kind=FAILURES.get(row["status"], "route_refused"),
                                 detail=explain(row)))
            continue
        exes[arm.name] = (row, exe)
    for i in range(args.web_rounds):
        for arm in order(arms, i):
            if arm.name not in exes:
                continue

            def visit(port):
                if wrong := verify_server(port):
                    return dict(error=wrong)
                found = {}
                for path in ENDPOINTS:
                    for phase, seconds in (("warmup", args.web_warmup), ("load", args.web_seconds)):
                        found[path] = load_server(port, path, args.connections, seconds)
                        if rate := found[path]["error_rate"]:
                            return dict(kind="request_errors", error=f"{path}: error rate {rate:.4%} in the {phase}")
                return found
            found = serve(exes[arm.name][1], exes[arm.name][1].parent, visit)
            if "error" in found:
                # The numbers of its earlier rounds go as well.
                failures.append(dict(case=case.id, arm=arm.name, kind=found.get("kind", "output_mismatch"),
                                     detail=found["error"]))
                del exes[arm.name]
                continue
            for path, values in found.items():
                samples[arm.name, path].append(values)
    rows = []
    for name, (row, exe) in exes.items():
        for path in ENDPOINTS:
            base = fields(replace(case, id=f"{case.id} {path}"), info, arm=name, settings=dict(
                generator="python threads", connections=args.connections, seconds=args.web_seconds),
                binaryBytes=row["binaryBytes"], binarySha256=file_digest(exe),
                revision=next(a.revision for a in arms if a.name == name))
            for metric in ("throughput", "p50", "p99", "error_rate"):
                add_series(rows, failures, metric=metric, unit=policy.METRICS[metric][0], kind="web",
                           samples=[s[metric] for s in samples[name, path]], **base)
    return rows, failures


# --- Full measurement -----------------------------------------------------------------------------

def grouped(rows):
    """(case, kind, metric) -> arm -> series"""
    found = {}
    for row in rows:
        found.setdefault((row["case"], row["kind"], row["metric"]), {})[row["arm"]] = row
    return found


def decide(rows):
    """Judge the current compiler against every other arm. Errors are failures, not a matter of degree."""
    result = []
    for (case, kind, metric), arms in grouped(rows).items():
        if metric == "error_rate" or not {"current", "control"} <= arms.keys():
            continue
        for name in arms.keys() - {"current", "control"}:
            same = dict(case=case, kind=kind, metric=metric, against=name)
            try:
                verdict = policy.judge(arms["current"], arms[name], arms["control"])
            except policy.PolicyError as exc:
                verdict = dict(verdict="incomparable", reason=str(exc))
            result.append({**verdict, **same})
    return sorted(result, key=identity)


def identity(verdict):
    return verdict["case"], verdict["kind"], verdict["metric"], verdict["against"]


def noise(rows):
    """A/A differences of the current compiler with itself, for each series."""
    result = []
    for arms in grouped(rows).values():
        if not {"current", "control"} <= arms.keys() or arms["current"]["metric"] == "error_rate":
            continue
        ratios = policy.slowdowns(arms["current"], arms["control"])
        middle, bounds = policy.interval(ratios)
        row = arms["current"]
        result.append(dict(case=row["case"], kind=row["kind"], metric=row["metric"], pairs=len(ratios), ratio=middle,
                           low=bounds and bounds[0], high=bounds and bounds[1],
                           spread=(row["max"] - row["min"]) / row["median"] if row["median"] else None))
    return result


def record(args):
    cases, suite = load_suite()
    chosen, current = select(cases, args.case, True), current_arm(args)
    arms = [current, replace(current, name="control")]

    def picked(name):
        return not args.case or any(w in name for w in args.case)

    if args.baseline_cli:
        arms.append(Arm("baseline", args.baseline_cli.resolve(),
                        args.baseline_stage2.resolve() if args.baseline_stage2 else None, args.baseline_revision))
    arms += [replace(current, name="without " + passes, disabled=passes) for passes in args.without]
    if len({a.name for a in arms}) != len(arms):
        raise SystemExit("--without: repeated passes")
    info = host(args)
    info["loadBefore"] = load_now()
    report = dict(schemaVersion=SCHEMA, mode="record", host=info, compilers={a.name: a.record() for a in arms},
                  settings={k: getattr(args, k) for k in ("rounds", "warmup", "build_rounds", "check_rounds", "self_build_rounds",
                                                          "web_rounds", "web_seconds", "connections", "timeout")},
                  command=["python3", "-B", *shown(sys.argv, None)], commands={}, series=[], structure=[],
                  failures=[], unmeasured=list(suite["unmeasured"]))

    def add(result, name=None):
        rows, failures, *commands = result
        report["series"] += rows
        report["failures"] += failures
        if commands:
            report["commands"][name] = commands[0]

    with tempfile.TemporaryDirectory(prefix="shiki-620-", ignore_cleanup_errors=True) as tmp:
        work = Path(tmp)
        for i, case in enumerate(chosen):
            print(case.id, file=sys.stderr, flush=True)
            before = len(report["failures"])
            for arm in arms:
                if arm.name != "control":
                    row = probe(case, arm, work / f"p{i}-{arm.name.replace(' ', '-')}", info, args.timeout)
                    report["structure"].append(dict(row, arm=arm.name))
                    report["failures"] += [dict(f, arm=arm.name) for f in row.pop("failures")]
            if len(report["failures"]) == before:
                add(time_case(case, arms, work / f"t{i}", info, args), case.id)
            else:  # The time of a wrong program means nothing.
                report["unmeasured"].append(dict(what=f"Times of {case.id}", reason="its probe failed"))
        if args.check_rounds and picked("cli-check"):
            print("check " + COMPILER, file=sys.stderr, flush=True)
            add(time_check(arms, work / "check", info, args), COMPILER)
        else:
            report["unmeasured"].append(dict(what="`shiki check`", reason="not selected"))
        builders = [a for a in arms if a.stage2]
        if args.self_build_rounds and builders and picked("self-build"):
            print("self-build", file=sys.stderr, flush=True)
            add(time_self_build(builders, work / "self", info, args))
        else:
            report["unmeasured"].append(dict(what="Stage 2 -> 3 self-build", reason="not selected" if builders
                                             else "needs --stage2"))
        if args.web_rounds and picked("web"):
            print("web", file=sys.stderr, flush=True)
            add(time_web(suite, arms, work / "web", info, args))
        else:
            report["unmeasured"].append(dict(what="HTTP in a native executable", reason="not selected"))
        report["verdicts"] = decide(report["series"])
        # Only a run is repeated: one more build or server round costs as much as the first one.
        flagged = {v["case"] for v in report["verdicts"] if v["kind"] == "aot-run"
                   and v["verdict"] in ("regression", "inconclusive")}
        again, lost = [], set()
        for i, case in enumerate(c for c in chosen if c.id in flagged):
            print("again: " + case.id, file=sys.stderr, flush=True)
            rows, failures, _ = time_case(case, arms, work / f"r{i}", info, args)
            report["failures"] += failures
            again += rows
            if failures:
                lost.add(case.id)
        second = {identity(v): v for v in decide(again)}
        report["repeated"] = [s for s in again if s["case"] not in lost]
        for key in ("series", "verdicts"):  # A program that fails the second time has no times either.
            report[key] = [row for row in report[key] if row["case"] not in lost]
        report["verdicts"] = [policy.confirm(v, second[identity(v)]) if identity(v) in second else v
                              for v in report["verdicts"]]
    if not info["rssSource"]:
        report["unmeasured"].append(dict(what="Peak memory", reason="not available on this system"))
    elif info["rssSource"] != "wait4":
        report["unmeasured"].append(dict(what="Peak memory of `shiki build` and `shiki check`", reason=(
            "this system reports the memory of the launcher only, not of the Stage 2 that it starts")))
    if len(arms) == 2:
        report["unmeasured"].append(dict(what="Change from an earlier revision", reason="no --baseline-cli or --without"))
    report["noise"] = noise(report["series"])
    info["loadAfter"] = load_now()
    return report


# --- Reports --------------------------------------------------------------------------------------

def describe(failures):
    return "\n".join(f"{f['kind']}: {f['case']}{' [' + f['arm'] + ']' if 'arm' in f else ''}: {f['detail']}"
                     for f in failures)


SCALES = {"ns": (1e6, "ms"), "bytes": (1 << 20, "MiB"), "ms": (1, "ms"), "req/s": (1, "req/s"), "ratio": (0.01, "%")}


def cell(row):
    if not row or row["median"] is None:
        return "not measured"
    by, _ = SCALES[row["unit"]]
    m, a, b = (x / by for x in (row["median"], row["min"], row["max"]))
    digits = 0 if m >= 1000 else 1 if m >= 100 else 2 if m >= 1 else 3
    return f"{m:,.{digits}f}" + (f" ({a:,.{digits}f}–{b:,.{digits}f})" if row["n"] > 1 else " (n=1)")


def load(found):
    if "busyShare" in found:
        return f"{found['busyShare']:.0%} busy"
    return "load average " + ", ".join(f"{x:.1f}" for x in found.get("loadAverage", []))


def control_table(rows):
    """How much two arms of one compiler differ. Nothing below twice this bound can be called a regression."""
    found = {}
    for row in rows:
        if row["low"] is not None:
            found.setdefault((row["kind"], row["metric"]), []).append(
                (max(abs(row["low"] - 1), abs(row["high"] - 1)), abs(row["ratio"] - 1), row["case"]))
    if not found:
        return []
    out = ["## Two arms of the same compiler", "",
           "`control` is `current` a second time. The bound is the far end of the 95% interval of their ratio.", "",
           "| Measurement | Cases | Median of `abs(ratio - 1)` | Median bound | Largest bound | Cases above 15% |",
           "| --- | ---: | ---: | ---: | --- | ---: |"]
    for (kind, metric), values in found.items():
        bound, _, case = max(values)
        out.append(f"| {kind} `{metric}` | {len(values)} | {statistics.median(v[1] for v in values):.2%} | "
                   f"{statistics.median(v[0] for v in values):.1%} | {bound:.1%} ({case}) | "
                   f"{sum(v[0] > policy.DEFAULTS['maxNoise'] for v in values)} |")
    return out + [""]


def markdown(report):
    info = report["host"]
    out = [f"# Native benchmarks on {info['platformKey']}", "",
           "Written by `scripts/bench_regression.py`. Medians with minimum and maximum in parentheses.", "",
           "| | |", "| --- | --- |"]
    facts = [("CPU", f"{info['cpu']}, {info['cores']} logical CPUs"), ("System", info["platform"]),
             ("Toolchain", f"{info['rustc']}; {info['cc']}"), ("Profile", info["profile"]),
             ("`SHIKI_DATA_THREADS`", info["dataThreads"]), ("CPUs used", info["cpus"] or "all"),
             ("Load before and after", f"{load(info['loadBefore'])} / {load(info['loadAfter'])}"),
             ("Peak memory from", info["rssSource"] or "not measured")]
    labels = {name: name if len(name) < 40 else f"without passes ({i})"
              for i, name in enumerate(report["compilers"])}
    facts += [(f"Compiler `{labels[k]}`", f"`{(v['revision'] or 'unknown')[:12]}`, CLI `{v['cliSha256'][:12]}`, "
               f"Stage 2 `{(v['stage2Sha256'] or 'embedded')[:12]}`"
               + (f", `{v['disabledPasses']}` disabled" if v["disabledPasses"] else "")) for k, v in report["compilers"].items()]
    out += [f"| {k} | {v} |" for k, v in facts] + ["", "```sh", " ".join(report["command"]), "```", ""]
    rows = {}
    for s in report["series"]:
        rows.setdefault((s["kind"], s["scale"], s["metric"]), {}).setdefault(s["case"], {})[s["arm"]] = s
    arms = list(report["compilers"])
    last = None
    for (kind, scale, metric), cases in rows.items():
        if (kind, scale) != last:
            last = (kind, scale)
            out += [f"## {policy.KINDS[kind]}{'' if scale == 'full' else ' — reduced inputs'}", ""]
        unit = SCALES[policy.METRICS[metric][0]][1]
        names = [a for a in arms if any(a in r for r in cases.values())]
        out += [f"| `{metric}` ({unit}) | " + " | ".join(labels[a] for a in names) + " |", "| --- |" + " ---: |" * len(names)]
        out += [f"| {case} | " + " | ".join(cell(r.get(a)) for a in names) + " |" for case, r in cases.items()] + [""]
    out += control_table(report["noise"])
    if report["structure"]:
        shown_metrics = ("alloc_count", "requested_bytes", "copy_bytes", "cow_count", "retain_count", "core_functions",
                         "binary_bytes")
        out += ["## Structure", "", "Exact values. An empty cell was not stable between two runs or not available.", "",
                "| Case | Compiler | " + " | ".join(f"`{m}`" for m in shown_metrics) + " |",
                "| --- | --- |" + " ---: |" * len(shown_metrics)]
        for row in report["structure"]:
            values = [row["structure"].get(m) for m in shown_metrics]
            out.append(f"| {row['case']} | {labels[row['arm']]} | "
                       + " | ".join("" if v is None else f"{v:,}" for v in values) + " |")
        out.append("")
    if report["verdicts"]:
        out += ["## Verdicts", "", "The ratio is the current compiler to the other one, above 1 is worse.", "",
                "| Case | Measurement | Against | Ratio (95% interval) | Threshold | Verdict |",
                "| --- | --- | --- | ---: | ---: | --- |"]
        judged = [v for v in report["verdicts"] if v["verdict"] != "unjudged"]
        for v in judged:
            ratio = f"{v['ratio']:.3f} ({v['low']:.3f}–{v['high']:.3f})" if "ratio" in v else ""
            limit = f"±{v['threshold']:.1%}" if "threshold" in v else ""
            out.append(f"| {v['case']} | {v['kind']} `{v['metric']}` | {labels[v['against']]} | {ratio} | {limit} | {v['verdict']}"
                       + (f": {v['reason']}" if v.get("reason") else "") + " |")
        if less := len(report["verdicts"]) - len(judged):
            out += ["", f"{less} more comparisons have fewer than {policy.DEFAULTS['minPairs']} pairs and are not judged."]
        out.append("")
    out += ["## Not measured", ""] + [f"- {u['what']}: {u['reason']}" for u in report["unmeasured"]] + [""]
    if report["failures"]:
        out += ["## Failures", "", "```text", describe(report["failures"]), "```", ""]
    return "\n".join(out)


def compare(old, new):
    """Reports of two separate runs. Structure is exact, times only say what to measure again."""
    lines, worse = [], False
    if old["host"]["platformKey"] != new["host"]["platformKey"]:
        raise policy.PolicyError("reports of different platforms cannot be compared")

    def structures(report):
        rows = report["cases"] if report["mode"] == "check" else report["structure"]
        return {r["case"]: r for r in rows if r.get("arm", "current") == "current"}
    before, after = structures(old), structures(new)
    for case in sorted(before.keys() | after.keys()):
        a, b = before.get(case), after.get(case)
        if not a or not b or a["inputSha256"] != b["inputSha256"]:
            lines.append(f"{case}: only in one report, or its source has changed")
            continue
        for name in policy.STRUCTURE:
            x, y = a["structure"].get(name), b["structure"].get(name)
            if x != y:
                worse |= x is None or y is None or y > x
                lines.append(f"{case} {name}: {x} -> {y}")
    index = {(s["case"], s["kind"], s["metric"]): s for s in old.get("series", []) if s["arm"] == "current"}
    same = all(old["host"].get(k) == new["host"].get(k) for k in ("cpu", "cores", "platform", "dataThreads", "cpus"))
    for s in new.get("series", []):
        a = index.get((s["case"], s["kind"], s["metric"]))
        if s["arm"] != "current" or not a or not a["median"] or not s["median"]:
            continue
        if not same or policy.differences(s, a):
            lines.append(f"{s['case']} {s['metric']}: not comparable: "
                         + (", ".join(policy.differences(s, a)) or "another machine or setting"))
        elif abs((ratio := s["median"] / a["median"]) - 1) > policy.DEFAULTS["minEffect"]:
            lines.append(f"{s['case']} {s['kind']} {s['metric']}: {ratio:.3f} times the old median. "
                         "Separate runs prove nothing: repeat with --baseline-cli.")
    return lines, worse


def write_json(path, data):
    """Long lists have one row on each line, so that a diff shows the cases that changed."""
    def dump(name, value):
        if name in ("series", "repeated", "noise", "structure", "cases", "verdicts") and isinstance(value, list) and value:
            return "[\n  " + ",\n  ".join(json.dumps(row, ensure_ascii=False, allow_nan=False) for row in value) + "\n ]"
        return json.dumps(value, indent=1, ensure_ascii=False, allow_nan=False).replace("\n", "\n ")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("{\n" + ",\n".join(f" {json.dumps(k)}: {dump(k, v)}" for k, v in data.items()) + "\n}\n",
                    encoding="utf-8", newline="\n")


def arguments(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="mode", required=True)
    for name in ("check", "update-budgets", "record"):
        sub = commands.add_parser(name)
        sub.add_argument("--cli", type=Path, default=ROOT / f"target/release/shiki{EXE}")
        sub.add_argument("--stage2", type=Path, help="defaults to SHIKI_STAGE2_BIN, then to the embedded Stage 2")
        sub.add_argument("--revision", help="commit of --cli, by default the checked-out one")
        sub.add_argument("--case", action="append", default=[], help="part of a case name, or a group")
        sub.add_argument("--timeout", type=float, default=300, help="seconds for each build and run")
        sub.add_argument("--json", type=Path)
        if name != "record":
            sub.add_argument("--all", action="store_true", help="also the cases that are only measured")
            sub.add_argument("--budgets", type=Path, default=FOLDER / "budgets.json")
            sub.add_argument("--jobs", type=int, default=3, help="cases to check at the same time")
            sub.add_argument("--allow-missing-budget", action="store_true",
                             help="accept a platform that has no budgets yet")
        if name == "update-budgets":
            sub.add_argument("--report", type=Path, help="use this report of `check`, for example from CI")
        if name == "record":
            sub.add_argument("--markdown", type=Path)
            sub.add_argument("--baseline-cli", type=Path)
            sub.add_argument("--baseline-stage2", type=Path)
            sub.add_argument("--baseline-revision")
            sub.add_argument("--without", action="append", default=[], metavar="PASS,...",
                             help="also measure the current compiler with these passes disabled")
            sub.add_argument("--rounds", type=int, default=12)
            sub.add_argument("--warmup", type=int, default=2)
            sub.add_argument("--build-rounds", type=int, default=2)
            sub.add_argument("--check-rounds", type=int, default=2)
            sub.add_argument("--self-build-rounds", type=int, default=2)
            sub.add_argument("--web-rounds", type=int, default=6)
            sub.add_argument("--web-seconds", type=float, default=2)
            sub.add_argument("--web-warmup", type=float, default=0.5)
            sub.add_argument("--connections", type=int, default=4)
            sub.add_argument("--cpus", help="run on these CPUs only, for example 0-15")
            sub.add_argument("--fail-on-regression", action="store_true")
    sub = commands.add_parser("compare")
    sub.add_argument("old", type=Path)
    sub.add_argument("new", type=Path)
    args = parser.parse_args(argv)
    if args.mode == "record" and (args.warmup < 1 or args.rounds < policy.DEFAULTS["minPairs"] or args.build_rounds < 1):
        parser.error(f"need a warmup, a build and {policy.DEFAULTS['minPairs']} rounds")
    if args.mode == "record":
        if args.web_rounds and not (args.web_warmup > 0 and args.web_seconds > 0 and args.connections > 0):
            parser.error("the web server needs a warmup, a load and a connection")
        # The names become parts of folder names.
        for name in (n for passes in args.without for n in passes.split(",")):
            if not re.fullmatch("[a-z][a-z0-9-]*", name):
                parser.error(f"--without: not the name of a pass: {name!r}")
    return args


def main(argv=None):
    try:
        return work_on(arguments(argv))
    except policy.PolicyError as exc:
        raise SystemExit(f"error: {exc}") from exc


def work_on(args):
    if args.mode == "compare":
        lines, worse = compare(read_json(args.old), read_json(args.new))
        print("\n".join(lines) or "no difference")
        return int(worse)
    if os.name == "posix":
        os.umask(0o077)  # The runtime cache refuses folders that others can write.
    os.environ.setdefault("SHIKI_DATA_THREADS", "2")
    if args.mode == "update-budgets":
        return update_budgets(args)
    if args.mode == "check":
        report = check(args)
        for note in report["notes"]:
            print("note: " + note)
        for name, v in report["verdicts"].items():
            more = {"routes": f" ({v.get('core')} of {v.get('total')} on Core, {v.get('fallback')} fallbacks)",
                    "structure": "" if v.get("checked") else " (no budget for this platform)"}.get(name, "")
            print(f"{name}: {'pass' if v['ok'] else 'FAIL'}{more}")
        bad = bool(report["failures"])
    else:
        if args.cpus:
            pin(args.cpus)
        report = record(args)
        text = markdown(report)
        if args.markdown:
            args.markdown.parent.mkdir(parents=True, exist_ok=True)
            args.markdown.write_text(text, encoding="utf-8", newline="\n")
        for v in report["verdicts"]:
            print(f"{v['verdict']}: {v['case']} {v['kind']} {v['metric']} against {v['against']}")
        bad = bool(report["failures"]) or args.fail_on_regression and any(
            v["verdict"] in ("regression", "incomparable") for v in report["verdicts"])
    if args.json:
        write_json(args.json, report)
    if report["failures"]:
        print(describe(report["failures"]), file=sys.stderr)
    return int(bad)


if __name__ == "__main__":
    sys.exit(main())
