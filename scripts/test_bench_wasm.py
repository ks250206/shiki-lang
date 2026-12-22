"""Self-tests of the Wasm size gate: every kind of regression has to fail it.

The first classes need neither a compiler nor an engine. `Live` repeats the
important cases with real ones: SHIKI_BENCH_WASM_CLI=target/release/shiki.
"""
import contextlib
import inspect
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import bench_wasm as bench
import wasm_sections
from native_measure import digest

LIVE = os.environ.get("SHIKI_BENCH_WASM_CLI")


def leb(value):
    out = b""
    while value > 0x7f:
        out += bytes([value & 0x7f | 0x80])
        value >>= 7
    return out + bytes([value])


def section(kind, payload):
    return bytes([kind]) + leb(len(payload)) + payload


def named(text):
    return leb(len(text)) + text.encode()


def module(code=100, export="_start", extra=b""):
    """Section sizes are what matters here, so the bodies are filler."""
    data = wasm_sections.MODULE_HEADER + section(1, b"\1\x60\0\0")
    data += section(7, leb(1) + named(export) + b"\0\0") + section(10, bytes(code))
    return data + extra


def component(main, *others):
    return wasm_sections.COMPONENT_HEADER + b"".join(section(1, m) for m in (main, *others)) + section(7, bytes(40))


ADAPTER = module(300, "run")
SHIM = module(20, "$imports")

# Stands in for the CLI, Node and Wasmtime. FAKE selects one defect.
FAKE = r'''#!PYTHON -SE
import json, os, sys, time
from pathlib import Path
import fixture as t
mode, tool, args = os.environ.get("FAKE", ""), Path(sys.argv[0]).name, sys.argv[1:]
RESULT = "42\n"
def option(name): return args[args.index(name) + 1]
if tool == "shiki" and args[0] == "run":
    print(RESULT, end="")
elif tool == "shiki":
    source, target = Path(args[1]).read_text(), option("--target")
    fake = dict(export="SHIKI_BUNDLE") if mode == "masquerade" else {}
    code = {"grow": 400, "nudge": 130}.get(mode, 100)
    extra = t.section(0, t.named("debug") + bytes(200)) if mode == "new_section" else b""
    if 'println("start")' in source: extra += t.section(0, t.named("timed"))
    data = t.module(code, extra=extra, **fake)
    if target == "wasip2": data = t.component(data, t.ADAPTER, t.SHIM)
    if mode == "truncated": data = data[:-3]
    if mode == "unstable": data += t.section(0, t.named("x%d" % (os.getpid() % 90 + 10)))
    Path(option("-o")).write_bytes(data)
    by = "host" if mode == "host" else "stage2"
    events = [dict(event="output", by=by, artifact="direct", bytes=len(data) + (mode == "wrong_bytes"))]
    if target == "wasip2": events.insert(0, dict(event="adapter_attached", by=by))
    row = dict(command="build", target=target, requestedPipeline=option("--pipeline"), actualRoute="core",
               frontend="stage2", stage2="embedded", events=events)
    if mode == "fallback":
        row.update(actualRoute="legacy_fallback", reason="core_unsupported")
        events[-1].update(by="host", artifact="bundled_runner")
    if mode == "stage0": row.update(frontend="stage0", stage2="absent")
    if mode == "wrong_target": row["target"] = "native"
    if mode == "no_events": del row["events"]
    lines = {"no_trace": 0, "two_traces": 2}.get(mode, 1)
    if lines: Path(os.environ["SHIKI_PIPELINE_TRACE"]).write_text((json.dumps(row) + "\n") * lines)
    if mode == "build_fails": sys.exit("error[SHK-B001]: no")
elif args[0] == "--version":
    print("wasmtime 0.0.0")
elif args[0] == "-e":
    pass
elif args[0] == "-p":
    print('{"node": "0", "v8": "0"}')
elif mode == "engine_fails":
    sys.exit("engine: unsupported proposal")
elif args[0] == "compile" and tool == "wasmtime":
    Path(option("-o")).write_bytes(Path(args[-3]).read_bytes())
else:
    if mode == "wrong_output": RESULT = "41\n"
    if mode == "stderr": print("warning", file=sys.stderr)
    if tool == "wasmtime":
        if b"timed" in Path(args[-1]).read_bytes():
            print("start", flush=True)
            RESULT *= 31 - (mode == "few_samples")
        if mode == "slow": time.sleep(0.05)
        print(RESULT, end="")
    else:
        at = next(i for i, a in enumerate(args) if a.endswith(".mjs"))
        steady = [9] * int((args[at + 4:] + ["0", "0"])[1])
        if mode != "no_report": Path(args[at + 3]).write_text(json.dumps(dict(
            compileNs=5, instantiateNs=0 if mode == "zero_time" else 5, firstNs=5, steadyNs=steady,
            jsStringMode="native")))
        if args[at + 1] == "run": print(RESULT, end="")
'''


class Fakes(unittest.TestCase):
    """The whole script against a fake compiler and fake engines."""

    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.root = Path(folder.name)
        # The fakes start often. Give them the builders without this module's imports.
        (cls.root / "fixture.py").write_text("\n".join([
            *(f"{k} = {getattr(wasm_sections, k)!r}" for k in ("MODULE_HEADER", "COMPONENT_HEADER")),
            *(inspect.getsource(f).replace("wasm_sections.", "") for f in (leb, section, named, module, component)),
            f"ADAPTER = {ADAPTER!r}\nSHIM = {SHIM!r}\n"]))
        text = FAKE.replace("PYTHON", sys.executable)
        for name in ("shiki", "node", "wasmtime"):
            (cls.root / name).write_text(text)
            (cls.root / name).chmod(0o755)
        cls.budgets = dict(schemaVersion=1, tolerance=dict(bytes=64, percent=1), maxDirectBytes=1 << 20,
                           cases={"numeric": {}})
        source = digest((bench.SUITE / "numeric.shiki").read_bytes())
        for target in bench.TARGETS:
            data = module() if target != "wasip2" else component(module(), ADAPTER, SHIM)
            events = ["stage2:adapter_attached"] * (target == "wasip2") + ["stage2:output"]
            cls.budgets["cases"]["numeric"][target] = dict(
                route="core", autoRoute="core", events=events, feature=None, inputSha256=source,
                bytes=len(data), sections=wasm_sections.breakdown(data)[1])

    def run_bench(self, mode="", *flags, budgets=None, path=None):
        file = self.root / "budgets.json"
        file.write_text(json.dumps(budgets or self.budgets))
        out, err = io.StringIO(), io.StringIO()
        env = {"FAKE": mode, "PATH": path or f"{self.root}{os.pathsep}{os.environ['PATH']}"}
        with patch.dict(os.environ, env), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = bench.main(["--cli", str(self.root / "shiki"), "--budgets", str(file), "--case", "numeric",
                               *(flags or ["--check"])])
        return code, err.getvalue()

    def fails(self, mode, message, *flags, targets=bench.TARGETS, **options):
        code, errors = self.run_bench(mode, *flags, **options)
        self.assertEqual(code, 1, mode)
        for target in targets:
            self.assertRegex(errors, f"FAIL numeric {target}: .*{message}", mode)

    def test_good_build_passes(self):
        self.assertEqual(self.run_bench(), (0, ""))

    def test_output_mismatch(self):
        self.fails("wrong_output", "differs from the interpreter")
        self.fails("stderr", "unexpected standard error")

    def test_route_record(self):
        self.fails("no_trace", "expected one route record, found 0")
        self.fails("two_traces", "expected one route record, found 2")
        self.fails("wrong_target", "route record has target='native'")
        self.fails("no_events", "route record is incomplete")
        self.fails("wrong_bytes", "route record says")
        self.fails("build_fails", "build exited 1")

    def test_other_routes_are_not_direct(self):
        self.fails("fallback", "route is legacy_fallback")
        self.fails("masquerade", "artifact is the bundled interpreter")
        self.fails("stage0", "not compiled by Stage 2")
        self.fails("host", "Stage 2 did not publish a direct artifact")

    def test_size(self):
        self.assertEqual(self.run_bench("nudge"), (0, ""))
        self.fails("grow", r"total grew from \d+ to \d+ bytes")
        self.fails("grow", "code grew")
        self.fails("new_section", "custom.debug grew from 0 to")
        self.fails("truncated", "invalid artifact")

    def test_missing_budget(self):
        case = self.budgets["cases"]["numeric"]
        partial = dict(self.budgets, cases={"numeric": {t: case[t] for t in ("wasm", "wasip2")}})
        code, errors = self.run_bench(budgets=partial)
        self.assertEqual(code, 1)
        self.assertIn("budgets.json must list", errors)
        self.fails("", "no size budget", budgets=dict(self.budgets, cases={"numeric": {
            t: {k: v for k, v in e.items() if k != "bytes"} for t, e in case.items()}}))
        self.fails("", "source differs", budgets=dict(self.budgets, cases={"numeric": {
            t: dict(e, inputSha256="old") for t, e in case.items()}}))

    def test_broken_engine(self):
        self.fails("engine_fails", "engine: unsupported proposal")
        only_cli = self.root / "bin"
        only_cli.mkdir()
        self.fails("", "cannot start (node|wasmtime)", path=str(only_cli))

    def test_timing_is_complete_and_never_a_verdict(self):
        report, text = self.root / "r.json", self.root / "r.md"
        flags = ["--rounds", "5", "--iterations", "20", "--json", str(report), "--markdown", str(text)]
        self.assertEqual(self.run_bench("slow", *flags), (0, ""))
        data = json.loads(report.read_text())
        for r in data["records"]:
            self.assertEqual(len(r["measurements"]["steady"]["samplesNs"]), 100)
            self.assertEqual(len(r["measurements"]["build"]["samplesNs"]), 5)
        self.assertIn("## First and steady runs", text.read_text())
        self.assertEqual(bench.compare(data, data)["status"], "compared")
        other = json.loads(json.dumps(data))
        other["provenance"]["cpu"] = "another"
        self.assertEqual(bench.compare(data, other), dict(status="incompatible", differences=["cpu"]))

    def test_missing_measurement(self):
        flags = ["--rounds", "5"]
        self.fails("few_samples", "printed 30 of 31 expected lines", *flags, targets=("wasm", "wasip2"))
        self.fails("no_report", "Node wrote no report", *flags, targets=("wasm-gc",))
        self.fails("zero_time", "instantiate has 5 of 5 samples", *flags, targets=("wasm-gc",))
        self.fails("unstable", "artifacts?", *flags)

    def test_update_never_hides_a_lost_route(self):
        code, errors = self.run_bench("fallback", "--update-budgets")
        self.assertEqual(code, 1)
        self.assertIn("no longer generated by Stage 2", errors)
        self.assertEqual(json.loads((self.root / "budgets.json").read_text()), self.budgets)
        self.assertEqual(self.run_bench("wrong_output", "--update-budgets")[0], 1)
        empty = dict(self.budgets, cases={})
        code, errors = self.run_bench("stage0", "--update-budgets", budgets=empty)
        self.assertEqual(code, 1)
        self.assertIn("not compiled by Stage 2", errors)
        self.assertEqual(self.run_bench("grow", "--update-budgets"), (0, ""))
        grown = json.loads((self.root / "budgets.json").read_text())
        self.assertEqual(self.run_bench("grow", budgets=grown), (0, ""))


class Rules(unittest.TestCase):
    def test_sections_add_up(self):
        data = module(200, extra=section(0, named("shiki.sites") + bytes(9)))
        kind, parts = wasm_sections.breakdown(data)
        self.assertEqual((kind, sum(parts.values())), ("module", len(data)))
        self.assertEqual(parts["code"], 203)
        self.assertEqual(parts["custom.shiki.sites"], 23)
        whole = component(data, ADAPTER, SHIM)
        kind, parts = wasm_sections.breakdown(whole)
        self.assertEqual((kind, sum(parts.values())), ("component", len(whole)))
        self.assertEqual((parts["main.code"], parts["adapter"], parts["glue"]), (203, len(ADAPTER), len(SHIM)))
        self.assertTrue(bench.is_bundle(component(module(export="SHIKI_BUNDLE"), ADAPTER)))

    def test_malformed_wasm(self):
        good = module()
        for bad in (b"", b"\0asm", good[:-1], good + b"\x0a", good + b"\x63\0", good + b"\x0a\xff\xff\xff\xff\xff\x01",
                    component(b""), component(good[:-1]), wasm_sections.COMPONENT_HEADER):
            with self.subTest(bad[-8:]), self.assertRaises(ValueError):
                wasm_sections.breakdown(bad)

    def test_tolerance(self):
        rule = dict(bytes=64, percent=1)
        self.assertEqual([bench.allowed(n, rule) for n in (0, 6400, 100000)], [64, 6464, 101000])
        budget = dict(bytes=1000, sections=dict(code=900, data=100))
        # A shift between sections must not cancel out in the total.
        record = dict(bytes=1000, sections=dict(code=700, data=300))
        self.assertEqual(bench.size_problems(record, budget, rule), ["data grew from 100 to 300 bytes (limit 164)"])
        self.assertEqual(bench.stale_parts(record, budget, rule), ["code"])
        self.assertEqual(bench.size_problems(dict(bytes=1064, sections=dict(code=964, data=100)), budget, rule), [])
        self.assertEqual(len(bench.size_problems(dict(bytes=1065, sections=dict(code=965, data=100)), budget, rule)), 2)

    def test_committed_budgets_cover_the_corpus(self):
        budgets = json.loads(bench.BUDGETS.read_text())
        records = [dict(case=n, target=t, domain=c["domain"], status="unsupported", issue=1, note=None,
                        problems=[])
                   for n, c in bench.CASES.items() for t in bench.TARGETS]
        self.assertEqual(bench.coverage_problems(records, list(bench.CASES), budgets), [])
        self.assertIn("exactly one record", bench.coverage_problems(records[1:], list(bench.CASES), budgets)[0])
        fewer = dict(budgets, cases={k: v for k, v in budgets["cases"].items() if k != "adt"})
        self.assertIn("adt", str(bench.coverage_problems(records, list(bench.CASES), fewer)))
        with patch.dict(bench.CASES):
            del bench.CASES["http"]
            left = [r for r in records if r["case"] != "http"]
            self.assertIn("no case for ['http']", bench.coverage_problems(left, list(bench.CASES), budgets))
        for name, targets in budgets["cases"].items():
            source = (bench.SUITE / f"{name}.shiki").read_bytes()
            for target, entry in targets.items():
                with self.subTest(name, target=target):
                    self.assertEqual(entry["inputSha256"], digest(source))
                    if entry["events"][-1] == bench.DIRECT:
                        self.assertEqual(sum(entry["sections"].values()), entry["bytes"])
                        self.assertLess(entry["bytes"], budgets["maxDirectBytes"])
                    else:
                        self.assertTrue(entry["feature"])
                        self.assertTrue(entry["issue"] or entry["note"])

    def test_missing_samples(self):
        record = dict(case="numeric", target="wasm", status="verified", problems=[], measurements={})
        self.assertEqual(len(bench.measurement_problems([record], 5, 20)), 6)
        record["measurements"] = {n: dict(bench.stats([1] * (100 if n == "steady" else 5)), peakRssBytes=1)
                                  for n in bench.required(record)[0]}
        self.assertEqual(bench.measurement_problems([record], 5, 20), [])
        record["measurements"]["coldUncached"]["peakRssBytes"] = None
        self.assertIn("no peak memory", bench.measurement_problems([record], 5, 20)[0])

    def test_statistics(self):
        s = bench.stats(list(range(1, 21)))
        self.assertEqual((s["medianNs"], s["p95Ns"], s["iqrNs"]), (10.5, 19, 9.5))
        self.assertEqual(s["samplesNs"], list(range(1, 21)))

    def test_timing_driver(self):
        for name, case in bench.CASES.items():
            source = (bench.SUITE / f"{name}.shiki").read_text()
            if case["timed"] and not case.get("proxy"):
                self.assertIn("0..<31 {", bench.timed_source(source, 31))
            else:
                self.assertRaises(bench.Failure, bench.timed_source, source, 31)


@unittest.skipUnless(LIVE, "needs SHIKI_BENCH_WASM_CLI, Node and Wasmtime")
class Live(unittest.TestCase):
    """The same defects with the real compiler and engines."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.budgets = json.loads(bench.BUDGETS.read_text())
        self.cli = Path(LIVE).resolve()

    def check(self, name="hello", cli=None, source=None):
        suite = self.root / "suite"
        suite.mkdir()
        text = source or (bench.SUITE / f"{name}.shiki").read_text()
        (suite / f"{name}.shiki").write_text(text)
        for entry in self.budgets["cases"][name].values():
            entry["inputSha256"] = digest(text.encode())
        with patch.object(bench, "SUITE", suite):
            records = bench.check_all(cli or self.cli, [name], self.budgets, self.root)[0]
        return {r["target"]: r for r in records}

    def test_unchanged_program_passes(self):
        for target, r in self.check().items():
            self.assertEqual((r["status"], r["problems"]), ("verified", []), target)

    def test_intentional_growth_fails(self):
        source = (bench.SUITE / "hello.shiki").read_text().replace(
            "{ println(", '{\n  let xs = [3, 1, 2].iter().map(fn(x) { x * 7 }).collect()\n  if xs.len() == 9 { println("'
            + "never" * 40 + '") }\n  println(')
        for target, r in self.check(source=source).items():
            self.assertTrue(r["outputVerified"], r["problems"])
            self.assertIn("total grew from", " ".join(r["problems"]), target)
            self.assertEqual(r["status"], "failed")

    def test_wrong_output_fails(self):
        real = bench.oracle
        with patch.object(bench, "oracle", lambda *a: real(*a) + b"more\n"):
            for target, r in self.check().items():
                self.assertIn("differs from the interpreter", " ".join(r["problems"]), target)
                self.assertIs(r["outputVerified"], False)

    def test_real_bundle_with_a_forged_record_fails(self):
        """A bundled interpreter prints the right output. Only its file tells."""
        forge = self.root / "forge"
        forge.write_text(f"""#!{sys.executable}
import json, os, subprocess, sys
from pathlib import Path
args = sys.argv[1:]
legacy = args[0] == "build" and args[args.index("--target") + 1] == "wasm"
at = args.index("--pipeline") + 1 if legacy else 0
asked = args[at]
if legacy: args[at] = "legacy"
code = subprocess.run([{str(self.cli)!r}, *args]).returncode
if legacy:
    size = Path("out.wasm").stat().st_size
    Path(os.environ["SHIKI_PIPELINE_TRACE"]).write_text(json.dumps(dict(
        command="build", target="wasm", requestedPipeline=asked, actualRoute="core", frontend="stage2",
        stage2="embedded", events=[dict(event="output", by="stage2", artifact="direct", bytes=size)])))
sys.exit(code)
""")
        forge.chmod(0o755)
        rows = self.check(cli=forge)
        problems = " ".join(rows["wasm"]["problems"])
        self.assertIn("artifact is the bundled interpreter", problems)
        self.assertIn("byte ceiling of direct output", problems)
        self.assertTrue(rows["wasm"]["outputVerified"])
        self.assertEqual([rows[t]["status"] for t in ("wasm-gc", "wasip2")], ["verified"] * 2)

    def test_real_fallback_fails_when_direct_output_is_expected(self):
        for target, entry in self.budgets["cases"]["async_tasks"].items():
            entry.update(self.budgets["cases"]["hello"][target])
        rows = self.check("async_tasks")
        self.assertIn("auto: route is legacy_fallback", " ".join(rows["wasm"]["problems"]))
        for target, r in rows.items():
            self.assertEqual(r["status"], "failed", target)

    def test_closed_gap_must_be_recorded(self):
        gap = next(e for t in self.budgets["cases"].values() for e in t.values()
                   if e["route"] == "unsupported")
        for target in bench.TARGETS:
            self.budgets["cases"]["hello"][target] = dict(gap)
        for target, r in self.check().items():
            self.assertIn("route is 'core', the budget file expects", " ".join(r["problems"]), target)

    def test_engine_that_cannot_load_the_module_fails(self):
        with patch.object(bench, "WASM_FLAGS", ["-W", "gc=n,function-references=n,exceptions=n"]):
            rows = self.check()
        for target in ("wasm", "wasip2"):
            self.assertIn("wasmtime run exited", " ".join(rows[target]["problems"]))


if __name__ == "__main__":
    unittest.main()
