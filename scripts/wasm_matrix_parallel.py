#!/usr/bin/env python3
"""Measure a Wasm matrix shard with several processes at a time (ADR 0461).

    wasm_matrix_parallel.py --jobs N RUN_ARGUMENTS_OF_wasm_matrix.py

This is a driver, not another harness. It calls the measuring functions of wasm_matrix_run.py and writes their
rows to results.jsonl under the keys that the serial run uses. Then it starts the serial run, which resumes: it
measures alone whatever is missing here, judges every row and writes the report. Only timeouts and identified
transient I/O errors are retried, once after all parallel work finishes.
"""

import argparse
import concurrent.futures
import json
import re
import sys
import threading
import time
from pathlib import Path

import wasm_matrix as matrix
import wasm_matrix_run as runner

BASELINE = matrix.ROOT / matrix.REPORT
# Peers listen on fixed ports of this machine.
PORTS = threading.Lock()


def previous():
    """Milliseconds of every baseline row and reference, and the rows that ran into a time limit."""
    if not BASELINE.is_file():
        return {}, set()
    report = json.loads(BASELINE.read_text("utf-8"))
    ms, late = {}, set()
    for row in report["results"]:
        ms[row["id"]] = sum((row.get(k) or {}).get("ms") or 0 for k in ("build", "run"))
        if any((row.get(k) or {}).get("timeout") for k in ("build", "run")):
            late.add(row["id"])
    for name, row in report["references"].items():
        ms["reference " + name] = row.get("ms") or 0
    return ms, late


def retry_reason(row):
    """Retry only a specific process failure. Guest output alone is never a retry signal."""
    raw = row.get("raw", {})
    build = raw.get("build") or {}
    route = build.get("route")
    if build.get("diagnostic") or (build.get("exit") and not build.get("timeout")):
        return None
    if build.get("bundled") or matrix.fell_back(route) or matrix.route_status(route) == "legacy_fallback":
        return None
    ref = row.get("reference", {})
    run = raw.get("run") or {}
    for phase, result in (("build", build), ("run", run), ("reference", ref),
                          ("stage2", ref.get("stage2") or {}), ("probe", row.get("probe", {}))):
        if result.get("timeout"):
            return f"{phase} timeout"
        error = result.get("error") or ""
        # A process that another worker is starting holds a copy of every socket until it calls exec. The listener
        # of the previous peer can live on in it for a moment. After the pool drains, nothing else starts processes.
        if re.search(r"\bEAGAIN\b|\[Errno 11\] Resource temporarily unavailable"
                     r"|^peer: \[Errno (?:48|98)\] Address already in use", error):
            return f"{phase}: {error}"
    stderr = run.get("stderr") or ""
    if (row.get("id", "").endswith("@wasm-gc") and run.get("exit") == 1 and not run.get("diagnostic")
            and "Error: EAGAIN: resource temporarily unavailable, write" in stderr
            and "writeSync (node:fs:" in stderr):
        return "run: EAGAIN writing to pipe"
    return None


def tasks(args, manifest, setting, scratch, late=frozenset()):
    """(name for the estimate, needs fixed ports, function that returns a row) for everything in the shard."""
    cli, stage2 = args.cli.resolve(), args.stage2_executable.resolve()
    shard = matrix.parse_shard(args.shard) if args.shard else (1, 1)
    items = {matrix.input_id(i): i for i in manifest["inputs"]}
    out, seen = [], set()

    def add(name, item, function):
        out.append((name, bool(item.get("peers")), function))

    for want in matrix.shard_slice([w for w in manifest["std"] if w["class"] == "public"], shard):
        item = items[want["input"]]
        key = runner.resume_key(setting, matrix.input_digest(item) + want["operation"])
        add("probe " + want["module"], item, lambda want=want, item=item, key=key: {
            "id": want["module"], "key": key, "probe": runner.probe(want, item, cli, scratch)})
    for entry in matrix.shard_slice(list(matrix.entries(manifest)), shard):
        item, name = entry["item"], matrix.input_id(entry["item"])
        sha = matrix.input_digest(item)
        key = runner.resume_key(setting, sha)
        if name not in seen:
            seen.add(name)
            add("reference " + name, item, lambda name=name, item=item, key=key: {
                "id": name, "key": key, "reference": runner.reference(item, cli, stage2, scratch)})
        if entry["id"] not in late:
            add(entry["id"], item, lambda entry=entry, sha=sha, key=key: {
                "id": entry["id"], "key": key, "inputSha256": sha, "raw": runner.measure(entry, cli, scratch)})
    return out


def conditions(args):
    """The setting that the serial run computes for the same files. It refuses inputs that do not belong together."""
    stage2 = args.stage2_executable.resolve()
    bridge = next(p for p in sorted(stage2.parent.iterdir()) if p.name in
                  ("libshiki_compiler.so", "libshiki_compiler.dylib", "shiki_compiler.dll"))
    shas = {name: matrix.digest(path.read_bytes()) for name, path in (
        ("programObjectSha256", args.stage2_object), ("standaloneExecutableSha256", stage2),
        ("standaloneBridgeSha256", bridge))}
    return runner.conditions(matrix.digest(args.cli.read_bytes()), shas,
                             [runner.tool(t, "--version") for t in ("node", "wasmtime", "z3")])


def measure(todo, jobs, ms):
    """Run the tasks, the longest first. Retry transient failures once after the pool drains."""
    typical = sorted(ms.values())[len(ms) // 2] if ms else 0
    todo = sorted(todo, key=lambda t: (-ms.get(t[0], typical), t[0]))
    rows, retries = [], []

    def one(task):
        name, ports, function = task
        began = time.monotonic()
        if ports:
            with PORTS:
                row = function()
        else:
            row = function()
        if jobs > 1 and (reason := retry_reason(row)):
            print(f"{name}: {reason}, retrying serially", flush=True)
            retries.append(function)
            return
        rows.append(row)
        print(f"{name}: {time.monotonic() - began:.1f} s", flush=True)

    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        for done in concurrent.futures.as_completed([pool.submit(one, t) for t in todo]):
            done.result()
    # Retry references here too. A missing reference makes the serial harness replace
    # the first result for that input, even if it already recorded a fallback.
    rows.extend(function() for function in retries)
    return rows


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--jobs", type=int, required=True)
    own, rest = parser.parse_known_args(argv)
    if own.jobs < 1:
        parser.error("--jobs must be positive")
    run = argparse.ArgumentParser(add_help=False)
    for name in ("--cli", "--work", "--stage2-object", "--stage2-executable"):
        run.add_argument(name, type=Path, required=True)
    run.add_argument("--shard")
    args, _ = run.parse_known_args(rest)
    scratch = args.work / "parallel"
    scratch.mkdir(parents=True, exist_ok=True)
    manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
    ms, late = previous()
    todo = tasks(args, manifest, conditions(args), scratch.resolve(), late)
    start = time.monotonic()
    kept = measure(todo, own.jobs, ms)
    with (args.work / "results.jsonl").open("a", encoding="utf-8") as sink:
        sink.writelines(json.dumps(row, ensure_ascii=False) + "\n" for row in kept)
    print(f"{len(kept)}/{len(todo)} rows measured by {own.jobs} jobs in {time.monotonic() - start:.0f} s", flush=True)
    return matrix.main(["run", *rest])


if __name__ == "__main__":
    sys.exit(main())
