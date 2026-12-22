#!/usr/bin/env python3
"""Run the WASI 0.3 prototypes of ADR 0356 and check what they print.

    python3 benchmarks/wasm/wasi03_eval/run.py
    python3 benchmarks/wasm/wasi03_eval/run.py --wasmtime A --wasmtime B \
        --wasm-tools T --jco J --json out.json

Only Wasmtime 48 or later is needed. When PATH has none, the script prints
SKIP and exits 0, or fails under --require. A binary that is present but cannot
report its version is a failure, and so is any tool named on the command line
that is missing or unusable. --wasm-tools adds the encoding check and --jco
records (without judging) what jco does with the same component.
On Windows, npm installs jco as jco.cmd: pass --jco node_modules/.bin/jco.cmd.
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
EXPECTED = (HERE / "expected.txt").read_text(encoding="utf-8")
# Oldest release line tested. 46 turned WASI 0.3.0 on by default, and 48 added
# the trap for a synchronous cancel of a waitable that is still in a set.
MINIMUM = 48


def call(command, timeout=60):
    try:
        done = subprocess.run([str(c) for c in command], capture_output=True, text=True,
                              encoding="utf-8", errors="replace",
                              timeout=timeout, stdin=subprocess.DEVNULL)
    except OSError as error:
        return {"exit": "not started", "stdout": "", "error": str(error)}
    except subprocess.TimeoutExpired:
        return {"exit": "timeout", "stdout": "", "error": f"no exit after {timeout} s"}
    # The last cause is the specific one in Wasmtime's error chain.
    lines = [x.strip() for x in done.stderr.splitlines() if x.strip()]
    lines = [x for x in lines if not x.startswith("at ")]
    return {"exit": done.returncode, "stdout": done.stdout, "error": lines[-1] if lines else ""}


def version(binary):
    """The first line of --version, or "" when the binary does not run."""
    result = call([binary, "--version"])
    return (result["stdout"].splitlines() or [""])[0].strip() if result["exit"] == 0 else ""


def find(name, failures):
    """Resolve a tool named on the command line, which has to work."""
    path = shutil.which(name)
    if path is None:
        failures.append(f"{name}: not found")
    elif not version(path):
        failures.append(f"{path}: --version failed")
    else:
        return path
    return None


def find_engines(requested, require, failures):
    """The Wasmtime binaries to test. Only an absent or old default is skipped."""
    if requested:
        paths = [p for p in (find(name, failures) for name in requested) if p]
    else:
        default = shutil.which("wasmtime")
        if default is None:
            print("SKIP: wasmtime is not installed")
            if require:
                failures.append("wasmtime: not found")
        paths = [p for p in [default and find(default, failures)] if p]
    usable = []
    for path in paths:
        found = re.search(r"wasmtime (\d+)\.", version(path))
        if found and int(found[1]) >= MINIMUM:
            usable.append(path)
        elif requested or require or not found:
            failures.append(f"{path}: Wasmtime {MINIMUM} or later is needed, got {version(path)!r}")
        else:
            print(f"SKIP {path}: Wasmtime {MINIMUM} or later is needed, got {version(path)!r}")
    return usable


def variants(work):
    """The probes: name, component, flags, and the error text they must give."""
    text = MAIN.read_text(encoding="utf-8")

    def edit(name, old, new):
        assert old in text, old
        path = work / f"{name}.wat"
        path.write_text(text.replace(old, new), encoding="utf-8")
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
    record, failures = {"version": version(binary), "probes": {}}, []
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
        # This component imports only the clock, so it must print nothing.
        ok = result["exit"] == 0 and result["stdout"] == ""
        record["probes"][name] = {**result, "as_documented": ok}
        if not ok:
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
    # Validation with the features named must pass. What a release enables by
    # default and which text syntax it reads depend on the version: record only.
    return out, {"version": version(tool),
                 "cm_async_validation": call([tool, "validate", "-f", "cm-async,gc", out])["exit"] == 0,
                 "observed": {
                     "default_validation": call([tool, "validate", out])["exit"] == 0,
                     "main_text_parses": call([tool, "parse", MAIN, "-o", work / f"{index}-main.wasm"])["exit"] == 0}}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--wasmtime", action="append", help="binary to test, repeatable (default: PATH)")
    parser.add_argument("--wasm-tools", action="append", default=[], help="wasm-tools binary, repeatable")
    parser.add_argument("--jco", help="jco binary, needs a --wasm-tools that parses the component")
    parser.add_argument("--json", type=Path, help="write the full record here")
    parser.add_argument("--require", action="store_true", help="fail instead of skipping")
    args = parser.parse_args()

    failures = []
    usable = find_engines(args.wasmtime, args.require, failures)
    tools = [p for p in (find(name, failures) for name in args.wasm_tools) if p]
    jco = args.jco and find(args.jco, failures)
    if failures:
        for failure in failures:
            print("FAIL", failure, file=sys.stderr)
        return 1
    if not usable:
        return 0

    record = {"platform": f"{platform.system()} {platform.machine()}", "wasm_tools": [], "engines": []}
    with tempfile.TemporaryDirectory(prefix="wasi03-eval-") as directory:
        work = Path(directory)
        encoded = {}
        for index, tool in enumerate(tools):
            path, facts = encode(tool, work, index)
            record["wasm_tools"].append(facts)
            encoded[f"encoded by {facts['version'].split(' (')[0]}"] = path
            print(f"{facts['version']}: {facts}")
            if not facts["cm_async_validation"]:
                failures.append(f"{facts['version']}: the encoded component does not validate with cm-async,gc")
        probes = variants(work)
        for binary in usable:
            result, bad = engine(binary, probes, encoded)
            record["engines"].append(result)
            failures += bad
            print(f"\n{result['version']}")
            for name, probe in result["probes"].items():
                note = f"  {probe['error']}" if probe["exit"] != 0 else ""
                print(f"  {'ok  ' if probe['as_documented'] else 'FAIL'} {name}: exit {probe['exit']}{note}")
        if jco:
            component = next((p for p in sorted(work.glob("*-main.wasm"))), None)
            if component is None:
                raise SystemExit("--jco needs a --wasm-tools that can parse async_cancel.wat")
            result = call([jco, "run", component], timeout=120)
            record["jco"] = {"version": version(jco), "node": version(shutil.which("node") or "node"), **result,
                             "matches_wasmtime": result["exit"] == 0 and result["stdout"] == EXPECTED}
            print(f"\njco {record['jco']['version']} (observed only): {record['jco']}")
    if args.json:
        args.json.write_text(json.dumps(record, indent=1) + "\n", encoding="utf-8")
    for failure in failures:
        print("FAIL", failure, file=sys.stderr)
    print("\n" + ("FAIL" if failures else "PASS"))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
