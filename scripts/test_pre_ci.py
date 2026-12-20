import unittest

from pre_ci import plan_checks


class PreCiPlanTests(unittest.TestCase):
    def test_baseline_plan_on_rust_only_change(self):
        self.assertEqual(
            plan_checks(["crates/shiki-cli/src/main.rs"]),
            ["scope", "rust_fmt", "clippy_all", "suite_registration", "shiki_fmt"],
        )

    def test_targeted_suites_selected_from_paths(self):
        self.assertIn("actionlint", plan_checks([".github/workflows/ci.yml"]))
        self.assertIn("selfhost_fast", plan_checks(["compiler/resolve.shiki"]))
        std_plan = plan_checks(["crates/shiki-syntax/std/optimize.shiki"])
        self.assertIn("selfhost_fast", std_plan)
        self.assertIn("wasmgc_stdlib", std_plan)
        self.assertIn("docs", plan_checks(["specification/edition-2026.json"]))
        self.assertIn("docs", plan_checks(["docs/scripts/playground.test.mjs"]))

    def test_force_all_enables_every_suite(self):
        full = plan_checks([], force_all=True)
        for expected in ("actionlint", "selfhost_fast", "wasmgc_stdlib", "docs"):
            self.assertIn(expected, full)


if __name__ == "__main__":
    unittest.main()
