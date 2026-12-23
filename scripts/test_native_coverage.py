#!/usr/bin/env python3
"""The coverage check must notice new refusals and mismatches, and must not
take a bundled interpreter for Native Core (#657)."""
import json
import stat
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

import native_coverage as nc

OUT = {"exit": 0, "stdout": "1\n", "stderr": ""}
CORE = {"exit": 0, "stderr": "", "frontend": "stage2", "actualRoute": "core"}
HELLO = "fn main() effects { Console } { println(1) }\n"

# Stands in for the CLI. The program's first comment selects what it does.
FAKE = """\
#!{python}
import json, os, sys
import time
source = open("example_main.shiki").read()
mode = source.split()[1]
stage0 = sys.argv[-2:] == ["--frontend", "stage0"]
def diagnostic(**fields):
    return json.dumps(dict(code="SHK-T001", message="m", **fields))
if sys.argv[1] == "check":
    if mode == "invalid" or mode == "narrow" and not stage0:
        print(diagnostic(), file=sys.stderr)
        sys.exit(1)
    sys.exit(0)
if sys.argv[1] == "run":
    if not stage0:
        sys.exit("the reference must name its frontend")
    if mode == "clock":
        print(time.time_ns())
        sys.exit(0)
    print(1)
    if mode == "fields":
        print(diagnostic(span=dict(file="a.shiki", startByte=1, endByte=2)), file=sys.stderr)
    sys.exit(0)
pipeline = sys.argv[sys.argv.index("--pipeline") + 1]
route = dict(frontend="stage2", actualRoute="core")
if mode == "gap" and pipeline == "core":
    route["actualRoute"] = "unsupported"
if mode == "gap" and pipeline == "auto":
    route["actualRoute"] = "legacy_fallback"
if mode == "bundled":
    route["actualRoute"] = "legacy_fallback"
if mode != "silent":
    open(os.environ["SHIKI_PIPELINE_TRACE"], "a").write(json.dumps(route) + "\\n")
if route["actualRoute"] == "unsupported":
    print(json.dumps(dict(code="SHK-B001", message="explicit core native build: unsupported Core U8")), file=sys.stderr)
    sys.exit(1)
exe = sys.argv[sys.argv.index("-o") + 1]
script = "echo " + ("2" if mode in ("wrong", "clock") else "1")
if mode == "noisy":
    script += "; echo leak >&2"
if mode == "slow":
    script += "; echo late >&2; exec sleep 60"
if mode == "fields":
    script += "; echo '" + diagnostic(span=dict(file="b.shiki", startByte=1, endByte=2)) + "' >&2"
with open(exe, "w") as f:
    f.write("#!/bin/sh\\n" + script + "\\n")
os.chmod(exe, 0o755)
"""


def example(source, name="page.md"):
    return nc.Example(f"{name}#{nc.digest(source)}", f"{name}:1", source, "run")


class Routes(unittest.TestCase):
    def test_core_passes(self):
        self.assertEqual(nc.judge(CORE, OUT, OUT), ("pass", ""))

    def test_fallback_is_never_a_pass(self):
        # The output is right in every case: only the route differs.
        for change in (
            {"actualRoute": "legacy_fallback"},
            {"actualRoute": "legacy"},
            {"actualRoute": None},
            {"frontend": "stage0"},
        ):
            with self.subTest(change):
                self.assertEqual(nc.judge({**CORE, **change}, OUT, OUT)[0], "rejected")

    def test_a_missing_trace_is_not_a_pass(self):
        self.assertEqual(nc.judge({"exit": 0, "stderr": ""}, OUT, OUT)[0], "rejected")

    def test_mismatches(self):
        def error(start, code="SHK-R007"):
            return json.dumps({"code": code, "message": "m", "span": {"startByte": start, "endByte": 9}})

        trap = {"exit": 1, "stdout": "", "stderr": error(3)}
        self.assertEqual(nc.judge(CORE, trap, trap)[0], "pass")
        for native, detail in (
            ({**trap, "exit": 0}, "exit code"),
            ({**trap, "stdout": "x"}, "stdout"),
            ({**trap, "stderr": error(4)}, "stderr"),
            ({**trap, "stderr": error(3, "SHK-R003")}, "stderr"),
            ({**OUT, "stdout": "x"}, "exit code, stdout, stderr"),
        ):
            self.assertEqual(nc.judge(CORE, trap, native), ("mismatch", detail))

    def test_stderr_is_compared_whole(self):
        def line(**fields):
            return {**OUT, "exit": 1, "stderr": json.dumps(fields) + "\n"}

        span = {"startByte": 1, "endByte": 2}
        for a, b in (
            (line(a=1), line(a=2)),
            (line(code="C", span={**span, "file": "a"}), line(code="C", span={**span, "file": "b"})),
            (line(code="C", severity="error"), line(code="C", severity="warning")),
            (line(code="C", suggestedFixes=[]), line(code="C", suggestedFixes=[1])),
            (line(code="C"), {**line(code="C"), "stderr": "plain\n"}),
            (OUT, {**OUT, "stderr": "\n"}),
            (OUT, {**OUT, "stdout": "1"}),
        ):
            with self.subTest(b):
                self.assertEqual(nc.judge(CORE, a, a)[0], "pass")
                self.assertEqual(nc.judge(CORE, a, b)[0], "mismatch")

    def test_bytes_that_are_not_utf8_stay_distinct(self):
        self.assertNotEqual(nc.text(b"\xff"), nc.text(b"\xfe"))
        self.assertNotEqual(nc.text(b"\xff"), nc.text("\ufffd".encode()))
        json.loads(json.dumps(nc.text(b"\xff")))

    def test_a_timeout_is_never_a_pass(self):
        late = {**OUT, "exit": "timeout"}
        for core, reference, native, detail in (
            (CORE, late, late, "interpreter, native"),
            (CORE, OUT, late, "native"),
            (CORE, late, OUT, "interpreter"),
            ({**CORE, "exit": "timeout"}, OUT, None, "build"),
        ):
            with self.subTest(detail):
                self.assertEqual(nc.judge(core, reference, native), ("timeout", detail))
        self.assertEqual(nc.judge_check(late, late), ("timeout", "stage0, stage2"))

    def test_check_only_needs_two_acceptances(self):
        bad = {"exit": 1, "stdout": "", "stderr": json.dumps({"code": "SHK-N001", "message": "m"})}
        self.assertEqual(nc.judge_check(OUT, OUT), ("check_only", ""))
        self.assertEqual(nc.judge_check(bad, bad), ("rejected", "both frontends: SHK-N001 m"))
        self.assertEqual(nc.judge_check(OUT, bad), ("mismatch", "check: SHK-N001 m"))
        self.assertEqual(nc.judge_check(bad, OUT), ("mismatch", "check: exit code, stdout, stderr"))
        self.assertEqual(nc.judge_check(OUT, {**OUT, "stderr": "w"}), ("mismatch", "check: stderr"))


@unittest.skipIf(sys.platform == "win32", "the fake compiler is a script")
class EndToEnd(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.cli = self.root / "shiki"
        self.cli.write_text(textwrap.dedent(FAKE).format(python=sys.executable))
        self.cli.chmod(self.cli.stat().st_mode | stat.S_IXUSR)

    def compare(self, mode, auto=False, kind="run"):
        e = example(f"// {mode}\n{HELLO}")
        e.kind = kind
        return nc.compare(e, self.cli, self.root / "work", auto)

    def test_outcomes(self):
        for mode, outcome in (("ok", "pass"), ("wrong", "mismatch"), ("gap", "rejected"),
                              ("bundled", "rejected"), ("silent", "rejected"),
                              # Two different runs of the interpreter excuse nothing.
                              ("clock", "mismatch"), ("noisy", "mismatch"), ("fields", "mismatch")):
            with self.subTest(mode):
                self.assertEqual(self.compare(mode)["outcome"], outcome)

    def test_checks(self):
        for mode, outcome in (("ok", "check_only"), ("invalid", "rejected"), ("narrow", "mismatch")):
            with self.subTest(mode):
                self.assertEqual(self.compare(mode, kind="check")["outcome"], outcome)

    def test_a_timeout_keeps_its_output(self):
        real = nc.execute

        def execute(args, cwd, env=None, timeout=nc.TIMEOUT):
            return real(args, cwd, env, 1 if str(args[0]).endswith("core.exe") else timeout)

        with mock.patch.object(nc, "execute", execute):
            r = self.compare("slow")
        self.assertEqual((r["outcome"], r["detail"]), ("timeout", "native"))
        self.assertEqual(r["native"], {"exit": "timeout", "stdout": "1\n", "stderr": "late\n"})

    def test_auto_route_is_recorded_beside_the_refusal(self):
        r = self.compare("gap", auto=True)
        self.assertEqual((r["outcome"], r["autoRoute"], r["auto"]["exit"]), ("rejected", "legacy_fallback", 0))
        self.assertEqual(r["detail"], "SHK-B001 unsupported Core U8")

    def test_main_fails_on_a_new_refusal(self):
        manifest, report = self.root / "manifest.json", self.root / "report.json"
        found = [example(f"// ok\n{HELLO}", "a.md"), example(f"// gap\n{HELLO}", "b.md")]
        argv = ["x", "--cli", str(self.cli), "--manifest", str(manifest), "--report", str(report)]
        with mock.patch.object(nc, "examples", lambda: found), mock.patch.object(sys, "argv", argv):
            manifest.write_text('{"examples": {}}')
            self.assertEqual(nc.main(), 1)
            data = json.loads(report.read_text())
            self.assertEqual(data["totals"], {"pass": 1, "unclassified": 1})
            entry = {"status": "assigned_issue", "issue": "#590", "reason": "r", "outcome": "rejected",
                     "diagnostic": "SHK-B001 unsupported Core U8"}
            manifest.write_text(json.dumps({"examples": {found[1].id: entry}}))
            self.assertEqual(nc.main(), 0)
            self.assertEqual(json.loads(report.read_text())["totals"], {"assigned_issue": 1, "pass": 1})


class Classification(unittest.TestCase):
    ENTRY = {"status": "assigned_issue", "issue": "#590", "reason": "network", "outcome": "rejected",
             "diagnostic": "d"}
    # What Native Core prints today for a map with enum keys.
    PINNED = {**ENTRY, "outcome": "mismatch", "diagnostic": "stdout",
              "native": {"exit": 0, "stdout": "Map{Red: 2, Green: 1}\n", "stderr": ""}}

    def problems(self, record, entries):
        return [p[0] for p in nc.classify([{"id": "a", "location": "a:1", **record}], {"examples": entries})]

    def test_changes_are_problems(self):
        bad = {"outcome": "rejected", "detail": "d"}
        self.assertEqual(self.problems(bad, {}), ["rejected"])
        self.assertEqual(self.problems({"outcome": "mismatch", "detail": "stdout"}, {}), ["mismatch"])
        self.assertEqual(self.problems(bad, {"a": self.ENTRY}), [])
        self.assertEqual(self.problems({**bad, "detail": "other"}, {"a": self.ENTRY}), ["changed"])
        self.assertEqual(self.problems({"outcome": "pass", "detail": ""}, {"a": self.ENTRY}), ["promoted"])
        self.assertEqual(self.problems({"outcome": "pass", "detail": ""}, {"b": self.ENTRY}), ["stale"])

    def test_an_allowed_mismatch_is_one_exact_output(self):
        def problems(outcome="mismatch", detail="stdout", **native):
            record = {"outcome": outcome, "detail": detail, "native": {**self.PINNED["native"], **native}}
            return self.problems(record, {"a": self.PINNED})

        self.assertEqual(problems(), [])
        for wrong in ("", "Map{Red: 2, Green: 1, Red: 3}\n", "Map{Red: 2}\n", "Map{Green: 1, Red: 2}\n\n"):
            with self.subTest(wrong):
                self.assertEqual(problems(stdout=wrong), ["changed"])
        self.assertEqual(problems(stderr="x"), ["changed"])
        self.assertEqual(problems("timeout", "native", exit="timeout"), ["changed"] * 3)
        gone = {"outcome": "rejected", "detail": "stdout", "native": None}
        self.assertEqual(self.problems(gone, {"a": self.PINNED}), ["changed"] * 2)

    def test_the_manifest_pins_every_wrong_output(self):
        entries = nc.load_manifest(nc.MANIFEST)["examples"]
        loose = [k for k, e in entries.items() if e["outcome"] != "rejected" and not e.get("native")]
        self.assertEqual(loose, [])
        # conformance/map-set-from.shiki now matches the interpreter and was promoted out of the manifest.
        enum_keys = [e for k, e in entries.items() if k.startswith("conformance/map-set-from.shiki#")]
        self.assertEqual(enum_keys, [])

    def test_records_are_complete_and_unique(self):
        chosen = [example(HELLO, "a.md"), example(HELLO, "b.md")]
        a, b = ({"id": e.id} for e in chosen)
        nc.require_complete([a, b], chosen)
        for records in ([a], [a, a], [a, b, b]):
            with self.assertRaises(ValueError):
                nc.require_complete(records, chosen)

    def test_entries_need_an_owner_and_a_diagnostic(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "m.json"
            for change in ({"status": "pass"}, {"issue": None}, {"reason": ""}, {"diagnostic": ""},
                           {"outcome": None}, {"outcome": "mismatch"}, {"outcome": "timeout"},
                           {"outcome": "mismatch", "native": {"exit": 0, "stdout": ""}},
                           {"native": self.PINNED["native"]}):
                path.write_text(json.dumps({"examples": {"a": {**self.ENTRY, **change}}}))
                with self.assertRaises(ValueError):
                    nc.load_manifest(path)


class Extraction(unittest.TestCase):
    PAGE = """\
```shiki title="geometry/src/lib.shiki"
pub fn area() -> Int { 2 }
```

- item

  ````shiki
  module tools
  // ``` inside
  ````

```sh
shiki run
```

```shiki
@test fn works() { assert true }
@test async fn waits() effects { Async, Clock } { await Task.sleep(1) }
```
"""

    def test_fences_and_modules(self):
        found = nc.page_examples(self.PAGE, "p.md")
        self.assertEqual([(e.location, e.kind) for e in found], [("p.md:1", "check"), ("p.md:7", "check"), ("p.md:16", "tests")])
        self.assertEqual(sorted(found[2].modules), ["geometry", "tools"])
        self.assertIn("async fn main() effects { Async, Clock } {\n  let _ = works()\n  let _ = await waits()\n}", found[2].source)

    def test_an_unclosed_fence_is_an_error(self):
        with self.assertRaises(ValueError):
            list(nc.fences("```shiki\nfn main() {}\n"))

    def test_the_repository(self):
        found = nc.examples()
        self.assertEqual(len({e.id for e in found}), len(found))
        text = sum(
            len(list(nc.fences(p.read_text(encoding="utf-8"))))
            for folder in nc.PAGES for p in (nc.DOCS / folder).iterdir() if p.suffix in (".md", ".mdx")
        )
        self.assertEqual(len(found), text + len(list((nc.ROOT / "tests/conformance").glob("*.shiki"))))


if __name__ == "__main__":
    unittest.main()
