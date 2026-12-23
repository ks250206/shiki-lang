#!/usr/bin/env python3
"""The gate of ADR 0368 (#591): `shiki build --target native` is pure AOT.

Every input is built with `--pipeline core` and with the default (`auto`). Both
builds must report `frontend=stage2` and the same route: `actualRoute=core`, or,
for a listed gap, `unsupported` with a positioned SHK-B001 and no output file.
`legacy_fallback`, a missing route record and another frontend always fail; no
entry of a manifest excuses them. The executables must then write the bytes of the
interpreter behind the Stage 0 frontend and exit with its code.

Suites, and the category that each record counts for:

    std          every module of crates/shiki-syntax/std, through an input that
                 imports and uses it (scripts/native_aot.json)       program/trap
    docs         every fence of the guide, `next` and reference pages  program/check
    conformance  tests/conformance/*.shiki                      program/trap/check
    traps        the numbered cases of three trap fixtures                    trap
    diagnostics  tests/compile-fail/*.shiki: programs with an intended error.
                 The build must report what `shiki check` reports,
                 and write no file                                      diagnostic
    proof        `shiki prove`, and apart from it the executable     proof/program
    langarena    the 50 items of the one runner in benchmarks/langarena    program
    techempower  the four responses of one native server                    server
    external     the 11 programs of benchmarks-shiki (--external DIR)      program
    verifythis   its six problems (--external DIR)                   proof/program

A diagnostic never counts as a passing program, nor does a proof.

    SHIKI_STAGE2_BIN=.../stage2 python3 scripts/native_aot.py --jobs 4
    ... --external DIR            # also the last two, from a checkout of 5c9e6c6
    ... --suite std --only plot   # a part

The report (target/native-aot.json) has one record per input: the commands, the
routes, exit codes, stdout, stderr and the diagnostic with its span.
"""

import argparse
import concurrent.futures
import hashlib
import html
import json
import os
import platform
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

import native_coverage as nc

ROOT = nc.ROOT
STD = ROOT / "crates/shiki-syntax/std"
MANIFEST = ROOT / "scripts/native_aot.json"
SUITES = ("std", "docs", "conformance", "traps", "diagnostics", "proof", "langarena", "techempower")
EXTERNAL = ("external", "verifythis")
IMPORT = re.compile(r"^\s*(?:pub\s+)?import\s+(std(?:\.\w+)*)(\.\{[^}]*\})?(?:\s+as\s+(\w+))?", re.M)
CASE = re.compile(r"^\s*(\d+) => ", re.M)
PLAIN = ("SHIKI_STAGE2_BIN", "SHIKI_PIPELINE", "SHIKI_PIPELINE_TRACE")


@dataclass
class Unit:
    """One build. `ids` are the records that `run(cli, folder)` must return."""

    suite: str
    ids: list
    run: Callable = field(repr=False)


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def plain_env():
    return {k: v for k, v in os.environ.items() if k not in PLAIN}


# ---- std -------------------------------------------------------------------


def std_modules():
    return {"std." + ".".join(p.relative_to(STD).with_suffix("").parts): p for p in sorted(STD.rglob("*.shiki"))}


def uses(source):
    """The std modules that a source imports and also names in its code."""
    found = set()
    for module, items, alias in IMPORT.findall(source):
        name = alias or module.rsplit(".", 1)[-1]
        body = IMPORT.sub("", source)
        if items or re.search(rf"\b{re.escape(name)}\.\w", body):
            found.add(module)
    return found


def reached(source, modules):
    """The modules a source uses, and those which their sources use."""
    pending, seen = list(uses(source)), set()
    while pending:
        module = pending.pop()
        if module in modules and module not in seen:
            seen.add(module)
            pending += uses(modules[module].read_text(encoding="utf-8"))
    return seen


def check_std(inventory, modules):
    """Every real module has an input that reaches it, and nothing else."""
    listed = inventory["std"]
    wrong = [f"{m}: no input" for m in modules if m not in listed]
    wrong += [f"{m}: no such module" for m in listed if m not in modules]
    for module, path in listed.items():
        if not (ROOT / path).is_file():
            wrong.append(f"{module}: {path} does not exist")
        elif module in modules and module not in reached((ROOT / path).read_text(encoding="utf-8"), modules):
            wrong.append(f"{module}: {path} does not use it")
    wrong += [f"{p}: options for an unlisted input" for p in inventory["inputs"]
              if p not in listed.values() and p not in inventory["proofs"]]
    if wrong:
        raise ValueError("\n".join(wrong))


def category(reference):
    """A run that ends in a runtime diagnostic is a trap. `Cli.exit(3)` is not."""
    return "trap" if reference["exit"] != 0 and "SHK-R" in reference["stderr"] else "program"


# ---- one program -----------------------------------------------------------


def free_address():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return f"127.0.0.1:{s.getsockname()[1]}"


class Program:
    """A source file with the policy, arguments and databases that it needs."""

    def __init__(self, path, options=None, cases=None):
        self.path, self.options, self.cases = Path(path), options or {}, cases
        self.address = None
        # An interpreted program cannot write to stderr beside JSON diagnostics.
        self.json = self.options.get("format") != "text"

    def fill(self, value):
        return json.loads(json.dumps(value).replace("{address}", self.address or ""))

    def folder(self, root):
        """A fresh working directory for one run."""
        root.mkdir(parents=True)
        shutil.copyfile(self.path, root / self.path.name)
        if "policy" in self.options:
            (root / "policy.json").write_text(json.dumps(self.fill(self.options["policy"])))
        for name, sql in self.options.get("sqlite", {}).items():
            with sqlite3.connect(root / name) as db:
                db.executescript(sql)
            db.close()
        return root

    def arguments(self, case=None):
        args = ["--policy", "policy.json"] if "policy" in self.options else []
        rest = self.fill(self.options.get("args", [])) if case is None else [str(case)]
        return args + (["--", *rest] if rest else [])

    def build(self, cli, root, pipeline):
        return nc.build(cli, self.folder(root / pipeline), pipeline, source=self.path.name)

    def native(self, root, pipeline, case=None):
        return nc.execute([str(root / pipeline / f"{pipeline}.exe"), *(["--format=json"] if self.json else []), *self.arguments(case)],
                          root / pipeline)

    def reference(self, cli, root, case=None):
        folder = root / "reference"
        if not folder.exists():
            self.folder(folder)
        return nc.execute([str(cli), "run", self.path.name, *(["--format", "json"] if self.json else []),
                           "--frontend", "stage0", *self.arguments(case)], folder, plain_env())

    def record(self, key, suite):
        path = self.path.relative_to(ROOT) if self.path.is_relative_to(ROOT) else self.path.name
        return {"id": key, "suite": suite, "location": str(path), "inputSha256": sha256(self.path)}

    def compare(self, cli, root, suite, keys):
        self.address = free_address()
        core, auto = self.build(cli, root, "core"), self.build(cli, root, "auto")
        problem = nc.route_problem(core, auto)
        built = core["exit"] == 0 and core["executable"]
        if built and not problem:
            auto["sameBinary"] = (root / "core/core.exe").read_bytes() == (root / "auto/auto.exe").read_bytes()
        records = []
        for key, case in zip(keys, self.cases or [None]):
            record = {**self.record(key, suite), "core": core, "auto": auto, "routeProblem": problem}
            reference = record["interpreter"] = self.reference(cli, root, case)
            record["category"] = category(reference)
            native = self.native(root, "core", case) if built else None
            record["native"] = native
            record["outcome"], record["detail"] = nc.judge(core, reference, native)
            if self.cases and reference["exit"] == 0:
                record.update(outcome="mismatch", detail="the interpreter did not stop")
            if built and not problem and not auto["sameBinary"]:
                again = self.native(root, "auto", case)
                if nc.observed(again) != nc.observed(native):
                    record["routeProblem"] = "auto: " + nc.difference(again, native) + " differ from core"
            records.append(record)
        return records


# ---- suites ----------------------------------------------------------------


def std_units(inventory):
    modules = std_modules()
    check_std(inventory, modules)
    owners = {}
    for module, path in inventory["std"].items():
        owners.setdefault(path, []).append(module)

    def unit(path, names):
        program = Program(ROOT / path, inventory["inputs"].get(path))
        keys = [f"std/{name}" for name in names]

        def run(cli, root):
            # One program can be the input of several modules: a record each.
            one = program.compare(cli, root, "std", [f"std/{path}"])[0]
            return [{**one, "id": key} for key in keys]
        return Unit("std", keys, run)
    return [unit(path, names) for path, names in owners.items()]


def example_units(suite):
    def unit(e):
        def run(cli, root):
            record = nc.compare(e, cli, root, auto=True)
            record.update(suite=suite, inputSha256=hashlib.sha256(e.source.encode()).hexdigest(),
                          category="check" if e.kind == "check" else category(record["interpreter"]))
            return [record]
        return Unit(suite, [e.id], run)
    return [unit(e) for e in nc.examples() if e.location.startswith("conformance/") == (suite == "conformance")]


def trap_units(inventory):
    units = []
    for path, count in inventory["traps"].items():
        cases = [int(n) for n in CASE.findall((ROOT / path).read_text(encoding="utf-8"))]
        if cases != list(range(count)):
            raise ValueError(f"{path}: expected the cases 0..<{count}, found {len(cases)}")
        program = Program(ROOT / path, cases=cases)
        keys = [f"traps/{Path(path).stem}/{case}" for case in cases]
        units.append(Unit("traps", keys, lambda cli, root, p=program, k=keys: p.compare(cli, root, "traps", k)))
    return units


def diagnostic_units():
    def unit(path):
        key = f"diagnostics/{path.name}"
        code = path.read_text(encoding="utf-8").split()[1]

        def run(cli, root):
            program = Program(path)
            check = nc.execute([str(cli), "check", path.name, "--format", "json", "--frontend", "stage0"],
                               program.folder(root / "reference"), plain_env())
            core, auto = program.build(cli, root, "core"), program.build(cli, root, "auto")
            record = {**program.record(key, "diagnostics"), "category": "diagnostic", "code": code,
                      "interpreter": check, "core": core, "auto": auto}
            record["native"] = {"exit": auto["exit"], "stdout": auto["stdout"], "stderr": auto["stderr"]}
            record["outcome"], record["detail"] = judge_diagnostic(code, check, core, auto)
            record["routeProblem"] = refusal_problem(core, auto)
            return [record]
        return Unit("diagnostics", [key], run)
    return [unit(p) for p in sorted((ROOT / "tests/compile-fail").glob("*.shiki"))]


def judge_diagnostic(code, check, core, auto):
    """The default build reports a user error exactly as `shiki check` does. An
    explicit `core` may stop earlier, at a missing `main` for example."""
    if check["exit"] != 1 or (nc.diagnostic(check) or {}).get("code") != code:
        return "mismatch", f"stage0 does not report {code}"
    if nc.observed(auto) != nc.observed(check):
        return "mismatch", f"auto: {nc.reason(auto)}" if auto["exit"] else "auto: built"
    if core["exit"] == 0:
        return "mismatch", "core: built"
    return "pass", ""


def refusal_problem(core, auto):
    """A refused program leaves no file, and no build bundles the runner."""
    for name, b in (("core", core), ("auto", auto)):
        if b["exit"] != 0 and b["executable"]:
            return f"{name}: refused, but wrote an executable"
        if b.get("actualRoute") not in (None, "core", "unsupported"):
            return f"{name}: actualRoute={b['actualRoute']}"
    return ""


def proof_units(suite, paths, options=None):
    def unit(path, expected):
        name = f"{suite}/{path.stem}"
        program = Program(path, (options or {}).get(str(path.relative_to(ROOT)) if path.is_relative_to(ROOT) else ""))
        runnable = nc.MAIN.search(path.read_text(encoding="utf-8")) is not None
        keys = [f"{name}/prove"] + ([f"{name}/native"] if runnable else [])

        def run(cli, root):
            folder = program.folder(root / "prove")
            command = ["prove", path.name]
            result = nc.execute([str(cli), *command], folder, plain_env(), timeout=300)
            ok = result["exit"] == expected
            records = [{**program.record(keys[0], suite), "category": "proof", "command": command, "prove": result,
                        "outcome": "pass" if ok else "timeout" if result["exit"] == "timeout" else "mismatch",
                        "detail": "" if ok else f"prove: exit {result['exit']} instead of {expected}"}]
            return records + (program.compare(cli, root, suite, keys[1:]) if runnable else [])
        return Unit(suite, keys, run)
    return [unit(Path(p), expected) for p, expected in paths]


def verified_program(cli, root, suite, key, program):
    """A program of bench_external, which checks its own output."""
    import bench_external as be
    record = {"suite": suite, "category": "program", "location": key, "inputSha256": sha256(program.source)}
    for pipeline in ("core", "auto"):
        (root / pipeline).mkdir(parents=True)
        record[pipeline] = nc.build(cli, root / pipeline, pipeline, source=program.source)
    core, auto = record["core"], record["auto"]
    record["routeProblem"] = nc.route_problem(core, auto)
    exes = [root / name / f"{name}.exe" for name in ("core", "auto")]
    if core["exit"] != 0 or record["routeProblem"]:
        record.update(outcome="rejected", detail=nc.reason(core))
        return record, ""
    auto["sameBinary"] = exes[0].read_bytes() == exes[1].read_bytes()
    output = ""
    for exe in exes[:1] if auto["sameBinary"] else exes:
        env = {k: v for k, v in be.clean_env().items() if k != "SHIKI_STAGE2_BIN"}
        result = nc.execute([str(exe), *map(str, program.args)], program.cwd, env, timeout=600)
        ok = result["exit"] == 0 and program.verify(result["stdout"])[0]
        if exe is exes[0]:
            output = result["stdout"]
            record["native"] = result
        if not ok:
            late = result["exit"] == "timeout"
            record.update(outcome="timeout" if late else "mismatch", detail=f"{exe.stem}: exit {result['exit']}, unexpected output")
            return record, output
    record.update(outcome="pass", detail="")
    return record, output


def langarena_unit():
    import bench_external as be
    names = [c["name"] for c in json.loads((be.ARENA_DIR / "test.js").read_text())]
    if len(names) != 50:
        raise ValueError(f"LangArena has 50 items, found {len(names)}")
    keys = [f"langarena/{name}" for name in names]

    def run(cli, root):
        program = be.Program(be.ARENA, be.ARENA_DIR / "main.shiki", be.ARENA_DIR,
                             ["--policy", "policy.json", "--", "test.js"], lambda text: be.arena_result(text, names))
        shared, text = verified_program(cli, root, "langarena", be.ARENA, program)
        passed = {name for name, verdict, _ in be.TASK_RE.findall(text) if verdict == "OK"}
        records = []
        for key, name in zip(keys, names):
            record = {**shared, "id": key}
            if name in passed and shared["outcome"] == "mismatch":
                record.update(outcome="pass", detail="")
            records.append(record)
        return records
    return Unit("langarena", keys, run)


def external_units(folder):
    import bench_external as be
    module = be.external_module(folder)
    selected = [p for p in be.programs(folder, module, "test.js", "") if p.name != be.ARENA]
    if len(selected) != 11:
        raise ValueError(f"expected the 11 external programs, found {len(selected)}")

    def unit(program):
        key = f"external/{program.name}"

        def run(cli, root):
            return [{**verified_program(cli, root, "external", key, program)[0], "id": key}]
        return Unit("external", [key], run)
    return [unit(p) for p in selected]


# ---- TechEmpower -----------------------------------------------------------

FORTUNES = [
    "fortune: No such file or directory",
    "A computer scientist is someone who fixes things that aren't broken.",
    "After enough decimal places, nobody gives a damn.",
    "A bad random number generator: 1, 1, 1, 1, 1, 4.33e+67, 1, 1, 1",
    "A computer program does what you tell it to do, not what you want it to do.",
    "Emacs is a nice operating system, but I prefer UNIX. — Tom Christaensen",
    "Any program that runs right is obsolete.",
    "A list is only as strong as its weakest link. — Donald Knuth",
    "Feature: A bug with seniority.",
    "Computers make very fast, very accurate mistakes.",
    '<script>alert("This should not be displayed in a browser alert box.");</script>',
    "フレームワークのベンチマーク",
]


def number(row):
    return row * 7 % 10000 + 1


def seed(path):
    with sqlite3.connect(path) as db:
        db.execute("CREATE TABLE world (id INTEGER PRIMARY KEY, randomnumber INTEGER NOT NULL)")
        db.execute("CREATE TABLE fortune (id INTEGER PRIMARY KEY, message TEXT NOT NULL)")
        db.executemany("INSERT INTO world VALUES (?, ?)", [(i, number(i)) for i in range(1, 10001)])
        db.executemany("INSERT INTO fortune VALUES (?, ?)", list(enumerate(FORTUNES, 1)))
    db.close()


def fortunes_page():
    rows = sorted([*enumerate(FORTUNES, 1), (0, "Additional fortune added at request time.")], key=lambda r: r[1])
    cells = "".join(f"<tr><td>{i}</td><td>{html.escape(m).replace('&#x27;', '&#39;')}</td></tr>" for i, m in rows)
    return ("<!DOCTYPE html><html><head><title>Fortunes</title></head><body><table>"
            f"<tr><th>id</th><th>message</th></tr>{cells}</table></body></html>")


def response_problem(path, status, kind, body):
    """What is wrong with one of the four responses, or ""."""
    wanted = {"/plaintext": ("text/plain; charset=utf-8", "Hello, World!"),
              "/json": ("application/json", '{"message":"Hello, World!"}'),
              "/fortunes": ("text/html; charset=utf-8", fortunes_page())}.get(path)
    if path == "/db":
        found = re.fullmatch(r'\{"id":(\d+),"randomnumber":\d+\}', body)
        row = int(found[1]) if found else 0
        wanted = ("application/json", f'{{"id":{row},"randomnumber":{number(row)}}}' if 1 <= row <= 10000 else None)
    return "" if (status, kind, body) == (200, *wanted) else f"{path}: {status} {kind} {body[:200]!r}"


def techempower_unit():
    paths = ["/plaintext", "/json", "/db", "/fortunes"]
    keys = [f"techempower{p}" for p in paths]
    source = ROOT / "crates/shiki-cli/tests/fixtures/native_net/techempower.shiki"

    def serve(root, pipeline):
        folder, address = root / pipeline, free_address()
        seed(folder / "techempower.sqlite3")
        (folder / "policy.json").write_text(json.dumps({
            "listen": [address], "clock": True,
            "database": {"path": "techempower.sqlite3", "transactions": {
                "single_query": ["SELECT id, randomnumber FROM world WHERE id = ?1"],
                "fortunes": ["SELECT id, message FROM fortune"]}}}))
        server = subprocess.Popen([str(folder / f"{pipeline}.exe"), "--policy", "policy.json", "--", str(len(paths)), address],
                                  cwd=folder, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        found = []
        try:
            for path in paths:
                for attempt in range(100):
                    try:
                        with urllib.request.urlopen(f"http://{address}{path}", timeout=10) as r:
                            found.append((path, r.status, r.headers.get("content-type"), r.read().decode()))
                        break
                    except urllib.error.HTTPError as e:
                        found.append((path, e.code, e.headers.get("content-type"), e.read().decode()))
                        break
                    except (urllib.error.URLError, ConnectionError) as e:
                        if server.poll() is not None or attempt == 99:
                            found.append((path, 0, None, str(e)))
                            break
                        time.sleep(0.05)
            out, err = server.communicate(timeout=20)
            status = server.returncode
        except subprocess.TimeoutExpired:
            server.kill()
            out, err = server.communicate()
            status = "timeout"
        return found, {"exit": status, "stdout": nc.text(out).replace(address, "ADDRESS"), "stderr": nc.text(err)}

    def run(cli, root):
        program = Program(source)
        core, auto = program.build(cli, root, "core"), program.build(cli, root, "auto")
        shared = {**program.record("", "techempower"), "category": "server", "core": core, "auto": auto,
                  "routeProblem": nc.route_problem(core, auto)}
        if core["exit"] != 0 or shared["routeProblem"]:
            return [{**shared, "id": key, "outcome": "rejected", "detail": nc.reason(core)} for key in keys]
        auto["sameBinary"] = (root / "core/core.exe").read_bytes() == (root / "auto/auto.exe").read_bytes()
        records = []
        for pipeline in ("core",) if auto["sameBinary"] else ("core", "auto"):
            found, process = serve(root, pipeline)
            for i, (path, status, kind, body) in enumerate(found):
                wrong = response_problem(path, status, kind, body)
                if process["exit"] != 0 or process["stderr"]:
                    wrong = wrong or f"server: exit {process['exit']}, {process['stderr'][:200]}"
                if pipeline == "core":
                    records.append({**shared, "id": keys[i], "native": process,
                                    "response": {"status": status, "type": kind, "body": body}, "outcome": "pass", "detail": ""})
                if wrong:
                    records[i].update(outcome="mismatch", detail=f"{pipeline}: {wrong}")
        return records
    return Unit("techempower", keys, run)


# ---- the gate --------------------------------------------------------------


def load_inventory(path):
    inventory = json.loads(path.read_text(encoding="utf-8"))
    if sorted(inventory) != ["gaps", "inputs", "proofs", "std", "traps"]:
        raise ValueError(f"{path}: sections {sorted(inventory)}")
    return inventory


def units(suite, inventory, external=None):
    if suite == "std":
        return std_units(inventory)
    if suite in ("docs", "conformance"):
        return example_units(suite)
    if suite == "traps":
        return trap_units(inventory)
    if suite == "diagnostics":
        return diagnostic_units()
    if suite == "proof":
        return proof_units(suite, [(ROOT / p, code) for p, code in inventory["proofs"].items()], inventory["inputs"])
    if suite == "langarena":
        return [langarena_unit()]
    if suite == "techempower":
        return [techempower_unit()]
    if external is None:
        raise SystemExit(f"--suite {suite} needs --external DIR")
    if suite == "external":
        return external_units(external)
    problems = sorted((external / "verifythis").glob("*.shiki"))
    if len(problems) != 6:
        raise ValueError(f"expected the six VerifyThis problems, found {len(problems)}")
    return proof_units(suite, [(p, 0) for p in problems])


def require_complete(records, expected):
    """One record per input, none missing and none twice, each with its routes."""
    twice = [k for k, n in Counter(expected).items() if n > 1]
    if twice:
        raise ValueError(f"inputs with the same id: {twice}")
    counts = Counter(r["id"] for r in records)
    missing = [k for k in expected if counts[k] == 0]
    wrong = [k for k, n in counts.items() if n > 1 or k not in set(expected)]
    if missing or wrong:
        raise ValueError(f"missing records: {missing}; duplicate or unknown records: {wrong}")
    for r in records:
        if r["category"] not in ("proof", "check") and not ("core" in r and "auto" in r):
            raise ValueError(f"{r['id']}: no record of both builds")


def routes(records):
    """How many builds took which route. A build of a wrong program has none."""
    found = {"core": Counter(), "auto": Counter()}
    for r in records:
        for name in found:
            if name in r:
                found[name][r[name].get("actualRoute") or "none"] += 1
    return {name: dict(sorted(c.items())) for name, c in found.items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--examples", type=Path, default=nc.MANIFEST, help="the known gaps of docs and conformance")
    parser.add_argument("--report", type=Path, default=ROOT / "target/native-aot.json")
    parser.add_argument("--suite", action="append", choices=SUITES + EXTERNAL, help="default: all that need no checkout")
    parser.add_argument("--external", type=Path, help="checkout of ks250206/benchmarks-shiki")
    parser.add_argument("--only", help="regular expression over record ids")
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--shard", default="1/1", help="K/N: every N-th build")
    args = parser.parse_args(argv)
    if not os.environ.get("SHIKI_STAGE2_BIN") and not os.environ.get("SHIKI_EMBEDDED_STAGE2"):
        print("warning: SHIKI_STAGE2_BIN is unset; only a packaged CLI has Stage 2", file=sys.stderr)
    cli = args.cli.resolve()
    if args.external:
        import bench_external as be
        args.external = args.external.resolve()
        be.pinned(args.external, be.EXTERNAL_SHA)
    suites = args.suite or SUITES + (EXTERNAL if args.external else ())
    inventory = load_inventory(args.manifest)
    every = [u for s in suites for u in units(s, inventory, args.external)]
    index, count = map(int, args.shard.split("/"))
    chosen = [u for i, u in enumerate(every) if i % count == index - 1]
    if args.only:
        chosen = [u for u in chosen if any(re.search(args.only, k) for k in u.ids)]

    with tempfile.TemporaryDirectory(prefix="shiki-aot-") as tmp:
        def work(item):
            i, u = item
            root = Path(tmp) / str(i)
            try:
                return u.run(cli, root)
            finally:
                shutil.rmtree(root, ignore_errors=True)
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            records = [r for found in pool.map(work, enumerate(chosen)) for r in found]
    require_complete(records, [k for u in chosen for k in u.ids])

    problems = []
    for examples, manifest in ((True, nc.load_manifest(args.examples)),
                               (False, nc.load_manifest(args.manifest, "gaps"))):
        part = [r for r in records if (r["suite"] in ("docs", "conformance")) == examples]
        known = {k for u in every for k in u.ids if (u.suite in ("docs", "conformance")) == examples}
        entries = manifest["examples"]
        # Entries of a suite that did not run are not stale.
        skipped = {k for k in entries if examples and k.startswith("conformance/") and "conformance" not in suites
                   or examples and not k.startswith("conformance/") and "docs" not in suites
                   or not examples and k.split("/")[0] not in suites}
        problems += nc.classify(part, manifest, known | skipped)

    totals = Counter(r["status"] for r in records)
    table = {s: dict(sorted(Counter(f"{r['category']} {r['status']}" for r in records if r["suite"] == s).items()))
             for s in suites}
    report = {
        "schemaVersion": 1,
        "sha": subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip(),
        "dirty": bool(subprocess.run(["git", "status", "--porcelain", "--untracked-files=no"], cwd=ROOT,
                                     capture_output=True, text=True).stdout.strip()),
        "host": f"{platform.system()} {platform.machine()}",
        "command": [Path(sys.argv[0]).name, *(sys.argv[1:] if argv is None else argv)],
        "stage2Sha256": sha256(os.environ["SHIKI_STAGE2_BIN"]) if os.environ.get("SHIKI_STAGE2_BIN") else None,
        "records": len(records), "totals": dict(sorted(totals.items())), "suites": table, "routes": routes(records),
        "problems": [dict(zip(("kind", "id", "detail"), p)) for p in problems],
        "results": records,
    }
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    for kind, key, detail in problems:
        print(f"{kind}: {key}: {detail}", file=sys.stderr)
    for suite, row in table.items():
        print(f"{suite:12} " + ", ".join(f"{k} {n}" for k, n in row.items()))
    print(f"routes: {json.dumps(report['routes'])}")
    print(f"{len(records)} records: " + ", ".join(f"{k} {v}" for k, v in sorted(totals.items())) + f"; {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
