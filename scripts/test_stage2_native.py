import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from bench_stage2_native import alternate
from native_measure import compare, digest, direct_aot, execute, route, summary


class Routes(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.trace = Path(directory.name) / "trace"
        self.exe = Path(directory.name) / "app"
        self.output = b"42\n"

    def record(self, request, actual, **extra):
        self.trace.unlink(missing_ok=True)
        if actual:
            self.trace.write_text(json.dumps(dict(
                command="build", target="native", requestedPipeline=request,
                actualRoute=actual, frontend="stage2", **extra)))
        result = subprocess.CompletedProcess([], int(actual == "unsupported"), b"", b"")
        # Even an excluded record with plausible existing timings must not
        # contribute. All examples use the same input and expected checksum.
        return dict(route(self.trace, request, result), input="case.shiki", target="native",
                    purpose="timing", instrumented=False, expectedSha256=digest(self.output), samples=[],
                    execution=summary([1] * 5), warmup=1, peakRssBytes=None, rssSource=None)

    def run_sample(self, row, output):
        result = subprocess.CompletedProcess([], 0, output,
            b"shiki_main_start_ns=20 shiki_main_ns=30 image_peak_bytes=2048\n")
        with patch("native_measure.observed", return_value=(result, 10, 60, 25665536)):
            return execute(row, self.exe, self.output)

    def test_excluded_routes_and_checksum(self):
        fallback = self.record("auto", "legacy_fallback", reason="core_unsupported")
        rejected = self.record("core", "unsupported", code="SHK-B001")
        mismatch = self.record("core", "core")
        missing = self.record("core", None)
        unsupported = self.record("auto", "unsupported")
        self.assertTrue(self.run_sample(fallback, self.output))
        self.assertFalse(self.run_sample(mismatch, b"41\n"))
        self.assertTrue(self.run_sample(missing, self.output))
        rows = [fallback, rejected, mismatch, missing, unsupported]
        self.assertEqual([r["status"] for r in rows], [
            "legacy_fallback", "rejected", "checksum_mismatch", "unrecorded", "unsupported"])
        self.assertEqual(direct_aot(rows + [{}]), {})
        self.assertEqual(fallback["reason"], "core_unsupported")

    def test_only_verified_timing(self):
        row = self.record("core", "core")
        for _ in range(5):
            self.assertTrue(self.run_sample(row, self.output))
        self.assertEqual(row["startup"]["medianNs"], 10)
        self.assertEqual(row["peakRssBytes"], 2048)
        self.assertEqual(row["rssSource"], "VmHWM")
        self.assertEqual(row["process"]["minNs"], 60)
        self.assertEqual(direct_aot([row])["case.shiki"], summary([30] * 5))
        for key, value in (("purpose", "counts"), ("purpose", "stage2_to_stage3"),
                           ("instrumented", True), ("warmup", 0),
                           ("execution", summary([30] * 4)),
                           ("target", "jit"), ("frontend", "stage0"),
                           ("requestedRoute", "auto"), ("actualRoute", "legacy"),
                           ("outputVerified", False), ("outputSha256", "wrong")):
            self.assertEqual(direct_aot([{**row, key: value}]), {})
        self.assertFalse(self.run_sample(row, b"changed"))
        self.assertEqual(direct_aot([row]), {})

    @patch("native_measure.sys.platform", "linux")
    def test_parent_rss_is_never_an_executable_measurement(self):
        for purpose in ("reachability", "build", "array_process", "counts", "timing"):
            with self.subTest(purpose=purpose):
                row = dict(self.record("core", "core"), purpose=purpose)
                stderr = (b"native_counts frame_count=0 worker_count=0 frameless_count=0 folded_checks=0\n"
                          if purpose == "counts" else
                          b"shiki_main_start_ns=20 shiki_main_ns=30 image_peak_bytes=0\n")
                result = subprocess.CompletedProcess([], 0, self.output, stderr)
                with patch("native_measure.observed", return_value=(result, 10, 60, 25665536)):
                    self.assertTrue(execute(row, self.exe, self.output))
                self.assertIsNone(row["peakRssBytes"])
                self.assertIsNone(row["rssSource"])
                for sample in row["samples"]:
                    self.assertIsNone(sample["peakRssBytes"])
                if purpose == "counts":
                    self.assertIsNone(row["framelessRate"])

    def test_missing_measurement_is_not_zero(self):
        for purpose, stderr in [
            ("timing", b""),
            ("counts", b"native_counts frame_count=2 worker_count=0 frameless_count=0\n"),
        ]:
            row = dict(self.record("core", "core"), purpose=purpose)
            result = subprocess.CompletedProcess([], 0, self.output, stderr)
            with patch("native_measure.observed", return_value=(result, 10, 60, 25665536)):
                self.assertFalse(execute(row, self.exe, self.output))
            self.assertTrue(row["outputVerified"])
            self.assertEqual(row["status"], "unrecorded")
            self.assertEqual(direct_aot([row]), {})

    def test_comparison_requires_matching_verified_series(self):
        row = dict(self.record("core", "core"), gitSha="old", profile="release",
                   cpu="test", cores=2, inputSha256="input", flags={}, buildConfig={},
                   cache="warm", binaryBytes=400, rssSource="wait4")
        for _ in range(5):
            self.assertTrue(self.run_sample(row, self.output))
        new = dict(row, gitSha="new", binaryBytes=600, peakRssBytes=2000,
                   execution=summary([10] * 5))
        result = compare([new], [row])["case.shiki"]
        self.assertEqual(result, dict(status="compared", baselineSha="old", medianDeltaNs=-20,
                                      binaryDeltaBytes=200, peakRssDeltaBytes=-48))
        self.assertEqual(compare([new], [dict(row, cpu="other")])["case.shiki"]["status"],
                         "incompatible")
        excluded = compare([new], [dict(row, status="legacy_fallback")])
        self.assertEqual(excluded["case.shiki"]["status"], "no_verified_baseline")

    def test_no_stale_or_ambiguous_trace(self):
        self.record("auto", "core")
        result = subprocess.CompletedProcess([], 0, b"", b"")
        self.assertEqual(route(self.trace, "core", result)["status"], "unrecorded")
        self.trace.write_text(self.trace.read_text() * 2)
        self.assertEqual(route(self.trace, "auto", result)["status"], "unrecorded")

    def test_alternating_rounds_exclude_warmup(self):
        a, b = self.record("core", "core"), self.record("core", "core")
        seen = []

        def sample(row, exe, expected, warmup):
            seen.append((exe, warmup))

        with patch("bench_stage2_native.execute", side_effect=sample):
            alternate([(a, "a", self.output), (b, "b", self.output)], 2, 5)
        self.assertEqual(seen, [(k, True) for k in "abba"] +
                         [(k, False) for k in "abbaabbaab"])


if __name__ == "__main__":
    unittest.main()
