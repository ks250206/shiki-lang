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
OK, NOTHING = matrix.digest(b"ok\n"), matrix.digest(b"")
ARTIFACT = matrix.digest(b"artifact")
OUTPUT = {"event": "output", "artifact": "direct", "by": "stage2", "bytes": 9}
DIRECT = {"command": "build", "target": "wasm-gc", "actualRoute": "core", "frontend": "stage2", "stage2": "embedded",
          "events": [OUTPUT]}
# ADR 0363. Written out again, so that a change of the list in wasm_matrix.py has to be made twice.
ALLOWED = {
    ("wasm", "Ai.embed", "impossible", "0337"), ("wasm", "Http.connect", "impossible", "0337"),
    ("wasm", "Http.get", "impossible", "0337"), ("wasm", "Http.listen", "impossible", "0337"),
    ("wasm", "Http.serve_once", "impossible", "0337"), ("wasm", "Http3.request", "impossible", "0337"),
    ("wasm", "Tcp.connect", "impossible", "0337"), ("wasm", "Tcp.exchange", "impossible", "0337"),
    ("wasm", "WebRtc.loopback", "impossible", "0337"), ("wasm", "WebSocket.accept", "impossible", "0337"),
    ("wasm", "WebSocket.connect", "impossible", "0337"),
    ("wasip2:cli", "Http.listen", "out_of_scope", "0337"), ("wasip2:cli", "Http.serve_once", "out_of_scope", "0337"),
    ("wasip2:cli", "WebSocket.accept", "out_of_scope", "0337"),
    ("wasm-gc", "Http.listen", "out_of_scope", "0363"), ("wasm-gc", "Http.serve_once", "out_of_scope", "0363"),
    ("wasm-gc", "WebSocket.accept", "out_of_scope", "0363"),
    ("wasm-gc", "EventStore.load", "out_of_scope", "0363"), ("wasm", "EventStore.load", "out_of_scope", "0363"),
    ("wasip2:cli", "EventStore.load", "out_of_scope", "0363"),
    ("wasm-gc", "Sql.query_int", "out_of_scope", "0363"), ("wasm", "Sql.query_int", "out_of_scope", "0363"),
    ("wasip2:cli", "Sql.query_int", "out_of_scope", "0363"),
    ("wasm-gc", "Sql.transaction", "out_of_scope", "0363"), ("wasm", "Sql.transaction", "out_of_scope", "0363"),
    ("wasip2:cli", "Sql.transaction", "out_of_scope", "0363"),
    ("wasm-gc", 'extern "C"', "out_of_scope", "0350"), ("wasm", 'extern "C"', "out_of_scope", "0350"),
    ("wasip2:cli", 'extern "C"', "out_of_scope", "0350"),
    ("wasip2:http", "FileSystem", "impossible", "0337"),
}


def route(**changes):
    return {**copy.deepcopy(DIRECT), **changes}


def built(target="wasm-gc", **changes):
    """The complete evidence of a direct artifact."""
    events, entry_point = [dict(OUTPUT)], matrix.ENTRY_POINTS.get(target)
    if target in matrix.WORLDS:
        events.insert(0, {"event": "adapter_attached", "by": "stage2", "adapter": "a", "world": matrix.WORLDS[target]})
    return {"exit": 0, "diagnostic": None, "stderr": "", "stderrBytes": 0, "stderrSha256": NOTHING,
            "route": route(target=target.split(":")[0], events=events), "bundled": False, "published": True,
            "publishedBytes": 9, "sha256": ARTIFACT, "format": matrix.FORMATS.get(target), "entryPoint": entry_point,
            **changes}


def refused(target, diag, **changes):
    """The complete evidence of Stage 2 refusing an operation."""
    events = [{"event": "stage2_rejected", "by": "stage2", "feature": "Tcp.connect"}]
    return built(target, exit=1, diagnostic=diag, published=False, publishedBytes=None, sha256=None, format=None,
                 entryPoint=None, bundled=None,
                 route=route(target=target.split(":")[0], actualRoute="unsupported", events=events), **changes)


def ran(**changes):
    return {"exit": 0, "diagnostic": None, "stdout": "ok\n", "stdoutBytes": 3, "stdoutSha256": OK, "stderr": "",
            "stderrBytes": 0, "stderrSha256": NOTHING, "files": {}, **changes}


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
        self.assertEqual(matrix.ALLOWED_UNSUPPORTED, ALLOWED)
        used = {(r["target"], r["operation"], r["kind"], r["adr"]) for i in self.inputs.values()
                for r in i.get("unsupported", {}).values()}
        self.assertEqual(used, ALLOWED)

    def test_preview1_refuses_networking_with_and_without_a_grant(self):
        for name in ("http-client", "tcp-client"):
            path = f"tests/wasm-matrix/capability/{name}.shiki"
            granted, denied = self.inputs[path], self.inputs[path + "#denied"]
            self.assertEqual(granted["unsupported"], denied["unsupported"])
            self.assertEqual(list(denied["unsupported"]), ["wasm"])
            wasip2 = {matrix.category(denied, t) for t in ("wasip2:cli", "wasm-gc")}
            self.assertEqual(wasip2, {"required_runtime_error"})

    def test_html_and_cli_have_their_own_probes(self):
        for name, operation in (("html", "render"), ("cli", "read_line")):
            self.assertEqual((self.std[f"std.{name}"]["input"], self.std[f"std.{name}"]["operation"]),
                             (f"tests/wasm-matrix/std/{name}.shiki", operation))
        # The programs that stood for them before.
        for module, path, text in (("std.html", "examples/web/notes.shiki", "unsupported on every target"),
                                   ("std.cli", "examples/cli-tool.shiki", "chooses what it runs by its arguments")):
            manifest = copy.deepcopy(self.manifest)
            next(r for r in manifest["std"] if r["module"] == module)["input"] = path
            self.assertTrue(any(p.startswith(f"{module}: {path}") and text in p
                                for p in matrix.check_manifest(manifest)))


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

    def test_unsupported_operations_come_from_a_closed_list(self):
        item = self.manifest["inputs"][0]
        for change in ({"operation": "Cell.new"}, {"operation": "Tcp.listen"}, {"kind": "out_of_scope"}):
            item["unsupported"] = {"wasm": {**UNSUPPORTED, **change}}
            self.assertProblem("ADR 0363 does not allow", self.check())
        item["unsupported"] = {"wasip2:cli": {**UNSUPPORTED, "target": "wasip2:cli"}}
        self.assertProblem("ADR 0363 does not allow 'Tcp.connect'", self.check())

    def test_a_probe_that_cannot_run_anywhere(self):
        probe = self.manifest["inputs"][2]
        probe["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        self.assertEqual(self.check(), [])
        probe["unsupported"] = {t: {**UNSUPPORTED, "target": t} for t in matrix.COMMAND_TARGETS}
        self.assertProblem("std.url: tests/probe.shiki is unsupported on every target", self.check())

    def test_a_probe_that_depends_on_its_arguments(self):
        self.manifest["inputs"][2]["args"] = ["convert"]
        self.assertProblem("std.url: tests/probe.shiki chooses what it runs by its arguments", self.check())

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
        """A report with the whole evidence for every pass."""
        rows = [{"id": e["id"], "input": e["input"], "variant": None, "target": e["target"], "mode": e["mode"],
                 "grants": {}, "category": e["category"], "status": "pass", "reason": None, "class": None,
                 "inputSha256": matrix.input_digest(e["item"], self.root), "build": built(e["target"]), "run": ran(),
                 "comparison": {k: True for k in ("stdout", "stderr", "exit", "diagnostic", "files")}}
                for e in matrix.entries(self.manifest)]
        refs = {i["path"]: ran(inputSha256=matrix.input_digest(i, self.root)) for i in self.manifest["inputs"]}
        return {"environment": {"baseSha": "a", "mergedSha": "b", "measuredSha": "c", "node": "v26", "wasmtime": "52",
                                "cliSha256": matrix.digest(b"cli"), "flags": {"build": [], "wasmtime": []}, "harnessSha256": {},
                                "stage2": {"mode": "embedded", "programObjectEmbedded": True,
                                           "programObjectSha256": matrix.digest(b"object"),
                                           "standaloneExecutableSha256": matrix.digest(b"executable")}},
                "classes": {}, "results": rows, "references": refs,
                "probes": [{"module": "std.url", "input": "tests/probe.shiki", "operation": "parse", "calls": 1,
                            "inputSha256": refs["tests/probe.shiki"]["inputSha256"]}]}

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
        row.update(status="timeout", comparison=None)
        row["run"].update(timeout=True, exit=-9)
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
            {"route": route(events=[{"event": "fallback"}, OUTPUT])},
            {"route": route(events=[{**OUTPUT, "artifact": "bundled_runner"}])},
            {"route": route(events=[{**OUTPUT, "by": "host"}])},
            {"route": route(events=[])}, {"route": None}, {"bundled": True}, {"bundled": None}, {"sha256": None},
            {"route": route(command="run")}, {"route": route(target="wasm")}, {"publishedBytes": 10},
            {"format": "component"}, {"published": False},
        ]:
            report = self.report()
            report["results"][0]["build"].update(change)
            self.assertProblem("recorded as pass (None), the evidence says", self.problems(report))

    def test_forged_verdicts(self):
        """The stored comparison is all true. The evidence beside it is not."""
        for part, change in [("run", {"exit": 1}), ("run", {"stdoutSha256": NOTHING, "stdout": "", "stdoutBytes": 0}),
                             ("run", {"stderr": "x", "stderrBytes": 1, "stderrSha256": matrix.digest(b"x")}),
                             ("run", {"files": {"a": ARTIFACT}}), ("run", {"diagnostic": {"code": "SHK-R001"}}),
                             ("run", {"timeout": True})]:
            report = self.report()
            report["results"][0][part].update(change)
            self.assertProblem("recorded as pass (None), the evidence says", self.problems(report))
        report = self.report()
        report["results"][0]["run"] = None
        self.assertProblem("the artifact was not executed", self.problems(report))
        report = self.report()
        report["results"][0]["comparison"]["stdout"] = False
        self.assertProblem("the evidence says pass", self.problems(report))

    def test_forged_text(self):
        report = self.report()
        report["results"][0]["run"]["stdout"] = "no\n"
        self.assertProblem("the digest of run stdout does not match its text", self.problems(report))
        report = self.report()
        report["results"][0]["build"]["diagnostic"] = {"file": "a.shiki", "startByte": 0, "endByte": 2, "text": "xx"}
        self.assertProblem("does not quote its source", self.problems(report))

    def test_digests_are_whole(self):
        for where, key in (("run", "stdoutSha256"), ("build", "sha256"), ("run", "stderrSha256")):
            for bad in ("ab", "g" * 64, OK.upper(), OK + "0", 7):
                report = self.report()
                report["results"][0][where][key] = bad
                self.assertProblem(f"{where}.{key} is not a SHA-256 digest", self.problems(report))
        report = self.report()
        report["results"][0]["run"]["files"] = report["references"]["examples/a.shiki"]["files"] = {"out": "ab"}
        self.assertProblem("run.files.out is not a SHA-256 digest", self.problems(report))

    def test_rows_agree_with_the_manifest(self):
        for key, value in (("target", "wasm"), ("input", "tests/probe.shiki"), ("mode", "http"),
                           ("grants", {"clock": True}), ("category", "required_runtime_error"), ("variant", "denied")):
            report = self.report()
            report["results"][0][key] = value
            self.assertProblem(f"measured with {key} {value!r}, the manifest says", self.problems(report))

    def test_references_belong_to_their_inputs(self):
        report = self.report()
        del report["references"]["examples/a.shiki"]
        self.assertProblem("examples/a.shiki: missing reference", self.problems(report))
        report = self.report()
        report["references"]["examples/a.shiki"]["inputSha256"] = OK
        self.assertProblem("examples/a.shiki: the reference is of another input", self.problems(report))

    def test_forged_proof(self):
        self.write("tests/proof/p.shiki", "fn f() -> Int { 1 }\n")
        self.manifest["inputs"].append({"path": "tests/proof/p.shiki", "category": "proof_only", "mode": "prove"})
        self.assertEqual(self.check(), [])
        proven = json.dumps({"status": "verified", "functions": [{"function": "f", "status": "proven"}]})
        for text, code, ok in ((proven, 0, True), (proven, 1, False), (proven.replace("proven", "unknown"), 0, False),
                               (json.dumps({"status": "verified", "functions": []}), 0, False), ("", 0, False)):
            report = self.report()
            row = report["results"][-1]
            row.update(build=None, run=None, comparison={"proof": True})
            report["references"]["tests/proof/p.shiki"].update(
                exit=code, stdout=text, stdoutBytes=len(text), stdoutSha256=matrix.digest(text.encode()))
            if ok:
                self.assertEqual(self.problems(report), [])
            else:
                self.assertProblem("tests/proof/p.shiki@prove: recorded as pass", self.problems(report))

    def test_probes_ran_their_operation(self):
        for change, text in [({"calls": 0}, "never ran parse"), ({"calls": None}, "never ran parse"),
                             ({"operation": "other"}, "of another probe"), ({"inputSha256": OK}, "changed after"),
                             ({"module": "std.x"}, "std.url: 0 records")]:
            report = self.report()
            report["probes"][0].update(change)
            self.assertProblem(text, self.problems(report))

    def test_unusable_references_are_listed(self):
        report = self.report()
        report["references"] = {
            "examples/a.shiki": {"exit": 1, "diagnostic": {"code": "SHK-R011", "message": "no"}},
            "tests/conformance/b.shiki": {"exit": None, "timeout": True},
            "tests/probe.shiki": ran(stdout="Err(WebRTC requires a CLI built with --features webrtc)\n")}
        self.assertEqual(matrix.unusable_references(self.manifest, report), [
            ("examples/a.shiki", "SHK-R011: no"),
            ("tests/conformance/b.shiki", "time limit"),
            ("tests/probe.shiki", "the interpreter lacks a feature: requires a CLI built with --features webrtc")])

    def test_fallback_attempts_are_not_bundles(self):
        report = self.report()
        tried = route(actualRoute="legacy_fallback", events=[{"event": "fallback"}])
        report["results"][0]["build"].update(route=tried, bundled=True)
        report["results"][1]["build"].update(route=tried, published=False, bundled=None)
        found = matrix.fallbacks(report)
        self.assertEqual([dict(found[t, "required_ok"]) for t in ("wasm-gc", "wasm")],
                         [{"attempts": 1, "bundles": 1, "failed": 0}, {"attempts": 1, "bundles": 0, "failed": 1}])
        self.assertIn("| Total | | 2 | 1 | 1 |", matrix.summary(self.manifest, report))

    def test_a_report_names_its_stage2(self):
        for change, text in [({"mode": "absent"}, "verified embedded Stage 2"),
                             ({"programObjectEmbedded": False}, "verified embedded Stage 2"),
                             ({"programObjectSha256": None}, "lacks programObjectSha256"),
                             ({"standaloneExecutableSha256": "ab"}, "lacks standaloneExecutableSha256"),
                             ({"programObjectSha256": matrix.digest(b"executable")}, "are different files")]:
            report = self.report()
            report["environment"]["stage2"].update(change)
            self.assertProblem(text, self.problems(report))
        report = self.report()
        del report["environment"]["wasmtime"]
        self.assertProblem("environment lacks wasmtime", self.problems(report))

    def test_a_changed_harness_makes_a_report_stale(self):
        report = self.report()
        self.write("scripts/wasm_matrix.py", "")
        self.assertProblem("the harness changed after the measurement", self.problems(report))


class Evaluation(unittest.TestCase):
    """What the runner concludes from one observation."""

    def setUp(self):
        self.source = MAIN
        self.use("wasm-gc")
        self.ref = ran()

    def use(self, target, category="required_ok", **more):
        self.entry = {"category": category, "target": target, "item": {"category": category}, "unsupported": None, **more}
        self.raw = {"build": built(target), "run": ran()}

    def status(self):
        return self.verdict()[0]

    def verdict(self):
        return matrix.evaluate(self.entry, self.raw, self.ref, self.source)

    def assertStatus(self, want, text=""):
        status, reason, _ = self.verdict()
        self.assertEqual(status, want, reason)
        self.assertIn(text, reason or "")

    def test_pass(self):
        for target in matrix.TARGETS:
            self.use(target)
            self.assertStatus("pass")

    def test_the_artifact_is_that_of_its_target(self):
        for target, change, text in [
            ("wasip2:cli", {"format": "module"}, "a module was published where wasip2:cli needs a component"),
            ("wasip2:http", {"format": "module"}, "needs a component"),
            ("wasm", {"format": "component"}, "needs a module"), ("wasm-gc", {"format": "unknown"}, "needs a module"),
            ("wasm-gc", {"publishedBytes": 0, "format": "empty"}, "needs a module"),
            ("wasm", {"publishedBytes": 8}, "8 bytes, the route record says [9]"),
            ("wasip2:cli", {"entryPoint": "wasi:http/incoming-handler"}, "the component exports"),
            ("wasip2:http", {"entryPoint": None}, "the component exports None")]:
            self.use(target)
            self.raw["build"].update(change)
            self.assertStatus("invalid_artifact", text)

    def test_a_preview1_module_is_not_a_command_component(self):
        """The whole evidence of `--target wasm`, filed under `wasip2:cli`."""
        self.use("wasip2:cli")
        self.raw["build"] = built("wasm")
        self.assertStatus("env_error", "of build --target wasm, not build --target wasip2")
        self.raw["build"]["route"]["target"] = "wasip2"
        self.assertStatus("invalid_artifact", "a module was published where wasip2:cli needs a component")

    def test_the_adapter_world_follows_the_form(self):
        for target, world in (("wasip2:cli", "proxy"), ("wasip2:http", "command")):
            self.use(target)
            self.raw["build"]["route"]["events"][0]["world"] = world
            self.assertStatus("invalid_artifact", f"world is ['{world}']")
            del self.raw["build"]["route"]["events"][0]
            self.assertStatus("invalid_artifact", "world is []")
        self.use("wasm")
        self.raw["build"]["route"]["events"].insert(0, {"event": "adapter_attached", "world": "command"})
        self.assertStatus("invalid_artifact", "world is ['command']")

    def test_the_route_record_is_of_this_build(self):
        for change in ({"command": "run"}, {"target": "wasip2"}, {"target": None}):
            self.use("wasm")
            self.raw["build"]["route"].update(change)
            self.assertStatus("env_error", "the route record is of")

    def test_formats_come_from_the_header(self):
        for data, want in ((b"\0asm\x01\0\0\0rest", "module"), (b"\0asm\x0d\0\x01\0rest", "component"),
                           (b"\0asm", "unknown"), (b"", "empty"), (b"\x7fELF", "unknown")):
            self.assertEqual(runner.artifact_format(data), want)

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
        for change in ({"timeout": True}, {"error": "peer"}, {"exit": 1}, {"exit": None},
                       {"stdout": "WebRTC requires a CLI built with --features webrtc\n"}):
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
        self.raw["run"].update(stdoutSha256=NOTHING)
        self.assertStatus("mismatch", "stdout differs")
        self.raw["run"].update(stdoutSha256=OK, exit=134, stderr="Error: wasm trap: unreachable")
        self.assertStatus("mismatch", "engine trap")
        self.raw["run"]["stderr"] = "CompileError: invalid opcode"
        self.assertStatus("invalid_artifact")

    def test_wrong_output_shows_its_first_difference(self):
        self.ref.update(stdout="1\n[3, 2]\n", stdoutSha256=NOTHING)
        self.raw["run"]["stdout"] = "1\n[2, 3]\n"
        self.assertEqual(self.verdict()[1], "run: stdout differs: '[2, 3]' for '[3, 2]'")
        self.raw["run"]["stdout"] = "1\n"
        self.assertEqual(self.verdict()[1], "run: stdout differs: None for '[3, 2]'")
        rules = matrix.load(matrix.ROOT / matrix.CLASSES)
        self.assertEqual(matrix.classify(self.verdict()[1], rules), "unassigned")
        self.assertEqual(matrix.classify("run: stdout differs: '0.3000000000000000' for '0.30000000000000004'", rules),
                         "float-text")

    def failing(self):
        """A run and a reference that end in the same runtime error."""
        diag = {"code": "SHK-R002", "message": "division by zero", "file": "a.shiki", "startByte": 4, "endByte": 9}
        self.use("wasm", "required_runtime_error")
        self.entry["item"]["diagnostic"] = "SHK-R002"
        self.ref = ran(exit=1, diagnostic=diag)
        self.raw["run"] = ran(exit=1, diagnostic=dict(diag))
        self.assertStatus("pass")
        return diag

    def test_runtime_error_compares_code_position_and_earlier_output(self):
        diag = self.failing()
        for key, value in [("code", "SHK-R001"), ("startByte", 0), ("message", "other")]:
            self.raw["run"]["diagnostic"] = {**diag, key: value}
            self.assertStatus("mismatch")
        self.raw["run"].update(diagnostic=dict(diag), stdoutSha256=NOTHING)
        self.assertStatus("mismatch", "stdout differs")

    def test_a_warning_beside_a_diagnostic_is_a_difference(self):
        self.failing()
        self.raw["run"].update(stderr="warning: x\n", stderrSha256=matrix.digest(b"warning: x\n"))
        self.assertStatus("mismatch", "stderr differs")

    def test_a_warning_beside_a_diagnostic_is_kept(self):
        with tempfile.TemporaryDirectory() as tmp, runner.Stage({"path": "examples/hello.shiki"}, tmp) as stage:
            line = json.dumps({"code": "SHK-R001", "message": "m", "span": {
                "file": str(stage.source), "startByte": 0, "endByte": 2}}).encode()
            row = runner.kept({"exit": 1, "ms": 0, "stdout": b"", "stderr": b"before\n" + line + b"\nafter\n"}, stage)
            self.assertEqual((row["stderr"], row["stderrBytes"]), ("before\nafter\n", 13))
            self.assertEqual(row["stderrSha256"], matrix.digest(b"before\nafter\n"))
            self.assertEqual((row["diagnostic"]["code"], row["diagnostic"]["file"]), ("SHK-R001", "hello.shiki"))

    def test_the_exit_status_is_exact(self):
        self.failing()
        for code in (134, 2, 0, -6):
            self.raw["run"]["exit"] = code
            self.assertStatus("mismatch", f"exit {code} for 1")

    def test_a_diagnostic_names_the_same_file(self):
        diag = self.failing()
        for name in (None, "", "b.shiki", "sub/a.shiki"):
            self.raw["run"]["diagnostic"] = {**diag, "file": name}
            self.assertStatus("mismatch", "diagnostic file differs")
        self.raw["run"]["diagnostic"] = {k: v for k, v in diag.items() if k != "file"}
        self.assertStatus("mismatch", "diagnostic file differs")

    def test_files_are_part_of_the_behaviour(self):
        self.ref["files"] = {"in.txt": OK, "out.txt": ARTIFACT}
        for files in ({"in.txt": OK}, {"in.txt": OK, "out.txt": NOTHING}, {**self.ref["files"], "more": OK}, {}, None):
            self.raw["run"]["files"] = files
            self.assertStatus("mismatch", "the files it left differ")
        self.raw["run"]["files"] = dict(self.ref["files"])
        self.assertStatus("pass")

    def test_files_are_observed(self):
        item = {"path": "examples/hello.shiki", "files": {"in.txt": "tests/wasm-matrix/data/lines.txt"}}
        with tempfile.TemporaryDirectory() as tmp, runner.Stage(item, tmp) as stage:
            before = stage.files()
            self.assertEqual(before, {"in.txt": matrix.digest((matrix.ROOT / item["files"]["in.txt"]).read_bytes())})
            (stage.dir / "data/sub").mkdir()
            (stage.dir / "data/sub/out.txt").write_bytes(b"ok\n")
            (stage.dir / "data/in.txt").write_bytes(b"")
            self.assertEqual(stage.files(), {"in.txt": NOTHING, "sub": "directory", "sub/out.txt": OK})

    def compile_error(self):
        diag = {"code": "SHK-T001", "message": "m", "file": "a.shiki", "startByte": 1, "endByte": 2}
        self.use("wasm", "expected_compile_error")
        self.entry["item"]["diagnostic"] = "SHK-T001"
        self.ref = ran(exit=1, diagnostic=diag, stage2={"exit": 1, "diagnostic": dict(diag)})
        self.raw = {"build": built("wasm", exit=1, diagnostic=dict(diag), route=None, published=False, sha256=None,
                                   publishedBytes=None, format=None, bundled=None)}
        self.assertStatus("pass")
        return diag

    def test_compile_error_leaves_nothing(self):
        diag = self.compile_error()
        # An empty file is a published file, whatever its digest is.
        for left in ({"sha256": ARTIFACT}, {"sha256": NOTHING, "publishedBytes": 0}, {"sha256": None}):
            self.compile_error()
            self.raw["build"].update(published=True, **left)
            self.assertStatus("mismatch", "was not reported")
        for change in ({"startByte": 0}, {"file": None}, {"code": "SHK-T002"}, {"message": "n"}):
            self.compile_error()
            self.raw["build"]["diagnostic"] = {**diag, **change}
            self.assertStatus("mismatch")
        self.compile_error()
        self.raw["build"]["exit"] = 134
        self.assertStatus("mismatch", "exit 134 for 1")

    def test_an_empty_output_is_published(self):
        """The runner looks for the file, not for its contents."""
        with tempfile.TemporaryDirectory() as tmp:
            cli = Path(tmp) / "shiki"
            for body, published in (('for a; do [ "$p" = -o ] && : > "$a"; p=$a; done', True), (":", False)):
                cli.write_text(f"#!/bin/sh\n{body}\nexit 1\n", encoding="utf-8")
                cli.chmod(0o755)
                with runner.Stage({"path": "examples/hello.shiki"}, tmp) as stage:
                    made, _ = runner.build(stage.item, "wasm", stage, cli)
                self.assertEqual((made["published"], made["publishedBytes"], made["format"]),
                                 (True, 0, "empty") if published else (False, None, None))

    def test_a_compile_error_of_stage0_is_not_one_of_stage2(self):
        self.compile_error()
        self.ref["stage2"] = {"exit": 0, "diagnostic": None}
        self.assertStatus("not_stage2", "Stage 2 accepts it")
        for own in (None, {"exit": 2, "diagnostic": None}, {"exit": None, "diagnostic": None}):
            self.ref["stage2"] = own
            self.assertStatus("env_error", "Stage 2 gave no answer")

    def intended(self):
        self.source = 'fn main() effects { Network } { Tcp.connect("a") }\n'
        self.use("wasm", "intentional_unsupported", unsupported=UNSUPPORTED)
        start = self.source.index("Tcp.connect")
        good = {"code": "SHK-B001", "message": "wasm does not support Tcp.connect", "file": "a.shiki",
                "startByte": start, "endByte": start + 11}
        self.raw = {"build": refused("wasm", good)}
        self.assertStatus("pass")
        return good

    def test_intended_refusal_needs_its_diagnostic_and_position(self):
        good = self.intended()
        for change, text in [({"endByte": good["startByte"]}, "position"), ({"startByte": 0, "endByte": 2}, "position"),
                             ({"message": "async state machine subset"}, "does not name"),
                             ({"message": "Tcp.connect_all"}, "does not name"),
                             ({"code": "SHK-I001"}, "SHK-I001 for SHK-B001"), ({"code": None}, "None for SHK-B001"),
                             # The code has to be the code. It is not enough that the text mentions it.
                             ({"code": "SHK-R011", "message": "SHK-B001 Tcp.connect"}, "SHK-R011 for SHK-B001")]:
            self.raw["build"]["diagnostic"] = {**good, **change}
            self.assertStatus("mismatch", text)
        self.raw["build"].update(diagnostic=good, exit=134)
        self.assertStatus("mismatch", "exit 134")

    def test_a_refusal_after_a_fallback_is_unmet(self):
        self.intended()
        events = self.raw["build"]["route"]["events"]
        for change in ({"events": [*events, {"event": "fallback", "to": "bundled_runner"}]},
                       {"actualRoute": "legacy_fallback"}, {"actualRoute": "legacy"}):
            self.intended()
            self.raw["build"]["route"].update(change)
            self.assertStatus("legacy_fallback", "given only after a fallback attempt")
        self.raw["build"].update(published=True, bundled=True)
        self.assertStatus("legacy_fallback", "the bundled interpreter was published")

    def test_a_refusal_needs_the_record_of_stage2(self):
        self.intended()
        self.raw["build"]["route"] = None
        self.assertStatus("env_error", "no route record")
        first = {"event": "stage2_rejected", "by": "stage2", "feature": "Tcp.connect"}
        for change, want in [({"stage2": "absent"}, "not_stage2"), ({"frontend": "stage0"}, "not_stage2"),
                             ({"command": "run"}, "env_error"), ({"target": "wasm-gc"}, "env_error"),
                             ({"actualRoute": "core"}, "mismatch"), ({"events": []}, "mismatch"),
                             ({"events": [{**first, "by": "host"}]}, "mismatch"),
                             ({"events": [{**first, "feature": "async state machine"}, first]}, "mismatch"),
                             ({"events": [first, OUTPUT]}, "mismatch")]:
            self.intended()
            self.raw["build"]["route"].update(change)
            self.assertStatus(want, "intended refusal")

    def test_an_effect_is_located_at_the_function_that_declares_it(self):
        source = "pub fn other() -> Int { 1 }\n\npub fn handle(r: Int) -> Int effects { FileSystem, Console } { r }\n"

        def at(word, operation="FileSystem"):
            start = source.index(word)
            return matrix.points_at_operation(operation, {"startByte": start, "endByte": start + len(word)}, source)
        self.assertTrue(at("handle"))
        self.assertTrue(at("FileSystem"))
        self.assertFalse(at("other"))
        self.assertFalse(at("Int"))
        self.assertFalse(at("handle", "Network"))
        self.assertFalse(at("handle", "Tcp.connect"))

    def test_gap_reports_the_first_rejection(self):
        self.raw = {"build": built(exit=1, published=False, route=route(
            actualRoute="unsupported", events=[{"event": "stage2_rejected", "feature": "Cell.new"}]))}
        self.assertEqual(self.verdict()[:2], ("gap", "Cell.new"))

    def test_execute_stops_a_process_group(self):
        with tempfile.TemporaryDirectory() as tmp:
            row = runner.execute(["sh", "-c", "sleep 30 & sleep 30"], cwd=tmp, limit=0.2)
            self.assertTrue(row["timeout"])
            self.assertLess(row["ms"], 10_000)
            missing = runner.execute(["/nonexistent"], cwd=tmp, limit=1)
            self.assertIsNone(missing["exit"])

    def test_a_finished_entry_is_reused_only_under_the_same_conditions(self):
        base = runner.conditions("cli", ["v26"])
        self.assertEqual(set(base["harness"]), {"scripts/wasm_matrix.py", "scripts/wasm_matrix_run.py"})
        self.assertEqual(base["flags"]["wasmtime"], runner.WASMTIME)
        key = runner.resume_key(base, "input")
        self.assertEqual(key, runner.resume_key(runner.conditions("cli", ["v26"]), "input"))
        self.assertNotEqual(key, runner.resume_key(base, "other"))
        for name, value in (("cli", "x"), ("tools", ["v27"]), ("flags", {}), ("limits", {}), ("host", "x"),
                            ("harness", {**base["harness"], "scripts/wasm_matrix_run.py": OK})):
            self.assertNotEqual(key, runner.resume_key({**base, name: value}, "input"))

    def test_policy_arguments(self):
        args = runner.wasi_grants({"files": {"root": "data", "allow": ["read"]}, "clock": True,
                                   "environment": ["SHIKI_MODE", "ABSENT"]}, Path("/tmp"))
        self.assertEqual(args[1:], ["--env=SHIKI_WASI_READ=3", "--env=SHIKI_VALUE_SHIKI_MODE=1matrix",
                                    "--env=SHIKI_VALUE_ABSENT=0", "--env=SHIKI_WASI_CLOCK=1"])

    def test_report_is_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            report = {"schemaVersion": 1, "environment": {"a": 1}, "classes": {}, "references": {"x": {"e": 1}},
                      "probes": [{"module": "std.x"}],
                      "results": [{"id": "x"}, {"id": "y"}]}
            runner.write_report(report, path)
            self.assertEqual(json.loads(path.read_text("utf-8")), report)


if __name__ == "__main__":
    unittest.main()
