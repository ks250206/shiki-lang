#!/usr/bin/env python3
"""The gate of #591 must reject a bundled interpreter, a missing route record,
another frontend, and a report with missing or duplicate records."""
import contextlib
import io
import json
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import native_aot as aot
import native_coverage as nc

SPAN = {"file": "p.shiki", "startByte": 1, "endByte": 2}


def built(**fields):
    return {"exit": 0, "stdout": "", "stderr": "", "executable": True, "frontend": "stage2", "actualRoute": "core", **fields}


def refused(code="SHK-B001", position=True, **fields):
    d = {"code": code, "message": "unsupported Core I128", **(dict(line=3, column=4, span=SPAN) if position else {})}
    return built(**{"exit": 1, "stderr": json.dumps(d) + "\n", "executable": False, "actualRoute": "unsupported", **fields})


# Stands in for the CLI. The first word of the program selects what it does.
FAKE = """\
#!{python}
import json, os, sys
mode = open(sys.argv[2]).read().split()[1]
span = dict(file=sys.argv[2], startByte=1, endByte=2)
def refuse(code):
    print(json.dumps(dict(code=code, message="m", line=1, column=2, span=span)), file=sys.stderr)
    sys.exit(1)
if sys.argv[1] == "check":
    refuse("SHK-T001")
if sys.argv[1] == "run":
    print(1)
    sys.exit(0)
pipeline = sys.argv[sys.argv.index("--pipeline") + 1]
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
os.chmod(exe, 0o755)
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
        ):
            with self.subTest(text):
                self.assertTrue(nc.route_problem(core, auto).startswith(text), nc.route_problem(core, auto))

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
        self.cli.write_text(FAKE.format(python=sys.executable))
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
        ):
            with self.subTest(mode):
                r = self.compare(mode)
                self.assertEqual((r["outcome"], r["routeProblem"]), (outcome, problem))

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
    CHECK = dict(exit=1, stdout="", stderr=json.dumps({"code": "SHK-T001", "message": "m"}) + "\n")

    def test_the_default_build_reports_what_check_reports(self):
        same = dict(self.CHECK, executable=False)
        self.assertEqual(aot.judge_diagnostic("SHK-T001", self.CHECK, same, same), ("pass", ""))
        self.assertEqual(aot.judge_diagnostic("SHK-T001", self.CHECK, refused(), same), ("pass", ""))
        for core, auto in ((same, refused()), (same, built()), (built(), same)):
            self.assertEqual(aot.judge_diagnostic("SHK-T001", self.CHECK, core, auto)[0], "mismatch")
        self.assertEqual(aot.judge_diagnostic("SHK-M001", self.CHECK, same, same)[0], "mismatch")

    def test_an_error_never_leaves_a_file(self):
        same = dict(self.CHECK, executable=False)
        self.assertEqual(aot.refusal_problem(same, same), "")
        self.assertTrue(aot.refusal_problem(same, dict(same, executable=True)))
        self.assertTrue(aot.refusal_problem(same, built(actualRoute="legacy_fallback")))


class Records(unittest.TestCase):
    def test_each_input_has_one_record(self):
        row = {"id": "a", "category": "program", "core": {}, "auto": {}}
        aot.require_complete([row], ["a"])
        for records, expected in (([], ["a"]), ([row, row], ["a"]), ([row], ["a", "b"]), ([row], ["b"]),
                                  ([row], ["a", "a"]), ([{"id": "a", "category": "program", "core": {}}], ["a"])):
            with self.assertRaises(ValueError):
                aot.require_complete(records, expected)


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
        self.assertEqual({s: count[s] for s in ("std", "traps", "diagnostics", "langarena", "techempower")},
                         {"std": 123, "traps": 147, "diagnostics": 86, "langarena": 50, "techempower": 4})

    def test_the_fortunes_page_escapes_and_sorts(self):
        page = aot.fortunes_page()
        self.assertIn("aren&#39;t", page)
        self.assertIn("&lt;script&gt;alert(&quot;", page)
        self.assertLess(page.index("Additional fortune"), page.index("After enough"))
        self.assertEqual(aot.response_problem("/db", 200, "application/json", '{"id":3,"randomnumber":22}'), "")
        self.assertTrue(aot.response_problem("/db", 200, "application/json", '{"id":3,"randomnumber":23}'))


if __name__ == "__main__":
    unittest.main()
