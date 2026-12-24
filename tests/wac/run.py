#!/usr/bin/env python3
"""#678, #679: Rust and Shiki components, composed with `wac` in both directions.

    python3 tests/wac/run.py --cli target/debug/shiki            # everything
    python3 tests/wac/run.py --cli target/debug/shiki build      # one step

The steps after `build` are separate checks with separate results:

    wac       composition with the `wac` CLI, by `plug` and by `compose`
    wasmtime  execution of every composed component, with exact results
    jco       reference only: transpilation to JavaScript, then execution

`build` and `wac` write components to --out, and each check writes
`<check>.json` there. `report` prints all results. Tools come from PATH: cargo
with the target wasm32-unknown-unknown, wasm-tools, wac, wasmtime, jco, node.
"""
import argparse
import json
import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WIT = HERE / "wit"
CHECKS = ("wac", "wasmtime", "jco")
METHODS = ("plug", "compose")
FEATURES = "gc=y,function-references=y,exceptions=y"

# Each direction: the component with the import (`socket`), the one that
# implements it (`plug`), and calls of the composed component with WAVE values.
DIRECTIONS = {
    "rust-to-shiki": {
        "plug": "sensors",
        "socket": "report",
        # An interface without functions stays an import. Hosts need not supply it.
        "world": [("import", "acme:lab/types@1.0.0"), ("export", "acme:lab/report@1.0.0")],
        "calls": [
            (
                "summarize(all)",
                'ok({title: "north…", lines: ['
                '{label: "north[red+blue]", total: 420, peak: some(40), on: {red, blue}}, '
                '{label: "炉🌙[infrared]", total: -10, peak: some(9223372036854775806), on: {infrared}}, '
                '{label: "[]", total: 0, on: {}}'
                "], mean: 2.25, seen: {red, blue, infrared}})",
            ),
            (
                "summarize(above(3))",
                'ok({title: "…", lines: [{label: "[]", total: 0, on: {}}], mean: 4, seen: {}})',
            ),
            (
                'summarize(named("炉🌙"))',
                'ok({title: "炉🌙…", lines: [{label: "炉🌙[infrared]", total: -10, '
                "peak: some(9223372036854775806), on: {infrared}}], mean: 2.25, seen: {infrared}})",
            ),
            ('summarize(named("x🌙"))', 'err(rejected("no sensor x🌙"))'),
            ("summarize(above(1000))", "err(nothing)"),
            ("summarize(between((3, 3)))", "err(nothing)"),
            ("summarize(between((1, 4)))", "err(too-many(3))"),
            ("shift(-1)", "ok(36)"),
            # Rust refuses a count of 0 and returns the sample with a mark.
            (
                "shift(1)",
                'err({id: 0, label: "north!", level: 0.5, on: {red, blue}, counts: [4, 0, 41]})',
            ),
            # Rounds 0, 1 and 2 give 41, -1 and 0.
            ("repeat(3000)", '(40000, [""])'),
        ],
    },
    "shiki-to-rust": {
        "plug": "ledger",
        "socket": "audit",
        "world": [("export", "acme:lab/audit@1.0.0")],
        "calls": [
            (
                "settle()",
                '["rent -925 [-900, -50, 25] 3", "food 0 [0] 0", "給与🌙 4294967295 [4294967295] 0"]',
            ),
            ("verify()", "ok(6)"),
            ("repeat(2000)", "8589932740000"),
        ],
    },
    # Resources (#679). Rust reports each drop, so the results show their order.
    "rust-resource": {
        "plug": "store",
        "socket": "teller",
        "world": [("export", "acme:lab/teller@1.0.0")],
        "calls": [
            (
                'run("early", 0)',
                '{value: 1, live: 0, events: ["new a", "new b", "drop b 0", "new b", "drop b 0", "new c", '
                '"new d", "drop c 0", "new unused", "drop unused 0", "drop d 1", "drop a 0"]}',
            ),
            (
                'run("early", 2)',
                '{value: 3, live: 0, events: ["new a", "new b", "drop b 0", "new b", "drop b 1", "drop a 3"]}',
            ),
            (
                'run("tried", 3)',
                '{value: 3, live: 0, events: ["new first", "new second", "close", "drop first 0", "drop second 3"]}',
            ),
            ('run("tried", 0)', '{value: -7, live: 0, events: ["new first", "drop first 0"]}'),
            (
                'run("ordered", 7)',
                '{value: 7, live: 0, events: ["new a", "new b", "new c", "drop c 0", "drop b 7", "drop a 107"]}',
            ),
            (
                'run("moved", 5)',
                '{value: 16, live: 0, events: ["new 炉🌙", "new b", "drop b 10", "drop 炉🌙 16"]}',
            ),
            ('run("rounds", 3000)', "{value: 4498500, live: 0, events: []}"),
        ],
    },
    "shiki-resource": {
        "plug": "board",
        "socket": "census",
        "world": [("export", "acme:lab/census@1.0.0")],
        "calls": [
            (
                "tour()",
                '["add 15 20", "total 17", "same 40", "join 17", "split 7 10", "refused only a part", "finish 10", '
                '"drop below zero 月🌙", "drop north", "drop north\\\'", "late 2"]',
            ),
            ("churn(3000)", "45015001"),
        ],
    },
}


class Failed(Exception):
    pass


def run(*args, **options):
    args = [str(a) for a in args]
    try:
        out = subprocess.run(args, capture_output=True, text=True, encoding="utf-8", timeout=600, **options)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failed(f"{Path(args[0]).name}: {error}") from error
    if out.returncode:
        raise Failed(f"{Path(args[0]).name} exited {out.returncode}: {(out.stderr or out.stdout).strip()}")
    return out.stdout


def expect(actual, wanted, what):
    if actual != wanted:
        raise Failed(f"{what}\n  expected {wanted}\n  received {actual}")


def build(cli, out):
    if cli is None:
        raise SystemExit("build needs --cli")
    check_gc_instructions(out)
    run("cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", cwd=HERE)
    for name in ("sensors", "audit", "store", "census"):
        core = HERE / f"target/wasm32-unknown-unknown/release/wac_{name}.wasm"
        run("wasm-tools", "component", "new", core, "-o", out / f"{name}.wasm")
    with ThreadPoolExecutor() as pool:
        worlds = {"report": "reporter", "ledger": "ledger-library", "teller": "cashier", "board": "board-library"}
        jobs = [pool.submit(build_shiki, cli, out, *item) for item in worlds.items()]
    for job in jobs:
        print(job.result())


GC = ("struct.new", "array.get", "array.set")
# None of the names of GC instructions here is an instruction in a function.
NO_GC = r"""(module $struct.new
  (type $s (struct (field i32)))
  (memory 1)
  (global $array.set (ref $s) (struct.new $s (i32.const 1)))
  (data (i32.const 0) "struct.new array.get array.set")
  (data (i32.const 64) "(func\n    struct.new 0\n    array.get 0\n    array.set 0\n)")
  (func $array.get (export "struct.new array.get array.set"))
  (func (export "f")
    call $array.get
    i32.const 1
    struct.new_default $s
    drop
    drop))
"""
SOME_GC = r"""(module
  (type $s (struct (field i32)))
  (type $a (array (mut i32)))
  (func (param (ref $a)) (result (ref $s))
    (array.set $a (local.get 0) (i32.const 0) (i32.const 7))
    (struct.new $s (array.get $a (local.get 0) (i32.const 0)))))
"""


def gc_instructions(wasm):
    """Count GC instructions in the bodies of Core functions.

    `wasm-tools print` puts each instruction on a line of its own, below a
    `(func` that has less indentation. Strings can contain anything.
    """
    used = dict.fromkeys(GC, 0)
    function = None
    for line in run("wasm-tools", "print", wasm).splitlines():
        line = re.sub(r'"(?:[^"\\]|\\.)*"', '""', line)
        indent = len(line) - len(line.lstrip())
        if function is not None and indent <= function:
            function = None
        if function is None:
            if re.match(r"\s*\(func\b", line):
                function = indent
            continue
        instruction = re.match(r"\s*([a-z][a-z0-9_.]*)(?:\s|\)|$)", line)
        if instruction and instruction[1] in used:
            used[instruction[1]] += 1
    return used


def check_gc_instructions(out):
    for name, module, wanted in (("no-gc", NO_GC, 0), ("gc", SOME_GC, 1)):
        path = out / f"{name}.wat"
        path.write_text(module, encoding="utf-8")
        expect(gc_instructions(path), dict.fromkeys(GC, wanted), f"instructions of {path.name}")


def build_shiki(cli, out, name, world):
    target = out / f"{name}.wasm"
    run(cli, "build", HERE / f"shiki/{name}/app.shiki", "--target", "component",
        "--wit", WIT, "--world", world, "-o", target)
    # The point of these fixtures is the ordinary Wasm GC code, not the string
    # path of ADR 0336.
    used = gc_instructions(target)
    if not all(used.values()):
        raise Failed(f"{name}.wasm does not use Wasm GC: {used}")
    return f"{name}.wasm: {used}"


def composed(out, direction, method):
    return out / f"{direction}.{method}.wasm"


def wac(out, direction, method):
    """Compose one direction. The import of the socket is gone."""
    parts = DIRECTIONS[direction]
    target = composed(out, direction, method)
    target.unlink(missing_ok=True)
    plug, socket = (out / f"{parts[k]}.wasm" for k in ("plug", "socket"))
    if method == "plug":
        run("wac", "plug", "--plug", plug, socket, "-o", target)
    else:
        run("wac", "compose", HERE / f"{direction}.wac", "-d", f"lab:plug={plug}",
            "-d", f"lab:socket={socket}", "-o", target)
    run("wasm-tools", "validate", "--features", "all", target)
    world = run("wasm-tools", "component", "wit", target).partition("}")[0]
    items = re.findall(r"^\s+(import|export) (.*);$", world, re.M)
    expect(items, parts["world"], "world of the composed component")
    return f"{target.stat().st_size} bytes"


def wasmtime(out, direction, method):
    target = composed(out, direction, method)
    if not target.is_file():
        raise Failed("no composed component")
    calls = DIRECTIONS[direction]["calls"]
    for call, wanted in calls:
        actual = run("wasmtime", "run", "-C", "cache=n", "-W", FEATURES, "--invoke", call, target)
        expect(actual.strip(), wanted, call)
    return f"{len(calls)} calls"


def jco(out, direction, method):
    target = composed(out, direction, method)
    if not target.is_file():
        raise Failed("no composed component")
    js = out / "js" / f"{direction}.{method}"
    shutil.rmtree(js, ignore_errors=True)
    # Without the flag jco refuses the Exception Handling proposal.
    run("jco", "transpile", target, "-o", js, "--name", "composed", "-q", "--bindgen-enable-wasm-exnref")
    (js / "package.json").write_text('{"type":"module"}')
    text = run("node", HERE / "check.mjs", direction, js / "composed.js")
    # The script prints this line after its last check, so an early exit fails.
    count = len(DIRECTIONS[direction]["calls"])
    expect(text.splitlines()[-1:], [f"JCO_OK {direction} {count}"], "end of check.mjs")
    return f"{count} calls, {text.splitlines()[0]}"


def check(name, out):
    step = {"wac": wac, "wasmtime": wasmtime, "jco": jco}[name]
    results = []
    for direction in DIRECTIONS:
        for method in METHODS:
            try:
                ok, detail = True, step(out, direction, method)
            except Failed as error:
                ok, detail = False, str(error)
            results.append({"direction": direction, "method": method, "ok": ok, "detail": detail})
            print(f"{name:<9}{direction:<15}{method:<9}{'pass' if ok else 'FAIL'}  {detail}")
    text = json.dumps(results, indent=2, ensure_ascii=False)
    (out / f"{name}.json").write_text(text + "\n", encoding="utf-8")
    return all(r["ok"] for r in results)


def report(out):
    """A Markdown table with one column for each separate check."""
    results = {}
    for name in CHECKS:
        path = out / f"{name}.json"
        for r in json.loads(path.read_text(encoding="utf-8")) if path.is_file() else []:
            results[name, r["direction"], r["method"]] = "pass" if r["ok"] else "**fail**"
    print("| Direction | Composed with | wac composition | Wasmtime execution | jco and Node.js (reference) |")
    print("| --- | --- | --- | --- | --- |")
    for direction in DIRECTIONS:
        for method in METHODS:
            row = [results.get((name, direction, method), "not run") for name in CHECKS]
            print("|", " | ".join([direction, f"`wac {method}`", *row]), "|")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("step", nargs="?", choices=("build", *CHECKS, "report"), help="default: all of them")
    parser.add_argument("--cli", type=lambda p: Path(p).resolve(), help="the Shiki CLI, for build")
    parser.add_argument("--out", type=lambda p: Path(p).resolve(), default=ROOT / "target/wac")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.step == "report":
        return report(args.out)
    if args.step in (None, "build"):
        for name in CHECKS:
            (args.out / f"{name}.json").unlink(missing_ok=True)
        try:
            build(args.cli, args.out)
        except Failed as error:
            raise SystemExit(f"build: {error}") from error
    steps = CHECKS if args.step is None else [args.step] if args.step in CHECKS else []
    passed = {name: check(name, args.out) for name in steps}
    if args.step is None:
        report(args.out)
        # jco is a reference, so only its own step fails.
        passed.pop("jco")
    sys.exit(not all(passed.values()))


if __name__ == "__main__":
    main()
