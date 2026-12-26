#!/usr/bin/env python3
"""The gate of #591 must reject a bundled interpreter, a missing route record,
another frontend, and a report with missing or duplicate records."""
import contextlib
import io
import json
import re
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import native_aot as aot
import native_coverage as nc

SPAN = {"file": "p.shiki", "startByte": 1, "endByte": 2}


def report(target=None, sha256="ab" * 32, **fields):
    return json.dumps({"abiVersion": 3, "backend": "native", "compilerVersion": "0.10.0", "features": [], "schemaVersion": 1,
                       "sha256": sha256, "target": target or nc.host_target(), **fields}) + "\n"


def built(**fields):
    return {"exit": 0, "stdout": report(), "stderr": "", "executable": True, "artifact": {"bytes": 9, "sha256": "ab" * 32},
            "frontend": "stage2", "actualRoute": "core", **fields}


def refused(code="SHK-B001", position=True, d=(), **fields):
    d = {"code": code, "message": "unsupported Core I128", "feature": "unsupported Core I128",
         **(dict(line=3, column=4, span=SPAN) if position else {}), **dict(d)}
    return built(**{"exit": 1, "stdout": "", "stderr": json.dumps(d) + "\n", "executable": False, "artifact": None,
                    "actualRoute": "unsupported", **fields})


def user_error(code="SHK-T001", **fields):
    """What `shiki check` and a build before its route report."""
    d = {"code": code, "message": "m", "line": 1, "column": 2, "span": SPAN}
    return {"exit": 1, "stdout": "", "stderr": json.dumps(d) + "\n", "executable": False, "artifact": None,
            "frontend": None, "actualRoute": None, **fields}


# Stands in for the CLI. The first word of the program selects what it does.
FAKE = """\
#!{python}
import hashlib, json, os, sys
mode = open(sys.argv[2]).read().split()[1]
span = dict(file=sys.argv[2], startByte=1, endByte=2)
def refuse(code):
    print(json.dumps(dict(code=code, message="m", feature="m", line=1, column=2, span=span)), file=sys.stderr)
    sys.exit(1)
if sys.argv[1] == "check":
    refuse("SHK-T001")
if sys.argv[1] == "run" and mode == "trap":
    refuse("SHK-R001")
if sys.argv[1] == "run" and mode == "badtrap":
    refuse("SHK-T001")
if sys.argv[1] == "run":
    print(1)
    sys.exit(0)
# The gate must build with the plain command that users type.
pipeline = sys.argv[sys.argv.index("--pipeline") + 1] if "--pipeline" in sys.argv else "auto"
if "auto" in sys.argv:
    sys.exit("the default build names no pipeline")
route = dict(frontend="stage2", actualRoute="core")
if mode == "gap":
    route["actualRoute"] = "unsupported"
if mode == "bundled" and pipeline == "auto":
    route["actualRoute"] = "legacy_fallback"
if mode == "seed":
    route["frontend"] = "stage0"
if mode == "error":
    refuse("SHK-T001")
if mode != "silent":
    open(os.environ["SHIKI_PIPELINE_TRACE"], "a").write(json.dumps(route) + "\\n")
if mode == "gap":
    refuse("SHK-B001")
exe = sys.argv[sys.argv.index("-o") + 1]
with open(exe, "w") as f:
    f.write("#!/bin/sh\\necho " + ("2" if mode == "wrong" else "1") + "\\n")
    if mode == "died":
        f.write("kill -SEGV $$\\n")
os.chmod(exe, 0o755)
digest = hashlib.sha256(open(exe, "rb").read()).hexdigest()
print(json.dumps(dict(abiVersion=3, backend="native", compilerVersion="0", features=[], schemaVersion=1, sha256=digest,
                      target="other" if mode == "target" else "{target}")))
"""


class Routes(unittest.TestCase):
    def test_aot_and_a_positioned_refusal_are_the_only_routes(self):
        self.assertEqual(nc.route_problem(built(), built()), "")
        self.assertEqual(nc.route_problem(refused(), refused()), "")

    def test_everything_else_is_a_problem(self):
        for core, auto, text in (
            (built(), built(actualRoute="legacy_fallback"), "auto: actualRoute=legacy_fallback"),
            (built(actualRoute="legacy"), built(), "core: actualRoute=legacy"),
            (built(), built(actualRoute=None), "auto: no route record"),
            (built(), built(frontend="stage0"), "auto: frontend=stage0"),
            (built(), built(executable=False), "auto: no executable"),
            (built(), refused(), "core took core, auto took unsupported"),
            (refused(), refused(executable=True), "auto: refused, but wrote an executable"),
            (refused(), refused(position=False), "auto: SHK-B001 without a position"),
            (refused(), refused(code="SHK-B002"), "auto: refused with exit 1 and SHK-B002"),
            (refused(), refused(exit=0), "auto: refused with exit 0"),
            (built(), built(exit=-11), "auto: signal 11"),
            (built(exit="timeout"), built(), "core: timeout"),
            (built(exit=1), built(), "core: exit 1 on the Core route"),
            (refused(d={"feature": None}), refused(), "core: SHK-B001 without its feature"),
            # Each refusal is proper, but they are not the same one.
            (refused(), refused(d={"feature": "unsupported Core Map"}), "core and auto refuse differently: feature"),
            (refused(), refused(d={"line": 9}), "core and auto refuse differently: line 3 and 9"),
            (refused(), refused(d={"span": {**SPAN, "startByte": 7}}), "core and auto refuse differently: span"),
        ):
            with self.subTest(text):
                self.assertTrue(nc.route_problem(core, auto).startswith(text), nc.route_problem(core, auto))

    def test_only_the_words_about_the_pipeline_differ(self):
        words = {"message": "other words", "requestedPipeline": "auto", "requestedRoute": "auto"}
        self.assertEqual(nc.route_problem(refused(), refused(d=words)), "")

    def test_a_build_describes_its_file_on_each_host(self):
        for target in ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin"):
            for digest in ("ab" * 32, "cd" * 32):
                b = built(stdout=report(target, digest), artifact={"bytes": 5, "sha256": digest})
                self.assertEqual(nc.artifact_problem(b, target), "")
                self.assertEqual(nc.route_problem(b, b, target), "")
                self.assertEqual(aot.diagnostic_problem(b, b, target), "")
                # The manifest records the same for all of them.
                self.assertEqual(nc.portable(b), nc.portable(built()))
        linux = built(stdout=report("x86_64-unknown-linux-gnu"))
        for b, text in (
            (linux, "target x86_64-unknown-linux-gnu instead of aarch64-apple-darwin"),
            (built(stdout=report("aarch64-apple-darwin", "cd" * 32)), "the reported SHA-256 is not the one"),
            (built(stdout=report("aarch64-apple-darwin"), artifact={"bytes": 0, "sha256": "ab" * 32}), "empty executable"),
            (built(artifact=None), "no executable"),
            (built(stdout=report("aarch64-apple-darwin", backend="interpreter")), "backend interpreter"),
            (built(stdout=report("aarch64-apple-darwin", extra=1)), "no build report"),
            (built(stdout=report("aarch64-apple-darwin", abiVersion="3")), "no build report"),
            (built(stdout=""), "no build report"), (built(stdout="[]\n"), "no build report"),
        ):
            with self.subTest(text):
                self.assertTrue(nc.artifact_problem(b, "aarch64-apple-darwin").startswith(text))
                self.assertTrue(aot.diagnostic_problem(b, b, "aarch64-apple-darwin").startswith(f"core: {text}"))

    def test_the_missed_errors_pin_nothing_of_a_host(self):
        gaps = nc.load_manifest(aot.MANIFEST, "gaps")["examples"]
        missed = [e for e in gaps.values() if e["diagnostic"] == "auto: built"]
        self.assertEqual(len(missed), 1)
        for entry in missed:
            self.assertEqual(entry["native"], nc.portable(built()))

    def test_no_entry_excuses_a_route(self):
        entry = {"status": "assigned_issue", "issue": "#591", "reason": "r", "outcome": "rejected", "diagnostic": "d"}
        record = {"id": "a", "location": "a", "outcome": "rejected", "detail": "d", "routeProblem": "auto: legacy_fallback"}
        self.assertEqual(nc.classify([record], {"examples": {"a": entry}}), [("route", "a", "auto: legacy_fallback")])


@unittest.skipIf(sys.platform == "win32", "the fake compiler is a script")
class EndToEnd(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.cli = self.root / "shiki"
        self.cli.write_text(FAKE.format(python=sys.executable, target=nc.host_target()))
        self.cli.chmod(self.cli.stat().st_mode | stat.S_IXUSR)

    def compare(self, mode):
        path = self.root / f"{mode}.shiki"
        path.write_text(f"// {mode}\nfn main() {{}}\n")
        return aot.Program(path).compare(self.cli, self.root / f"work-{mode}", "std", [mode])[0]

    def test_outcomes(self):
        for mode, outcome, problem in (
            ("ok", "pass", ""), ("wrong", "mismatch", ""), ("gap", "rejected", ""),
            ("bundled", "pass", "auto: actualRoute=legacy_fallback"),
            ("silent", "rejected", "core: no route record"), ("seed", "rejected", "core: frontend=stage0"),
            ("died", "crash", ""),
            ("target", "pass", f"core: target other instead of {nc.host_target()}"),
        ):
            with self.subTest(mode):
                r = self.compare(mode)
                self.assertEqual((r["outcome"], r["routeProblem"]), (outcome, problem))

    def test_a_numbered_case_must_trap(self):
        for mode, outcome, detail in (
            ("ok", "invalid", "interpreter: exit 0 and None instead of a runtime diagnostic"),
            ("badtrap", "invalid", "interpreter: exit 1 and SHK-T001 instead of a runtime diagnostic"),
            ("trap", "mismatch", "exit code, stdout, stderr"),
        ):
            path = self.root / f"{mode}.shiki"
            path.write_text(f"// {mode}\nfn main() {{}}\n")
            r = aot.Program(path, cases=[0]).compare(self.cli, self.root / f"case-{mode}", "traps", [mode])[0]
            self.assertEqual((r["outcome"], r["detail"]), (outcome, detail))

    def run_main(self, modes, gaps):
        units = []
        for mode in modes:
            path = self.root / f"{mode}.shiki"
            path.write_text(f"// {mode}\nfn main() {{}}\n")
            units.append(aot.Unit("std", [f"std/{mode}"], lambda cli, root, p=path, m=mode:
                                  aot.Program(p).compare(cli, root, "std", [f"std/{m}"])))
        manifest, report = self.root / "aot.json", self.root / "report.json"
        manifest.write_text(json.dumps({"std": {}, "inputs": {}, "traps": {}, "proofs": {}, "gaps": gaps}))
        silent = contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO())
        with silent[0], silent[1], mock.patch.object(aot, "units", lambda *a: units):
            code = aot.main(["--cli", str(self.cli), "--manifest", str(manifest), "--report", str(report), "--suite", "std"])
        return code, json.loads(report.read_text())

    def test_the_gate(self):
        gap = {"std/gap": {"status": "assigned_issue", "issue": "#591", "reason": "r", "outcome": "rejected",
                           "diagnostic": "SHK-B001 m"}}
        self.assertEqual(self.run_main(["ok"], {})[0], 0)
        self.assertEqual(self.run_main(["ok", "gap"], {})[0], 1)
        code, report = self.run_main(["ok", "gap"], gap)
        self.assertEqual((code, report["totals"]), (0, {"assigned_issue": 1, "pass": 1}))
        self.assertEqual(report["routes"]["auto"], {"core": 1, "unsupported": 1})
        self.assertEqual(self.run_main(["ok"], gap)[1]["problems"][0]["kind"], "stale")
        code, report = self.run_main(["ok", "bundled"], {})
        self.assertEqual((code, report["problems"][0]["detail"]), (1, "auto: actualRoute=legacy_fallback"))
        self.assertEqual(report["totals"], {"pass": 1, "unclassified": 1})


class Diagnostics(unittest.TestCase):
    def test_the_default_build_reports_what_check_reports(self):
        same = user_error()
        self.assertEqual(aot.judge_diagnostic("SHK-T001", same, same, same), ("pass", ""))
        self.assertEqual(aot.judge_diagnostic("SHK-T001", same, refused(), same), ("pass", ""))
        for core, auto in ((same, refused()), (same, built()), (built(), same)):
            self.assertEqual(aot.judge_diagnostic("SHK-T001", same, core, auto)[0], "mismatch")

    def test_the_reference_reports_the_intended_error(self):
        same = user_error()
        self.assertEqual(aot.judge_diagnostic("SHK-M001", same, same, same)[0], "invalid")
        loose = {**same, "stderr": json.dumps({"code": "SHK-T001", "message": "m"})}
        for check in (loose, {**same, "exit": 2}, {**same, "stderr": "SHK-T001\n"}):
            self.assertEqual(aot.judge_diagnostic("SHK-T001", check, same, same)[0], "invalid")

    def test_a_crash_is_no_diagnostic(self):
        same = user_error()
        for bad in (user_error(exit=-6), user_error(exit="timeout"), built(exit=-11), refused(exit=-11)):
            for core, auto in ((bad, same), (same, bad)):
                self.assertIn(aot.judge_diagnostic("SHK-T001", same, core, auto)[0], ("crash", "timeout"))
                self.assertTrue(aot.diagnostic_problem(core, auto))
        self.assertEqual(aot.judge_diagnostic("SHK-T001", user_error(exit=-6), same, same)[0], "crash")

    def test_only_a_user_error_has_no_route(self):
        same = user_error()
        for core, auto in ((same, same), (refused(), same), (built(), built()), (refused(), refused())):
            self.assertEqual(aot.diagnostic_problem(core, auto), "")
        for core, auto, text in (
            (same, user_error(executable=True), "auto: refused, but wrote an executable"),
            (same, built(actualRoute="legacy_fallback"), "auto: actualRoute=legacy_fallback"),
            (built(actualRoute=None), same, "core: no route record: exit 0"),
            (built(), built(actualRoute=None), "auto: no route record: exit 0"),
            (user_error("SHK-B001"), same, "core: no route record: exit 1 and SHK-B001"),
            (user_error("SHK-I001"), same, "core: no route record: exit 1 and SHK-I001"),
            (user_error(stderr="error\n"), same, "core: no route record: exit 1 and None"),
            (user_error(stderr=json.dumps({"code": "SHK-T001"})), same, "core: SHK-T001 without a position"),
            (built(frontend="stage0"), built(), "core: frontend=stage0"),
            (refused(position=False), same, "core: SHK-B001 without a position"),
            (built(), same, "core took core, auto took None"),
            (same, built(), "core took None, auto took core"),
            (same, user_error("SHK-T002"), "core and auto report different errors"),
            (refused(), refused(d={"line": 8}), "core and auto refuse differently"),
        ):
            with self.subTest(text):
                self.assertTrue(aot.diagnostic_problem(core, auto).startswith(text), aot.diagnostic_problem(core, auto))


class Arena(unittest.TestCase):
    """The 50 tasks are one run, so a bad end of the run fails all of them."""
    NAMES = ["a", "b"]
    LINES = "a: OK in 0.1s\nb: OK in 0.2s\n"
    GOOD = LINES + "Summary: 0.3s, 2, 2, 0\n"

    def outcomes(self, **runs):
        import bench_external as be
        runs = {name: {"exit": code, "stdout": text, "stderr": ""} for name, (code, text) in runs.items()}
        outcome, detail = aot.judge_verified(runs, lambda text: be.arena_result(text, self.NAMES))
        records = aot.arena_records({"outcome": outcome, "detail": detail}, [r["stdout"] for r in runs.values()], self.NAMES)
        self.assertEqual([r["id"] for r in records], ["langarena/a", "langarena/b"])
        return [r["outcome"] for r in records]

    def test_every_executable_passes(self):
        self.assertEqual(self.outcomes(core=(0, self.GOOD)), ["pass"] * 2)
        self.assertEqual(self.outcomes(core=(0, self.GOOD), auto=(0, self.GOOD)), ["pass"] * 2)

    def test_an_ok_line_never_hides_the_end_of_the_run(self):
        for auto, outcome in (
            ((-11, self.GOOD), "crash"),
            ((-6, self.LINES), "crash"),
            ((1, self.LINES), "mismatch"),
            (("timeout", self.LINES), "timeout"),
            ((3, self.GOOD), "mismatch"),
            ((0, self.LINES), "mismatch"),
            ((0, self.LINES + "Summary: 0.3s, 2, 1, 1\n"), "mismatch"),
            ((0, self.GOOD.replace("b: OK", "b: FAIL")), "mismatch"),
        ):
            with self.subTest(auto):
                self.assertEqual(self.outcomes(core=(0, self.GOOD), auto=auto), [outcome] * 2)
                self.assertEqual(self.outcomes(core=auto, auto=(0, self.GOOD)), [outcome] * 2)
                self.assertEqual(self.outcomes(core=auto), [outcome] * 2)

    def test_a_record_never_improves(self):
        for outcome in ("mismatch", "crash", "timeout", "rejected"):
            records = aot.arena_records({"outcome": outcome, "detail": "d"}, [self.GOOD], self.NAMES)
            self.assertEqual({r["outcome"] for r in records}, {outcome})
        self.assertEqual([r["outcome"] for r in aot.arena_records({"outcome": "pass", "detail": ""}, [], ["a"])], ["mismatch"])


class Proofs(unittest.TestCase):
    INVENTORY = aot.load_inventory(aot.MANIFEST)["proofs"]
    OVERFLOW = INVENTORY["tests/proof/overflow.shiki"]
    FOUND = {"function": "next", "status": "disproven", "obligations": 2,
             "violations": [{"kind": "overflow", "file": 0, "line": 4, "column": 3, "startByte": 48}],
             "counterexample": {"values": [{"name": "x", "value": "9223372036854775807"}]}}

    def judge(self, expected, functions, exit, status, **fields):
        report = {"functions": functions, "solver": "Z3", "status": status}
        return aot.judge_proof(expected, {"exit": exit, "stdout": json.dumps(report), "stderr": "", **fields})[0]

    def test_the_overflow_has_its_counterexample(self):
        self.assertEqual(self.judge(self.OVERFLOW, [self.FOUND], 1, "unverified"), "pass")

    def test_other_failures_with_exit_1_are_no_counterexample(self):
        def found(**fields):
            return [{**self.FOUND, **fields}]
        for functions in (
            [{"function": "next", "status": "unknown", "obligations": 2, "reason": "z3 not found on PATH"}],
            [{"function": "next", "status": "unknown", "obligations": 2, "reason": "timeout"}],
            found(violations=[{**self.FOUND["violations"][0], "kind": "ensures"}]),
            found(violations=[{**self.FOUND["violations"][0], "line": 1}]),
            found(violations=[]), found(violations=self.FOUND["violations"] * 2),
            found(counterexample={"values": [{"name": "x", "value": "1"}]}), found(counterexample={}),
            found(function="other"), [],
            found() + [{"function": "more", "status": "unknown", "obligations": 1}],
        ):
            with self.subTest(functions):
                self.assertEqual(self.judge(self.OVERFLOW, functions, 1, "unverified"), "mismatch")
        for code in ("SHK-T001", "SHK-P001", "SHK-I001"):
            self.assertEqual(aot.judge_proof(self.OVERFLOW, user_error(code))[0], "mismatch")
        self.assertEqual(self.judge(self.OVERFLOW, [self.FOUND], 0, "unverified"), "mismatch")
        self.assertEqual(self.judge(self.OVERFLOW, [self.FOUND], 1, "verified"), "mismatch")
        self.assertEqual(self.judge(self.OVERFLOW, [self.FOUND], -9, "unverified"), "crash")
        self.assertEqual(self.judge(self.OVERFLOW, [self.FOUND], "timeout", "unverified"), "timeout")

    def test_each_named_function_is_proven(self):
        proven = {"function": "f", "status": "proven", "obligations": 3}
        typed = {"function": "main", "status": "typed"}
        for expected in ({"proven": ["f"]}, {"proven": []}):
            self.assertEqual(self.judge(expected, [proven, typed], 0, "verified"), "pass")
            for functions in ([typed], [{**proven, "obligations": 0}, typed], [], [proven, {**typed, "status": "unknown"}],
                              [proven, {**proven, "status": "unknown"}], [{**proven, "status": "disproven"}]):
                self.assertEqual(self.judge(expected, functions, 0, "verified"), "mismatch")
            self.assertEqual(self.judge(expected, [proven], 1, "unverified"), "mismatch")
            self.assertEqual(self.judge(expected, [proven], 0, "verified", stderr="warning"), "mismatch")
        self.assertEqual(self.judge({"proven": ["g"]}, [proven], 0, "verified"), "mismatch")


class Records(unittest.TestCase):
    def test_each_input_has_one_record(self):
        row = {"id": "a", "category": "program", "core": {}, "auto": {}}
        aot.require_complete([row], ["a"])
        for records, expected in (([], ["a"]), ([row, row], ["a"]), ([row], ["a", "b"]), ([row], ["b"]),
                                  ([row], ["a", "a"]), ([{"id": "a", "category": "program", "core": {}}], ["a"])):
            with self.assertRaises(ValueError):
                aot.require_complete(records, expected)


class Combined(unittest.TestCase):
    UNITS = [aot.Unit("std", ["std/a", "std/b"], None), aot.Unit("std", ["std/c"], None), aot.Unit("std", ["std/d"], None)]

    def combine(self, *parts, **changes):
        with tempfile.TemporaryDirectory() as tmp:
            paths = []
            for i, ids in enumerate(parts):
                rows = [{"id": k, "suite": "std", "category": "program", "core": {}, "auto": {}} for k in ids]
                r = {"schemaVersion": 2, "sha": "s", "stage2Sha256": "t", "host": "h", "suites": {"std": {}}, "results": rows}
                paths.append(Path(tmp) / f"{i}.json")
                paths[-1].write_text(json.dumps({**r, **(changes if i else {})}))
            return aot.combined(paths, self.UNITS, ["std"])[0]

    def test_all_shards_of_one_run(self):
        self.assertEqual(len(self.combine(["std/a", "std/b", "std/d"], ["std/c"])), 4)

    def test_a_lost_or_foreign_shard(self):
        whole = (["std/a", "std/b", "std/d"], ["std/c"])
        for parts, changes in (
            (whole[:1], {}), ((whole[0], whole[0]), {}), ((*whole, whole[1]), {}), ((whole[0], ["std/e"]), {}), ((whole[0], []), {}),
            (whole, {"sha": "other"}), (whole, {"stage2Sha256": None}), (whole, {"suites": {"std": {}, "docs": {}}}),
        ):
            with self.subTest(parts=parts, changes=changes), self.assertRaises(ValueError):
                self.combine(*parts, **changes)


class Inventory(unittest.TestCase):
    def test_uses_needs_more_than_an_import(self):
        self.assertEqual(aot.uses("import std.math\nimport std.fft as f\nfn main() { f.run() }\n"), {"std.fft"})
        self.assertEqual(aot.uses("import std.math.{gcd}\n"), {"std.math"})

    def test_a_missing_or_unused_module_is_an_error(self):
        inventory = aot.load_inventory(aot.MANIFEST)
        modules = aot.std_modules()
        aot.check_std(inventory, modules)
        without = {**inventory, "std": {m: p for m, p in inventory["std"].items() if m != "std.math"}}
        wrong = {**inventory, "std": {**inventory["std"], "std.hdf5": "tests/native-std/crystal.shiki"}}
        extra = {**inventory, "std": {**inventory["std"], "std.none": "tests/native-std/crystal.shiki"}}
        for changed in (without, wrong, extra):
            with self.assertRaises(ValueError):
                aot.check_std(changed, modules)

    def test_native_budgets_are_stage2_only_in_both_guides(self):
        for name in ("guide/development.md", "en/guide/tools.md"):
            page = (nc.DOCS / name).read_text(encoding="utf-8")
            budgets = [(line, tag) for line, tag, source in nc.fences(page) if "@budget(" in source]
            self.assertTrue(budgets, name)
            included = {e.location for e in nc.page_examples(page, name)}
            for line, tag in budgets:
                self.assertIn("stage2", tag.split(), name)
                self.assertNotIn(f"{name}:{line}", included)

    def test_the_repository(self):
        """The counts that ADR 0368 states. Changing one is a decision."""
        inventory = aot.load_inventory(aot.MANIFEST)
        nc.load_manifest(aot.MANIFEST, "gaps")
        count = {}
        for suite in aot.SUITES:
            keys = [k for u in aot.units(suite, inventory) for k in u.ids]
            self.assertEqual(len(keys), len(set(keys)), suite)
            count[suite] = len(keys)
        self.assertEqual(count["std"], len(aot.std_modules()))
        self.assertEqual(count, {"std": 124, "docs": 475, "conformance": 145, "traps": 147, "diagnostics": 86,
                                 "proof": 3, "langarena": 50, "techempower": 4})

    def test_the_shards_of_ci_are_the_whole_inventory(self):
        workflow = (aot.ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        shards = [nc.shard(v) for v in json.loads(re.search(r"shard: (\[[^]]*/4[^]]*\])", workflow)[1])]
        self.assertEqual(shards, [(k, 4) for k in range(1, 5)])
        # No list of suites: a run without one takes them all, the proofs too.
        self.assertIn('scripts/native_aot.py --shard "$COVERAGE_SHARD" --jobs 4 --report', workflow)
        self.assertNotIn("--suite", workflow)
        self.assertIn("scripts/native_aot.py --combine", workflow)
        inventory = aot.load_inventory(aot.MANIFEST)
        every = [u for s in aot.SUITES for u in aot.units(s, inventory)]
        whole = [k for u in every for k in u.ids]
        parts = [[k for u in nc.select(every, part, None, lambda u: u.ids) for k in u.ids] for part in shards]
        self.assertEqual(sorted(k for p in parts for k in p), sorted(whole))
        self.assertEqual(len(set(whole)), 1034)
        # Every known gap is one of these inputs: 55 programs and 2 diagnostics.
        gaps = [*nc.load_manifest(nc.MANIFEST)["examples"], *nc.load_manifest(aot.MANIFEST, "gaps")["examples"]]
        self.assertEqual((len(gaps), len(set(gaps)), set(gaps) - set(whole)), (57, 57, set()))

    def test_a_section_with_two_equal_keys_is_an_error(self):
        text = aot.MANIFEST.read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "aot.json"
            line = '"std.math": "tests/native-std/none.shiki",\n    '
            path.write_text(text.replace('    "std.', "    " + line + '"std.', 1), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "twice"):
                aot.load_inventory(path)

    def test_the_fortunes_page_escapes_and_sorts(self):
        page = aot.fortunes_page()
        self.assertIn("aren&#39;t", page)
        self.assertIn("&lt;script&gt;alert(&quot;", page)
        self.assertLess(page.index("Additional fortune"), page.index("After enough"))
        self.assertEqual(aot.response_problem("/db", 200, "application/json", '{"id":3,"randomnumber":22}'), "")
        self.assertTrue(aot.response_problem("/db", 200, "application/json", '{"id":3,"randomnumber":23}'))


if __name__ == "__main__":
    unittest.main()
