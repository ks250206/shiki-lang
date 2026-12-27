#!/usr/bin/env python3
"""Measure a Wasm matrix shard with several processes at a time (ADR 0450).

    wasm_matrix_parallel.py --jobs N RUN_ARGUMENTS_OF_wasm_matrix.py

This is a driver, not another harness. It calls the measuring functions of wasm_matrix_run.py and writes their
rows to results.jsonl under the keys that the serial run uses. Then it starts the serial run, which resumes: it
measures alone whatever is missing here, judges every row and writes the report. A row is left to it when other
processes may have caused the result: it hit a time limit, or it did not pass and differs from the baseline.
"""

import argparse
import concurrent.futures
import json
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
    """Milliseconds of every baseline row and reference, the rows that ran into a time limit, and the verdicts."""
    if not BASELINE.is_file():
        return {}, set(), {}
    report = json.loads(BASELINE.read_text("utf-8"))
    ms, late = {}, set()
    for row in report["results"]:
        ms[row["id"]] = sum((row.get(k) or {}).get("ms") or 0 for k in ("build", "run"))
        if any((row.get(k) or {}).get("timeout") for k in ("build", "run")):
            late.add(row["id"])
    for name, row in report["references"].items():
        ms["reference " + name] = row.get("ms") or 0
    return ms, late, {row["id"]: (row["status"], row["class"], row["comparison"]) for row in report["results"]}


def timed_out(row):
    return bool(row.get("timeout")) or any(timed_out(v) for v in row.values() if isinstance(v, dict))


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
    """Run the tasks, the longest first. Return the rows that did not hit a time limit."""
    typical = sorted(ms.values())[len(ms) // 2] if ms else 0
    todo = sorted(todo, key=lambda t: (-ms.get(t[0], typical), t[0]))
    rows = []

    def one(task):
        name, ports, function = task
        began = time.monotonic()
        if ports:
            with PORTS:
                row = function()
        else:
            row = function()
        if timed_out(row):
            print(f"{name}: time limit, to be measured alone", flush=True)
            return
        rows.append(row)
        print(f"{name}: {time.monotonic() - began:.1f} s", flush=True)

    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        for done in concurrent.futures.as_completed([pool.submit(one, t) for t in todo]):
            done.result()
    return rows


def settled(rows, manifest, verdicts):
    """Without the rows that did not pass and differ from the baseline, and without their references. A pass needs
    every comparison to hold, so load cannot produce it. Load can break a program, for example when Node writes
    more than a pipe holds before the reader runs. A real change gives the same result again when measured alone."""
    entries = {e["id"]: e for e in matrix.entries(manifest)}
    refs = {r["id"]: r["reference"] for r in rows if "reference" in r}
    rules = matrix.load(matrix.ROOT / matrix.CLASSES)
    again = set()
    for row in rows:
        if "raw" not in row:
            continue
        entry = entries[row["id"]]
        name = matrix.input_id(entry["item"])
        if name not in refs:
            continue  # The serial run measures the reference and judges this row by it.
        status, reason, compare = matrix.evaluate(entry, row["raw"], refs[name], matrix.source_of(entry["item"]))
        if status != "pass" and (status, matrix.classify(reason, rules), compare) != verdicts.get(row["id"]):
            print(f"{row['id']}: {status} ({reason}), to be measured alone", flush=True)
            again |= {row["id"], "reference " + name}
    return [r for r in rows if "probe" in r or ("reference " if "reference" in r else "") + r["id"] not in again]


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
    ms, late, verdicts = previous()
    todo = tasks(args, manifest, conditions(args), scratch.resolve(), late)
    start = time.monotonic()
    kept = settled(measure(todo, own.jobs, ms), manifest, verdicts)
    with (args.work / "results.jsonl").open("a", encoding="utf-8") as sink:
        sink.writelines(json.dumps(row, ensure_ascii=False) + "\n" for row in kept)
    print(f"{len(kept)}/{len(todo)} rows measured by {own.jobs} jobs in {time.monotonic() - start:.0f} s", flush=True)
    return matrix.main(["run", *rest])


if __name__ == "__main__":
    sys.exit(main())
