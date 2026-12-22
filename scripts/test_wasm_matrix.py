"""Self-tests of the Wasm target matrix (#636). They need no compiler.

    python3 -B scripts/test_wasm_matrix.py
"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import wasm_matrix as matrix  # noqa: E402
import wasm_matrix_run as runner  # noqa: E402

ADR = "0337"
UNSUPPORTED = {
    "target": "wasm", "operation": "Tcp.connect", "kind": "impossible", "reason": "Preview 1 has no connect call.",
    "adr": ADR, "expected_diagnostic": "SHK-B001", "owner": "#649", "review_condition": "Preview 1 is removed."}
MAIN = 'fn main() effects { Console } { println("ok") }\n'
DIRECT = {"actualRoute": "core", "frontend": "stage2", "stage2": "embedded",
          "events": [{"event": "output", "artifact": "direct", "by": "stage2", "bytes": 9}]}


def route(**changes):
    return {**copy.deepcopy(DIRECT), **changes}


class Repository(unittest.TestCase):
    """The committed manifest classifies the special kinds of input accurately."""

    @classmethod
    def setUpClass(cls):
        cls.manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
        cls.inputs = {matrix.input_id(i): i for i in cls.manifest["inputs"]}
        cls.std = {r["module"]: r for r in cls.manifest["std"]}

    def test_the_manifest_is_complete(self):
        self.assertEqual(matrix.check_manifest(self.manifest), [])

    def test_every_standard_module_has_one_class(self):
        self.assertEqual(len(self.std), 123)
        count = {c: sum(r["class"] == c for r in self.std.values()) for c in matrix.STD_CLASSES}
        self.assertEqual(count, {"public": 111, "internal": 10, "proof_only": 2})

    def test_proof_only_inputs(self):
        proofs = {i for i, v in self.inputs.items() if v["category"] == "proof_only"}
        self.assertEqual(proofs, {"examples/strict.shiki", "examples/ieee-rounding.shiki",
                                  "examples/mutual-contracts.shiki", "tests/proof/overflow.shiki"})

    def test_runtime_errors_are_not_in_the_denominator(self):
        rows = [v for i, v in self.inputs.items() if "/runtime-error/" in i]
        self.assertGreaterEqual(len(rows), 10)
        self.assertEqual({r["category"] for r in rows}, {"required_runtime_error"})

    def test_grants_make_separate_entries(self):
        for name in ("environment", "clock", "random", "files", "file-reader", "http-client", "tcp-client"):
            path = f"tests/wasm-matrix/capability/{name}.shiki"
            self.assertEqual(self.inputs[path]["category"], "required_ok")
            self.assertTrue(self.inputs[path]["grants"])
            denied = self.inputs[path + "#denied"]
            self.assertEqual((denied["category"], denied["diagnostic"]), ("required_runtime_error", "SHK-R011"))
            self.assertEqual(denied.get("grants", {}), {"clock": False} if name == "clock" else {})

    def test_compile_errors_state_the_code_of_their_source(self):
        rows = [v for i, v in self.inputs.items() if i.startswith("tests/compile-fail/")]
        self.assertEqual({r["category"] for r in rows}, {"expected_compile_error"})
        for r in rows:
            self.assertIn(r["diagnostic"], (matrix.ROOT / r["path"]).read_text("utf-8").splitlines()[0])

    def test_wasip2_has_a_command_and_a_proxy_form(self):
        targets = {e["target"] for e in matrix.entries(self.manifest)}
        self.assertEqual(targets, {*matrix.TARGETS, "prove"})

    def test_only_recorded_operations_are_unsupported(self):
        kinds = {(r["target"], r["kind"], r["adr"]) for i in self.inputs.values()
                 for r in i.get("unsupported", {}).values()}
        self.assertEqual(kinds, {
            ("wasm", "impossible", "0337"), ("wasip2:cli", "out_of_scope", "0337"),
            ("wasip2:http", "impossible", "0337"), ("wasm-gc", "out_of_scope", "0353"),
            ("wasm", "out_of_scope", "0353"), ("wasip2:cli", "out_of_scope", "0353"),
            *((t, "out_of_scope", "0350") for t in ("wasm-gc", "wasm", "wasip2:cli"))})


class Negative(unittest.TestCase):
    """A small repository that passes, broken in one way per test."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.write("examples/a.shiki", MAIN)
        self.write("tests/conformance/b.shiki", MAIN)
        self.write("tests/probe.shiki", "import std.url\n\nfn main() effects { Console } { println(url.parse(\"a\")) }\n")
        self.write("crates/shiki-syntax/std/url.shiki", "module std.url\n\npub fn parse(raw: String) -> String { raw }\n")
        self.write("specification/0337-sockets.md", "")
        self.manifest = {
            "schemaVersion": 1, "modules": [],
            "std": [{"module": "std.url", "class": "public", "input": "tests/probe.shiki", "operation": "parse"}],
            "inputs": [{"path": p, "category": "required_ok", "mode": "command"}
                       for p in ("examples/a.shiki", "tests/conformance/b.shiki", "tests/probe.shiki")]}
        self.assertEqual(self.check(), [])

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text, encoding="utf-8")

    def check(self):
        return matrix.check_manifest(self.manifest, self.root)

    def assertProblem(self, text, problems):
        self.assertTrue(any(text in p for p in problems), f"{text!r} not in {problems}")

    # Manifest

    def test_unclassified_inputs(self):
        for path in ("examples/new.shiki", "examples/package/main.shiki", "tests/conformance/new.shiki"):
            self.write(path, MAIN)
            self.assertProblem(f"{path}: unclassified input", self.check())
            (self.root / path).unlink()

    def test_unclassified_standard_module(self):
        self.write("crates/shiki-syntax/std/plot/new.shiki", "module std.plot.new\n")
        self.assertProblem("std.plot.new: unclassified standard module", self.check())

    def test_unknown_category(self):
        self.manifest["inputs"][0]["category"] = "skipped"
        self.assertProblem("unclassified input (category 'skipped')", self.check())

    def test_duplicates(self):
        self.manifest["inputs"].append(dict(self.manifest["inputs"][0]))
        self.assertProblem("examples/a.shiki: duplicate entry", self.check())

    def test_duplicate_as_input_and_module(self):
        self.manifest["modules"].append({"path": "examples/a.shiki", "of": "tests/probe.shiki"})
        self.assertProblem("examples/a.shiki: duplicate entry", self.check())

    def test_duplicate_standard_module(self):
        self.manifest["std"].append(dict(self.manifest["std"][0]))
        self.assertProblem("std.url: duplicate standard module", self.check())

    def test_removed_files(self):
        (self.root / "examples/a.shiki").unlink()
        self.assertProblem("examples/a.shiki: input does not exist", self.check())
        self.manifest["std"].append({"module": "std.gone", "class": "internal", "reason": "x"})
        self.assertProblem("std.gone: standard module does not exist", self.check())

    def test_a_program_cannot_hide_as_a_module(self):
        self.manifest["inputs"].pop(0)
        self.manifest["modules"].append({"path": "examples/a.shiki", "of": "tests/probe.shiki"})
        self.assertProblem("a program with main is an input", self.check())

    def test_targets_cannot_be_narrowed(self):
        self.manifest["inputs"][0]["targets"] = ["wasip2:cli"]
        self.assertProblem("cannot be narrowed", self.check())

    def test_proof_only_is_not_a_place_for_programs(self):
        self.manifest["inputs"][0].update(category="proof_only", mode="prove")
        self.assertProblem("a program with main is not proof_only", self.check())

    def test_incomplete_intentional_unsupported(self):
        item = self.manifest["inputs"][0]
        item["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        self.assertEqual(self.check(), [])
        self.assertEqual(len(matrix.UNSUPPORTED_FIELDS), 7)
        for field in matrix.UNSUPPORTED_FIELDS:
            for broken in ({k: v for k, v in UNSUPPORTED.items() if k != field}, {**UNSUPPORTED, field: " "}):
                item["unsupported"] = {"wasm": broken}
                self.assertProblem(f"lacks {field}", self.check())

    def test_intentional_unsupported_needs_a_real_decision(self):
        item = self.manifest["inputs"][0]
        for change, text in [({"adr": "9999"}, "names no ADR"), ({"kind": None}, "needs a kind"),
                             ({"owner": "someone"}, "needs an issue"), ({"target": "wasm-gc"}, "names target"),
                             ({"reason": "Tcp.connect is not implemented yet"}, "is a gap"),
                             ({"reason": "未実装のため"}, "is a gap")]:
            item["unsupported"] = {"wasm": {**UNSUPPORTED, **change}}
            self.assertProblem(text, self.check())

    def test_import_only_probe(self):
        for text in [
            "import std.url\n\nfn main() effects { Console } { println(\"ok\") }\n",
            "import std.url\n\n// url.parse(\"a\")\nfn main() effects { Console } { println(\"url.parse(x)\") }\n",
            "import std.url\n\nfn unused() -> String { url.parse(\"a\") }\n\nfn main() effects { Console } { println(\"ok\") }\n",
            "import std.url.{parse}\n\nfn main() effects { Console } { println(\"ok\") }\n",
            "import std.other\n\nfn main() effects { Console } { println(url.parse(\"a\")) }\n",
        ]:
            self.write("tests/probe.shiki", text)
            self.assertProblem("an import alone is not a use", self.check())

    def test_operations_reached_in_other_ways(self):
        for text in [
            "import std.url as u\n\nfn main() effects { Console } { println(u.parse(\"a\")) }\n",
            "import std.url.{parse as p}\n\nfn main() effects { Console } { println(p(\"a\")) }\n",
            "import std.url\n\nfn go() -> String { url.parse(\"a\") }\n\nfn main() effects { Console } { println(go()) }\n",
            "import std.url\n\nfn main() effects { Console } { println(\"{url.parse(raw)}\") }\n",
        ]:
            self.write("tests/probe.shiki", text)
            self.assertEqual(self.check(), [], text)

    def test_public_module_needs_an_input_and_a_public_operation(self):
        self.manifest["std"][0]["input"] = None
        self.assertProblem("without an executed input", self.check())
        self.manifest["std"][0].update(input="tests/probe.shiki", operation="hidden")
        self.assertProblem("is not a public operation", self.check())

    # Report

    def report(self):
        rows = [{"id": e["id"], "input": e["input"], "target": e["target"], "category": e["category"],
                 "status": "pass", "reason": None, "class": None,
                 "inputSha256": matrix.input_digest(e["item"], self.root),
                 "comparison": {"stdout": True, "exit": True, "diagnostic": True},
                 "build": {"exit": 0, "route": route(), "bundled": False, "sha256": "ab"}}
                for e in matrix.entries(self.manifest)]
        return {"environment": {"baseSha": "a", "mergedSha": "b", "measuredSha": "c", "cliSha256": "d", "node": "v26",
                                "wasmtime": "52", "flags": {"build": []}, "stage2": "embedded"},
                "classes": {}, "results": rows}

    def problems(self, report):
        return matrix.check_report(self.manifest, report, self.root)

    def test_complete_report(self):
        self.assertEqual(self.problems(self.report()), [])

    def test_missing_measurement(self):
        report = self.report()
        gone = report["results"].pop()
        self.assertProblem(f"{gone['id']}: missing measurement", self.problems(report))

    def test_repeated_and_unknown_measurements(self):
        report = self.report()
        report["results"].append(dict(report["results"][0]))
        report["results"].append({**report["results"][1], "id": "examples/zz.shiki@wasm"})
        problems = self.problems(report)
        self.assertProblem("measured 2 times", problems)
        self.assertProblem("measurement of an unknown entry", problems)

    def test_changed_input(self):
        report = self.report()
        self.write("examples/a.shiki", MAIN + "// changed\n")
        self.assertProblem("the input changed after the measurement", self.problems(report))

    def test_skipping_is_not_a_status(self):
        report = self.report()
        report["results"][0]["status"] = "skipped"
        self.assertProblem("unknown status 'skipped'", self.problems(report))

    def test_unmet_entries_need_a_reason_class_owner_and_reproduction(self):
        report = self.report()
        row = report["results"][0]
        row["status"] = "timeout"
        self.assertProblem("timeout without a reason", self.problems(report))
        self.assertProblem("timeout without a failure class", self.problems(report))
        row.update(reason="run: time limit", **{"class": "slow"})
        self.assertProblem("class slow: no description", self.problems(report))
        report["classes"]["slow"] = {"title": "Slow", "owner": "", "reproduction": "examples/none.shiki"}
        self.assertProblem("class slow: no owning issue", self.problems(report))
        self.assertProblem("class slow: no reproduction in the matrix", self.problems(report))
        report["classes"]["slow"] = {"title": "Slow", "owner": "#651", "reproduction": "tests/probe.shiki"}
        self.assertProblem("does not reproduce it", self.problems(report))
        report["classes"]["slow"]["reproduction"] = row["input"]
        self.assertEqual(self.problems(report), [])

    def test_unmet_entries_stay_in_the_denominator(self):
        report = self.report()
        for row, status in zip(report["results"][::3], ("timeout", "env_error")):
            row.update(status=status)
        table = matrix.tally(report)["wasm-gc"]["required_ok"]
        self.assertEqual((table["total"], table["pass"], table["timeout"], table["env_error"]), (3, 1, 1, 1))

    def test_a_pass_needs_direct_stage2_output(self):
        for change in [
            {"route": route(frontend="stage0")}, {"route": route(stage2="absent")},
            {"route": route(actualRoute="legacy")}, {"route": route(actualRoute="legacy_fallback")},
            {"route": route(events=[{"event": "fallback"}, *DIRECT["events"]])},
            {"route": route(events=[{**DIRECT["events"][0], "artifact": "bundled_runner"}])},
            {"route": route(events=[{**DIRECT["events"][0], "by": "host"}])},
            {"route": route(events=[])}, {"route": None}, {"bundled": True}, {"bundled": None}, {"sha256": None},
        ]:
            report = self.report()
            report["results"][0]["build"].update(change)
            self.assertProblem("passes", self.problems(report))

    def test_a_pass_needs_the_whole_comparison(self):
        for key in ("stdout", "exit", "diagnostic"):
            report = self.report()
            report["results"][0]["comparison"][key] = False
            self.assertProblem("without a matching comparison", self.problems(report))

    def test_unusable_references_are_listed(self):
        report = self.report()
        report["references"] = {"examples/a.shiki": {"exit": 1, "diagnostic": {"code": "SHK-R011", "message": "no"}},
                                "tests/conformance/b.shiki": {"exit": None, "timeout": True},
                                "tests/probe.shiki": {"exit": 0}}
        self.assertEqual(matrix.unusable_references(report),
                         [("examples/a.shiki", "SHK-R011: no"), ("tests/conformance/b.shiki", "time limit")])

    def test_a_report_without_stage2(self):
        report = self.report()
        report["environment"]["stage2"] = "absent"
        self.assertProblem("not measured with a Stage 2 compiler", self.problems(report))
        del report["environment"]["wasmtime"]
        self.assertProblem("environment lacks wasmtime", self.problems(report))


class Evaluation(unittest.TestCase):
    """What the runner concludes from one observation."""

    def setUp(self):
        self.entry = {"category": "required_ok", "item": {}, "unsupported": None}
        self.ref = {"exit": 0, "stdoutSha256": "x", "diagnostic": None}
        self.raw = {"build": {"exit": 0, "route": route(), "bundled": False, "sha256": "ab"},
                    "run": {"exit": 0, "stdoutSha256": "x", "diagnostic": None}}

    def status(self):
        return runner.evaluate(self.entry, self.raw, self.ref)[0]

    def test_pass(self):
        self.assertEqual(self.status(), "pass")

    def test_timeouts(self):
        self.raw["run"]["timeout"] = True
        self.assertEqual(self.status(), "timeout")
        self.raw["build"]["timeout"] = True
        self.assertEqual(self.status(), "timeout")

    def test_environment_failures(self):
        self.raw["run"] = {"exit": None, "error": "No such file: node"}
        self.assertEqual(self.status(), "env_error")
        self.raw["run"] = None
        self.assertEqual(self.status(), "env_error")
        self.raw["build"]["error"] = "2 route records"
        self.assertEqual(self.status(), "env_error")
        self.raw["build"] = None
        self.assertEqual(self.status(), "env_error")

    def test_unusable_reference(self):
        for change in ({"timeout": True}, {"error": "peer"}, {"exit": 1}):
            ref = self.ref
            self.ref = {**ref, **change}
            self.assertEqual(self.status(), "env_error")
            self.ref = ref

    def test_equal_output_does_not_hide_the_route(self):
        for change, want in [({"bundled": True, "route": route(actualRoute="legacy_fallback")}, "legacy_fallback"),
                             ({"route": route(actualRoute="legacy")}, "legacy_fallback"),
                             ({"route": route(frontend="stage0", stage2="absent")}, "not_stage2"),
                             ({"bundled": True}, "legacy_fallback"),
                             ({"route": None}, "env_error")]:
            build = self.raw["build"]
            self.raw["build"] = {**build, **change}
            self.assertEqual(self.status(), want, change)
            self.raw["build"] = build

    def test_differences(self):
        self.raw["run"]["stdoutSha256"] = "y"
        self.assertEqual(self.status(), "mismatch")
        self.raw["run"].update(stdoutSha256="x", exit=134, stderr="Error: wasm trap: unreachable")
        self.assertEqual(self.status(), "mismatch")
        self.raw["run"]["stderr"] = "CompileError: invalid opcode"
        self.assertEqual(self.status(), "invalid_artifact")

    def test_runtime_error_compares_code_position_and_earlier_output(self):
        diag = {"code": "SHK-R002", "message": "division by zero", "startByte": 4, "endByte": 9}
        self.entry.update(category="required_runtime_error", item={"diagnostic": "SHK-R002"})
        self.ref.update(exit=1, diagnostic=diag)
        self.raw["run"].update(exit=1, diagnostic=dict(diag))
        self.assertEqual(self.status(), "pass")
        for key, value in [("code", "SHK-R001"), ("startByte", 0), ("message", "other")]:
            self.raw["run"]["diagnostic"] = {**diag, key: value}
            self.assertEqual(self.status(), "mismatch")
        self.raw["run"].update(diagnostic=dict(diag), stdoutSha256="y")
        self.assertEqual(self.status(), "mismatch")

    def test_compile_error_leaves_nothing(self):
        diag = {"code": "SHK-T001", "message": "m", "startByte": 1, "endByte": 2}
        self.entry.update(category="expected_compile_error", item={"diagnostic": "SHK-T001"})
        self.ref.update(exit=1, diagnostic=diag)
        self.raw = {"build": {"exit": 1, "diagnostic": dict(diag), "sha256": None}}
        self.assertEqual(self.status(), "pass")
        self.raw["build"]["sha256"] = "ab"
        self.assertEqual(self.status(), "mismatch")
        self.raw["build"].update(sha256=None, diagnostic={**diag, "startByte": 0})
        self.assertEqual(self.status(), "mismatch")

    def test_intended_refusal_needs_its_diagnostic_and_position(self):
        self.entry.update(category="intentional_unsupported", unsupported=UNSUPPORTED)
        good = {"code": "SHK-B001", "message": "Tcp.connect requires the native interpreter", "startByte": 1, "endByte": 2}
        self.raw = {"build": {"exit": 1, "diagnostic": good, "sha256": None}}
        self.assertEqual(self.status(), "pass")
        for change in ({"diagnostic": {**good, "endByte": 1}}, {"diagnostic": {**good, "message": "async state machine subset"}}, {"diagnostic": {**good, "code": "SHK-I001"}},
                       {"diagnostic": None}, {"sha256": "ab", "exit": 0, "route": route()}):
            self.raw["build"] = {"exit": 1, "diagnostic": good, "sha256": None, **change}
            self.assertEqual(self.status(), "mismatch")
        self.raw["build"].update(bundled=True)
        self.assertEqual(self.status(), "legacy_fallback")

    def test_gap_reports_the_first_rejection(self):
        self.raw = {"build": {"exit": 1, "sha256": None, "diagnostic": None, "route": route(
            actualRoute="unsupported", events=[{"event": "stage2_rejected", "feature": "Cell.new"}])}}
        self.assertEqual(runner.evaluate(self.entry, self.raw, self.ref)[:2], ("gap", "Cell.new"))

    def test_execute_stops_a_process_group(self):
        with tempfile.TemporaryDirectory() as tmp:
            row = runner.execute(["sh", "-c", "sleep 30 & sleep 30"], cwd=tmp, limit=0.2)
            self.assertTrue(row["timeout"])
            self.assertLess(row["ms"], 10_000)
            missing = runner.execute(["/nonexistent"], cwd=tmp, limit=1)
            self.assertIsNone(missing["exit"])

    def test_policy_arguments(self):
        args = runner.wasi_grants({"files": {"root": "data", "allow": ["read"]}, "clock": True,
                                   "environment": ["SHIKI_MODE", "ABSENT"]}, Path("/tmp"))
        self.assertEqual(args[1:], ["--env=SHIKI_WASI_READ=3", "--env=SHIKI_VALUE_SHIKI_MODE=1matrix",
                                    "--env=SHIKI_VALUE_ABSENT=0", "--env=SHIKI_WASI_CLOCK=1"])

    def test_report_is_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            report = {"schemaVersion": 1, "environment": {"a": 1}, "classes": {}, "references": {"x": {"e": 1}},
                      "results": [{"id": "x"}, {"id": "y"}]}
            runner.write_report(report, path)
            self.assertEqual(json.loads(path.read_text("utf-8")), report)


if __name__ == "__main__":
    unittest.main()
