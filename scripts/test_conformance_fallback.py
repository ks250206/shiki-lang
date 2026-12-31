"""Negative tests for Core-pipeline fallback detection (ADR 0262, #459).

A case registered for the Core IR path that is pushed onto a legacy backend must fail the
conformance harness as a detected fallback and leave its minimal `.shiki` input on disk.

    python3 -B scripts/test_conformance_fallback.py [--cli target/debug/shiki]
"""

import argparse
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import conformance  # noqa: E402

CLI = conformance.ROOT / "target" / "debug" / "shiki"


class FallbackDetection(unittest.TestCase):
    def setUp(self):
        self.assertTrue(CLI.is_file(), f"build the CLI first: {CLI} is missing")
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.artifacts = self.work / "repro"
        self.case = conformance.FALLBACK_SELF_TEST_CASE

    def assert_repro(self, failure, target):
        repro = failure.repro
        self.assertEqual(repro, self.artifacts / f"{self.case.name}.{target}.shiki")
        self.assertTrue(repro.is_file() and repro.stat().st_size > 0, repro)
        self.assertEqual(repro.read_bytes(), self.case.text.encode("utf-8"))
        meta = json.loads(repro.with_suffix(".json").read_text(encoding="utf-8"))
        self.assertEqual(meta["target"], target)
        self.assertIn("--pipeline core", meta["reproduce"])
        self.assertTrue(meta["problems"])
        self.assertIn(str(repro), str(failure))

    def test_forced_legacy_fallback_fails_and_keeps_input(self):
        """The completion criterion: deliberately routing a core case through the legacy backend
        fails it, even though its output is correct, and the minimal input remains."""
        for target in conformance.TARGETS:
            with self.subTest(target=target):
                ledger = conformance.RouteLedger()
                with self.assertRaises(conformance.CoreRouteFailure) as caught:
                    conformance.verify_core_case(
                        CLI, self.case, target, self.work, self.artifacts, ledger,
                        env={conformance.FORCE_LEGACY_ENV: "1"})
                failure = caught.exception
                self.assertTrue(failure.fallback)
                self.assertEqual(failure.record["actualRoute"], "legacy_fallback")
                self.assertEqual(failure.record["reason"], "forced_legacy_fallback")
                self.assertIn("fallback detected", str(failure))
                # The legacy run itself was correct: only the route gives it away.
                self.assertNotIn("stdout", str(failure).split("minimal input")[0])
                self.assert_repro(failure, target)
                self.assertEqual(ledger.report()["totals"]["coreSucceeded"], 0)

    def test_unwired_core_case_is_never_success(self):
        """Without the hook, an unwired target reports "unsupported": still a failure for a
        registered Core case, never counted as coreSucceeded (#455)."""
        ledger = conformance.RouteLedger()
        with self.assertRaises(conformance.CoreRouteFailure) as caught:
            conformance.check_core_cases(CLI, self.work, self.artifacts, ledger,
                                         cases=[conformance.CoreCase(**{**self.case.__dict__,
                                                                        "targets": ["interpreter"]})])
        failure = caught.exception
        self.assertFalse(failure.fallback)
        self.assertEqual(failure.record["actualRoute"], "unsupported")
        self.assertIn("not run on core", str(failure))
        self.assert_repro(failure, "interpreter")
        self.assertEqual(ledger.report()["totals"]["coreSucceeded"], 0)

    def test_unsupported_probe_is_clean_on_every_target(self):
        ledger = conformance.RouteLedger()
        conformance.check_core_unsupported(CLI, self.work, ledger)
        totals = ledger.report()["totals"]
        self.assertEqual(totals["unsupported"], len(conformance.ALL_TARGETS))
        self.assertEqual(totals["coreSucceeded"], 0)

    def test_auto_and_legacy_routes_are_accounted(self):
        source = self.work / "plain.shiki"
        source.write_bytes(self.case.text.encode("utf-8"))
        ledger = conformance.RouteLedger(["interpreter"])
        for pipeline in ["auto", "legacy"]:
            out = conformance.run_accounted(ledger, CLI, "run", source, "interpreter",
                                            pipeline=pipeline, trace_dir=self.work / "traces")
            self.assertEqual((out.stdout, out.stderr), (self.case.stdout, b""))
        row = ledger.report()["targets"]["interpreter"]
        self.assertEqual((row["legacyFallback"], row["legacySucceeded"], row["runs"]), (1, 1, 2))

    def test_registered_core_cases_run_on_core_and_match_the_oracle(self):
        """ADR 0263: registered Core cases run on "core" under --pipeline
        core and auto, match the expected result and dump Core IR deterministically.
        Targets that still have a legacy backend also compare its output."""
        self.assertTrue(conformance.CORE_CONFORMANCE_CASES)
        ledger = conformance.RouteLedger()
        report = conformance.check_core_cases(CLI, self.work, self.artifacts, ledger)
        for target, row in ledger.report()["targets"].items():
            runs = sum(target in c.targets for c in conformance.CORE_CONFORMANCE_CASES)
            self.assertEqual((row["coreSucceeded"], row["autoCore"], row["legacySucceeded"]),
                             (runs, runs, 0 if target == "js" else runs), target)
            self.assertEqual(row["legacyFallback"] + row["unsupported"], 0, target)
        for case in report:
            dump = (self.artifacts / f"{case['name']}.core").read_bytes()
            self.assertEqual(case["coreIrSha256"], conformance.digest(dump))
            self.assertTrue(dump.startswith(b"shiki-core v1 "), case["name"])
            expected = b"SHK-R004" if case["name"] in ("phase1c-cleanup", "phase1c-js-ensures") else b"checked_add"
            self.assertIn(expected, dump, case["name"])
        trap = next(c for c in conformance.CORE_CONFORMANCE_CASES if c.code)
        self.assertEqual((trap.code, trap.needle), ("SHK-R001", "a + b"))

    def test_harness_self_test_detects_every_target(self):
        report = conformance.fallback_detection_self_test(CLI, self.work)
        self.assertEqual(report["detected"], len(conformance.TARGETS))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", type=Path, default=CLI)
    args, rest = parser.parse_known_args()
    CLI = args.cli.resolve()
    unittest.main(argv=[sys.argv[0], *rest])
