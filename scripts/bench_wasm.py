"""Wasm size gate and timing report for the three Stage 2 Wasm targets.

  bench_wasm.py --check            deterministic: routes, sizes and output (PR CI)
  bench_wasm.py --json R --markdown R.md   the same checks, then timing (scheduled)
  bench_wasm.py --update-budgets   accept the measured sizes after a review

See benchmarks/wasm/README.md for units, tolerances and the update procedure.
"""
import argparse
import contextlib
import gzip
import http.client
import json
import math
import os
import platform
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import wasm_sections
from native_measure import ROOT, digest, file_digest, metadata, observed, summary

SUITE = ROOT / "benchmarks/wasm"
BUDGETS = SUITE / "budgets.json"
NODE_HOST = ROOT / "scripts/bench_wasm.mjs"
JS_HOST = ROOT / "crates/shiki-cli/src/backend/wasmgc/host.mjs"
TARGETS = ("wasm-gc", "wasm", "wasip2")
# `domain` is the area #651 asks for. `timed` marks a `work()` that is long
# enough to separate the first run from later ones.
CASES = {
    "hello": dict(domain="minimal", timed=False),
    "numeric": dict(domain="numeric", timed=True),
    "strings": dict(domain="strings", timed=True),
    "adt": dict(domain="adt", timed=True),
    "async_direct": dict(domain="async", timed=True),
    "async_tasks": dict(domain="async", timed=False),
    "http": dict(domain="http", timed=True, proxy=True),
}
# The flags of `shiki run --target wasm|wasip2`.
WASM_FLAGS = ["-W", "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608"]
SERVE_FLAGS = ["--addr", "127.0.0.1:0", "-S", "cli=n"]
EAGER = ["--no-wasm-lazy-compilation"]
REQUESTS = [("GET", "/bench?q=1", b""), ("POST", "/echo", "雪".encode() + b"\0\xff")]
TRANSPORT_HEADERS = {"date", "transfer-encoding", "content-length", "connection"}
ENTRY = re.compile(r"^(async )?fn main\(\) effects \{ ([^}]*) \} \{ println\((await )?work\(\)\) \}$", re.M)
TIMEOUT = 120
BUILDS = 5  # Compiler runs per artifact. They take far longer than an engine start.
GAPS = ("unsupported", "host_generated")
DIRECT = "stage2:output"  # The last event of an artifact that Stage 2 generated
STRIPPED = ("SHIKI_PIPELINE", "SHIKI_PIPELINE_TRACE", "SHIKI_NO_CACHE", "SHIKI_NO_DBG", "SHIKI_FRONTEND",
            "SHIKI_OPT_DISABLE", "SHIKI_TEST_FORCE_LEGACY_FALLBACK", "SHIKI_WASMGC_JS_STRING", "NODE_OPTIONS")


class Failure(Exception):
    """A broken compiler, engine or measurement. Never a slow one."""


def clean_env(**extra):
    return {**{k: v for k, v in os.environ.items() if k not in STRIPPED}, **extra}


def tail(data):
    return data.decode(errors="replace").strip()[-600:]


def command(args, env=None):
    """Run to completion. Return (result, wall ns, peak RSS bytes)."""
    try:
        result, _, wall, rss = observed([str(a) for a in args], env or clean_env(), TIMEOUT)
    except OSError as error:
        raise Failure(f"cannot start {args[0]}: {error}") from error
    return result, wall, rss


def succeed(args, env=None):
    result, wall, rss = command(args, env)
    if result.returncode:
        raise Failure(f"{Path(str(args[0])).name} {args[1]} exited {result.returncode}: {tail(result.stderr)}")
    return result, wall, rss


def stats(samples):
    """Every raw sample with its median, nearest-rank p95 and quartile range."""
    out = summary(samples)
    if samples:
        q = statistics.quantiles(samples, n=4, method="inclusive") if len(samples) > 1 else [samples[0]] * 3
        out.update(p95Ns=sorted(samples)[math.ceil(0.95 * len(samples)) - 1], iqrNs=q[2] - q[0])
    return out


# --- Compiler, route and size (deterministic) ---------------------------------------------------


def compile_case(cli, name, source, target, pipeline, folder):
    """Build in a private folder under a fixed file name: neither the path nor
    a cache entry may reach the artifact."""
    folder.mkdir(parents=True)
    (folder / f"{name}.shiki").write_text(source, encoding="utf-8")
    out, trace = folder / "out.wasm", folder / "trace.jsonl"
    env = clean_env(SHIKI_PIPELINE_TRACE=str(trace), SHIKI_CACHE_DIR=str(folder / "cache"))
    cwd = str(folder)
    # `observed` has no working directory, so let env(1) change it.
    result, wall, rss = command(["/usr/bin/env", "-C", cwd, cli, "build", f"{name}.shiki", "--target", target,
                                 "--pipeline", pipeline, "--no-cache", "-o", "out.wasm"], env)
    return dict(result=result, out=out, trace=trace, wallNs=wall, rss=rss, target=target, pipeline=pipeline)


def read_trace(build):
    """The one route record of this build, or an empty one with a reason."""
    try:
        lines = build["trace"].read_text().splitlines()
        event = json.loads(lines[0]) if len(lines) == 1 else None
    except (OSError, ValueError):
        lines, event = [], None
    if not isinstance(event, dict):
        return {}, f"expected one route record, found {len(lines)}"
    for key, value in dict(command="build", target=build["target"], requestedPipeline=build["pipeline"]).items():
        if event.get(key) != value:
            return {}, f"route record has {key}={event.get(key)!r}, expected {value!r}"
    events = event.get("events")
    if (not event.get("actualRoute") or not isinstance(events, list)
            or not all(isinstance(e, dict) and e.get("event") and e.get("by") for e in events)):
        return {}, "route record is incomplete"
    return event, None


def event_names(event):
    return [f"{e['by']}:{e['event']}" for e in event.get("events", [])]


def stage2_problems(event):
    """A development build has no Stage 2. Its results say nothing about one."""
    if event.get("frontend") == "stage2" and event.get("stage2") in ("embedded", "external"):
        return []
    return [f"not compiled by Stage 2 (frontend {event.get('frontend')}, stage2 {event.get('stage2')})"]


def is_bundle(data):
    """The bundled interpreter exports its program slot (backend/bundle.rs)."""
    return any("SHIKI_BUNDLE" in wasm_sections.exports(m) for _, m in wasm_sections.modules(data))


def direct_problems(build, event, missing, ceiling):
    """Why this build is not a direct Stage 2 artifact. The trace and the file
    are judged separately, so neither can vouch for the other."""
    problems = [missing] if missing else []
    result, out = build["result"], build["out"]
    if result.returncode:
        problems.append(f"build exited {result.returncode}: {tail(result.stderr)}")
    if event:
        if event["actualRoute"] != "core":
            reason = event.get("feature") or event.get("reason")
            problems.append(f"route is {event['actualRoute']} ({reason}), not core")
        problems += stage2_problems(event)
        last = event["events"][-1] if event["events"] else {}
        if (last.get("event"), last.get("by"), last.get("artifact")) != ("output", "stage2", "direct"):
            problems.append("Stage 2 did not publish a direct artifact")
        elif out.is_file() and last.get("bytes") != out.stat().st_size:
            problems.append(f"route record says {last.get('bytes')} bytes, the file has {out.stat().st_size}")
    if not out.is_file():
        problems.append("no artifact")
        return problems
    data = out.read_bytes()
    try:
        if is_bundle(data):
            problems.append("artifact is the bundled interpreter")
    except ValueError as error:
        problems.append(f"invalid artifact: {error}")
    if len(data) > ceiling:
        problems.append(f"{len(data)} bytes exceed the {ceiling} byte ceiling of direct output")
    return problems


def allowed(base, tolerance):
    return base + max(tolerance["bytes"], math.floor(base * tolerance["percent"] / 100))


def size_problems(record, budget, tolerance):
    """Sizes above their budget. A part without a budget has a budget of zero."""
    problems = []
    if not isinstance(budget.get("bytes"), int) or not isinstance(budget.get("sections"), dict):
        return ["no size budget"]
    rows = [("total", record["bytes"], budget["bytes"])]
    rows += [(k, v, budget["sections"].get(k, 0)) for k, v in record["sections"].items()]
    for part, actual, base in rows:
        limit = allowed(base, tolerance)
        if actual > limit:
            problems.append(f"{part} grew from {base} to {actual} bytes (limit {limit})")
    return problems


def stale_parts(record, budget, tolerance):
    """Parts far enough below the budget to hide a later increase."""
    rows = [("total", record["bytes"], budget.get("bytes", 0))]
    rows += [(k, record["sections"].get(k, 0), v) for k, v in budget.get("sections", {}).items()]
    return [part for part, actual, base in rows if allowed(actual, tolerance) < base]


def oracle(cli, case, source, work):
    """The interpreter's output. A request handler has no `main`, so a driver
    calls it with the requests that the server gets later."""
    folder = work / case / "oracle"
    folder.mkdir(parents=True)
    path = folder / f"{case}.shiki"
    if CASES[case].get("proxy"):
        items = ", ".join(
            f'http.Request {{ method: "{m}", path: "{p}", headers: [], body: {list(b)} }}' for m, p, b in REQUESTS)
        source += f"""
fn main() effects {{ Console }} {{
  for req in [{items}] {{
    let res = handle(req)
    println(res.status)
    for h in res.headers {{ println(h.0.to_lower() + ": " + h.1) }}
    println(res.body)
  }}
}}
"""
    path.write_text(source, encoding="utf-8")
    result, _, _ = succeed([cli, "run", path, "--target", "interpreter"])
    if not result.stdout or result.stderr:
        raise Failure(f"interpreter output of {case} is unusable: {tail(result.stderr)}")
    return result.stdout


def timed_source(source, rounds):
    """Replace `main` by one that prints a line before and after every call of
    `work`. `stamped` times the lines. A clock in the program would need async
    code, which the Wasm targets do not generate for every case yet (#638)."""
    text, count = ENTRY.subn(lambda m: f"""{m[1] or ''}fn main() effects {{ {m[2]} }} {{
  println("start")
  for i in 0..<{rounds} {{ println({m[3] or ''}work()) }}
}}""", source)
    if count != 1:
        raise Failure("a timed case needs exactly one `main` that prints work()")
    return text


# --- Engines ------------------------------------------------------------------------------------


def module_command(target, artifact, report, warmup=0, iterations=0, precompiled=False):
    if target == "wasm-gc":
        return ["node", NODE_HOST, "run", artifact, report, warmup, iterations]
    return ["wasmtime", "run", *(["--allow-precompiled"] if precompiled else ["-C", "cache=n"]),
            *WASM_FLAGS, artifact]


def precompile(artifact, output):
    """`wasmtime compile` into a new file. Replacing an existing one can take
    longer than the compilation (25 ms on APFS)."""
    output.unlink(missing_ok=True)
    return succeed(["wasmtime", "compile", *WASM_FLAGS, artifact, "-o", output])


def expect_output(result, expected):
    if result.stdout != expected:
        raise Failure(f"output {result.stdout[:200]!r} differs from the interpreter's {expected[:200]!r}")
    if result.stderr:
        raise Failure(f"unexpected standard error: {tail(result.stderr)}")


def finish(child):
    """Reap a child and return its own peak RSS, like native_measure.observed."""
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    return usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)


def stamped(args):
    """Run a program and note when each output line arrives. Return (lines,
    ns between lines, peak RSS). Lines that arrive together share their time."""
    lines, gaps, rest, last = [], [], b"", None
    with tempfile.TemporaryFile() as errors:
        try:
            child = subprocess.Popen([str(a) for a in args], env=clean_env(), stdout=subprocess.PIPE, stderr=errors)
        except OSError as error:
            raise Failure(f"cannot start {args[0]}: {error}") from error
        timer = threading.Timer(TIMEOUT, child.kill)
        timer.start()
        try:
            while chunk := os.read(child.stdout.fileno(), 65536):
                now = time.monotonic_ns()
                *whole, rest = (rest + chunk).split(b"\n")
                if whole:
                    lines += whole
                    gaps += [(now - last) // len(whole) if last else 0] * len(whole)
                    last = now
        finally:
            rss = finish(child)
            timer.cancel()
            child.stdout.close()
        errors.seek(0)
        if child.returncode or rest:
            raise Failure(f"{args[0]} exited {child.returncode}: {tail(errors.read())}")
    return lines, gaps[1:], rss


@contextlib.contextmanager
def server(artifact, precompiled=False):
    """`wasmtime serve` on a free port. Yields a dict that gets `rss` at the end."""
    args = ["wasmtime", "serve", *SERVE_FLAGS, *(["--allow-precompiled"] if precompiled else ["-C", "cache=n"]),
            *WASM_FLAGS, str(artifact)]
    start = time.monotonic_ns()
    try:
        child = subprocess.Popen(args, env=clean_env(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    except OSError as error:
        raise Failure(f"cannot start wasmtime: {error}") from error
    timer = threading.Timer(TIMEOUT, child.kill)
    timer.start()
    state = dict(start=start, rss=None)
    try:
        log = b""
        while b"Serving HTTP on http://" not in log:
            line = child.stderr.readline()
            if not line:
                raise Failure(f"wasmtime serve stopped: {tail(log)}")
            log += line
        address = log.rsplit(b"http://", 1)[1].strip().rstrip(b"/").decode()
        threading.Thread(target=child.stderr.read, daemon=True).start()
        state["connection"] = http.client.HTTPConnection(address, timeout=TIMEOUT)
        yield state
    finally:
        if "connection" in state:
            state["connection"].close()
        timer.cancel()
        with contextlib.suppress(ProcessLookupError):
            child.send_signal(signal.SIGTERM)
        state["rss"] = finish(child)


def exchange(connection, method, path, body):
    """One request. Return (response text in the oracle's form, latency ns)."""
    start = time.monotonic_ns()
    try:
        connection.request(method, path, body)
        response = connection.getresponse()
        data = response.read()
    except (OSError, http.client.HTTPException) as error:
        raise Failure(f"{method} {path} failed: {error!r}") from error
    elapsed = time.monotonic_ns() - start
    headers = [f"{k.lower()}: {v}\n" for k, v in response.getheaders() if k.lower() not in TRANSPORT_HEADERS]
    return f"{response.status}\n{''.join(headers)}{list(data)}\n".encode(), elapsed


def run_once(case, target, artifact, work):
    """Run a direct artifact the way its users do. Return its output."""
    if CASES[case].get("proxy"):
        with server(artifact) as state:
            output = b"".join(exchange(state["connection"], *r)[0] for r in REQUESTS)
        return subprocess.CompletedProcess([], 0, output, b"")
    return succeed(module_command(target, artifact, work / "report.json"))[0]


# --- Deterministic inspection -------------------------------------------------------------------


def inspect_gap(record, core, auto, missing, budget, expected, folder):
    """A program that Stage 2 does not generate yet. The gap has to stay as
    recorded: a silent change in either direction fails."""
    problems, result, out = record["problems"], core["result"], core["out"]
    problems += missing
    problems += stage2_problems(record["trace"])
    record["diagnostic"] = tail(result.stderr)
    if auto["out"].is_file():
        record["autoBytes"] = auto["out"].stat().st_size
    if out.is_file():
        # The host compiler took over. That is direct output, but not Stage 2's.
        data = out.read_bytes()
        record.update(bytes=len(data), artifactSha256=digest(data))
        try:
            if is_bundle(data):
                problems.append("--pipeline core published the bundled interpreter")
            output = run_once(record["case"], record["target"], out, folder).stdout
            record.update(outputSha256=digest(output), outputVerified=output == expected)
        except (Failure, ValueError) as error:
            problems.append(str(error))
    elif not result.returncode or b"SHK-B001" not in result.stderr:
        problems.append("--pipeline core did not refuse the program with SHK-B001")
    if record["outputVerified"] != budget.get("outputMatches"):
        problems.append(f"outputMatches is {record['outputVerified']}, "
                        f"the budget file expects {budget.get('outputMatches')}")
    if not problems:
        record["status"] = "host_generated" if out.is_file() else "unsupported"


def inspect(cli, case, target, source, expected, budget, tolerance, ceiling, work):
    """Build one case for one target and compare it with its budget entry."""
    record = dict(case=case, domain=CASES[case]["domain"], target=target,
                  input=f"benchmarks/wasm/{case}.shiki", inputSha256=digest(source.encode()),
                  expectedSha256=digest(expected), status="failed", outputVerified=None, outputSha256=None,
                  bytes=None, gzipBytes=None, sections=None, artifact=None, artifactSha256=None,
                  issue=budget.get("issue"), note=budget.get("note"),
                  problems=[], notes=[], measurements={}, notMeasured={})
    problems = record["problems"]
    if budget.get("inputSha256") != record["inputSha256"]:
        problems.append("the source differs from the budgeted one: run --update-budgets")
    folder = work / case / target
    core, auto = (compile_case(cli, case, source, target, p, folder / p) for p in ("core", "auto"))
    (event, missing), (other, other_missing) = read_trace(core), read_trace(auto)
    record.update(requestedRoute="core", actualRoute=event.get("actualRoute"), frontend=event.get("frontend"),
                  stage2=event.get("stage2"), feature=event.get("feature"), events=event_names(event),
                  autoRoute=other.get("actualRoute"), trace=event, autoTrace=other)
    for key, actual in dict(route="actualRoute", events="events", feature="feature", autoRoute="autoRoute").items():
        if record[actual] != budget.get(key):
            problems.append(f"{key} is {record[actual]!r}, the budget file expects {budget.get(key)!r}")
    if DIRECT not in (*budget.get("events", [])[-1:], *record["events"][-1:]):
        inspect_gap(record, core, auto, [p for p in (missing, other_missing) if p], budget, expected, folder)
        return record, None
    problems += direct_problems(core, event, missing, ceiling)
    problems += [f"auto: {p}" for p in direct_problems(auto, other, other_missing, ceiling)]
    if not core["out"].is_file():
        return record, None
    data = core["out"].read_bytes()
    if auto["out"].is_file() and auto["out"].read_bytes() != data:
        problems.append("auto and core built different artifacts")
    try:
        record["artifact"], record["sections"] = wasm_sections.breakdown(data)
    except ValueError as error:
        problems.append(f"invalid artifact: {error}")
        return record, None
    record.update(bytes=len(data), gzipBytes=len(gzip.compress(data, 9, mtime=0)), artifactSha256=digest(data))
    problems += (excess := size_problems(record, budget, tolerance))
    if not excess and (stale := stale_parts(record, budget, tolerance)):
        record["notes"].append("below budget, consider --update-budgets: " + ", ".join(stale))
    try:
        result = run_once(case, target, core["out"], folder)
        record["outputSha256"] = digest(result.stdout)
        record["outputVerified"] = False
        expect_output(result, expected)
        record["outputVerified"] = True
    except Failure as error:
        problems.append(str(error))
    if not problems:
        record["status"] = "verified"
    return record, core["out"]


def check_all(cli, names, budgets, work, inspector=inspect):
    """Inspect every selected case. Return (records, {(case, target): artifact}, oracles)."""
    sources = {n: (SUITE / f"{n}.shiki").read_text(encoding="utf-8") for n in names}
    tolerance, ceiling = budgets["tolerance"], budgets["maxDirectBytes"]
    with ThreadPoolExecutor(4) as pool:
        outputs = dict(zip(names, pool.map(lambda n: oracle(cli, n, sources[n], work), names)))
        jobs = {(n, t): pool.submit(inspector, cli, n, t, sources[n], outputs[n],
                                    budgets["cases"].get(n, {}).get(t, {}), tolerance, ceiling, work)
                for n in names for t in TARGETS}
        done = {key: job.result() for key, job in jobs.items()}
    return [r for r, _ in done.values()], {k: a for k, (_, a) in done.items() if a}, outputs


def coverage_problems(records, names, budgets):
    """Neither a case nor a target may disappear from the corpus, the budgets or the report."""
    problems = []
    if set(names) == set(CASES):
        files = {p.stem for p in SUITE.glob("*.shiki")}
        for label, found in (("benchmarks/wasm", files), ("budgets.json", set(budgets["cases"]))):
            if found != set(CASES):
                problems.append(f"{label} and the case list differ: {sorted(found ^ set(CASES))}")
        if missing := {"minimal", "numeric", "strings", "adt", "async", "http"} - {r["domain"] for r in records}:
            problems.append(f"no case for {sorted(missing)}")
    for name in names:
        if set(budgets["cases"].get(name, {})) != set(TARGETS):
            problems.append(f"{name}: budgets.json must list {', '.join(TARGETS)}")
    want = sorted((n, t) for n in names for t in TARGETS)
    if sorted((r["case"], r["target"]) for r in records) != want:
        problems.append("the report does not have exactly one record per case and target")
    for r in records:
        if r["status"] not in ("verified", *GAPS) and not r["problems"]:
            problems.append(f"{r['case']} {r['target']}: status {r['status']}")
        if r["status"] == "verified" and not (r["outputVerified"] and r["bytes"] and r["sections"] and r["gzipBytes"]):
            problems.append(f"{r['case']} {r['target']}: verified without a size or an output")
        if r["status"] in GAPS and not (r["issue"] or r["note"]):
            problems.append(f"{r['case']} {r['target']}: a gap needs an issue or a note in budgets.json")
    return problems


# --- Timing (never a verdict) -------------------------------------------------------------------


def required(record):
    """Measurements that a timing report must have, and why others are absent."""
    node, timed = record["target"] == "wasm-gc", CASES[record["case"]]["timed"]
    names, absent = ["build", "engineCompile", "coldUncached"], {}
    if node:
        names += ["instantiate", "firstRun"]
        absent["coldPrecompiled"] = "Node has no stored form of a compiled module"
    else:
        names.append("coldPrecompiled")
        absent["instantiate"] = "the wasmtime CLI does not report it: it is part of the cold runs"
    if timed:
        names += ["steady"] if node else ["firstRun", "steady"]
    else:
        absent["steady"] = "the program only prints a constant"
        if not node:
            absent["firstRun"] = absent["steady"]
    return names, absent


def measurement_problems(records, rounds, iterations):
    problems = []
    for r in records:
        if r["status"] != "verified":
            continue
        for name in required(r)[0]:
            row = r["measurements"].get(name) or {}
            samples = row.get("samplesNs") or []
            count = dict(steady=rounds * iterations, build=BUILDS).get(name, rounds)
            if len(samples) != count or not all(isinstance(s, int) and s > 0 for s in samples):
                problems.append(f"{r['case']} {r['target']}: {name} has {len(samples)} of {count} samples, "
                                "or one that is not positive")
            elif name in ("build", "engineCompile", "coldUncached", "coldPrecompiled") and not row.get("peakRssBytes"):
                problems.append(f"{r['case']} {r['target']}: {name} has no peak memory")
    return problems


class Job:
    """One artifact and the samples taken from it."""

    def __init__(self, cli, record, artifact, source, expected, ceiling, warmup, iterations, work):
        self.cli, self.record, self.artifact, self.source = cli, record, artifact, source
        self.expected, self.warmup, self.iterations = expected, warmup, iterations
        self.case, self.target = record["case"], record["target"]
        self.proxy = CASES[self.case].get("proxy")
        self.folder = work / self.case / self.target
        self.samples = {}
        self.rss = {}
        self.driver = None
        self.precompiled = self.folder / "out.cwasm"
        if self.target != "wasm-gc":
            # The first start of a new executable mapping is slower: use it up here.
            precompile(artifact, self.precompiled)
            record["compiledBytes"] = self.precompiled.stat().st_size
            if not self.proxy:
                succeed(module_command(self.target, self.precompiled, None, precompiled=True))
        if self.target != "wasm-gc" and CASES[self.case]["timed"] and not self.proxy:
            build = compile_case(cli, self.case, timed_source(source, 1 + warmup + iterations),
                                 self.target, "core", self.folder / "driver")
            event, missing = read_trace(build)
            if problems := direct_problems(build, event, missing, ceiling):
                raise Failure(f"timing driver: {'; '.join(problems)}")
            self.driver = self.folder / "driver.cwasm"
            precompile(build["out"], self.driver)
            record["driver"] = dict(bytes=build["out"].stat().st_size, sha256=file_digest(build["out"]),
                                    actualRoute=event["actualRoute"], events=event_names(event))

    def add(self, name, ns, rss=None):
        self.samples.setdefault(name, []).extend(ns if isinstance(ns, list) else [ns])
        if rss:
            self.rss[name] = max(self.rss.get(name, 0), rss)

    def build(self):
        folder = self.folder / f"build{len(self.samples.get('build', []))}"
        build = compile_case(self.cli, self.case, self.source, self.target, "core", folder)
        if build["result"].returncode or build["out"].read_bytes() != self.artifact.read_bytes():
            raise Failure("a repeated build failed or produced another artifact")
        self.add("build", build["wallNs"], build["rss"])

    def sample(self):
        if self.target == "wasm-gc":
            self.node()
        elif self.proxy:
            self.compile()
            self.serve()
        else:
            self.compile()
            self.wasi()

    def compile(self):
        _, wall, rss = precompile(self.artifact, self.folder / "timed.cwasm")
        self.add("engineCompile", wall, rss)

    def wasi(self):
        for name, artifact in (("coldPrecompiled", self.precompiled), ("coldUncached", self.artifact)):
            result, wall, rss = succeed(module_command(self.target, artifact, None,
                                                       precompiled=name == "coldPrecompiled"))
            expect_output(result, self.expected)
            self.add(name, wall, rss)
        if self.driver:
            lines, times, rss = stamped(module_command(self.target, self.driver, None, precompiled=True))
            calls = 1 + self.warmup + self.iterations
            if lines != [b"start", *[self.expected.rstrip(b"\n")] * calls]:
                raise Failure(f"timing driver printed {len(lines) - 1} of {calls} expected lines: {lines[:3]}")
            self.add("firstRun", times[0])
            self.add("steady", times[1 + self.warmup:], rss)

    def serve(self):
        for name, artifact in (("coldPrecompiled", self.precompiled), ("coldUncached", self.artifact)):
            with server(artifact, name == "coldPrecompiled") as state:
                output, first = exchange(state["connection"], *REQUESTS[0])
                cold = time.monotonic_ns() - state["start"]
                if name == "coldPrecompiled":
                    self.add("firstRun", first)
                    output += exchange(state["connection"], *REQUESTS[1])[0]
                    if output != self.expected:
                        raise Failure(f"server answered {output[:200]!r}")
                    for i in range(self.warmup + self.iterations):
                        again, elapsed = exchange(state["connection"], *REQUESTS[0])
                        if not self.expected.startswith(again):
                            raise Failure(f"server answered {again[:200]!r}")
                        if i >= self.warmup:
                            self.add("steady", elapsed)
            self.add(name, cold, state["rss"])

    def node(self):
        report = self.folder / "node.json"

        def call(args):
            report.unlink(missing_ok=True)
            result, wall, rss = succeed(["node", *args])
            try:
                return result, wall, rss, json.loads(report.read_text())
            except (OSError, ValueError) as error:
                raise Failure(f"Node wrote no report: {error}") from error

        _, _, rss, times = call([*EAGER, NODE_HOST, "compile", self.artifact, report])
        self.add("engineCompile", times["compileNs"], rss)
        # A process that runs `main` once gives the cold time and memory.
        result, wall, rss, _ = call([NODE_HOST, "run", self.artifact, report, 0, 0])
        expect_output(result, self.expected)
        self.add("coldUncached", wall, rss)
        iterations = self.iterations if CASES[self.case]["timed"] else 0
        result, _, rss, times = call([NODE_HOST, "run", self.artifact, report,
                                      self.warmup if iterations else 0, iterations])
        expect_output(result, self.expected)
        self.add("instantiate", times["instantiateNs"])
        self.add("firstRun", times["firstNs"])
        if iterations:
            self.add("steady", times["steadyNs"], rss)
        self.record["jsStringMode"] = times["jsStringMode"]

    def finish(self):
        for name, samples in self.samples.items():
            self.record["measurements"][name] = dict(stats(samples), peakRssBytes=self.rss.get(name))
        self.record["notMeasured"] = required(self.record)[1]


class Floor:
    """What an engine process costs before it sees a program: read the cold and
    compile times against these. Sampled in every round, like the cases."""

    def __init__(self, work):
        empty = work / "empty.wasm"
        empty.write_bytes(wasm_sections.MODULE_HEADER)
        self.actions = dict(
            wasmtimeCompile=lambda: precompile(empty, work / "empty.cwasm"),
            wasmtimeRun=lambda: succeed(["wasmtime", "run", "-C", "cache=n", *WASM_FLAGS, empty]),
            node=lambda: succeed(["node", "-e", "0"]))
        self.runs = {name: [] for name in self.actions}

    def sample(self):
        for name, action in self.actions.items():
            self.runs[name].append(action()[1:])

    def finish(self):
        return {name: dict(stats([ns for ns, _ in r]), peakRssBytes=max(rss or 0 for _, rss in r))
                for name, r in self.runs.items()}


def measure(cli, records, artifacts, outputs, ceiling, rounds, warmup, iterations, work):
    """Take one sample of every kind per round, reversing the order each round.
    Builds come first, so that they do not heat the machine between short runs.
    Return the times of the engines without a program."""
    jobs, floor = [], Floor(work)

    def attempt(record, action):
        try:
            action()
            return True
        except (Failure, ValueError, KeyError, OSError) as error:
            record["status"] = "failed"
            record["problems"].append(f"measurement: {error}")
            return False

    for r in records:
        if r["status"] == "verified":
            source = (ROOT / r["input"]).read_text(encoding="utf-8")
            attempt(r, lambda r=r: jobs.append(Job(cli, r, artifacts[r["case"], r["target"]], source,
                                                   outputs[r["case"]], ceiling, warmup, iterations, work)))
    for count, action in ((BUILDS, Job.build), (rounds, Job.sample)):
        for i in range(count):
            if action is Job.sample:
                floor.sample()
            for job in list(reversed(jobs) if i % 2 else jobs):
                if not attempt(job.record, lambda: action(job)):
                    jobs.remove(job)
    for job in jobs:
        job.finish()
    return floor.finish()


# --- Report -------------------------------------------------------------------------------------


def version(*args):
    return succeed(args)[0].stdout.decode().strip()


def provenance(cli):
    def git(*args):
        result = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
        return result.stdout.strip() if not result.returncode else None

    host = metadata("release")
    if sys.platform == "darwin":
        host["cpu"] = version("sysctl", "-n", "machdep.cpu.brand_string")
    # The last commit that changed a compiler, and what it merged.
    compiler = (git("log", "-1", "--format=%H %P", "--", "compiler", "crates") or "").split()
    node = json.loads(version("node", "-p", "JSON.stringify(process.versions)"))
    stage2 = os.environ.get("SHIKI_STAGE2_BIN")
    return dict(
        gitSha=host["gitSha"], gitDirty=bool(git("status", "--porcelain", "--untracked-files=no")),
        compilerSha=compiler[0] if compiler else None, compilerParents=compiler[1:],
        measuredAt=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        platform=host["platform"], arch=platform.machine(), cpu=host["cpu"], cores=host["cores"],
        loadAverage=os.getloadavg(), python=platform.python_version(), zlib=zlib.ZLIB_RUNTIME_VERSION,
        cliSha256=file_digest(cli), stage2Sha256=file_digest(Path(stage2)) if stage2 else None,
        environment={k: os.environ[k] for k in sorted(os.environ) if k in ("RUSTFLAGS", *STRIPPED)},
        engines=dict(
            wasmtime=dict(version=version("wasmtime", "--version"), compile=WASM_FLAGS,
                          run=["-C", "cache=n", *WASM_FLAGS], precompiled=["--allow-precompiled", *WASM_FLAGS],
                          serve=SERVE_FLAGS),
            node=dict(version=node["node"], v8=node["v8"], run=[], compile=EAGER,
                      hostSha256=file_digest(JS_HOST))))


def compare(report, previous):
    """Median changes against an older report from the same kind of machine. Information only."""
    a, b = report["provenance"], previous["provenance"]
    differences = [k for k in ("cpu", "cores", "arch", "engines") if a[k] != b[k]]
    differences += [k for k in ("warmup", "iterations") if report["settings"][k] != previous["settings"][k]]
    if differences:
        return dict(status="incompatible", differences=differences)
    old = {(r["case"], r["target"]): r for r in previous["records"]}
    rows = []
    for r in report["records"]:
        o = old.get((r["case"], r["target"]))
        if o and r["status"] == o["status"] == "verified" and r["inputSha256"] == o["inputSha256"]:
            rows.append(dict(case=r["case"], target=r["target"], bytesDelta=r["bytes"] - o["bytes"],
                             medianDeltaNs={k: v["medianNs"] - o["measurements"][k]["medianNs"]
                                            for k, v in r["measurements"].items() if k in o["measurements"]}))
    return dict(status="compared", baselineSha=b["gitSha"], rows=rows)


def table(head, rows, numeric=True):
    align = "---:" if numeric else "---"
    lines = ["| " + " | ".join(head) + " |", "| " + " | ".join(["---"] * 2 + [align] * (len(head) - 2)) + " |"]
    return "\n".join(lines + ["| " + " | ".join(str(c) for c in row) + " |" for row in rows])


def markdown(report):
    p, s = report["provenance"], report["settings"]
    engines = p["engines"]
    direct = [r for r in report["records"] if r["status"] == "verified"]
    gaps = [r for r in report["records"] if r["status"] in GAPS]

    def group(r, name):
        return r["sections"].get(("main." if r["artifact"] == "component" else "") + name, 0)

    def spread(m):
        return " / ".join(f"{m[k] / 1e6:.2f}" for k in ("medianNs", "p95Ns", "iqrNs"))

    def cell(r, name):
        m = r["measurements"].get(name)
        return spread(m) if m else "–"

    def mib(r, name):
        m = r["measurements"].get(name)
        return "–" if not m else f"{m['peakRssBytes'] / 2**20:.1f}"

    sizes = []
    for r in direct:
        parts = r["sections"]
        custom = sum(v for k, v in parts.items() if k.removeprefix("main.").startswith("custom."))
        wrapper = parts.get("glue", 0) + sum(v for k, v in parts.items() if k.startswith("component."))
        row = [r["bytes"], r["gzipBytes"], *(group(r, n) for n in ("code", "data", "type")), custom]
        rest = r["bytes"] - sum(row[2:]) - parts.get("adapter", 0) - wrapper
        sizes.append([r["case"], r["target"], *(f"{n:,}" for n in (*row, rest, parts.get("adapter", 0), wrapper))])
    out = [
        "# Wasm baseline", "",
        "Generated by `scripts/bench_wasm.py`. The JSON file beside this one has every raw sample.",
        "Times describe one machine. They are not limits.", "",
        f"- Commit `{p['gitSha']}`{' with local changes' if p['gitDirty'] else ''}. Compiler from "
        f"`{p['compilerSha']}`" + (f", a merge of {' and '.join(f'`{x}`' for x in p['compilerParents'])}."
                                   if len(p["compilerParents"]) > 1 else "."),
        f"- {p['cpu']}, {p['cores']} cores, {p['platform']}. Measured {p['measuredAt']}, "
        f"load average {p['loadAverage'][0]:.1f}.",
        f"- {engines['wasmtime']['version']} for `wasm` and `wasip2`: `{' '.join(engines['wasmtime']['run'])}`.",
        f"- Node {engines['node']['version']} (V8 {engines['node']['v8']}) for `wasm-gc`.",
        f"- {s['builds']} builds and {s['rounds']} rounds, {s['warmup']} warmup and "
        f"{s['iterations']} timed calls per process.", "",
        "## Size in bytes", "",
        table(["Case", "Target", "Total", "gzip", "Code", "Data", "Types", "Custom", "Other", "Adapter", "Wrapper"],
              sizes), "",
        "## Not generated by Stage 2", "",
        table(["Case", "Target", "`core`", "`auto`", "First reason of Stage 2", "Issue", "Note"],
              [[r["case"], r["target"],
                r["actualRoute"] + (" by the host compiler" if r["status"] == "host_generated" else ""),
                r["autoRoute"] + (f", {r['autoBytes']:,} bytes" if r.get("autoBytes") else ", no artifact"),
                f"`{r['feature']}`", f"#{r['issue']}" if r["issue"] else "–", r["note"] or ""]
               for r in gaps], numeric=False), "",
        "## Build, engine compilation and cold start", "",
        "Milliseconds, as median / p95 / interquartile range.", "",
        table(["Case", "Target", "Build", "Engine compile", "Cold, precompiled", "Cold, uncached"],
              [[r["case"], r["target"], *(cell(r, n) for n in
                ("build", "engineCompile", "coldPrecompiled", "coldUncached"))] for r in direct]), "",
        "The same process without a program:", "",
        table(["Process", "Time", "Peak memory in MiB"],
              [[label, spread(f), f"{f['peakRssBytes'] / 2**20:.1f}"] for label, f in
               ((label, report["processFloor"][key]) for label, key in
                (("`wasmtime compile`, empty module", "wasmtimeCompile"),
                 ("`wasmtime run`, empty module", "wasmtimeRun"),
                 ("`node -e 0`", "node")))]) if report["processFloor"] else "", "",
        "## First and steady runs", "",
        "Milliseconds, as median / p95 / interquartile range.", "",
        table(["Case", "Target", "Instantiate", "First run", "Steady run"],
              [[r["case"], r["target"], *(cell(r, n) for n in ("instantiate", "firstRun", "steady"))]
               for r in direct]), "",
        "## Peak memory of the process in MiB", "",
        table(["Case", "Target", "Build", "Engine compile", "Cold, precompiled", "Cold, uncached"],
              [[r["case"], r["target"], *(mib(r, n) for n in
                ("build", "engineCompile", "coldPrecompiled", "coldUncached"))] for r in direct]), "",
    ]
    if change := report.get("comparison"):
        out += ["## Change from the previous report", ""]
        if change["status"] != "compared":
            out += [f"Not comparable: {', '.join(change['differences'])} differ.", ""]
        else:
            names = ("build", "engineCompile", "coldPrecompiled", "coldUncached", "firstRun", "steady")
            out += [f"Medians in milliseconds against `{change['baselineSha']}`. Information only.", "",
                    table(["Case", "Target", "Bytes", *names],
                          [[c["case"], c["target"], f"{c['bytesDelta']:+,}",
                            *(f"{c['medianDeltaNs'][n] / 1e6:+.2f}" if n in c["medianDeltaNs"] else "–"
                              for n in names)] for c in change["rows"]]), ""]
    return "\n".join(out)


def updated_budgets(budgets, records):
    """Record new sizes and reasons. A case that loses direct output needs a
    manual edit: this command may not hide it."""
    cases = {n: dict(t) for n, t in budgets["cases"].items() if n in CASES}
    for r in records:
        old = cases.get(r["case"], {}).get(r["target"], {})
        label = f"{r['case']} {r['target']}"
        direct = r["events"][-1:] == [DIRECT]
        if old.get("events", [])[-1:] == [DIRECT] and not direct:
            raise Failure(f"{label} is no longer generated by Stage 2: edit budgets.json by hand to accept that")
        if not r["actualRoute"] or stage2_problems(r["trace"]) or direct and not r["outputVerified"]:
            raise Failure(f"{label}: {'; '.join(r['problems'])}")
        new = dict(route=r["actualRoute"], autoRoute=r["autoRoute"], events=r["events"], feature=r["feature"],
                   inputSha256=r["inputSha256"])
        if direct:
            new.update(bytes=r["bytes"], sections=r["sections"])
        else:
            new.update(outputMatches=r["outputVerified"], issue=old.get("issue"))
        if old.get("note"):
            new["note"] = old["note"]
        cases.setdefault(r["case"], {})[r["target"]] = new
    return dict(budgets, cases=cases)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--budgets", type=Path, default=BUDGETS)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="skip timing")
    mode.add_argument("--update-budgets", action="store_true")
    parser.add_argument("--case", action="append", choices=CASES, help="limit the cases (repeatable)")
    parser.add_argument("--rounds", type=int, default=20, help="processes per measurement")
    parser.add_argument("--warmup", type=int, default=10, help="calls before the steady samples")
    parser.add_argument("--iterations", type=int, default=20, help="steady samples per process")
    parser.add_argument("--compare", type=Path, help="older JSON report")
    parser.add_argument("--json", type=Path)
    parser.add_argument("--markdown", type=Path)
    args = parser.parse_args(argv)
    if args.rounds < 5 or args.warmup < 1 or args.iterations < 5:
        parser.error("need at least five rounds, one warmup and five iterations")
    names = args.case or list(CASES)
    cli = args.cli.resolve()
    budgets = json.loads(args.budgets.read_text())
    problems = []
    try:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            records, artifacts, outputs = check_all(cli, names, budgets, work)
            if args.update_budgets:
                args.budgets.write_text(json.dumps(updated_budgets(budgets, records), indent=2) + "\n")
                print(f"updated {args.budgets}: review the diff")
                return 0
            problems = coverage_problems(records, names, budgets)
            floor = None
            if not args.check:
                floor = measure(cli, records, artifacts, outputs, budgets["maxDirectBytes"],
                                args.rounds, args.warmup, args.iterations, work)
                problems += measurement_problems(records, args.rounds, args.iterations)
            problems += [f"{r['case']} {r['target']}: {p}" for r in records for p in r["problems"]]
        report = dict(schemaVersion=1, mode="check" if args.check else "measure", provenance=provenance(cli),
                      settings=dict(builds=BUILDS, rounds=args.rounds, warmup=args.warmup, iterations=args.iterations,
                                    order="alternating"),
                      tolerance=budgets["tolerance"], processFloor=floor, records=records)
        if args.compare:
            report["comparison"] = compare(report, json.loads(args.compare.read_text()))
    except Failure as error:
        for problem in [*problems, str(error)]:
            print(f"FAIL {problem}", file=sys.stderr)
        return 1
    if args.json:
        text = json.dumps(report, indent=1, ensure_ascii=False)
        # Keep each list of samples on one line.
        text = re.sub(r"\[\n\s+(\d[\d,\s]*?)\s*\]", lambda m: f"[{' '.join(m[1].split())}]", text)
        args.json.write_text(text + "\n", encoding="utf-8")
    if args.markdown:
        args.markdown.write_text(markdown(report), encoding="utf-8")
    for r in records:
        size = f"{r['bytes']} bytes" if r["bytes"] else r["feature"] or ""
        print(f"{r['status']:<11} {r['case']:<13} {r['target']:<8} {r['actualRoute']}  {size}")
        for note in r["notes"]:
            print(f"  note: {note}")
    for problem in problems:
        print(f"FAIL {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
