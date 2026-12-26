"""Cross-target runtime measurements (#802). See benchmarks/wasm/README.md.

With --external DIR, run just the pinned benchmarks-shiki inputs on V8.
Otherwise check the Wasm suite against the interpreter and the four references.
"""
import argparse
import json
import os
import re
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import bench_external
import bench_wasm as wasm
from native_measure import ROOT, digest, file_digest, route

REFERENCES = ("tak", "map", "bigint", "db")
REF = wasm.SUITE / "references"
COLLECTORS = ("copying", "drc")
SKIPS = {
    "1brc": "requires filesystem access and argv unavailable on the portable V8 host",
    "pidigits": "N=10000 exceeded 600 s in ADR 0432, pending #807",
}


def host_size():
    """Uncompressed portable host including transitive static ES imports, once each."""
    seen, pending = set(), [wasm.JS_HOST]
    while pending:
        path = pending.pop()
        if path in seen:
            continue
        seen.add(path)
        for name in re.findall(r'\bfrom\s+["\'](\.[^"\']+\.mjs)["\']', path.read_text()):
            pending.append((path.parent / name).resolve())
    return sum(p.stat().st_size for p in seen)


def collectors(work):
    # The set compiled into the CLI varies even at the same version.
    probe = work / "probe.wasm"
    probe.write_bytes(b"\0asm\1\0\0\0")
    available, missing = [], {}
    for gc in COLLECTORS:
        result, _, _ = wasm.command(wasi_command(probe, gc))
        if result.returncode:
            missing[gc] = wasm.tail(result.stderr) or f"probe exited {result.returncode}"
        else:
            available.append(gc)
    return available, missing


def wasi_command(path, gc):
    return ["wasmtime", "run", "-C", "cache=n", "-C", f"collector={gc}",
            *wasm.WASM_FLAGS, "--env=SHIKI_WASI_CLOCK=1", path]


def clock_driver(source, calls):
    # For kernels, stop the clock before printing the return value. The two
    # console workloads include their output, so call their entire original main.
    entry = wasm.ENTRY.search(source)
    if entry:
        source = source[:entry.start()] + source[entry.end():]
        call = f"let value = {entry[3] or ''}work()"
        output = "println(value)"
    else:
        call = "await work()" if "async fn main()" in source else "work()"
        source, count = re.subn(r"\bfn main\(\)", "fn work()", source)
        if count != 1:
            raise wasm.Failure("expected a single entry point")
        output = ""
    return source + f"""
async fn main() -> Result[Unit, String] effects {{ Async, Clock, Console }} {{
  for i in 0..<{calls} {{
    let start = await Clock.monotonic_nanos()?
    {call}
    let elapsed = await Clock.monotonic_nanos()? - start
    {output}
    println(elapsed)
  }}
  Ok(())
}}"""


def build(cli, name, source, target, folder, siblings=()):
    if target == "native":
        folder.mkdir(parents=True)
        path, out, trace = folder / f"{name}.shiki", folder / "app", folder / "trace"
        path.write_text(source)
        result, _, _ = wasm.succeed([cli, "build", path, "--pipeline", "core", "--target", target,
                                     "--release", "--no-cache", "-o", out], wasm.clean_env(SHIKI_PIPELINE_TRACE=str(trace)))
        if route(trace, "core", result)["actualRoute"] != "core":
            raise wasm.Failure(f"{name}: expected native core publication")
        return out
    built = wasm.compile_case(cli, name, source, target, "core", folder, siblings)
    problems = wasm.direct_problems(built, *wasm.observe(built), wasm.load_budgets(wasm.BUDGETS)["maxDirectBytes"])
    if problems:
        raise wasm.Failure(f"{name} {target}: {'; '.join(problems)}")
    return built["out"]


def driver_times(output, expected, calls):
    # Some cases print multiple lines. Consume the exact oracle bytes each
    # time, followed by one decimal timestamp.
    times = []
    for _ in range(calls):
        if not output.startswith(expected):
            raise wasm.Failure("wrong result in timing driver")
        ns, newline, output = output[len(expected):].partition(b"\n")
        if not newline or not ns.isdigit():
            raise wasm.Failure("malformed elapsed nanoseconds")
        times.append(int(ns))
    if output:
        raise wasm.Failure("unexpected output after last sample")
    return times


def node_sample(path, report, expected, warmup, iterations, external=None, scores=None):
    mode = "external" if external else "run"
    result, wall, rss = wasm.succeed(["node", wasm.NODE_HOST, mode, path, report, warmup, iterations])
    data = wasm.load_json(report)
    if external:
        outputs = data["outputs"]
        if len(outputs) != 1 + warmup + iterations:
            raise wasm.Failure("incomplete external output")
        for text in [result.stdout.decode(), *outputs]:
            if external.normalise(text).encode() != expected:
                raise wasm.Failure(f"external output mismatch: {text[:200]!r}")
        if result.stderr:
            raise wasm.Failure(wasm.tail(result.stderr))
        if scores is not None and (score := external.SCIMARK_RE.search(result.stdout.decode())):
            scores.append(float(score[1]))
    else:
        wasm.expect_output(result, expected)
    times = [data["firstNs"], *data["steadyNs"]]
    if len(times) != iterations + 1 or not all(type(t) is int and t >= 0 for t in times):
        raise wasm.Failure("invalid Node sample")
    return wall, rss, times


def http_sample(path, gc, expected, warmup, iterations):
    with wasm.server(path, collector=gc) as server:
        first, duration = wasm.exchange(server["connection"], *wasm.REQUESTS[0])
        cold = time.monotonic_ns() - server["start"]
        if first + wasm.exchange(server["connection"], *wasm.REQUESTS[1])[0] != expected:
            raise wasm.Failure("HTTP response mismatch")
        times = [duration]
        for i in range(warmup + iterations):
            answer, ns = wasm.exchange(server["connection"], *wasm.REQUESTS[0])
            if answer != first:
                raise wasm.Failure("repeated HTTP response mismatch")
            if i >= warmup:
                times.append(ns)
    return cold, server["rss"], times


def sample(name, target, gc, path, driver, expected, args, tmp, external=None, scores=None):
    warmup, iterations = args.warmup, args.iterations
    calls = 1 + warmup + iterations
    if name == "http":
        return http_sample(path, gc, expected, warmup, iterations)
    if target == "wasm-gc":
        report = tmp / "node.json"
        wall, rss, first = node_sample(path, report, expected, 0, 0, external, scores)
        _, _, times = node_sample(path, report, expected, warmup, iterations, external)
        return wall, rss, first + times[1:]

    def command(artifact, count):
        if gc:
            return wasi_command(artifact, gc)
        if target == "native":
            return [artifact]
        return [*(["node"] if target == "js" else []), artifact, name, count]

    def verify(result):
        if target in ("go", "js"):
            driver_times(result.stdout, expected, 1)
            if result.stderr:
                raise wasm.Failure(wasm.tail(result.stderr))
        else:
            wasm.expect_output(result, expected)

    cold, wall, rss = wasm.succeed(command(path, 1))
    verify(cold)
    # On Linux a fork can inherit Python's RSS high-water mark. GNU time
    # launches from a much smaller process. Keep that extra launch out of cold.
    if sys.platform == "linux" and target != "js":
        memory = tmp / "peak-kib"
        again, _, _ = wasm.succeed(["/usr/bin/time", "-f", "%M", "-o", memory, *command(path, 1)])
        verify(again)
        rss = int(memory.read_text()) * 1024
    result, _, _ = wasm.succeed(command(driver, calls))
    if result.stderr:
        raise wasm.Failure(wasm.tail(result.stderr))
    times = driver_times(result.stdout, expected, calls)
    return wall, rss, times[:1] + times[1 + warmup:]


def measure(name, targets, expected, args, tmp, host_bytes, external=None):
    rows = []
    for target, gc, path, driver in targets:
        rows.append(dict(case=name, target=target, collector=gc, moduleBytes=path.stat().st_size,
                         hostBytes=host_bytes if target == "wasm-gc" else 0,
                         outputSha256=digest(expected), cold=[], firstRun=[], steady=[], peakRssBytes=0))
    scores = []
    jobs = list(zip(rows, targets))
    for i in range(args.rounds):
        for row, task in reversed(jobs) if i % 2 else jobs:
            wall, rss, times = sample(name, *task, expected, args, tmp, external, scores)
            if not rss:
                raise wasm.Failure("peak RSS unavailable")
            row["peakRssBytes"] = max(row["peakRssBytes"], rss)
            row["cold"].append(wall)
            row["firstRun"].extend(times[:1])
            row["steady"].extend(times[1:])
    for row in rows:
        row["outputVerified"] = True
        for metric in ("cold", "firstRun", "steady"):
            row[metric] = wasm.stats(row[metric])
    if scores:
        rows[0]["compositeMflops"] = scores
    return rows


def suite(args, tmp, report, host_bytes):
    available, missing = collectors(tmp)
    report["missingCollectors"] = missing
    if not available:
        raise wasm.Failure(f"no supported collector: {missing}")
    names = list(dict.fromkeys(args.case or wasm.CASES))
    go = tmp / "go"
    if set(names).intersection(REFERENCES):
        wasm.succeed(["go", "build", "-trimpath", "-buildvcs=false", "-o", go, REF / "main.go"])
        report["go"] = wasm.version("go", "version")
    for name in names:
        print(f"Checking {name}", file=sys.stderr, flush=True)
        source = (wasm.SUITE / f"{name}.shiki").read_text()
        expected = wasm.oracle(args.cli, name, source, tmp)

        def prepare(target):
            folder = tmp / name / target
            path = build(args.cli, name, source, target, folder)
            driver = None
            if name != "http" and target != "wasm-gc":
                text = clock_driver(source, 1 + args.warmup + args.iterations)
                driver = build(args.cli, name, text, target, folder / "driver")
            return target, path, driver

        platforms = ("wasip2",) if name == "http" else (*wasm.TARGETS, "native")
        with ThreadPoolExecutor(4) as pool:
            builds = list(pool.map(prepare, platforms))
        targets = [(target, gc, path, driver) for target, path, driver in builds
                   for gc in (available if target in ("wasm", "wasip2") else [None])]
        if name in REFERENCES:
            js = REF / "main.mjs"
            targets.extend([("go", None, go, go), ("js", None, js, js)])
        report["inputs"][name] = digest(source.encode())
        report["rows"].extend(measure(name, targets, expected, args, tmp, host_bytes))


def external_suite(args, tmp, report, host_bytes):
    folder = args.external.resolve()
    report["externalSha"] = bench_external.pinned(folder, bench_external.EXTERNAL_SHA)
    external = bench_external.external_module(folder)
    for case in external.BENCHMARKS:
        name = Path(case.shiki).stem
        reason = SKIPS.get(case.suite) or SKIPS.get(name)
        if reason:
            report["skips"][case.name] = reason
            continue
        print(f"Checking {case.name}", file=sys.stderr, flush=True)
        source = (folder / case.suite / case.shiki).read_text()
        expected = (external.EXPECTED_DIR / f"{case.slug}.txt").read_bytes()
        siblings = [folder / case.suite / "fasta_lib.shiki"] if case.suite == "clbg" else []
        path = build(args.cli, name, source, "wasm-gc", tmp / name, siblings)
        targets = [("wasm-gc", None, path, None)]
        report["inputs"][case.name] = digest(source.encode())
        report["rows"].extend(measure(case.name, targets, expected, args, tmp, host_bytes, external))


def markdown(report):
    def ms(metric):
        return "—" if metric["medianNs"] is None else f'{metric["medianNs"] / 1e6:.4f}'

    table = wasm.table(["Case", "Target", "Cold ms", "First run ms", "Steady ms", "Peak MiB", "Module B", "Host B"],
                       [[r["case"], r["target"] + (" " + r["collector"] if r["collector"] else ""),
                         ms(r["cold"]), ms(r["firstRun"]), ms(r["steady"]), f'{r["peakRssBytes"] / 2**20:.1f}',
                         r["moduleBytes"], r["hostBytes"]] for r in report["rows"]])
    for row in report["rows"]:
        if "compositeMflops" in row:
            table += f'\n\nSciMark composite (MFLOPS) — {row["compositeMflops"]}'
    for key, reason in {**report.get("missingCollectors", {}), **report["skips"]}.items():
        table += f"\n\nSkipped {key} — {reason}"
    return table + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    choice = parser.add_mutually_exclusive_group()
    choice.add_argument("--case", action="append", choices=wasm.CASES)
    choice.add_argument("--external", type=Path, help="clean benchmarks-shiki checkout at 5c9e6c6")
    parser.add_argument("--rounds", type=int)
    parser.add_argument("--warmup", type=int)
    parser.add_argument("--iterations", type=int)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--markdown", type=Path)
    args = parser.parse_args(argv)
    # SciMark alone spends at least five seconds per call.
    if args.rounds is None:
        args.rounds = 1 if args.external else 3
    if args.warmup is None:
        args.warmup = 1 if args.external else 10
    if args.iterations is None:
        args.iterations = 2 if args.external else 20
    if args.rounds < 1 or args.iterations < 1 or args.warmup < 0:
        parser.error("positive rounds and iterations and nonnegative warmup required")
    args.cli = args.cli.resolve()
    try:
        report = dict(schemaVersion=1, provenance=wasm.provenance(args.cli), rows=[], skips={}, inputs={},
                      settings=dict(rounds=args.rounds, warmup=args.warmup, iterations=args.iterations))
        report["provenance"]["environment"].update(
            {k: os.getenv(k) for k in ("CARGO_BUILD_JOBS", "RAYON_NUM_THREADS", "SHIKI_DATA_THREADS")})
        report["provenance"]["harnessSha256"].update(
            {p.name: file_digest(p) for p in (Path(__file__), REF / "main.go", REF / "main.mjs")})
        with tempfile.TemporaryDirectory() as directory:
            run = external_suite if args.external else suite
            run(args, Path(directory), report, host_size())
    except (wasm.Failure, OSError, ValueError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n")
    text = markdown(report)
    if args.markdown:
        args.markdown.write_text(text)
    print(text, end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
