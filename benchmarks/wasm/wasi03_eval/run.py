#!/usr/bin/env python3
"""Run the WASI 0.3 prototypes of ADR 0356 and check what they print.

    python3 benchmarks/wasm/wasi03_eval/run.py
    python3 benchmarks/wasm/wasi03_eval/run.py --wasmtime A --wasmtime B \
        --wasm-tools T --jco J --json out.json

Only Wasmtime 48 or later is needed. Without it the script prints SKIP and
exits 0, or fails under --require. --wasm-tools adds the encoding check and
--jco records (without judging) what jco does with the same component.
"""
import argparse
import json
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAIN = HERE / "async_cancel.wat"
EXPECTED = (HERE / "expected.txt").read_text()
# Oldest release line tested. 46 turned WASI 0.3.0 on by default, and 48 added
# the trap for a synchronous cancel of a waitable that is still in a set.
MINIMUM = 48


def call(command, timeout=60):
    try:
        done = subprocess.run([str(c) for c in command], capture_output=True, text=True,
                              timeout=timeout, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return {"exit": "timeout", "stdout": "", "error": f"no exit after {timeout} s"}
    # The last cause is the specific one in Wasmtime's error chain.
    lines = [x.strip() for x in done.stderr.splitlines() if x.strip()]
    lines = [x for x in lines if not x.startswith("at ")]
    return {"exit": done.returncode, "stdout": done.stdout, "error": lines[-1] if lines else ""}


def version(command):
    result = call([*command, "--version"])
    return (result["stdout"].splitlines() or [""])[0].strip()


def variants(work):
    """The probes: name, component, flags, and the error text they must give."""
    text = MAIN.read_text()

    def edit(name, old, new):
        assert old in text, old
        path = work / f"{name}.wat"
        path.write_text(text.replace(old, new))
        return path

    gated = "requires the component model more async builtins feature"
    return [
        ("run", MAIN, [], None),
        ("imports named @0.3.3", edit("v033", "@0.3.0", "@0.3.3"), [], None),
        ("second subtask.cancel", MAIN, ["--invoke", "double-cancel()"],
         "`subtask.cancel` called after terminal status delivered"),
        ("async subtask.cancel",
         edit("async-cancel", "(canon subtask.cancel)", "(canon subtask.cancel async)"),
         [], gated),
        ("synchronous stream.write",
         edit("sync-write", "(canon stream.write $bytes async ", "(canon stream.write $bytes "), [], gated),
        ("cancel while in a waitable set",
         edit("joined", "(call $join (struct.get $frame $timer (local.get $f)) (i32.const 0))", ""), [],
         "waitable cannot be used synchronously while added to a waitable set"),
        ("-S p3=n", MAIN, ["-S", "p3=n"], "implementation is missing"),
        ("-W component-model-async=n", MAIN, ["-W", "component-model-async=n"],
         "require the component model async feature"),
        ("-W gc=n", MAIN, ["-W", "gc=n"], "without the gc feature"),
    ]


def engine(binary, probes, encoded):
    """Run every probe on one Wasmtime. Returns the record and the failures."""
    record, failures = {"version": version([binary]), "probes": {}}, []
    with ThreadPoolExecutor(2) as pool:
        jobs = [(p, pool.submit(call, [binary, "run", *p[2], p[1]])) for p in probes]
        for (name, _, _, error), job in jobs:
            result = job.result()
            if error is None:
                ok = result["exit"] == 0 and result["stdout"] == EXPECTED
            else:
                ok = result["exit"] not in (0, "timeout") and error in result["error"]
            record["probes"][name] = {**result, "as_documented": ok}
            if not ok:
                failures.append(f"{record['version']}: {name}: {result}")
    for name, path in encoded.items():
        result = call([binary, "run", path])
        record["probes"][name] = {**result, "as_documented": result["exit"] == 0}
        if result["exit"] != 0:
            failures.append(f"{record['version']}: {name}: {result}")
    return record, failures


def encode(tool, work, index):
    """core module + WIT -> component, the path a Shiki target would take."""
    core, embedded, out = (work / f"{index}-{x}.wasm" for x in ("core", "embedded", "component"))
    for command in (["parse", HERE / "stackless_core.wat", "-o", core],
                    ["component", "embed", HERE / "stackless.wit", core, "-o", embedded],
                    ["component", "new", embedded, "-o", out]):
        result = call([tool, *command])
        if result["exit"] != 0:
            raise SystemExit(f"{tool}: {command[0]} {command[1]}: {result['error']}")
    return out, {"version": version([tool]),
                 "default_validation": call([tool, "validate", out])["exit"] == 0,
                 "cm_async_validation": call([tool, "validate", "-f", "cm-async,gc", out])["exit"] == 0,
                 "main_text_parses": call([tool, "parse", MAIN, "-o", work / f"{index}-main.wasm"])["exit"] == 0}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--wasmtime", action="append", help="binary to test, repeatable (default: PATH)")
    parser.add_argument("--wasm-tools", action="append", default=[], help="wasm-tools binary, repeatable")
    parser.add_argument("--jco", help="jco binary, needs a --wasm-tools that parses the component")
    parser.add_argument("--json", type=Path, help="write the full record here")
    parser.add_argument("--require", action="store_true", help="fail instead of skipping")
    args = parser.parse_args()

    engines = args.wasmtime or [b for b in [shutil.which("wasmtime")] if b]
    usable = []
    for binary in engines:
        found = re.search(r"wasmtime (\d+)\.", version([binary]) if shutil.which(binary) else "")
        if found and int(found[1]) >= MINIMUM:
            usable.append(binary)
        else:
            print(f"SKIP {binary}: Wasmtime {MINIMUM} or later is needed")
    if not usable:
        print("SKIP: no usable wasmtime")
        return 1 if args.require or args.wasmtime else 0

    record = {"platform": f"{platform.system()} {platform.machine()}", "wasm_tools": [], "engines": []}
    failures = []
    with tempfile.TemporaryDirectory(prefix="wasi03-eval-") as directory:
        work = Path(directory)
        encoded = {}
        for index, tool in enumerate(args.wasm_tools):
            path, facts = encode(tool, work, index)
            record["wasm_tools"].append(facts)
            encoded[f"encoded by {facts['version'].split(' (')[0]}"] = path
            print(f"{facts['version']}: {facts}")
        probes = variants(work)
        for binary in usable:
            result, bad = engine(binary, probes, encoded)
            record["engines"].append(result)
            failures += bad
            print(f"\n{result['version']}")
            for name, probe in result["probes"].items():
                note = f"  {probe['error']}" if probe["exit"] != 0 else ""
                print(f"  {'ok  ' if probe['as_documented'] else 'FAIL'} {name}: exit {probe['exit']}{note}")
        if args.jco:
            component = next((p for p in sorted(work.glob("*-main.wasm"))), None)
            if component is None:
                raise SystemExit("--jco needs a --wasm-tools that can parse async_cancel.wat")
            result = call([args.jco, "run", component], timeout=120)
            record["jco"] = {"version": version([args.jco]), "node": version(["node"]), **result,
                             "matches_wasmtime": result["exit"] == 0 and result["stdout"] == EXPECTED}
            print(f"\njco {record['jco']['version']} (observed only): {record['jco']}")
    if args.json:
        args.json.write_text(json.dumps(record, indent=1) + "\n")
    for failure in failures:
        print("FAIL", failure, file=sys.stderr)
    print("\n" + ("FAIL" if failures else "PASS"))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
