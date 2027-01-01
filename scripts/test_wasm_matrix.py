"""Self-tests of the Wasm target matrix (#636). They need no compiler.

    python3 -B scripts/test_wasm_matrix.py
"""

import collections
import contextlib
import copy
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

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
DIRECT = {"command": "build", "target": "wasm-gc", "requestedPipeline": "auto", "reason": None, "feature": None,
          "line": None, "column": None, "actualRoute": "core", "frontend": "stage2", "stage2": "embedded",
          "events": [OUTPUT]}
# ADR 0363. Written out again, so that a change of the list in wasm_matrix.py has to be made twice.
ALLOWED = {
    ("wasm", "Ai.embed", "impossible", "0337"), ("wasm", "Http.send", "impossible", "0337"),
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
    ("wasm-gc", "Cli.args", "out_of_scope", "0457"),
    ("wasip2:http", "FileSystem", "impossible", "0337"),
}


def route(**changes):
    return {**copy.deepcopy(DIRECT), **changes}


def built(target="wasm-gc", **changes):
    """The complete evidence of a direct artifact."""
    events, entry_point = [dict(OUTPUT)], matrix.ENTRY_POINTS.get(target)
    if target in matrix.WORLDS:
        events.insert(0, {"event": "adapter_attached", "by": "stage2", "adapter": "wasi_snapshot_preview1",
                          "world": matrix.WORLDS[target]})
    return {"exit": 0, "ms": 1, "diagnostic": None, **matrix.stream("stderr", b""),
            "route": route(target=target.split(":")[0], events=events), "bundled": False, "published": True,
            "publishedBytes": 9, "sha256": ARTIFACT, "format": matrix.FORMATS.get(target), "entryPoint": entry_point,
            **changes}


def refused(target, diag, feature="Tcp.connect", **changes):
    """The complete evidence of Stage 2 refusing an operation."""
    span = {k: diag.get(k) for k in ("file", "startByte", "endByte")}
    events = [{"event": "stage2_rejected", "by": "stage2", "feature": feature, "code": diag["code"], "span": span,
               "phase": "generate", "line": 1, "column": 1}]
    return built(target, exit=1, diagnostic=diag, published=False, publishedBytes=None, sha256=None, format=None,
                 entryPoint=None, bundled=None,
                 route=route(target=target.split(":")[0], actualRoute="unsupported", events=events,
                             feature=feature, line=1, column=1), **changes)


def bundled(**changes):
    """The complete evidence of the bundled interpreter, published after Stage 2 refused the program."""
    rejected = {"event": "stage2_rejected", "by": "stage2", "code": "SHK-B001", "phase": "generate", "feature": "Cell.new"}
    events = [rejected, {"event": "handoff", "by": "stage2", "from": "stage2", "to": "host"},
              {"event": "fallback", "by": "host", "to": "bundled_runner", "permittedBy": "auto"},
              {**OUTPUT, "artifact": "bundled_runner", "by": "host"}]
    return built("wasm", bundled=True, **changes, route=route(
        target="wasm", actualRoute="legacy_fallback", reason="core_unsupported", feature="Cell.new", events=events))


def ran(**changes):
    return {"exit": 0, "ms": 1, "diagnostic": None, **matrix.stream("stdout", b"ok\n"), **matrix.stream("stderr", b""),
            "files": {}, **changes}


class Repository(unittest.TestCase):
    """The committed manifest classifies the special kinds of input accurately."""

    @classmethod
    def setUpClass(cls):
        cls.manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
        cls.inputs = {matrix.input_id(i): i for i in cls.manifest["inputs"]}
        cls.std = {r["module"]: r for r in cls.manifest["std"]}

    def test_the_manifest_is_complete(self):
        self.assertEqual(matrix.check_manifest(self.manifest), [])

    def test_wasi_policy_keys_track_the_cli(self):
        source = (matrix.ROOT / "crates/shiki-cli/src/backend/wasi_policy.rs").read_text("utf-8")
        grants = source.split("struct Grants {", 1)[1].split("}", 1)[0]
        fields = set(re.findall(r"^\s+(\w+):", grants, re.M))
        aliases = set(re.findall(r'alias = "(\w+)"', grants))
        self.assertEqual(matrix.WASI_GRANTS, fields | aliases)

    def test_wave_one_required_pass_commitments(self):
        ids = matrix.load(matrix.ROOT / matrix.REQUIRED_PASS)
        for path in ("examples/audio/main.shiki", "tests/apps/02_calc.shiki"):
            self.assertTrue({path + "@wasm", path + "@wasip2:cli"} <= set(ids))
        rows = [{**e, "status": "pass"} for e in matrix.entries(self.manifest)]
        self.assertEqual(matrix.check_required_pass({"results": rows}, ids), [])

    def test_check_compares_to_the_selected_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            baseline = Path(tmp) / "old.json"
            baseline.write_text(json.dumps({"results": [{"id": "removed@wasm", "status": "pass"}]}))
            with contextlib.redirect_stderr(io.StringIO()) as err, contextlib.redirect_stdout(io.StringIO()):
                code = matrix.main(["check", "--report", "--no-regressions", "--baseline", str(baseline)])
            self.assertEqual(code, 1)
            self.assertIn("baseline passing entry missing: removed@wasm", err.getvalue())

    def test_every_standard_module_has_one_class(self):
        self.assertEqual(len(self.std), 125)
        count = {c: sum(r["class"] == c for r in self.std.values()) for c in matrix.STD_CLASSES}
        self.assertEqual(count, {"public": 113, "internal": 10, "proof_only": 2})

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
        self.write(item["path"], "async fn main() effects { Async, Network } { let _ = await Tcp.connect(\"127.0.0.1:80\") }\n")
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
        self.write(probe["path"], 'import std.url\n\nfn main() effects { Console } { println(url.parse("a")); let _ = Tcp.connect("127.0.0.1:80") }\n')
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
                                           "standaloneContainsObject": True,
                                           "standaloneBridgeSha256": matrix.digest(b"bridge"),
                                           "programObjectSha256": matrix.digest(b"object"),
                                           "standaloneExecutableSha256": matrix.digest(b"executable")}},
                "classes": {}, "results": rows, "references": refs,
                "probes": [{"module": "std.url", "input": "tests/probe.shiki", "operation": "parse", "calls": 1, "exit": 0,
                            "refused": None, "function": "std::url::parse", "file": "tests/std/url.shiki", "startByte": 23,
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
        self.assertProblem("run stdout does not have its digest", self.problems(report))
        # The text changed, and the size and digest of the right answer were left as they were.
        for part in ("results", "references"):
            report = self.report()
            row = report["results"][0]["run"] if part == "results" else report["references"]["examples/a.shiki"]
            row["stdout"] = "wrong\n"
            self.assertProblem("stdout has 6 bytes, not 3", self.problems(report))
        for change in ({"stdoutTruncated": None}, {"stdoutBytes": None}, {"stdout": None}, {"stdoutSha256": None},
                       {"stdoutTruncated": 0}):
            report = self.report()
            report["results"][0]["run"].update(change)
            self.assertProblem(f"run.{next(iter(change))} is", self.problems(report))
            self.assertIn("needs its text", matrix.stream_problem("stdout", ran(**change)))
        report = self.report()
        report["results"][0]["build"]["diagnostic"] = {
            "code": "SHK-B001", "message": "m", "file": "a.shiki", "startByte": 0, "endByte": 2, "text": "xx"}
        self.assertProblem("does not quote its source", self.problems(report))

    def test_every_field_of_a_record_is_needed(self):
        """Whatever a record lacks, it is not taken for equal to another record that lacks it."""
        def fields(value, path=()):
            for key in value if isinstance(value, dict) else range(len(value)) if isinstance(value, list) else ():
                yield (*path, key)
                yield from fields(value[key], (*path, key))
        whole = self.report()
        last = next(i for i, r in enumerate(whole["results"]) if r["target"] == "wasip2:cli")
        for base in (("results", 0), ("results", last), ("references", "examples/a.shiki"), ("probes", 0)):
            top = whole[base[0]][base[1]]
            for path in fields(top):
                for value in ("gone", None, [], "x", True, -1):
                    report = self.report()
                    spot = report[base[0]][base[1]]
                    for key in path[:-1]:
                        spot = spot[key]
                    if type(spot[path[-1]]) is type(value) and spot[path[-1]] == value:
                        continue
                    if value == "gone":
                        del spot[path[-1]]
                    else:
                        spot[path[-1]] = value
                    if base[0] == "probes" and path == ("exit",):
                        continue  # A probe may end with an error after its operation.
                    if path[-1] in ("reason", "feature", "line", "column") and "route" in path and value != "gone":
                        continue  # For the reader only, while the program was generated.
                    self.assertTrue(self.problems(report), (base, path, value))

    def unmet(self, report, made, status, reason, kind):
        """Put an unmet build with its class into a report, under examples/a.shiki@wasm."""
        row = next(r for r in report["results"] if r["id"] == "examples/a.shiki@wasm")
        row.update(build=made, run=None, comparison=None, status=status, reason=reason, **{"class": kind})
        report["classes"] = {kind: {"title": "T", "owner": "#653", "reproduction": "examples/a.shiki"}}
        return row

    def test_a_fallback_is_checked_like_any_other_build(self):
        def problems(**change):
            report = self.report()
            self.unmet(report, bundled(), "legacy_fallback", "Cell.new", "state")["build"].update(change)
            return self.problems(report)
        self.assertEqual(problems(), [])
        for size in (-1, 0, None, 8):
            self.assertProblem("build", problems(publishedBytes=size))
            self.assertProblem("the evidence says invalid_artifact", problems(publishedBytes=size))
        self.assertProblem("the route record says bundled_runner, and bundled is False", problems(bundled=False))
        self.assertProblem("published nothing, but has", problems(published=False))
        self.assertProblem("a file was published without a route record", problems(route=None))
        self.assertProblem("sha256 is not a SHA-256 digest", problems(sha256="ab"))

    def test_an_output_and_a_published_file_go_together(self):
        """In every category, before anything is concluded from the build."""
        diag = {"code": "SHK-T001", "message": "m", "file": "a.shiki", "startByte": 0, "endByte": 2, "text": "fn"}
        nothing = dict(exit=1, diagnostic=diag, published=False, publishedBytes=None, sha256=None, format=None,
                       entryPoint=None, bundled=None)
        for kind in ("required_ok", "required_runtime_error", "expected_compile_error", "intentional_unsupported"):
            entry = {"category": kind, "target": "wasm", "input": "examples/a.shiki", "item": {
                "category": kind, "diagnostic": "SHK-T001"}, "unsupported": UNSUPPORTED}
            ref = ran(exit=1, diagnostic=diag, stage2={"exit": 1, "diagnostic": diag, "executableSha256": OK})
            forged = built("wasm", **nothing)
            forged["route"]["events"][0]["bytes"] = 23_192
            absent = built("wasm")
            absent["route"]["events"].clear()
            twice = built("wasm")
            twice["route"]["events"].append(dict(OUTPUT))
            for made in (forged, absent, twice, built("wasm", publishedBytes=-1), built("wasm", publishedBytes=8),
                         built("wasm", publishedBytes=None), {**bundled(), "publishedBytes": -1},
                         {**forged, "publishedBytes": 23_192}):
                status, reason, _ = matrix.evaluate(entry, {"build": made, "run": None}, ref, MAIN)
                self.assertEqual(status, "invalid_artifact", (kind, reason))
                self.assertTrue(list(matrix.record_problems("build", made, matrix.BUILD)))

    def test_a_compile_error_with_an_output_is_not_a_pass(self):
        """The counterexample of the review: `published` is false, and the trace holds an output."""
        self.write("tests/compile-fail/c.shiki", "fn main() { x }\n")
        self.manifest["inputs"].append({"path": "tests/compile-fail/c.shiki", "category": "expected_compile_error",
                                        "mode": "command", "diagnostic": "SHK-N001"})
        diag = {"code": "SHK-N001", "message": "m", "file": "c.shiki", "startByte": 12, "endByte": 13, "text": "x"}
        nothing = matrix.stream("stdout", b"")
        for forge in (False, True):
            report = self.report()
            sha = report["environment"]["stage2"]["standaloneExecutableSha256"]
            for row in report["results"][-3:]:
                row.update(run=None, comparison={"diagnostic": True, "exit": True, "published": True},
                           build=built(row["target"], exit=1, diagnostic=diag, published=False, sha256=None,
                                       publishedBytes=None, format=None, bundled=None, entryPoint=None))
                if not forge:
                    row["build"]["route"] = None
            report["references"]["tests/compile-fail/c.shiki"].update(
                exit=1, diagnostic=diag, **nothing, stage2=ran(exit=1, diagnostic=diag, executableSha256=sha, **nothing))
            if forge:
                for target in matrix.COMMAND_TARGETS:
                    self.assertProblem(f"tests/compile-fail/c.shiki@{target}: build: nothing was published",
                                       self.problems(report))
                    self.assertProblem(f"tests/compile-fail/c.shiki@{target}: recorded as pass", self.problems(report))
            else:
                self.assertEqual(self.problems(report), [])

    def test_each_event_has_its_own_fields(self):
        samples = {e["event"]: e for e in [*bundled()["route"]["events"], *built("wasip2:cli")["route"]["events"]]}
        site = {"span": {"file": "a.shiki", "startByte": 0, "endByte": 2}, "line": 1, "column": 1}
        why = {"code": "SHK-B001", "feature": "x"}
        samples.update(host_rejected={"event": "host_rejected", "by": "host", "phase": "bundle", **why, **site},
                       validator_rejected={"event": "validator_rejected", "by": "host", **why},
                       large_function={"event": "large_function", "by": "host", **why, **site},
                       provider_linked={"event": "provider_linked", "by": "stage2"})
        self.assertEqual(set(samples), set(matrix.EVENTS))

        def bad(event):
            return list(matrix.event_problems("e", event))
        for kind, event in samples.items():
            self.assertEqual(bad(event), [], kind)
            self.assertTrue(bad({**event, "extra": 1}), kind)
            for key in event.keys() - {"event"}:
                self.assertTrue(bad({k: v for k, v in event.items() if k != key}), (kind, key))
                for value in (None, 7.5, True, "", [], {}, -1, 0):
                    self.assertTrue(bad({**event, key: value}), (kind, key, value))
        for event in (None, [], "output", {}, {"event": None}, {"event": ["output"]}, {"event": "outputs"}):
            self.assertTrue(bad(event), event)
        rejected = samples["stage2_rejected"]
        self.assertEqual(bad({**rejected, **site}), [])
        self.assertEqual(bad({**rejected, **dict.fromkeys(site)}), [])
        for change in ({"span": {**site["span"], "startByte": -1}}, {"span": {**site["span"], "endByte": -1}},
                       {"span": {"file": "a.shiki"}}, {"line": 0}, {"line": None}, {"code": "B001"}, {"by": "host"}):
            self.assertTrue(bad({**rejected, **site, **change}), change)
        # And through a report, for a build that is unmet anyway.
        for change in ({"to": 7}, {"permittedBy": None}, {"bytes": 9}, {"by": "stage2"}):
            report = self.report()
            row = self.unmet(report, bundled(), "legacy_fallback", "Cell.new", "state")
            row["build"]["route"]["events"][2].update(change)
            self.assertProblem("build.route.events[2] (fallback)", self.problems(report))

    def test_a_route_record_agrees_with_its_events(self):
        for change, text in [({"actualRoute": "core"}, "is core, with 1 fallback events"),
                             ({"actualRoute": "unsupported"}, "with 1 fallback events"),
                             ({"actualRoute": "other"}, "actualRoute is 'other'"), ({"stage2": "x"}, "stage2 is 'x'"),
                             ({"feature": "Cell"}, "its first rejection says 'Cell.new'"), ({"line": 3}, "line is 3"),
                             ({"target": "wasm-gc"}, "the route record is of build --target wasm-gc")]:
            report = self.report()
            row = self.unmet(report, bundled(), "legacy_fallback", "Cell.new", "state")
            row["build"]["route"].update(change)
            self.assertProblem(text, self.problems(report))
        report = self.report()
        report["results"][0]["build"]["route"]["actualRoute"] = "unsupported"
        self.assertProblem("is unsupported, with the output ['direct']", self.problems(report))
        for final in ("unsupported", "core"):
            made = built("wasm")["route"]
            made["actualRoute"], made["events"][0]["artifact"] = final, "bundled_runner"
            self.assertIn(f"r is {final}, with the output ['bundled_runner']", list(matrix.route_problems("r", made)))

    def test_positions_are_not_negative(self):
        for start, end in ((-2, -1), (-1, 2), (3, 2), (None, 2), (True, 2)):
            report = self.report()
            report["results"][0]["run"]["diagnostic"] = {
                "code": "SHK-R001", "message": "m", "file": "a.shiki", "startByte": start, "endByte": end, "text": "x"}
            self.assertProblem("run.diagnostic", self.problems(report))
        # Counted from the end, these offsets are those of the call.
        source = 'fn main() { Tcp.connect("a") }\n'
        start = source.index("Tcp.connect")
        for shift, ok in ((0, True), (-len(source), False)):
            at = {"startByte": start + shift, "endByte": start + 11 + shift}
            self.assertEqual(matrix.points_at_operation("Tcp.connect", at, source), ok)

    def test_a_failure_class_is_a_name(self):
        for kind in (7, 7.5, True, [], ["x"], {"x": 1}, 0):
            report = self.report()
            self.unmet(report, bundled(), "legacy_fallback", "Cell.new", "state")["class"] = kind
            self.assertProblem(f"examples/a.shiki@wasm: the row.class is {kind!r}", self.problems(report))
            report = self.report()
            report["results"][0]["class"] = kind
            self.assertProblem(f"examples/a.shiki@wasm-gc: the row.class is {kind!r}", self.problems(report))
        for info in (None, 7, [], {}, {"title": "T", "owner": 7, "reproduction": "examples/a.shiki"}):
            report = self.report()
            self.unmet(report, bundled(), "legacy_fallback", "Cell.new", "state")
            report["classes"]["state"] = info
            self.assertProblem("class state:", self.problems(report))
        for rows in ([7], [None], [[]], [{}], [{"id": 7}]):
            self.assertProblem("without an id", self.problems({**self.report(), "results": rows}))

    def test_a_report_can_be_given_by_its_path(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()) as said:
            path = Path(tmp) / "report.json"
            path.write_text(json.dumps({"results": [{"id": 7}]}), encoding="utf-8")
            self.assertEqual(matrix.main(["check", "--report", str(path)]), 1)
        self.assertIn("1 measurements without an id", said.getvalue())

    def test_nothing_published_has_no_properties(self):
        for change, text in [({"published": False}, "published nothing, but has"),
                             ({"format": None}, "published a file without format"),
                             ({"bundled": None}, "published a file without bundled"),
                             ({"route": {}}, "route lacks actualRoute"),
                             ({"ms": -1}, "build.ms is -1"), ({"format": "elf"}, "build.format is 'elf'"),
                             ({"entryPoint": "x"}, "build.entryPoint is 'x'"), ({"extra": 1}, "unknown field extra")]:
            report = self.report()
            report["results"][0]["build"].update(change)
            self.assertProblem(text, self.problems(report))
        report = self.report()
        report["results"][0]["build"]["route"]["events"].append({"event": "fallbackx"})
        self.assertProblem("is an unknown event", self.problems(report))
        report = self.report()
        report["results"][0]["build"]["diagnostic"] = {"code": "SHK-B001", "message": "m", "file": None,
                                                       "startByte": None, "endByte": None, "text": None}
        self.assertProblem("beside an artifact", self.problems(report))

    def test_truncated_text_is_a_prefix_of_the_kept_length(self):
        whole = ("雪" * matrix.STREAM_LIMIT + "x").encode()
        good = matrix.stream("stdout", whole)
        self.assertEqual((len(good["stdout"]), good["stdoutBytes"], good["stdoutTruncated"]),
                         (matrix.STREAM_LIMIT, 3 * matrix.STREAM_LIMIT + 1, True))
        self.assertIsNone(matrix.stream_problem("stdout", good))
        self.assertFalse(matrix.stream("stdout", whole[:-1])["stdoutTruncated"])
        for change, text in [({"stdout": "雪"}, "truncated at 1 characters"),
                             ({"stdout": good["stdout"] + "x"}, "truncated at 601 characters"),
                             ({"stdoutBytes": len(whole) - 1}, "yet the whole has"),
                             ({"stdoutBytes": 3}, "yet the whole has"), ({"stdoutTruncated": False}, "bytes, not")]:
            self.assertIn(text, matrix.stream_problem("stdout", {**good, **change}))
            report = self.report()
            report["results"][0]["run"].update({**good, **change})
            self.assertProblem(text, self.problems(report))
        # Claiming that a short output was cut does not excuse its size.
        report = self.report()
        report["results"][0]["run"].update(stdout="wrong\n", stdoutTruncated=True)
        self.assertProblem("run stdout is truncated at 6 characters", self.problems(report))

    def test_a_published_artifact_has_a_size(self):
        """Both sizes gone, or both the same nonsense, are not two sizes that agree."""
        for size in (None, 0, -9, True, "9", 9.0):
            report = self.report()
            made = report["results"][0]["build"]
            made["publishedBytes"] = made["route"]["events"][-1]["bytes"] = size
            self.assertProblem("sizes are positive numbers", self.problems(report))
        report = self.report()
        made = report["results"][0]["build"]
        del made["publishedBytes"], made["route"]["events"][-1]["bytes"]
        self.assertProblem("recorded as pass (None), the evidence says invalid_artifact", self.problems(report))

    def test_a_refusal_in_a_report_names_the_program(self):
        start = MAIN.index("println")
        self.write("examples/a.shiki", MAIN.replace("println", "Tcp.connect"))
        self.manifest["inputs"][0]["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        good = {"code": "SHK-B001", "message": "wasm does not support Tcp.connect", "file": "a.shiki",
                "startByte": start, "endByte": start + 11, "text": "Tcp.connect"}
        for name in ("a.shiki", None, "", "b.shiki", "std/net.shiki"):
            report = self.report()
            row = next(r for r in report["results"] if r["id"] == "examples/a.shiki@wasm")
            row.update(build=refused("wasm", {**good, "file": name}), run=None, comparison={"diagnostic": True})
            if name == "a.shiki":
                self.assertEqual(self.problems(report), [])
            else:
                self.assertProblem("examples/a.shiki@wasm: recorded as pass", self.problems(report))

    def test_compile_errors_are_checked_by_the_standalone_stage2(self):
        self.write("tests/compile-fail/c.shiki", "fn main() { x }\n")
        self.manifest["inputs"].append({"path": "tests/compile-fail/c.shiki", "category": "expected_compile_error",
                                        "mode": "command", "diagnostic": "SHK-N001"})
        diag = {"code": "SHK-N001", "message": "m", "file": "c.shiki", "startByte": 12, "endByte": 13, "text": "x"}
        nothing = matrix.stream("stdout", b"")

        def report(**own):
            made = self.report()
            sha = made["environment"]["stage2"]["standaloneExecutableSha256"]
            for row in made["results"][-3:]:
                row.update(run=None, comparison={"diagnostic": True, "exit": True, "published": True},
                           build=built(row["target"], exit=1, diagnostic=diag, route=None, published=False, sha256=None,
                                       publishedBytes=None, format=None, bundled=None, entryPoint=None))
            made["references"]["tests/compile-fail/c.shiki"].update(
                exit=1, diagnostic=diag, **nothing,
                stage2=ran(exit=1, diagnostic=diag, executableSha256=sha, **nothing) | own)
            return self.problems(made)
        self.assertEqual(report(), [])
        self.assertProblem("not checked by the recorded standalone Stage 2", report(executableSha256=OK))
        self.assertProblem("no answer of the standalone Stage 2", report(executableSha256=None))
        self.assertProblem("Stage 2 accepts it", report(exit=0, diagnostic=None))
        self.assertProblem("Stage 2 says SHK-T001", report(diagnostic={**diag, "code": "SHK-T001"}))
        self.assertProblem("Stage 2 gave no answer", report(exit=134))
        self.assertProblem("Stage 2 gave no answer", report(timeout=True))
        self.assertProblem("stage2 stdout has 0 bytes, not 9", report(stdoutBytes=9))

    def test_references_match_the_recorded_output(self):
        self.write("tests/conformance/b.stdout", "ok\n")
        self.assertEqual(self.problems(self.report()), [])
        self.write("tests/conformance/b.stdout", "other\n")
        self.assertProblem("tests/conformance/b.shiki: the reference differs", self.problems(self.report()))

    def test_digests_are_whole(self):
        for where, key in (("run", "stdoutSha256"), ("build", "sha256"), ("run", "stderrSha256")):
            for bad in ("ab", "g" * 64, OK.upper(), OK + "0"):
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
        for change, text in [({"calls": 0}, "never ran parse"), ({"calls": None}, "a probe.calls is None"),
                             ({"operation": "other"}, "of another probe"), ({"inputSha256": OK}, "changed after"),
                             ({"calls": True}, "a probe.calls is True"), ({"module": "std.x"}, "std.url: 0 records"),
                             # The function has to be that of the library, by its name, file and position.
                             ({"function": "@::main"}, "is not parse of the module"),
                             ({"function": "std::url::parser"}, "is not parse of the module"),
                             ({"file": "tests/probe.shiki"}, "is not parse of the module"),
                             ({"file": None}, "is not parse of the module"),
                             ({"startByte": 0}, "is not parse of the module"),
                             ({"startByte": None}, "is not parse of the module"),
                             # An offset from the end of the library would find the same function.
                             ({"startByte": 23 - (self.root / "crates/shiki-syntax/std/url.shiki").stat().st_size},
                              "is not parse of the module"),
                             ({"startByte": 10_000}, "is not parse of the module"),
                             ({"startByte": True}, "a probe.startByte is True"),
                             ({"exit": 1}, "the profiled program ended with 1"),
                             ({"exit": None}, "the profiled program ended with None"),
                             ({"error": "no profile"}, "the probe failed"),
                             # Profiled or refused, never both.
                             ({"refused": "Url.parse"}, "cannot also be 1 profiled calls of std::url::parse")]:
            report = self.report()
            report["probes"][0].update(change)
            self.assertProblem(text, self.problems(report))

    def test_a_probe_named_like_its_module_does_not_stand_for_it(self):
        """tests/wasm-matrix/std/order.shiki ends in std/order.shiki, and its own main ran."""
        order = ("module std.order\n\npub enum Reverse[T] { Reverse(T) }\n\nimpl[T] Reverse[T] {\n  // value\n"
                 "  pub fn value(self: Self) -> T { self.0 }\n}\n\npub enum Other { Other }\n\nimpl Other {\n"
                 "  pub fn value(self: Self) -> Int { 1 }\n}\n")
        self.write("crates/shiki-syntax/std/order.shiki", order)
        main = "import std.order\n\nfn main() effects { Console } { println(order.Reverse(1).value()) }\n"
        self.write("tests/m/std/order.shiki", main)
        want = {"module": "std.order", "class": "public", "input": "tests/m/std/order.shiki", "operation": "Reverse"}
        item = {"path": "tests/m/std/order.shiki", "category": "required_ok", "mode": "command"}
        self.manifest["std"].append(want)
        self.manifest["inputs"].append(item)
        self.assertEqual(self.check(), [])
        beside, value = "tests/m/std/std/order.shiki", order.index("fn value") + 3

        def shows(*found):
            return matrix.is_module_function(want, item, *found, self.root)
        self.assertTrue(shows("value", beside, value))
        for found in (("@::main", item["path"], main.index("main")), ("value", item["path"], value),
                      ("@::main", beside, value), ("@::main", beside, main.index("main")), ("value", beside, 0),
                      ("value", "std/order.shiki", value), ("value", beside, order.rindex("value")),
                      ("value", beside, order.index("value")), ("value", beside, value - len(order))):
            self.assertFalse(shows(*found), found)
        report = self.report()
        report["probes"].append({"module": "std.order", "input": item["path"], "operation": "Reverse", "calls": 2,
                                 "exit": 0, "refused": None,
                                 "function": "@::main", "file": item["path"], "startByte": main.index("main"),
                                 "inputSha256": matrix.input_digest(item, self.root)})
        self.assertProblem("std.order: @::main in tests/m/std/order.shiki is not Reverse", self.problems(report))
        report["probes"][-1].update(function="value", file=beside, startByte=value)
        self.assertEqual(self.problems(report), [])
        # A real file of the program at that place could be what ran.
        self.write(beside, order)
        self.assertFalse(shows("value", beside, value))

    def test_a_refused_host_operation_shows_its_module(self):
        item = {"path": "tests/probe.shiki", "stdin": "a\n"}
        want = {"module": "std.cli", "operation": "read_line"}
        self.write("crates/shiki-syntax/std/cli.shiki", "module std.cli\n\npub fn args() { Cli.args() }\n\n"
                   "pub fn read_line() { Cli.read_line() }\n")

        good = {"refused": "Cli.read_line", "calls": 1, "exit": 1, "function": None, "file": None, "startByte": None}

        def problem(**change):
            return matrix.probe_problem(want, item, {**good, **change}, self.root)
        self.assertIsNone(problem())
        for host in ("Cli", "Cli.read", "read_line", "Cli.read_line_all", "cli.read_line", "", "Cli.args"):
            self.assertIn("does not show", problem(refused=host), host)
        for code in (0, None, False, "1"):
            self.assertIn("cannot end with", problem(exit=code))
        for change in ({"function": "std::cli::read_line"}, {"file": "tests/std/cli.shiki"}, {"startByte": 1},
                       {"calls": 2}, {"calls": 0}):
            self.assertIn("cannot also be", problem(**change))
        # The counterexample of the review.
        self.assertIsNotNone(problem(refused="Cli", exit=0))
        self.assertIn("does not show", matrix.probe_problem(want, {"path": item["path"]}, good, self.root))
        self.write("tests/probe.shiki", "fn main() { Cli.read_line() }\n")
        self.assertIn("does not show", problem())

    def test_unusable_references_are_listed(self):
        report = self.report()
        report["references"] = {
            "examples/a.shiki": {"exit": 1, "diagnostic": {"code": "SHK-R011", "message": "no", "file": "a.shiki",
                                                           "startByte": 0, "endByte": 1}},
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
                             ({"standaloneBridgeSha256": None}, "lacks standaloneBridgeSha256"),
                             ({"standaloneContainsObject": False}, "was not shown to contain the same object"),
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
        self.entry = {"category": category, "target": target, "input": "examples/a.shiki", "item": {"category": category}, "unsupported": None, **more}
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
            ("wasm-gc", {"publishedBytes": 0, "format": "empty"}, "sizes are positive numbers"),
            ("wasm", {"publishedBytes": 8}, "8 bytes, the route record says [9]"),
            ("wasip2:cli", {"entryPoint": "wasi:http/incoming-handler"}, "the file exports"),
            ("wasm", {"entryPoint": "wasi:cli/run"}, "the file exports"),
            ("wasip2:http", {"entryPoint": None}, "the file exports None")]:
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
        self.raw["build"]["route"]["events"].insert(0, dict(built("wasip2:cli")["route"]["events"][0]))
        self.assertStatus("invalid_artifact", "world is ['command']")
        for change in ({"by": "host"}, {"adapter": "other"}):
            self.use("wasip2:cli")
            self.raw["build"]["route"]["events"][0].update(change)
            self.assertStatus("invalid_artifact", "an unknown adapter")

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
        self.ref = ran(exit=1, diagnostic=diag, stage2={"exit": 1, "diagnostic": dict(diag), "executableSha256": OK})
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
        self.ref["stage2"] = {"exit": 0, "diagnostic": None, "executableSha256": OK}
        self.assertStatus("not_stage2", "Stage 2 accepts it")
        for own in ({"exit": 2, "diagnostic": None}, {"exit": None, "diagnostic": None}):
            self.ref["stage2"] = {**own, "executableSha256": OK}
            self.assertStatus("env_error", "Stage 2 gave no answer")
        self.ref["stage2"] = None
        self.assertStatus("env_error", "no answer of the standalone Stage 2")

    def test_a_diagnostic_handed_over_to_stage0_is_not_one_of_stage2(self):
        """`shiki check` prints the better message of Stage 0. The standalone Stage 2 says something else."""
        diag = self.compile_error()
        for change in ({"code": "SHK-N001"}, {"message": "expected String"}, {"startByte": 0}, {"file": None}):
            self.ref["stage2"]["diagnostic"] = {**diag, **change}
            self.assertStatus("not_stage2", "and Stage 0 reported SHK-T001")

    def test_the_standalone_stage2_has_no_parent(self):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "stage2"
            exe.write_text('#!/bin/sh\necho "$1 $3 $4"\nenv | grep -E "HANDOFF|PIPELINE"\nexit 0\n', encoding="utf-8")
            exe.chmod(0o755)
            with mock.patch.dict(os.environ, {"SHIKI_STAGE2_HANDOFF": "/tmp/marker", "SHIKI_PIPELINE_TRACE": "t"}), \
                    runner.Stage({"path": "examples/hello.shiki"}, tmp) as stage:
                self.assertEqual(runner.standalone_check(exe, stage)["stdout"], b"check --format json\n")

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
                             ({"file": None}, "the position is in None"), ({"file": "b.shiki"}, "in b.shiki"),
                             ({"code": "SHK-I001"}, "SHK-I001 for SHK-B001"), ({"code": None}, "None for SHK-B001"),
                             # The code has to be the code. It is not enough that the text mentions it.
                             ({"code": "SHK-R011", "message": "SHK-B001 Tcp.connect"}, "SHK-R011 for SHK-B001")]:
            self.raw["build"] = refused("wasm", {**good, **change})
            self.assertStatus("mismatch", text)
        # The diagnostic that was printed and the one in the route record are the same event.
        for change in ({"startByte": good["startByte"] + 4}, {"endByte": good["endByte"] - 1}):
            self.intended()
            self.raw["build"]["diagnostic"].update(change)
            self.assertStatus("mismatch", "the diagnostic is not that of the route record")
        for change in ({"feature": "Tcp.exchange"}, {"feature": None}):
            self.intended()
            self.raw["build"]["route"].update(change)
            self.assertStatus("mismatch", "the diagnostic is not that of the route record")
        self.intended()
        self.raw["build"]["route"]["events"][0]["code"] = "SHK-R011"
        self.assertStatus("mismatch", "the diagnostic is not that of the route record")
        self.intended()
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
        self.raw["build"] = bundled()
        self.assertStatus("legacy_fallback", "the bundled interpreter was published")

    def test_a_refusal_needs_the_record_of_stage2(self):
        self.intended()
        self.raw["build"]["route"] = None
        self.assertStatus("env_error", "no route record")
        self.intended()
        first = self.raw["build"]["route"]["events"][0]
        for change, want in [({"stage2": "absent"}, "not_stage2"), ({"frontend": "stage0"}, "not_stage2"),
                             ({"command": "run"}, "env_error"), ({"target": "wasm-gc"}, "env_error"),
                             ({"actualRoute": "core"}, "mismatch"), ({"events": []}, "mismatch"),
                             ({"events": [{**first, "by": "host"}]}, "mismatch"),
                             ({"events": [{**first, "event": "host_rejected"}]}, "mismatch"),
                             ({"events": [{**first, "feature": "async state machine"}, first]}, "mismatch"),
                             ({"events": [first, OUTPUT]}, "invalid_artifact")]:
            self.intended()
            self.raw["build"]["route"].update(change)
            self.assertStatus(want, "nothing was published, but" if want == "invalid_artifact" else "intended refusal")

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
        self.raw = {"build": built(exit=1, published=False, publishedBytes=None, route=route(
            actualRoute="unsupported", events=[{"event": "stage2_rejected", "feature": "Cell.new"}]))}
        self.assertEqual(self.verdict()[:2], ("gap", "Cell.new"))

    def test_execute_stops_a_process_group(self):
        with tempfile.TemporaryDirectory() as tmp:
            row = runner.execute(["sh", "-c", "sleep 30 & sleep 30"], cwd=tmp, limit=0.2)
            self.assertTrue(row["timeout"])
            self.assertLess(row["ms"], 10_000)
            missing = runner.execute(["/nonexistent"], cwd=tmp, limit=1)
            self.assertIsNone(missing["exit"])

    def test_wasmgc_clock_and_entropy_grants_are_independent(self):
        for grants, flags in [
            ({}, ["allow", "deny"]),
            ({"random": False}, ["deny", "deny"]),
            ({"clock": True}, ["allow", "deny"]),
            ({"random": True}, ["deny", "allow"]),
            ({"clock": True, "random": True}, ["allow", "allow"]),
        ]:
            item = {"path": "tests/wasm-matrix/capability/random.shiki", "grants": grants}
            with self.subTest(grants=grants), tempfile.TemporaryDirectory() as tmp, runner.Stage(item, tmp) as stage:
                with mock.patch.object(runner, "execute", return_value={
                        "exit": 0, "ms": 1, "stdout": b"", "stderr": b""}) as execute:
                    runner.run_wasmgc(item, stage, stage.dir / "out.wasm")
                    self.assertEqual(execute.call_args.args[0][-2:], flags)

    def test_wasmgc_entropy_denials_get_the_cli_policy_hint(self):
        item = {"path": "tests/wasm-matrix/capability/random.shiki"}
        for op in ("Random.bytes", "Uuid.v4"):
            with tempfile.TemporaryDirectory() as tmp, runner.Stage(item, tmp) as stage:
                message = "permission denied: " + op
                (stage.dir / "trap.json").write_text(json.dumps([[0, 0, 0, 5, "SHK-R011", message]]))
                with mock.patch.object(runner, "execute", return_value={
                        "exit": 1, "ms": 1, "stdout": b"before\n", "stderr": b""}):
                    row = runner.run_wasmgc(item, stage, stage.dir / "out.wasm")
                self.assertEqual(row["diagnostic"]["message"], message + "; grant it with --policy FILE")
                self.assertEqual(row["stdout"], "before\n")

    @unittest.skipUnless(shutil.which("node"), "needs node")
    def test_node_runner_finishes_partial_writes(self):
        """A full pipe takes a part of the bytes or none of them. Neither may lose output."""
        script = """
const sent = { 1: [], 2: [] };
let calls = 0;
const fs = { writeSync(fd, data, off, length) {
  if (!Buffer.isBuffer(data)) throw new Error("a string write cannot be resumed at a byte offset");
  if (++calls % 3 === 0) throw Object.assign(new Error("try again"), { code: "EAGAIN" });
  const n = Math.min(length, 7);  // 7 splits the characters of the text
  sent[fd].push(Buffer.from(data.subarray(off, off + n)));
  return n;
} };
""" + runner.WRITE_ALL + r"""
const text = "a\u00e9\u5f0f\u{1f600}\n".repeat(50);
writeAll(1, text); writeAll(2, "err"); writeAll(1, "");
let fatal = null;
fs.writeSync = () => { throw Object.assign(new Error("closed"), { code: "EPIPE" }); };
try { writeAll(1, "x"); } catch (e) { fatal = e.code; }
console.log(JSON.stringify([Buffer.concat(sent[1]).toString() === text, Buffer.concat(sent[2]).toString(), fatal]));
"""
        p = subprocess.run(["node", "-e", script], capture_output=True, text=True, timeout=60)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(json.loads(p.stdout), [True, "err", "EPIPE"])

    @unittest.skipUnless(shutil.which("node"), "needs node")
    def test_node_runner_delivers_all_output_through_a_nonblocking_pipe(self):
        """The real runner, with a host that only prints, against a small pipe and a slow reader."""
        text = "0123456789abcde\n" * 20000
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "run.mjs").write_text(runner.NODE_RUNNER % (runner.NODE_STACK, runner.WRITE_ALL), encoding="utf-8")
            (tmp / "host.mjs").write_text(
                'export async function run(_, o) { o.stdout("0123456789abcde\\n".repeat(20000)); return { ok: true }; }\n',
                encoding="utf-8")
            (tmp / "out.wasm").write_bytes(b"")
            read, write = os.pipe()
            os.set_blocking(write, False)
            with open(read, "rb") as pipe:
                p = subprocess.Popen(["node", tmp / "run.mjs", tmp / "host.mjs", tmp / "out.wasm", tmp / "report",
                                      "", ""], stdout=write, stderr=subprocess.PIPE)
                os.close(write)
                time.sleep(0.5)  # Let the pipe fill up first.
                out = pipe.read()
                _, err = p.communicate(timeout=60)
        self.assertEqual((p.returncode, err), (0, b""))
        self.assertEqual(out, text.encode())
        self.assertNotRegex(runner.NODE_RUNNER, r"writeSync\([12],")

    def test_wasmtime_stack_matches_cli(self):
        host = (matrix.ROOT / "crates/shiki-cli/src/compiler_host.rs").read_text("utf-8")
        body = host.split("pub fn wasm_stack_args()", 1)[1].split("}", 1)[0]
        flags = re.findall(r'"([^"]+)"', body)
        self.assertEqual(runner.WASMTIME, ["-C", "cache=n", *flags])
        self.assertEqual(runner.WASMTIME_SERVE, [a for a in runner.WASMTIME if not a.startswith("--env=")])
        self.assertIn("--env=SHIKI_WASM_STACK=268435456", flags)

    def test_a_finished_entry_is_reused_only_under_the_same_conditions(self):
        base = runner.conditions("cli", {"standaloneExecutableSha256": "x"}, ["v26"])
        self.assertEqual(set(base["harness"]), {"scripts/wasm_matrix.py", "scripts/wasm_matrix_run.py"})
        self.assertEqual(base["flags"]["wasmtime"], runner.WASMTIME)
        key = runner.resume_key(base, "input")
        self.assertEqual(key, runner.resume_key({**base}, "input"))
        self.assertNotEqual(key, runner.resume_key(base, "other"))
        for name, value in (("cli", "x"), ("stage2", {}), ("tools", ["v27"]), ("flags", {}), ("limits", {}), ("host", "x"),
                            ("harness", {**base["harness"], "scripts/wasm_matrix_run.py": OK})):
            self.assertNotEqual(key, runner.resume_key({**base, name: value}, "input"))

    def test_component_only_policy_snapshot(self):
        grants = {"https_hosts": ["api.example.org"], "stream_limit": 67108864, "idle_timeout_ms": 30000,
                  "max_connections": 4, "receive_limit": 4096}
        item = {"path": "examples/hello.shiki", "grants": grants}
        for target in ("wasip2:cli", "wasip2:http", "wasm"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as tmp, runner.Stage(item, tmp) as stage:
                with mock.patch.object(runner, "execute", return_value={
                        "exit": 1, "ms": 1, "stdout": b"", "stderr": b""}) as execute:
                    runner.build(item, target, stage, "shiki")
                    argv = execute.call_args.args[0]
                    if target == "wasm":
                        self.assertNotIn("--policy", argv)
                        artifact = stage.dir / "out.wasm"
                        artifact.write_bytes(b"\0asm\x01\0\0\0")
                        for key, value in grants.items():
                            result = runner.run_wasi({"grants": {key: value}}, stage, artifact)
                            self.assertIn("requires --target wasip2", result["error"])
                        execute.assert_called_once()
                    else:
                        self.assertEqual(matrix.load(argv[argv.index("--policy") + 1]), grants)

    def test_preview1_web_client_refuses_the_send_operation(self):
        self.source = 'let c = await Http.connect("example.org:80")?\nawait web.send(c, req)'
        self.use("wasm", "intentional_unsupported", unsupported=dict(UNSUPPORTED, operation="Http.send"))
        start = self.source.index("await web.send")
        diag = {"code": "SHK-B001", "message": "unsupported WASI network operation Http.send (requires --target wasip2)",
                "file": "a.shiki", "startByte": start, "endByte": len(self.source)}
        for change, status in [({}, "pass"), ({"message": "unsupported Http.connect"}, "mismatch"),
                               ({"startByte": 8, "endByte": start - 2}, "mismatch")]:
            observed = {**diag, **change}
            self.raw = {"build": refused("wasm", observed, feature=observed["message"])}
            self.assertStatus(status)

    def test_typed_cli_refusal_requires_the_authored_parse_call(self):
        self.source = "import std.cli as cli\nasync fn main() { let a: Args = await cli.parse()? }"
        rule = {"operation": "Cli.args", "expected_diagnostic": "SHK-B001"}
        self.use("wasm-gc", "intentional_unsupported", unsupported=rule)
        start = self.source.index("cli.parse()")
        diag = {"file": "a.shiki", "startByte": start, "endByte": start + len("cli.parse()"),
                "code": "SHK-B001", "message": "std.cli.parse requires Cli.args, unavailable on wasm-gc"}
        for change, expected in [({}, "pass"), ({"startByte": 0}, "mismatch"),
                                 ({"message": "unknown value 'std.cli.parse'"}, "mismatch")]:
            made = refused("wasm-gc", {**diag, **change}, feature=diag["message"])
            self.raw = {"build": made}
            self.assertStatus(expected)

    def test_policy_arguments(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            (base / "data").mkdir()
            args, env = runner.wasi_grants({
                "files": {"root": "data", "allow": ["modify", "read"], "temp": "./cache//./tmp/"},
                "file_limit": 64 << 20, "timeout_ms": 600000, "system": ["platform"],
                "environment": ["SHIKI_MODE", "SHIKI_ABSENT", "SHIKI_MODE"], "clock": True, "random": True,
            }, base)
            self.assertEqual(args, [
                "--env=SHIKI_WASI_UNIFIED=1", "--env=SHIKI_WASI_TEMP=cache/tmp",
                "--env=SHIKI_WASI_FILE_LIMIT=67108864", "--env=SHIKI_WASI_TIMEOUT=600000",
                "--env=SHIKI_WASI_PLATFORM=1", f"--dir={base / 'data'}::/read", "--env=SHIKI_WASI_READ=3",
                f"--dir={base / 'data'}::/modify", "--env=SHIKI_WASI_MODIFY=4",
                "--env=SHIKI_VALUE_SHIKI_ABSENT=0", "--env=SHIKI_VALUE_SHIKI_MODE",
                "--env=SHIKI_WASI_CLOCK=1", "--env=SHIKI_WASI_RANDOM=1"])
            self.assertEqual(env, {"SHIKI_VALUE_SHIKI_MODE": "1matrix"})
            self.assertEqual(runner.wasi_grants({"write_root": "data"}, base),
                             ([f"--dir={base / 'data'}::/modify", "--env=SHIKI_WASI_MODIFY=3"], {}))

    def test_wasi_invalid_grants(self):
        files = {"root": ".", "allow": ["read"]}
        for grants in ({"system": ["cwd"]}, {"system": ["platform"] * 2}, {"timeout_ms": 600001},
                       {"file_limit": 0}, {"file_limit": (64 << 20) + 1}, {"timeout_ms": True},
                       {"files": files, "read_root": "."}, {"files": {**files, "allow": ["read"] * 2}},
                       {"env": ["a=b"]}, {"env": [], "environment": []}, {"modify_root": ""},
                       *({"files": {**files, "temp": t}} for t in ("", "/abs", "../a", "a:b", "a\\b"))):
            with self.subTest(grants=grants), self.assertRaises(ValueError):
                runner.wasi_grants(grants, Path.cwd())

    def test_wasi_environment_markers(self):
        with mock.patch.dict(runner.VISIBLE, {"X": "é" * 32769, "Y": "\udcff", "Z": ""}):
            self.assertEqual(runner.wasi_grants({"env": ["X", "Y", "Z"]}, Path.cwd()),
                             (["--env=SHIKI_VALUE_X=2", "--env=SHIKI_VALUE_Y=3", "--env=SHIKI_VALUE_Z"],
                              {"SHIKI_VALUE_Z": "1"}))

    def test_wasi_component_permissions(self):
        grants = {"network": [], "udp": [{"bind": "127.0.0.1:0", "peers": ["127.0.0.1:80"]}],
                  "dns": ["example.org"], "http": ["example.org:80"], "system": ["platform"],
                  "timeout_ms": 25, "file_limit": 100}
        with tempfile.TemporaryDirectory() as tmp, runner.Stage(
                {"path": "main.shiki", "grants": {**grants, "processes": []}}, tmp) as stage:
            self.assertEqual(matrix.load(stage.wasi_policy), grants)
            artifact = stage.dir / "out.wasm"
            artifact.write_bytes(b"wasi:sockets/ip-name-lookup wasi:http/outgoing-handler")
            self.assertEqual(runner.wasi_interfaces(artifact, grants),
                             ["-S", "http", "-S", "inherit-network", "-S", "allow-ip-name-lookup"])
            self.assertEqual(runner.wasi_interfaces(artifact, {}), ["-S", "http"])
            artifact.write_bytes(b"no imports")
            self.assertEqual(runner.wasi_interfaces(artifact, grants), [])

    def test_wasi_command_forwards_snapshot_without_putting_values_on_argv(self):
        item = {"path": "main.shiki", "grants": {"environment": ["SHIKI_MODE"], "network": ["127.0.0.1:80"]}}
        with tempfile.TemporaryDirectory() as tmp, runner.Stage(item, tmp) as stage:
            artifact = stage.dir / "out.wasm"
            with mock.patch.object(runner, "execute", return_value={
                    "exit": 0, "ms": 1, "stdout": b"", "stderr": b""}) as execute:
                artifact.write_bytes(b"\0asm\x01\0\0\0")
                self.assertIn("requires --target wasip2", runner.run_wasi(item, stage, artifact)["error"])
                execute.assert_not_called()
                artifact.write_bytes(b"\0asm\x0d\0\x01\0wasi:sockets/tcp")
                runner.run_wasi(item, stage, artifact)
                argv = execute.call_args.args[0]
                self.assertIn("inherit-network", argv)
                self.assertIn("--env=SHIKI_VALUE_SHIKI_MODE", argv)
                self.assertNotIn("--env=SHIKI_VALUE_SHIKI_MODE=1matrix", argv)
                self.assertEqual(execute.call_args.kwargs["env"], {"SHIKI_VALUE_SHIKI_MODE": "1matrix"})

    def test_required_pass(self):
        row = {"id": "x@wasm", "category": "required_ok", "status": "pass"}
        report = {"results": [row]}
        self.assertEqual(matrix.check_required_pass(report, ["x@wasm"]), [])
        for bad in ([], {}, [None], ["missing"], ["x@wasm"] * 2):
            self.assertTrue(matrix.check_required_pass(report, bad))
        row["category"] = "intentional_unsupported"
        self.assertTrue(matrix.check_required_pass(report, ["x@wasm"]))
        row.update(category="required_runtime_error", status="gap")
        self.assertIn("gap", matrix.check_required_pass(report, ["x@wasm"])[0])

    def test_report_is_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            report = {"schemaVersion": 1, "environment": {"a": 1}, "classes": {}, "references": {"x": {"e": 1}},
                      "probes": [{"module": "std.x"}],
                      "results": [{"id": "x"}, {"id": "y"}]}
            runner.write_report(report, path)
            self.assertEqual(json.loads(path.read_text("utf-8")), report)


class Phase15NoFallbackAndAntiShrinkage(unittest.TestCase):
    """ADR 0373 (#653): denominator floor and zero automatic fallback checks."""

    @classmethod
    def setUpClass(cls):
        cls.manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
        cls.pin = matrix.load(matrix.ROOT / matrix.REQUIRED_PIN)
        # The corpus can grow past the ADR minimums. Exercise single-entry
        # shrinkage at the current pinned counts, including new fixtures.
        cls.pinned_floors = collections.defaultdict(collections.Counter)
        for entry_id, entry in cls.pin["entries"].items():
            target = entry_id.rsplit("@", 1)[1]
            cls.pinned_floors[target][entry["category"]] += 1

    def test_committed_manifest_meets_denominator_floors(self):
        self.assertEqual(matrix.check_denominators(self.manifest), [])
        self.assertEqual(matrix.build_required_pin(self.manifest), self.pin)

    def test_denominator_shrinkage_is_detected(self):
        shrunk = copy.deepcopy(self.manifest)
        # Drop one required_ok command input.
        idx = next(i for i, item in enumerate(shrunk["inputs"])
                   if item["category"] == "required_ok" and item["mode"] == "command" and not item.get("unsupported"))
        shrunk["inputs"].pop(idx)
        problems = matrix.check_denominators(shrunk, floors=self.pinned_floors)
        for target in ("wasm-gc", "wasm", "wasip2:cli"):
            self.assertTrue(
                any(f"denominator shrinkage on {target}: required_ok" in p for p in problems),
                problems,
            )

    def test_reclassifying_required_input_to_unsupported_shrinks_denominator(self):
        shrunk = copy.deepcopy(self.manifest)
        item = next(i for i in shrunk["inputs"]
                    if i["category"] == "required_ok" and i["mode"] == "command" and not i.get("unsupported"))
        item["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        problems = matrix.check_denominators(shrunk, floors=self.pinned_floors)
        self.assertTrue(
            any("denominator shrinkage on wasm: required_ok" in p for p in problems),
            problems,
        )

    def test_runtime_error_denominator_shrinkage_is_detected(self):
        shrunk = copy.deepcopy(self.manifest)
        idx = next(i for i, item in enumerate(shrunk["inputs"])
                   if item["category"] == "required_runtime_error" and item["mode"] == "command"
                   and not item.get("unsupported"))
        shrunk["inputs"].pop(idx)
        problems = matrix.check_denominators(shrunk, floors=self.pinned_floors)
        self.assertTrue(
            any("denominator shrinkage on wasm: required_runtime_error" in p for p in problems),
            problems,
        )

    def test_allowed_unsupported_missing_adr_file_is_detected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "specification").mkdir()
            problems = matrix.check_denominators(self.manifest, root=root)
            self.assertTrue(any("references missing ADR" in p for p in problems), problems)

    def test_check_no_fallback_rejects_any_legacy_fallback_or_bundle(self):
        clean_report = {
            "results": [
                {"id": "a@wasm", "target": "wasm", "category": "required_ok", "build": built("wasm")},
                {"id": "b@wasip2:cli", "target": "wasip2:cli", "category": "required_ok", "build": built("wasip2:cli")},
            ]
        }
        self.assertEqual(matrix.check_no_fallback(clean_report), [])

        for bad_build in (
            bundled(),
            built("wasm", bundled=True),
            built("wasm", route=route(target="wasm", actualRoute="legacy_fallback",
                                      events=[{"event": "fallback", "by": "host", "to": "bundled_runner", "permittedBy": "auto"}])),
        ):
            bad_report = {
                "results": [
                    {"id": "a@wasm", "target": "wasm", "category": "required_ok", "build": bad_build}
                ]
            }
            problems = matrix.check_no_fallback(bad_report)
            self.assertTrue(
                any("automatic fallback detected on wasm (required_ok)" in p for p in problems),
                problems,
            )

    def test_reclassification_swap_keeps_count_but_is_caught_by_pin(self):
        """Reclassifying one required entry while adding another keeps aggregate totals flat,
        yet the pinned required-entry table MUST detect the swap (B5)."""
        swapped = copy.deepcopy(self.manifest)
        target_item = next(i for i in swapped["inputs"]
                           if i["category"] == "required_ok" and i["mode"] == "command" and not i.get("unsupported"))
        target_item["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        # Add a synthetic replacement input to keep the aggregate wasm required_ok count >= floor.
        swapped["inputs"].append({
            "path": "examples/synthetic_replacement.shiki",
            "category": "required_ok",
            "mode": "command",
        })
        problems = matrix.check_denominators(swapped)
        self.assertTrue(
            any("pinned required entry reclassified:" in p and target_item["path"] in p for p in problems),
            problems,
        )

    def test_grant_and_form_changes_on_pinned_entries_are_detected(self):
        """Weakening grants or changing mode on a pinned required entry MUST fail (B5)."""
        altered = copy.deepcopy(self.manifest)
        granted = next(i for i in altered["inputs"]
                       if i["category"] == "required_ok" and i.get("grants") and not i.get("unsupported"))
        granted["grants"] = {}
        problems = matrix.check_denominators(altered)
        self.assertTrue(
            any("pinned required entry grants changed:" in p and granted["path"] in p for p in problems),
            problems,
        )

        morphed = copy.deepcopy(self.manifest)
        cmd_item = next(i for i in morphed["inputs"]
                        if i["category"] == "required_ok" and i["mode"] == "command" and not i.get("unsupported"))
        cmd_item["mode"] = "http"
        problems = matrix.check_denominators(morphed)
        self.assertTrue(
            any("pinned required entry removed:" in p and cmd_item["path"] in p for p in problems),
            problems,
        )

    def test_mismatched_unsupported_claim_is_detected(self):
        """Claiming an unsupported operation not referenced in the input or its imports MUST fail (B5)."""
        fake = copy.deepcopy(self.manifest)
        plain = next(i for i in fake["inputs"]
                     if i["path"] == "examples/hello.shiki")
        plain["unsupported"] = {"wasm": dict(UNSUPPORTED)}
        problems = matrix.check_manifest(fake)
        self.assertTrue(
            any("examples/hello.shiki" in p and "not referenced by the input or its imports" in p for p in problems),
            problems,
        )

    def test_shard_parsing_slicing_and_combine_validation(self):
        self.assertEqual(matrix.parse_shard("2/4"), (2, 4))
        for bad in ("0/4", "5/4", "1/0", "abc", ""):
            with self.assertRaises(ValueError):
                matrix.parse_shard(bad)
        items = list(range(10))
        combined = [x for k in range(1, 5) for x in matrix.shard_slice(items, (k, 4))]
        self.assertEqual(sorted(combined), items)
        # Missing shard is caught by combine_shards.
        _, problems = matrix.combine_shards(self.manifest, [
            {"shard": {"index": 1, "total": 2}, "environment": {}, "probes": [], "references": {}, "results": []}
        ])
        self.assertTrue(any("missing shards [2] of 2" in p for p in problems), problems)

    def test_wasm_matrix_gate_detects_regressions_and_allows_improvements(self):
        import wasm_matrix_gate as gate
        baseline = {
            "results": [
                {"id": "a@wasm", "status": "pass", "reason": None},
                {"id": "b@wasm", "status": "gap", "reason": "unsupported Core Foo"},
            ]
        }
        # Same pass set + an improvement passes.
        improved = {
            "results": [
                {"id": "a@wasm", "status": "pass", "reason": None},
                {"id": "b@wasm", "status": "pass", "reason": None},
            ]
        }
        self.assertEqual(gate.check_regressions(improved, baseline), [])

        # Regressing a baseline-passing entry is caught.
        regressed = {
            "results": [
                {"id": "a@wasm", "status": "gap", "reason": "broken"},
                {"id": "b@wasm", "status": "pass", "reason": None},
            ]
        }
        problems = gate.check_regressions(regressed, baseline)
        self.assertTrue(any("regression: a@wasm" in p for p in problems), problems)

        # Dropping a baseline-passing entry is caught.
        dropped = {"results": [{"id": "b@wasm", "status": "pass", "reason": None}]}
        problems = gate.check_regressions(dropped, baseline)
        self.assertTrue(any("baseline passing entry missing: a@wasm" in p for p in problems), problems)

    def test_wasm_matrix_gate_shard_environment_kernel_tolerance_and_strict_toolchains(self):
        import wasm_matrix_gate as gate

        base_env = {
            "baseSha": "a" * 40,
            "mergedSha": "a" * 40,
            "measuredSha": "a" * 40,
            "compilerTree": {"compiler": "b" * 40, "crates": "c" * 40},
            "cliSha256": "1" * 64,
            "harnessSha256": matrix.harness_digests(),
            "stage2": {"mode": "embedded", "programObjectSha256": "2" * 64},
            "node": "v24.11.0",
            "wasmtime": "wasmtime 52.0.0 (78604e5c0 2026-12-21)",
            "z3": "Z3 version 4.15.4 - 64 bit",
            "flags": {"build": ["--pipeline", "auto"]},
            "limitsSeconds": {"build": 180, "run": 60},
            "platform": "Linux 6.11.0-1018-azure x86_64",
        }
        # Different VM kernel patch on same OS + arch must normalize identically.
        other_kernel = {**base_env, "platform": "Linux 6.14.0-1017-azure x86_64"}
        self.assertEqual(gate.diff_shard_environments(base_env, other_kernel), [])

        # Different OS or architecture must still fail naming `platform`.
        other_arch = {**base_env, "platform": "Linux 6.14.0-1017-azure aarch64"}
        self.assertEqual(gate.diff_shard_environments(base_env, other_arch), ["platform"])
        other_os = {**base_env, "platform": "Darwin 24.3.0 x86_64"}
        self.assertEqual(gate.diff_shard_environments(base_env, other_os), ["platform"])

        # End-to-end combine on a tiny 2-shard manifest: kernel patch difference passes cleanly.
        baseline_report = matrix.load(matrix.ROOT / matrix.REPORT)
        all_entries = list(matrix.entries(self.manifest))
        all_probes = [w for w in self.manifest["std"] if w["class"] == "public"]
        results_by_id = {r["id"]: r for r in baseline_report["results"]}
        probes_by_mod = {p["module"]: p for p in baseline_report["probes"]}

        def make_shard(idx, total, env):
            sliced_entries = matrix.shard_slice(all_entries, (idx, total))
            sliced_probes = matrix.shard_slice(all_probes, (idx, total))
            ref_ids = {matrix.input_id(e["item"]) for e in sliced_entries}
            return {
                "schemaVersion": 1,
                "shard": {"index": idx, "total": total},
                "environment": env,
                "classes": baseline_report["classes"],
                "probes": [probes_by_mod[w["module"]] for w in sliced_probes],
                "references": {k: baseline_report["references"][k] for k in sorted(ref_ids)},
                "results": [results_by_id[e["id"]] for e in sliced_entries],
            }

        shard1_env = dict(baseline_report["environment"], platform="Linux 6.11.0-1018-azure x86_64")
        shard2_env = dict(baseline_report["environment"], platform="Linux 6.14.0-1017-azure x86_64")
        combined, problems = gate.combine_shards(
            self.manifest,
            [make_shard(1, 2, shard1_env), make_shard(2, 2, shard2_env)],
        )
        self.assertIsNotNone(combined)
        self.assertEqual(problems, [])

        # Real toolchain mismatches (wasmtime, node, cliSha256) must fail and name the differing field.
        for field, bad_val in (
            ("wasmtime", "wasmtime 51.0.0 (deadbeef 2026-01-01)"),
            ("node", "v22.0.0"),
            ("cliSha256", "0" * 64),
        ):
            bad_env = {**shard1_env, field: bad_val}
            _, bad_problems = gate.combine_shards(
                self.manifest,
                [make_shard(1, 2, shard1_env), make_shard(2, 2, bad_env)],
            )
            self.assertTrue(
                any(
                    "shard 2/2 environment differs from shard 1" in p and field in p
                    for p in bad_problems
                ),
                f"expected mismatch naming {field!r}, got: {bad_problems}",
            )


if __name__ == "__main__":
    unittest.main()
