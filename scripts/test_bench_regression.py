"""Self-tests of the integrated benchmarks: every defect has to be caught and named (#620, ADR 0369).

The first classes need no compiler: a fake one writes the trace, the counters and the times that a
defect would leave. `Live` repeats the defects with a real one, in about two minutes:

    SHIKI_BENCH_REGRESSION_CLI=target/release/shiki python3 -B scripts/test_bench_regression.py Live
"""
import argparse
import contextlib
import copy
import http.server
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

import bench_policy as policy
import bench_regression as bench
import native_measure

LIVE = os.environ.get("SHIKI_BENCH_REGRESSION_CLI")
COUNTS = dict(
    alloc_count=1000, free_count=1000, retain_count=500, release_count=1500, malloc_count=10, malloc_bytes=4096,
    calloc_count=1000, calloc_bytes=128000, realloc_count=5, realloc_bytes=9000, payload_bytes=64000, frame_count=40,
    frame_init_bytes=9000, copy_bytes=2048, cow_count=0, cow_bytes=0, opcode_count=3000, worker_count=0,
    frameless_count=7, sync_count=100, reload_count=50, folded_checks=0)


# What the second run of a counted executable does, after a perfect first one: a result of `Fake.run`.
SECOND_RUN = dict(
    second_crash=(3, b"42\n", b"", 5_000_000, False), second_signal=(-11, b"", b"", 5_000_000, False),
    second_timeout=(1, b"", b"", 5_000_000, True), second_output=(0, b"41\n", b"", 5_000_000, False),
    second_silent=(0, b"42\n", b"", 5_000_000, False),
    second_garbage=(0, b"42\n", b"native_counts alloc_count=x\n", 5_000_000, False),
    second_negative=(0, b"42\n", ("native_counts " + " ".join(f"{k}={v}" for k, v in {
        **COUNTS, "copy_bytes": -1}.items())).encode(), 5_000_000, False))


def setUpModule():
    os.environ.setdefault("SHIKI_DATA_THREADS", "2")


class Fake:
    """Stands in for `observed`: the compiler and the programs that it builds."""

    def __init__(self, defect=None, times=None):
        self.defect, self.times, self.now, self.runs = defect, times or {}, 0, {}

    def __call__(self, command, env=None, timeout=None, capture=True, cwd=None):
        command = [str(c) for c in command]
        code, out, err, late = 0, b"", b"", False
        wall = 5_000_000
        if "--save-temps" in command:
            folder = Path(command[command.index("--save-temps") + 1])
            folder.mkdir()
            (folder / "core.json").write_text(json.dumps({"core": {"functions": [{}] * 42}}))
        elif command[1:2] == ["build"]:
            code, err, late = self.build(command, env)
        else:
            code, out, err, wall, late = self.run(command[0], env or {})
        result = subprocess.CompletedProcess(command, code, out, err)
        result.timed_out = late
        self.now += 10 ** 9
        return result, self.now, wall, 1 << 24

    def build(self, command, env):
        if "rejected" in command[2]:
            return 1, b"shiki cache miss graph build 0\nrejected.shiki:1:1: error\n", False
        requested, exe = command[command.index("--pipeline") + 1], Path(command[command.index("-o") + 1])
        route, frontend, defect = "core", "stage2", self.defect
        if defect == "fallback" and requested == "auto":
            route = "legacy_fallback"
        if defect == "stage0":
            frontend = "stage0"
        row = json.dumps(dict(command="build", target="native", requestedPipeline=requested, requestedRoute=requested,
                              actualRoute=route, frontend=frontend)) + "\n"
        lines = {"no_trace": 0, "no_library": 0, "two_traces": 2}.get(defect, 1)
        if lines:
            Path(env["SHIKI_PIPELINE_TRACE"]).write_text(row * lines)
        if defect == "build_timeout":
            return 1, b"", True
        if defect == "no_library":
            return 1, b"shiki cache miss graph\nSHK-B002 cannot read providers.lib\n", False
        if defect == "build_failed":
            return 1, b"error[SHK-B001]: no", False
        exe.write_text((command[0] + requested) if defect == "two_binaries" else command[0]
                       + env.get("SHIKI_OPT_DISABLE", ""))
        return 0, b"", False

    def run(self, exe, env):
        n = self.runs[exe] = self.runs.get(exe, 0) + 1
        built_by = Path(exe).read_text()
        if self.defect == "run_timeout":
            return 1, b"", b"", 5_000_000, True
        if self.defect == "crash":
            return 3, b"42\n", b"", 5_000_000, False
        out = b"41\n" if self.defect == "wrong_output" else b"42\n"
        if self.defect == "late_wrong_output" and "SHIKI_NATIVE_TIMINGS" in env and n > 3:
            out = b"41\n"
        if env.get("SHIKI_NATIVE_COUNTS"):
            counts = dict(COUNTS)
            if n == 2 and self.defect in SECOND_RUN:
                return SECOND_RUN[self.defect]
            if self.defect == "grow":
                counts.update(alloc_count=1500, free_count=1500)
            for name in self.defect.split()[1:] if (self.defect or "").startswith("without ") else ():
                del counts[name]
            if self.defect == "leak":
                counts["free_count"] -= 1
            if self.defect == "unstable":
                counts["sync_count"] += n
            return 0, out, ("native_counts " + " ".join(f"{k}={v}" for k, v in counts.items()) + "\n").encode(), \
                5_000_000, False
        ns = self.time(built_by, exe)
        err = f"shiki_main_start_ns={self.now + 10 ** 9 + 1000} shiki_main_ns={ns} image_peak_bytes={1 << 22}\n"
        return 0, out, err.encode() if "SHIKI_NATIVE_TIMINGS" in env else b"", ns + 2_000_000, False

    def time(self, built_by, exe):
        base = 10_000_000 + 10_000 * (self.runs[exe] % 5)
        for key, factor in self.times.items():
            if key in built_by:
                return int(base * (factor(exe, self.runs[exe]) if callable(factor) else factor))
        return base


class Harness(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="shiki-620-")
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        without = patch.dict(os.environ)
        without.start()
        self.addCleanup(without.stop)
        os.environ.pop("SHIKI_STAGE2_BIN", None)
        for name in ("current", "old"):
            (self.folder / name).write_text(name)
        self.case = bench.Case("fake/case", bench.FOLDER / "trap.shiki", b"42\n", "fake", [])
        self.budgets = self.folder / "budgets.json"
        self.suite = [self.case]
        self.diagnostics = []

    def main(self, *command, fake=None):
        """Exit code, report and output of one command with the fake compiler."""
        report, out = self.folder / "report.json", io.StringIO()
        extra = ["--budgets", self.budgets] if command[0] != "record" else []
        data = {"diagnostics": self.diagnostics, "unmeasured": [], "web": {}}
        with patch.object(native_measure, "observed", fake or Fake()), \
                patch.object(bench, "load_suite", return_value=(self.suite, data)), \
                patch.object(bench, "load_now", return_value={}), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = bench.main([str(c) for c in (*command, "--cli", self.folder / "current", *extra, "--json", report)])
        return code or 0, json.loads(report.read_text(encoding="utf-8")) if report.is_file() else None, out.getvalue()

    def record_budgets(self):
        self.main("update-budgets")


class Gate(Harness):
    def defect(self, name, *extra):
        self.record_budgets()
        code, report, text = self.main("check", *extra, fake=Fake(name))
        self.assertEqual(code, 1, text)
        return report, {f["kind"] for f in report["failures"]}

    def test_pass(self):
        self.record_budgets()
        code, report, text = self.main("check")
        self.assertEqual((code, report["failures"]), (0, []), text)
        self.assertTrue(all(v["ok"] for v in report["verdicts"].values()))
        self.assertEqual(report["verdicts"]["routes"], dict(ok=True, core=2, total=2, fallback=0))
        self.assertEqual(report["cases"][0]["structure"]["core_functions"], 42)
        self.assertEqual(report["cases"][0]["structure"]["requests"], 1015)

    def test_missing_compiler(self):
        with self.assertRaisesRegex(SystemExit, "no compiler at"):
            self.main("check", "--stage2", self.folder / "none")

    def test_missing_route(self):
        for defect in ("no_trace", "two_traces"):
            with self.subTest(defect):
                report, kinds = self.defect(defect)
                self.assertEqual(kinds, {"route_missing"})
                self.assertFalse(report["verdicts"]["routes"]["ok"])

    def test_missing_route_names_the_error_of_the_compiler(self):
        report, kinds = self.defect("no_library")
        self.assertEqual(kinds, {"route_missing"})
        self.assertIn("SHK-B002 cannot read providers.lib", report["failures"][0]["detail"])
        self.assertNotIn("shiki cache", report["failures"][0]["detail"])

    def test_fallback_is_a_route_failure_and_not_a_cost(self):
        report, kinds = self.defect("fallback")
        self.assertEqual(kinds, {"fallback"})
        self.assertEqual(report["verdicts"]["routes"], dict(ok=False, core=1, total=2, fallback=1))
        self.assertTrue(report["verdicts"]["structure"]["ok"])
        self.assertEqual(self.defect("stage0")[1], {"route_refused"})

    def test_cost_is_not_a_route_failure(self):
        report, kinds = self.defect("grow")
        self.assertEqual(kinds, {"structure_regression"})
        self.assertTrue(report["verdicts"]["routes"]["ok"])
        self.assertFalse(report["verdicts"]["structure"]["ok"])
        self.assertIn("alloc_count: 1,500 count, budget 1,000 (limit 1,016)", report["failures"][0]["detail"])

    def test_output_mismatch(self):
        report, kinds = self.defect("wrong_output")
        self.assertEqual(kinds, {"output_mismatch"})
        self.assertFalse(report["verdicts"]["output"]["ok"])
        self.assertEqual(report["cases"][0]["structure"], {})

    def test_timeout(self):
        for defect in ("run_timeout", "build_timeout"):
            with self.subTest(defect):
                report, kinds = self.defect(defect, "--timeout", "7")
                self.assertEqual(kinds, {"timeout"})
                self.assertIn("exceeded 7.0 s", report["failures"][0]["detail"])

    def test_other_defects(self):
        for defect, kind in (("crash", "execution_failed"), ("build_failed", "build_failed"), ("leak", "leak"),
                             ("two_binaries", "route_difference"), ("unstable", "unstable")):
            with self.subTest(defect):
                self.assertEqual(self.defect(defect)[1], {kind})

    def test_the_second_counted_run_has_to_succeed_too(self):
        kinds = dict(second_crash="execution_failed", second_signal="execution_failed", second_timeout="timeout",
                     second_output="output_mismatch", second_silent="missing_metric", second_garbage="missing_metric",
                     second_negative="missing_metric")
        self.assertEqual(kinds.keys(), SECOND_RUN.keys())
        for defect, kind in kinds.items():
            for scheduled in (False, True):
                self.suite = [bench.replace(self.case, scheduled=scheduled)]
                with self.subTest(defect, scheduled=scheduled):
                    # No budget exists, and the waiver must not cover the failure.
                    code, report, _ = self.main("check", "--allow-missing-budget", fake=Fake(defect))
                    self.assertEqual((code, [f["kind"] for f in report["failures"]]), (1, [kind]))
                    self.assertIn("second counted run", report["failures"][0]["detail"])
                    self.assertEqual(report["cases"][0]["structure"], {})
                    with self.assertRaises(SystemExit):
                        self.main("update-budgets", fake=Fake(defect))

    def test_a_leak_check_needs_both_counters(self):
        for names in (["alloc_count", "free_count"], ["alloc_count"], ["free_count"]):
            for scheduled in (False, True):
                self.suite = [bench.replace(self.case, scheduled=scheduled)]
                with self.subTest(names, scheduled=scheduled):
                    code, report, _ = self.main("check", "--allow-missing-budget", fake=Fake("without " + " ".join(names)))
                    self.assertEqual((code, [(f["kind"], f["detail"]) for f in report["failures"]]),
                                     (1, [("missing_metric", n) for n in names]))

    def test_damaged_budgets_are_never_missing_budgets(self):
        self.record_budgets()
        good = self.budgets.read_text()
        key, count = bench.platform_key(), '"alloc_count": 1000'
        self.assertIn(count, good)

        def change(*path, value):
            data = json.loads(good)
            at = data
            for name in path[:-1]:
                at = at[name]
            at[path[-1]] = value
            return json.dumps(data)
        case = ("platforms", key, "cases", "fake/case")
        damaged = {
            "empty file": "", "empty object": "{}", "null": "null", "list": "[]", "text": "\"x\"", "cut": good[:-20],
            "null platform": change("platforms", key, value=None), "null of another platform": change("platforms", "linux", value=None),
            "only linux": '{"linux": null}', "list of platforms": change("platforms", value=[]),
            "null platforms": change("platforms", value=None), "empty platform": change("platforms", key, value={}),
            "null cases": change("platforms", key, "cases", value=None), "null case": change(*case, value=None),
            "null metrics": change(*case, "metrics", value=None), "no hash": change(*case, "inputSha256", value=None),
            "NaN": good.replace(count, '"alloc_count": NaN'), "Infinity": good.replace(count, '"alloc_count": Infinity'),
            "1e999": good.replace(count, '"alloc_count": 1e999'), "true": good.replace(count, '"alloc_count": true'),
            "negative": good.replace(count, '"alloc_count": -1'), "a string": good.replace(count, '"alloc_count": "9"'),
            "null count": good.replace(count, '"alloc_count": null'),
            "twice": good.replace(count, count + ', "alloc_count": 9999999'),
            "unknown unit": change("units", "alloc_count", value="KiB"), "null units": change("units", value=None),
            "NaN tolerance": change("tolerance", "count", "percent", value=float("nan")),
            "no limit": change("tolerance", "count", "percent", value=10 ** 9),
            "null tolerance": change("tolerance", "bytes", value=None), "version": change("schemaVersion", value=2),
            "version true": change("schemaVersion", value=True)}
        for name, text in damaged.items():
            self.budgets.write_text(text)
            for mode in ("check", "update-budgets"):
                with self.subTest(name, mode=mode), self.assertRaisesRegex(SystemExit, "^error: ") as caught:
                    self.main(mode, "--allow-missing-budget", fake=Fake("grow"))
                self.assertIsInstance(caught.exception.code, str)  # Exit status 1.
                self.assertEqual(self.budgets.read_text(), text)
        # A valid file without this platform is what the option is for.
        data = json.loads(good)
        data["platforms"] = {"other": data["platforms"][key]}
        self.budgets.write_text(json.dumps(data))
        self.assertEqual(self.main("check", "--allow-missing-budget")[0], 0)
        self.assertEqual(self.main("check")[0], 1)
        # It does not excuse a case that this platform lacks.
        self.budgets.write_text(change("platforms", key, "cases", value={}))
        code, report, _ = self.main("check", "--allow-missing-budget")
        self.assertEqual((code, report["failures"][0]["kind"]), (1, "no_budget"))

    def test_diagnostics_are_exact(self):
        row = dict(source="benchmarks/regression/rejected.shiki", phase="build", stdout="",
                   stderr="rejected.shiki:1:1: error\n")
        self.record_budgets()
        self.diagnostics = [row]
        self.assertEqual(self.main("check")[0], 0)
        self.diagnostics = [dict(row, stderr="rejected.shiki:1:2: error\n")]
        code, report, _ = self.main("check")
        self.assertEqual((code, [f["kind"] for f in report["failures"]]), (1, ["diagnostic_mismatch"]))
        self.assertTrue(report["verdicts"]["routes"]["ok"])
        self.assertFalse(report["verdicts"]["diagnostics"]["ok"])

    def diagnose(self, row, stage2=None, builds=(0, b"", b""), runs=(1, b"", b""), writes=False, late=False):
        """Kinds of the failures if the launcher answers `builds`, Stage 2 answers `stage2` and the program `runs`."""
        def observed(command, env, timeout, **_):
            command = [str(c) for c in command]
            code, out, err = runs if command[1:2] != ["build"] else stage2 if "stage2" in command[0] else builds
            if command[1:2] == ["build"] and writes:
                Path(command[-1]).write_text("exe")
                if "SHIKI_PIPELINE_TRACE" in env:
                    Path(env["SHIKI_PIPELINE_TRACE"]).write_text(json.dumps(dict(
                        command="build", target="native", requestedPipeline="core", actualRoute="core", frontend="stage2")))
            result = subprocess.CompletedProcess(command, code, out, err)
            result.timed_out = late
            return result, 0, 1, 1
        arm = bench.Arm("current", self.folder / "current", self.folder / "stage2" if stage2 else None, None)
        with tempfile.TemporaryDirectory(dir=self.folder) as work, patch.object(native_measure, "observed", observed):
            return [f["kind"] for f in bench.diagnose(row, arm, Path(work), dict(rssSource=None), 5)["failures"]]

    def test_a_crash_is_not_a_diagnostic(self):
        row = dict(source="benchmarks/regression/rejected.shiki", phase="build", stdout="", stderr="rejected.shiki:1:1: error\n")
        trace, text = b"shiki cache miss graph build 0\n", row["stderr"].encode()
        good = (1, b"", trace + text)
        self.assertEqual(self.diagnose(row, builds=good, stage2=good), [])
        wrong = ["diagnostic_mismatch"]
        for code in (0, 2, 3, 101, 134, -6, -11, 0xC0000005):
            with self.subTest(code):
                self.assertEqual(self.diagnose(row, builds=(code, b"", trace + text)), wrong)
                # The launcher says 1 if a signal ends Stage 2. Only Stage 2 itself shows the signal.
                self.assertEqual(self.diagnose(row, builds=good, stage2=(code, b"", trace + text)), wrong)
        self.assertEqual(self.diagnose(row, builds=(1, b"noise", trace + text)), wrong)
        self.assertEqual(self.diagnose(row, builds=(1, b"", trace + text + b"thread 'main' panicked\n")), wrong)
        self.assertEqual(self.diagnose(row, builds=good, writes=True), wrong)
        self.assertEqual(self.diagnose(row, builds=good, late=True), ["timeout"])
        self.assertEqual(self.diagnose(row, builds=(1, b"", text)), ["wrong_frontend"])

    def test_a_trap_needs_a_good_build(self):
        row = dict(source="benchmarks/regression/trap.shiki", phase="run", stdout="before\n", stderr="trap.shiki:1:1: error\n")
        trap = (1, row["stdout"].encode(), row["stderr"].encode())
        self.assertEqual(self.diagnose(row, writes=True, runs=trap), [])
        for code in (1, 3, 101, -11):  # The compiler crashed after it had written the trace and the executable.
            with self.subTest(code):
                self.assertEqual(self.diagnose(row, writes=True, builds=(code, b"", b"crash"), runs=trap), ["build_failed"])
        self.assertEqual(self.diagnose(row, runs=trap), ["route_missing"])
        for code in (0, 3, -11):
            self.assertEqual(self.diagnose(row, writes=True, runs=(code, *trap[1:])), ["diagnostic_mismatch"])

    def test_threads_may_change_only_what_they_schedule(self):
        self.suite = [bench.replace(self.case, scheduled=True)]
        self.record_budgets()
        code, report, text = self.main("check", fake=Fake("grow"))
        self.assertEqual((code, set(report["cases"][0]["structure"])), (0, policy.SCHEDULED), text)

    def test_budget_in_another_unit(self):
        self.record_budgets()
        data = json.loads(self.budgets.read_text())
        entry = data["platforms"].pop(bench.platform_key())
        for platforms in ({bench.platform_key(): entry}, {"other": entry}, {}):
            for name, unit in (("copy_bytes", "count"), ("alloc_count", "bytes"), ("unknown", "count")):
                changed = dict(data, platforms=platforms, units={**data["units"], name: unit})
                self.budgets.write_text(json.dumps(changed))
                with self.subTest(name, platforms=list(platforms)), \
                        self.assertRaisesRegex(SystemExit, f"^error: .*the unit of {name} must be"):
                    self.main("check", "--allow-missing-budget")
        # The comparison itself refuses it too.
        failures, _ = policy.check_structure("c", {"copy_bytes": 1}, {"copy_bytes": 1}, data["tolerance"], {"copy_bytes": "count"})
        self.assertEqual([f["kind"] for f in failures], ["unit_mismatch"])

    def test_budget_has_to_cover_the_suite(self):
        code, report, _ = self.main("check")
        self.assertEqual((code, report["failures"][0]["kind"]), (1, "no_budget"))
        code, report, text = self.main("check", "--allow-missing-budget")
        self.assertEqual((code, report["failures"]), (0, []))
        self.assertIn("structure: pass (no budget for this platform)", text)
        self.record_budgets()
        self.suite = [bench.replace(self.case, id="fake/other")]
        code, report, _ = self.main("check")
        self.assertEqual({f["kind"] for f in report["failures"]}, {"no_budget", "stale_budget"})

    def test_gain_is_a_note(self):
        with patch.dict(COUNTS, alloc_count=1500, free_count=1500):
            self.record_budgets()
        code, _, text = self.main("check")
        self.assertEqual(code, 0)
        self.assertIn("alloc_count: 1,500 -> 1,000. Lower the budget", text)

    def test_budgets_are_not_recorded_from_a_defect(self):
        for defect in ("wrong_output", "fallback", "leak"):
            with self.subTest(defect), self.assertRaises(SystemExit):
                self.main("update-budgets", fake=Fake(defect))
        self.assertFalse(self.budgets.exists())


class Record(Harness):
    def record(self, fake, *extra):
        return self.main("record", "--baseline-cli", self.folder / "old", "--check-rounds", "0", "--self-build-rounds", "0",
                         "--web-rounds", "0",
                         "--fail-on-regression", *extra, fake=fake)

    def verdict(self, report, metric="main"):
        return next(v for v in report["verdicts"] if v["metric"] == metric and v["against"] == "baseline")

    def test_no_change(self):
        code, report, text = self.record(Fake())
        self.assertEqual(code, 0, text)
        self.assertEqual(self.verdict(report)["verdict"], "unchanged")
        kinds = {(s["kind"], s["metric"], s["unit"]) for s in report["series"]}
        self.assertIn(("aot-run", "main", "ns"), kinds)
        self.assertIn(("build-cold", "build", "ns"), kinds)
        self.assertEqual({s["arm"] for s in report["series"]}, {"current", "control", "baseline"})

    def test_deliberate_regression(self):
        code, report, text = self.record(Fake(times={"current": 1.3}))
        self.assertEqual(code, 1, text)
        found = self.verdict(report)
        self.assertEqual((found["verdict"], found["confirmed"]), ("regression", True))
        self.assertAlmostEqual(found["ratio"], 1.3, places=2)
        self.assertEqual(report["failures"], [])

    def test_change_below_the_threshold(self):
        code, report, _ = self.record(Fake(times={"current": 1.03}))
        self.assertEqual((code, self.verdict(report)["verdict"]), (0, "unchanged"))

    def test_improvement(self):
        code, report, _ = self.record(Fake(times={"current": 0.7}))
        self.assertEqual((code, self.verdict(report)["verdict"]), (0, "improvement"))

    def test_regression_has_to_come_back(self):
        def first_run_only(exe, _):
            # `t0` is the first run of the case, `r0` its repetition.
            return 1.3 if "t0" in Path(exe).parts else 1.0
        code, report, _ = self.record(Fake(times={"current": first_run_only}))
        found = self.verdict(report)
        self.assertEqual((code, found["verdict"], found["confirmed"]), (0, "inconclusive", False))

    def test_noisy_machine_is_not_a_regression(self):
        def noisy(exe, n):
            return 1.4 if ("control" in exe) == (n % 2 == 0) else 0.9
        code, report, _ = self.record(Fake(times={"current": noisy}))
        self.assertEqual((code, self.verdict(report)["verdict"]), (0, "inconclusive"))

    def test_failed_arm_has_no_timing(self):
        code, report, _ = self.record(Fake("late_wrong_output"))
        self.assertEqual(code, 1)
        self.assertIn("output_mismatch", {f["kind"] for f in report["failures"]})
        self.assertEqual([s for s in report["series"] if s["metric"] == "main"], [])

    def test_a_failed_probe_is_not_timed(self):
        for defect in ("leak", "unstable", "second_crash", "fallback", "wrong_output"):
            with self.subTest(defect), patch.object(bench, "time_case", side_effect=AssertionError("timed")):
                code, report, _ = self.record(Fake(defect, times={"current": 1.3}))
                self.assertEqual((code, report["series"], report["verdicts"]), (1, [], []))
                self.assertTrue(report["failures"])
                self.assertIn("Times of fake/case", {u["what"] for u in report["unmeasured"]})

    def test_a_failed_repetition_leaves_no_verdict(self):
        real = bench.time_case

        def second_fails(case, arms, work, *rest):
            if work.name.startswith("r"):
                return [], [dict(case=case.id, arm="current", kind="timeout", detail="")], {}
            return real(case, arms, work, *rest)
        with patch.object(bench, "time_case", second_fails):
            code, report, _ = self.record(Fake(times={"current": 1.3}))
        self.assertEqual((code, report["series"], report["verdicts"]), (1, [], []))

    def test_a_time_of_zero_is_a_failure(self):
        code, report, _ = self.record(Fake(times={"current": 0}))
        self.assertEqual((code, {f["kind"] for f in report["failures"]}), (1, {"invalid_sample"}))
        self.assertNotIn("main", {s["metric"] for s in report["series"] if s["arm"] == "current"})
        self.assertNotIn("main", {v["metric"] for v in report["verdicts"]})

    def test_passes_are_names_and_not_paths(self):
        for bad in ("../x", "a/b", "a\\b", "..", "", "reuse,", "reuse,../../x", "C:x", "Reuse", "-x", "a b", "a\n"):
            with self.subTest(bad), contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
                bench.arguments(["record", "--without=" + bad])
            self.assertIn("not the name of a pass", err.getvalue())
        good = ["slot-sync,value-ops", "reuse"]
        self.assertEqual(bench.arguments(["record", *(f"--without={g}" for g in good)]).without, good)

    def test_disabled_passes(self):
        code, report, _ = self.main("record", "--without", "reuse", "--check-rounds", "0", "--self-build-rounds", "0",
                         "--web-rounds", "0",
                                    fake=Fake(times={"currentreuse": 1.5}))
        found = next(v for v in report["verdicts"] if v["metric"] == "main")
        self.assertEqual((code, found["against"], found["verdict"]), (0, "without reuse", "improvement"))
        self.assertEqual(bench.Arm("x", Path("x"), None, None, "reuse,slot-sync").env(), {
            "SHIKI_STAGE2_BIN": None, "SHIKI_FRONTEND": "stage2", "SHIKI_OPT_DISABLE": "reuse", "SHIKI_NATIVE_OPT_DISABLE": "slot-sync"})

    def test_report_names_what_was_not_measured(self):
        _, report, _ = self.record(Fake())
        text = bench.markdown(report)
        for part in ("## Not measured", "Stage 2 -> 3 self-build", "HTTP in a native executable", "`shiki check`"):
            self.assertIn(part, text)
        self.assertNotIn(str(Path.home()), json.dumps(report))

    def test_order_is_balanced(self):
        for n in (2, 3, 5):
            arms = list(range(n))
            rounds = [bench.order(arms, i) for i in range(2 * n)]
            for at in range(n):
                self.assertEqual(sorted(r[at] for r in rounds), sorted(arms * 2))


class Policy(unittest.TestCase):
    def series(self, samples, arm="current", **changes):
        return policy.series(**{**dict(
            case="c", metric="main", unit="ns", kind="aot-run", arm=arm, samples=samples, scale="full",
            target="native", frontend="stage2", route="core", threads="2", cache="none", inputSha256="i",
            expectedSha256="o"), **changes})

    def test_unit_mismatch(self):
        for metric, unit, kind in (("main", "ms", "aot-run"), ("p99", "ns", "web"), ("peak_rss", "KiB", "aot-process")):
            with self.subTest(metric), self.assertRaisesRegex(policy.PolicyError, "unit mismatch"):
                self.series([1.0], metric=metric, unit=unit, kind=kind)
        other = dict(self.series([1.0] * 12, "baseline"), unit="ms")
        with self.assertRaisesRegex(policy.PolicyError, "not comparable: unit"):
            policy.judge(self.series([1.0] * 12), other, self.series([1.0] * 12))

    def test_different_measurements_are_never_compared(self):
        same = [10 ** 7] * 12
        current, control = self.series(same), self.series(same, "control")
        for change in (dict(kind="aot-process"), dict(target="jit"), dict(threads="8"), dict(scale="reduced"),
                       dict(route="legacy_fallback"), dict(cache="warm"), dict(inputSha256="other")):
            with self.subTest(change), self.assertRaisesRegex(policy.PolicyError, "not comparable"):
                policy.judge(current, self.series(same, "baseline", **change), control)

    def test_missing_sample(self):
        with self.assertRaisesRegex(policy.PolicyError, "samples are missing"):
            policy.judge(self.series([1] * 12), self.series([1] * 11), self.series([1] * 12))
        for bad in (0, 0.0, -1, float("nan"), float("inf"), None, True, "1"):
            with self.subTest(bad), self.assertRaisesRegex(policy.PolicyError, "invalid sample"):
                self.series([bad])
        self.series([0.0], metric="error_rate", unit="ratio", kind="web")

    def test_no_ratio_is_infinite(self):
        good = self.series([10 ** 7] * 6)
        for bad in (0, -1, float("nan"), float("inf"), None, 5e-324):
            broken = dict(good, samples=[*good["samples"][:-1], bad])  # As if read from a report.
            for arms in ((broken, good, good), (good, broken, good), (good, good, broken)):
                with self.subTest(bad), self.assertRaisesRegex(policy.PolicyError, "not a positive number"):
                    policy.judge(*arms)
        self.assertEqual(bench.decide([good, dict(good, arm="control"), dict(good, arm="baseline", samples=[0] * 6)])[0]
                         ["verdict"], "incomparable")

    def test_noise_is_judged_first(self):
        # 0.05 ms apart, which is below the smallest difference, but the control is 40% off.
        now, old = self.series([100_000] * 12), self.series([150_000] * 12, "baseline")
        for control, verdict in ((140_000, "inconclusive"), (101_000, "unchanged")):
            self.assertEqual(policy.judge(now, old, self.series([control] * 12, "control"))["verdict"], verdict)

    def test_interval(self):
        # Known ranks of the 95% sign-test interval.
        for n, low, high in ((6, 1, 6), (8, 1, 8), (9, 2, 8), (12, 3, 10), (20, 6, 15)):
            self.assertEqual(policy.interval(list(range(1, n + 1)))[1], (low, high))
        self.assertIsNone(policy.interval([1, 2, 3, 4, 5])[1])

    def test_one_outlier_decides_nothing(self):
        flat = [10 ** 7] * 12
        found = policy.judge(self.series(flat[:-1] + [10 ** 9]), self.series(flat, "baseline"),
                             self.series(flat, "control"))
        self.assertEqual(found["verdict"], "unchanged")

    def test_more_throughput_is_better(self):
        def web(value, arm):
            return self.series([value] * 12, arm, metric="throughput", unit="req/s", kind="web")
        for value, verdict in ((800, "regression"), (1200, "improvement"), (1010, "unchanged")):
            self.assertEqual(policy.judge(web(value, "current"), web(1000, "baseline"),
                                          web(value, "control"))["verdict"], verdict)

    def test_few_pairs_are_not_judged(self):
        few = [self.series([1] * 5, arm) for arm in ("current", "baseline", "control")]
        self.assertEqual(policy.judge(*few)["verdict"], "unjudged")


class Reports(unittest.TestCase):
    @staticmethod
    def stage2_checks(env, asks=True, saves=True):
        """The traces of a `check` that Stage 2 does itself."""
        key = "ab" * 32
        if saves:
            folder = Path(env["SHIKI_CACHE_DIR"]) / "stage2-v1"
            folder.mkdir(parents=True)
            (folder / key).write_text("ok")
        return f"shiki cache miss graph check {key}\n".encode() if asks and env["SHIKI_CACHE_TRACE"] == "1" else b""

    def test_only_stage2_is_timed_as_stage2(self):
        arms = [bench.Arm("current", Path("shiki"), Path("stage2"), None)]
        # Stage 0 asks nothing. A Stage 2 that hands the program to Stage 0 asks, but never saves an answer.
        for asks, saves, kinds in ((True, True, []), (False, False, ["wrong_frontend"]), (True, False, ["wrong_frontend"]),
                                   (False, True, ["wrong_frontend"])):
            def observed(command, env, timeout, asks=asks, saves=saves):
                self.assertEqual((env["SHIKI_FRONTEND"], env["SHIKI_STAGE2_BIN"]), ("stage2", "stage2"))
                result = subprocess.CompletedProcess(command, 0, b"", self.stage2_checks(env, asks, saves))
                result.timed_out = False
                return result, 0, 10 ** 9, 1 << 24
            with self.subTest(asks=asks, saves=saves), tempfile.TemporaryDirectory(prefix="shiki-620-") as work, \
                    patch.dict(os.environ, SHIKI_FRONTEND="stage0"), patch.object(native_measure, "observed", observed):
                rows, failures, _ = bench.time_check(arms, Path(work), dict(dataThreads=2, rssSource=None),
                                                     argparse.Namespace(check_rounds=1, timeout=1))
                self.assertEqual(([f["kind"] for f in failures], bool(rows)), (kinds, not kinds))

    def test_reports_are_standard_json(self):
        with tempfile.TemporaryDirectory(prefix="shiki-620-") as folder:
            path = Path(folder) / "report.json"
            for bad in (float("nan"), float("inf")):
                for data in ({"series": [{"x": bad}]}, {"host": {"x": [bad]}}):
                    with self.subTest(data), self.assertRaises(ValueError):
                        bench.write_json(path, data)
                    self.assertFalse(path.exists())
            path.write_text('{"mode": "check", "x": NaN}')
            for command in (["compare", path, path], ["update-budgets", "--report", path]):
                with self.assertRaisesRegex(SystemExit, "NaN is not JSON"):
                    bench.main([str(c) for c in command])
        for path in (bench.FOLDER / "results").glob("*.json"):
            for row in (report := bench.read_json(path))["series"] + report["repeated"]:
                self.assertTrue(row["metric"] == "error_rate" or min(row["samples"]) > 0, path)

    def test_ci_workflows(self):
        texts = [(bench.ROOT / "benchmarks" / name).read_text(encoding="utf-8") for name in ("README.md", "README.ja.md")]
        blocks, other = (re.findall(r"```(?:yaml|sh)\n.*?```", t, re.S) for t in texts)
        self.assertEqual(blocks, other)
        workflows = bench.ROOT / ".github/workflows"
        ci, weekly = ((workflows / name).read_text(encoding="utf-8") for name in ("ci.yml", "native-perf.yml"))
        self.assertIn("python3 -B scripts/test_bench_regression.py\n", ci)
        self.assertRegex(ci, r"python3 -B scripts/bench_regression\.py check .*--json target/native-perf/check\.json\n")
        # LangArena and the web server link the archives of their own compiler, so each worktree needs them.
        loop = re.search(r"for tree in \. \.\./baseline; do\n(.*?)\n +done\n", weekly, re.S).group(1)
        self.assertRegex(loop, r'\(cd "\$tree" && cargo build --release --locked -p shiki-providers -p shiki-host-providers')
        self.assertLess(weekly.index("-p shiki-host-providers"), weekly.index("bench_regression.py record"))
        try:
            import yaml
        except ImportError:
            return
        self.assertIn("measure", yaml.safe_load(weekly)["jobs"])
        steps = yaml.safe_load(ci)["jobs"]["native-baseline"]["steps"]
        self.assertTrue(any("bench_regression.py check" in step.get("run", "") for step in steps))

    def test_every_check_starts_without_a_cache(self):
        caches = []

        def observed(command, env, timeout):
            caches.append((env["SHIKI_CACHE_DIR"], env["SHIKI_BUILD_CACHE"]))
            result = subprocess.CompletedProcess(command, 0, b"", self.stage2_checks(env))
            result.timed_out = False
            return result, 0, 10 ** 9, 1 << 24
        arms = [bench.Arm(name, Path("shiki"), None, None) for name in ("current", "control")]
        args = argparse.Namespace(check_rounds=2, timeout=1)
        for source, metrics in (("wait4", {"check", "peak_rss"}), ("PeakWorkingSetSize", {"check"})):
            with self.subTest(source), patch.object(bench.native_measure, "observed", observed), \
                    tempfile.TemporaryDirectory(prefix="shiki-620-") as work:
                caches.clear()
                rows, failures, _ = bench.time_check(arms, Path(work), dict(dataThreads=2, rssSource=source), args)
                self.assertEqual((failures, len(set(caches)), {r["cache"] for r in rows}), ([], 4, {"cold"}))
                # Windows sees only the launcher, whose memory says nothing about Stage 2.
                self.assertEqual({r["metric"] for r in rows}, metrics)

    def test_commands_hide_private_paths(self):
        command = [bench.ROOT / "target/shiki", "--json", Path.home() / "x.json", "plain"]
        self.assertEqual(bench.shown(command, None), ["./target/shiki", "--json", "~/x.json", "plain"])

    def test_self_build_needs_a_fixed_point(self):
        def capture(output):
            def build(args, run_build):
                run_build(["stage2"], check=True)
                args.directory.mkdir()
                (args.directory / args.name).write_text(output)
                return dict(output=args.name, toolchain=dict(profile="p", optimization="speed"))
            return build
        with tempfile.TemporaryDirectory(prefix="shiki-620-") as folder:
            folder = Path(folder)
            (folder / "stage2").write_text("same")
            arm = bench.Arm("current", folder / "shiki", folder / "stage2", None)
            old = bench.Arm("baseline", folder / "shiki", folder / "stage2", None)
            info, args = dict(dataThreads=2, rssSource="x"), argparse.Namespace(self_build_rounds=2, timeout=1)

            def run(arms, output, result=(0, False)):
                done = subprocess.CompletedProcess([], result[0], b"", b"no")
                done.timed_out = result[1]
                with patch.object(bench, "capture", capture(output)), \
                        patch.object(bench.native_measure, "observed", lambda *a: (done, 0, 9 * 10 ** 10, 1 << 30)):
                    return bench.time_self_build(arms, folder / "w", info, args)
            rows, failures = run([arm], "same")
            self.assertEqual([(r["metric"], r["kind"], r["samples"]) for r in rows],
                             [("self_build", "self-build", [9 * 10 ** 10] * 2), ("peak_rss", "self-build", [1 << 30] * 2)])
            self.assertEqual(failures, [])
            # An older compiler does not reproduce itself from the current sources.
            self.assertEqual(run([old], "other")[1], [])
            for output, result, kind in (("other", (0, False), "no_fixed_point"), ("same", (1, False), "build_failed"),
                                         ("same", (1, True), "timeout")):
                rows, failures = run([arm], output, result)
                self.assertEqual((rows, [f["kind"] for f in failures]), ([], [kind]))

    def test_compare_separate_runs(self):
        series = dict(case="c", kind="aot-run", metric="main", arm="current", median=100, **{
            k: "x" for k in policy.IDENTITY if k not in ("case", "kind", "metric")})
        old = dict(mode="record", host=dict(platformKey="p", cpu="a"), series=[series],
                   structure=[dict(case="c", arm="current", inputSha256="i", structure={"alloc_count": 5})])
        new = copy.deepcopy(old)
        self.assertEqual(bench.compare(old, new), ([], False))
        new["series"][0]["median"] = 150
        lines, worse = bench.compare(old, new)
        self.assertFalse(worse)
        self.assertIn("Separate runs prove nothing", lines[0])
        new["structure"][0]["structure"]["alloc_count"] = 6
        self.assertTrue(bench.compare(old, new)[1])
        new["host"]["cpu"] = "b"
        self.assertIn("not comparable", bench.compare(old, new)[0][-1])

    def test_suite(self):
        cases, data = bench.load_suite()
        self.assertEqual(len({c.id for c in cases}), len(cases))
        self.assertGreater(sum(c.gate for c in cases), 10)
        covered = {i for c in cases for i in c.issues}
        self.assertLessEqual({609, 610, 611, 612, 613, 614, 615, 616, 617, 618, 658, 659, 660, 661}, covered)
        self.assertTrue(all((bench.ROOT / d["source"]).is_file() for d in [*data["diagnostics"], data["web"]]))
        # The checked-in budgets belong to these sources.
        budgets = bench.load_budgets(bench.FOLDER / "budgets.json")
        gated = {c.id: native_measure.file_digest(c.source) for c in cases if c.gate}
        self.assertTrue(budgets["platforms"])
        for key, entry in budgets["platforms"].items():
            self.assertEqual({k: v["inputSha256"] for k, v in entry["cases"].items()}, gated, key)

    def test_masks_hide_times_only(self):
        case = next(c for c in bench.load_suite()[0] if c.mask)
        text = b"start: 17\nA::B: OK in 0.123s\nSummary: 1.2345s, 1, 1, 0\n"
        self.assertEqual(case.normalize(text), b"start: <time>\nA::B: OK in <time>\nSummary: <time>, 1, 1, 0\n")
        self.assertNotEqual(case.normalize(text), case.normalize(text.replace(b"OK", b"ERR[actual=1, expected=2]")))


class Processes(unittest.TestCase):
    def test_a_timeout_ends_the_process(self):
        result, _, wall, _ = native_measure.observed([sys.executable, "-c", "import time; time.sleep(60)"], timeout=0.5)
        self.assertTrue(result.timed_out)
        self.assertNotEqual(result.returncode, 0)
        self.assertLess(wall, 30 * 10 ** 9)
        self.assertFalse(native_measure.observed([sys.executable, "-c", ""], timeout=60)[0].timed_out)

    @unittest.skipUnless(native_measure.RSS_SOURCE, "no peak memory on this system")
    def test_peak_memory_is_that_of_the_child(self):
        small, large = (native_measure.observed([sys.executable, "-c", f"x = bytearray(b'x') * {n}"])[3]
                        for n in (1, 300 << 20))
        # On Linux the small value can be that of the forked Python instead (see native_measure.execute).
        self.assertGreater(large - small, 200 << 20)
        self.assertLess(large - small, 330 << 20)


class Web(unittest.TestCase):
    """The load generator against a server that is right, wrong, or fails under load."""

    def server(self, behave):
        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            seen = 0

            def do_GET(self):
                Handler.seen += 1
                kind, body = bench.ENDPOINTS.get(self.path, ("text/plain", b""))
                status = 200 if self.path in bench.ENDPOINTS else 404
                status, body = behave(Handler.seen, status, body)
                self.send_response(status)
                self.send_header("content-type", kind)
                self.send_header("content-length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return server.server_address[1]

    def test_correct_answers_are_measured(self):
        port = self.server(lambda n, status, body: (status, body))
        self.assertIsNone(bench.verify_server(port))
        found = bench.load_server(port, "/json", 2, 0.3)
        self.assertEqual(found["error_rate"], 0)
        self.assertGreater(found["throughput"], 0)
        self.assertLessEqual(found["p50"], found["p99"])

    def test_a_wrong_answer_is_found_first(self):
        port = self.server(lambda n, status, body: (status, body[:-1]))
        self.assertIn("/plaintext: got", bench.verify_server(port))
        self.assertIn("Error", bench.verify_server(1))

    def test_errors_under_load_are_counted(self):
        port = self.server(lambda n, status, body: (500 if n % 4 == 0 else status, body))
        self.assertAlmostEqual(bench.load_server(port, "/plaintext", 1, 0.5)["error_rate"], 0.25, delta=0.1)

    def test_report(self):
        good = self.server(lambda n, status, body: (status, body))
        bad = self.server(lambda n, status, body: (status, b"x" + body))
        with tempfile.TemporaryDirectory(prefix="shiki-620-") as folder:
            exe = Path(folder) / "app"
            exe.write_text("x")
            row = dict(status="unverified", frontend="stage2", actualRoute="core", binaryBytes=1, reason=None)
            arms = [bench.Arm(name, Path("shiki"), None, "sha") for name in ("current", "control")]
            args = argparse.Namespace(web_rounds=2, web_warmup=0.05, web_seconds=0.2, connections=2, timeout=5)

            def measure(port):
                with patch.object(bench.native_measure, "build", return_value=(row, exe)), \
                        patch.object(bench, "serve", lambda exe, folder, visit: visit(port)):
                    return bench.time_web(bench.load_suite()[1], arms, Path(folder), dict(dataThreads=2), args)
            rows, failures = measure(good)
            self.assertEqual(failures, [])
            self.assertEqual({(r["case"].split()[-1], r["arm"], r["metric"], r["n"]) for r in rows}, {
                (path, arm, metric, 2) for path in bench.ENDPOINTS for arm in ("current", "control")
                for metric in ("throughput", "p50", "p99", "error_rate")})
            # A server that answers wrongly gets no numbers at all.
            rows, failures = measure(bad)
            self.assertEqual((rows, {f["kind"] for f in failures}), ([], {"output_mismatch"}))
            # Neither does one that fails under load: in the warmup, in the load, or only in the last round.
            real, fine = bench.load_server, dict(throughput=9.0, p50=1.0, p99=2.0, error_rate=0.0)
            for at in (1, 2, 4, 13):
                calls = []

                def load_server(*args, at=at, calls=calls):
                    calls.append(args)
                    return dict(fine, error_rate=0.001 if len(calls) == at else 0.0)
                with self.subTest(at), patch.object(bench, "load_server", load_server):
                    rows, failures = measure(good)
                    # Rounds of 4 loads: current, control, control, current.
                    failed = "control" if 4 < at <= 12 else "current"
                    self.assertEqual([(f["kind"], f["arm"]) for f in failures], [("request_errors", failed)])
                    self.assertEqual({r["arm"] for r in rows}, {"current", "control"} - {failed})
                    self.assertIn("warmup" if at % 2 else "load", failures[0]["detail"])
            self.assertIs(bench.load_server, real)

    def test_any_exception_is_an_error(self):
        port = self.server(lambda n, status, body: (status, body))
        real, calls = bench.fetch, []

        def fetch(*args):
            calls.append(args)
            if len(calls) == 5:
                raise RuntimeError("broken")
            return real(*args)
        with patch.object(bench, "fetch", fetch):
            self.assertGreater(bench.load_server(port, "/json", 1, 0.3)["error_rate"], 0)
        self.assertGreater(len(calls), 5)

    def test_percentiles(self):
        found = bench.summarize_load([float(i) for i in range(1, 101)], 25, 2.0)
        self.assertEqual(found, dict(throughput=50.0, p50=50.0, p99=99.0, error_rate=0.2))
        self.assertEqual(bench.summarize_load([], 3, 1.0)["error_rate"], 1.0)


@unittest.skipUnless(LIVE, "set SHIKI_BENCH_REGRESSION_CLI")
class Live(unittest.TestCase):
    """The same defects with a real compiler."""

    SOURCE = """fn main() effects { Console } {
  let mut parts: Array[String] = []
  for i in 0..<COUNT { parts = parts.push("p" + i.to_string()) }
  println(parts.len() > 0)
}
"""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="shiki-620-", ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        args = bench.arguments(["check", "--cli", LIVE])
        self.arm, self.info = bench.current_arm(args), bench.host(args)

    def probe(self, source, stdout=b"true\n", timeout=120, arm=None):
        path = self.folder / "case.shiki"
        path.write_text(source, encoding="utf-8")
        case = bench.Case("live", path, stdout, "live", [])
        with tempfile.TemporaryDirectory(dir=self.folder) as work:
            row = bench.probe(case, arm or self.arm, Path(work), self.info, timeout)
        return row, {f["kind"] for f in row["failures"]}

    def test_deliberate_growth(self):
        old, kinds = self.probe(self.SOURCE.replace("COUNT", "2000"))
        self.assertEqual(kinds, set())
        new, kinds = self.probe(self.SOURCE.replace("COUNT", "3000"))
        self.assertEqual(kinds, set())
        budgets = bench.load_budgets(self.folder / "none")
        budgets["platforms"]["x"] = {"cases": {"live": dict(inputSha256=new["inputSha256"], metrics=old["structure"])}}
        failures, _ = bench.apply_budgets([new], budgets, "x", True, False)
        self.assertEqual({f["kind"] for f in failures}, {"structure_regression"})
        self.assertIn("alloc_count", " ".join(f["detail"] for f in failures))

    def test_wrong_output(self):
        self.assertEqual(self.probe(self.SOURCE.replace("COUNT", "10"), b"false\n")[1], {"output_mismatch"})

    def test_program_that_never_ends(self):
        source = "fn main() effects { Console } {\n  let mut i = 0\n  while i >= 0 { i = (i + 1) % 1000 }\n  println(i)\n}\n"
        self.assertEqual(self.probe(source, timeout=20)[1], {"timeout"})

    def test_missing_route(self):
        class Silent(bench.Arm):
            def env(self):
                return {**super().env(), "SHIKI_PIPELINE_TRACE": None}
        self.assertEqual(self.probe(self.SOURCE.replace("COUNT", "10"),
                                    arm=Silent("x", self.arm.cli, self.arm.stage2, None))[1], {"route_missing"})

    def test_real_native_refusal(self):
        # ADR 0368. Unsupported native builds must leave no executable on either route.
        source = """async fn main() effects { Async, Console } {
  let heap = (await Gc.heap()).unwrap()
  println((await Gc.collect(heap)).unwrap() == 0)
}
"""
        row, kinds = self.probe(source)
        for requested in ("auto", "core"):
            route = row["routes"][requested]
            self.assertEqual(route["actualRoute"], "unsupported")
            self.assertEqual(route["frontend"], "stage2")
            self.assertIsNone(route["binarySha256"])
        self.assertEqual(kinds, {"route_refused"})
        self.assertEqual(len(row["failures"]), 2)


if __name__ == "__main__":
    unittest.main()
