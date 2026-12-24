"""Validate GitHub Actions workflows, cache invariants, `ci-required` gate, and retry logic."""
import unittest
from pathlib import Path

import yaml

import ci_gate
import ci_scope
import retry_unacquired_runner as retry_mod

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS_DIR = ROOT / ".github" / "workflows"
ACTIONS_DIR = ROOT / ".github" / "actions"


def _load_yaml(path):
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _trigger_section(doc):
    # PyYAML 1.1 parses unquoted `on:` as boolean True.
    return doc.get("on", doc.get(True))


class WorkflowStructureTests(unittest.TestCase):
    def setUp(self):
        self.ci = _load_yaml(WORKFLOWS_DIR / "ci.yml")
        self.jobs = self.ci["jobs"]

    def test_all_workflow_and_action_yaml_files_parse(self):
        files = sorted(WORKFLOWS_DIR.glob("*.yml")) + sorted(ACTIONS_DIR.glob("*/action.yml"))
        self.assertGreaterEqual(len(files), 4)
        for path in files:
            doc = _load_yaml(path)
            self.assertIsInstance(doc, dict, path)

    def test_pull_request_triggers_include_ready_for_review(self):
        triggers = _trigger_section(self.ci)
        pr = triggers["pull_request"]
        self.assertIsInstance(pr, dict)
        self.assertEqual(
            set(pr["types"]),
            {"opened", "synchronize", "reopened", "ready_for_review"},
        )

    def test_every_ci_job_has_explicit_timeout(self):
        for name, job in self.jobs.items():
            self.assertIn("timeout-minutes", job, f"job {name!r} missing timeout-minutes")
            self.assertIsInstance(job["timeout-minutes"], int, name)
            self.assertGreater(job["timeout-minutes"], 0, name)
        self.assertEqual(self.jobs["rust"]["timeout-minutes"], 60)
        self.assertEqual(self.jobs["selfhost"]["timeout-minutes"], 75)
        self.assertEqual(self.jobs["release"]["timeout-minutes"], 45)

    def test_core_job_does_not_duplicate_wasmgc(self):
        core_steps = self.jobs["core"]["steps"]
        for step in core_steps:
            run = step.get("run", "")
            self.assertNotIn("wasmgc", run)
        self.assertTrue(any("proof_terms" in step.get("run", "") for step in core_steps))

    def test_rust_job_dev_opt_level_preserves_assertions_and_overflow_checks(self):
        env = self.jobs["rust"]["env"]
        self.assertEqual(str(env["CARGO_PROFILE_DEV_OPT_LEVEL"]), "1")
        self.assertEqual(str(env["CARGO_PROFILE_DEV_DEBUG_ASSERTIONS"]).lower(), "true")
        self.assertEqual(str(env["CARGO_PROFILE_DEV_OVERFLOW_CHECKS"]).lower(), "true")
        self.assertEqual(self.jobs["rust"]["strategy"]["matrix"]["shard"], ["1/2", "2/2"])

    def test_selfhost_sharding_and_independent_parallel_jobs(self):
        self.assertGreaterEqual(len(self.jobs["selfhost"]["strategy"]["matrix"]["shard"]), 6)
        self.assertIn("native-coverage", self.jobs)
        self.assertIn("selfhost-wasi", self.jobs)
        self.assertEqual(
            set(self.jobs["native-coverage"]["needs"]),
            {"scope", "selfhost-bootstrap"},
        )
        self.assertEqual(
            set(self.jobs["selfhost-wasi"]["needs"]),
            {"scope", "selfhost-bootstrap", "wasi-artifacts"},
        )

    def test_platform_native_rename_and_wasi_artifact_reuse(self):
        self.assertNotIn("gpu-check", self.jobs)
        self.assertIn("platform-native", self.jobs)
        pn = self.jobs["platform-native"]
        self.assertIn("wasi-artifacts", pn["needs"])
        steps = pn["steps"]
        self.assertTrue(
            any(
                step.get("with", {}).get("name") == "shiki-wasi-artifacts"
                and step.get("with", {}).get("path") == "target/wasm32-wasip1/release"
                for step in steps
            ),
            "platform-native must download shiki-wasi-artifacts",
        )
        for step in steps:
            self.assertNotIn("wasm32-wasip1", step.get("run", ""))

    def test_wasmtime_consolidated_into_sha256_composite_action(self):
        action_text = (ACTIONS_DIR / "install-wasmtime" / "action.yml").read_text(encoding="utf-8")
        for expected_sha in (
            "a18020674fac4107f329bc9ed720ea9c88e4b30a61e8a527787bcce051123d32",
            "61dd882b44bcf854b301518781f407b9f6db4c6bd157a55f8f44b1f1357f93dc",
            "d2f5853a1cded9b1256b45cd57686b6855e69049ef07fd4ad78feb78dfa3aada",
        ):
            self.assertIn(expected_sha, action_text)

        for wf_name in ("ci.yml", "wasm-perf.yml"):
            text = (WORKFLOWS_DIR / wf_name).read_text(encoding="utf-8")
            self.assertNotIn("wasmtime-v51.0.0", text, wf_name)
            self.assertIn("./.github/actions/install-wasmtime", text, wf_name)

    def test_rust_cache_consolidation_and_single_writer_per_key(self):
        writers_by_key = {}
        keys_seen = set()

        for job_name, job in self.jobs.items():
            for step in job.get("steps", []):
                uses = step.get("uses", "")
                if not uses.startswith("Swatinem/rust-cache@"):
                    continue
                with_cfg = step.get("with", {})
                shared_key = with_cfg.get("shared-key")
                self.assertTrue(shared_key, f"{job_name} rust-cache missing shared-key")

                # Expand matrix cache-key entries if parameterized.
                if shared_key == "${{ matrix.cache-key }}":
                    entries = [
                        item["cache-key"]
                        for item in job["strategy"]["matrix"]["include"]
                    ]
                else:
                    entries = [shared_key]

                save_if = with_cfg.get("save-if")
                self.assertIsNotNone(save_if, f"{job_name} rust-cache must set explicit save-if")

                for key in entries:
                    keys_seen.add(key)
                    if save_if is False or str(save_if).lower() == "false":
                        continue
                    self.assertIn("refs/heads/main", str(save_if), f"{job_name} writer must gate on main")
                    if "matrix" in job.get("strategy", {}) and "shard" in job["strategy"]["matrix"]:
                        self.assertIn("matrix.shard ==", str(save_if), f"{job_name} matrix writer must pin one shard")
                    writers_by_key.setdefault(key, []).append(job_name)

        self.assertEqual(
            keys_seen,
            {
                "linux-release",
                "linux-dev",
                "linux-wasi",
                "mac-release",
                "win-release",
                "mac-dev",
                "win-dev",
                "docs-pages",
            },
        )
        for key, writers in writers_by_key.items():
            self.assertEqual(len(writers), 1, f"cache key {key!r} must have 1 writer, got {writers}")
        self.assertEqual(set(writers_by_key), keys_seen)

        for reader in (
            "selfhost-bootstrap",
            "selfhost",
            "native-coverage",
            "selfhost-wasi",
            "backends",
            "portable",
            "package-linux",
            "component-helper",
            "wac",
        ):
            cache_steps = [
                s for s in self.jobs[reader]["steps"]
                if s.get("uses", "").startswith("Swatinem/rust-cache@")
            ]
            self.assertEqual(len(cache_steps), 1, reader)
            self.assertEqual(cache_steps[0]["with"]["shared-key"], "linux-release", reader)
            self.assertIs(cache_steps[0]["with"]["save-if"], False, reader)

    def test_ci_required_covers_all_required_jobs_and_matches_gate_script(self):
        gate = self.jobs["ci-required"]
        self.assertEqual(gate["if"], "always()")
        gate_needs = set(gate["needs"])
        expected_required = set(self.jobs) - {"pages", "ci-required"}
        self.assertEqual(gate_needs, expected_required)
        self.assertEqual(gate_needs, set(ci_gate.REQUIRED_JOBS))

        scope_outputs = set(self.jobs["scope"]["outputs"])
        for job in ci_scope.ALL_JOBS:
            self.assertIn(job, scope_outputs)
        self.assertIn("draft", scope_outputs)

    def test_retry_workflow_permissions_and_triggers(self):
        retry_wf = _load_yaml(WORKFLOWS_DIR / "retry-unacquired-runner.yml")
        self.assertEqual(retry_wf["permissions"], {"contents": "read", "actions": "write"})
        wr = _trigger_section(retry_wf)["workflow_run"]
        self.assertEqual(wr["workflows"], ["Shiki"])
        self.assertEqual(wr["types"], ["completed"])
        self.assertIn("run_attempt < 3", retry_wf["jobs"]["retry"]["if"])


class CiGateTests(unittest.TestCase):
    def _make_needs(self, scope_outputs, overrides=None):
        needs = {}
        for job in ci_gate.REQUIRED_JOBS:
            needs[job] = {"result": "success"}
        needs["scope"] = {"result": "success", "outputs": dict(scope_outputs)}
        if overrides:
            for job, result in overrides.items():
                needs[job] = {"result": result}
        return needs

    def _full_outputs(self, draft="false"):
        out = {job: "true" for job in ci_scope.ALL_JOBS}
        out["draft"] = draft
        out["docs_only"] = "false"
        return out

    def test_main_push_passes_when_guide_skipped(self):
        needs = self._make_needs(self._full_outputs(), {"guide": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "push", is_draft=False)
        self.assertTrue(passed, errors)

    def test_docs_only_pr_passes_when_out_of_scope_jobs_skipped(self):
        outputs = {job: "false" for job in ci_scope.ALL_JOBS}
        outputs["guide"] = "true"
        outputs["docs_only"] = "true"
        outputs["draft"] = "false"
        skipped = {
            job: "skipped"
            for job, key in ci_gate.REQUIRED_JOBS.items()
            if key not in (None, "guide_pr")
        }
        needs = self._make_needs(outputs, skipped)
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertTrue(passed, errors)

    def test_draft_pr_always_fails_gate(self):
        needs = self._make_needs(self._full_outputs(draft="true"))
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=True)
        self.assertFalse(passed)
        self.assertTrue(any("Draft PR" in e for e in errors))

    def test_unexpected_skip_fails_gate(self):
        needs = self._make_needs(self._full_outputs(), {"candidate": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("candidate: skipped unexpectedly" in e for e in errors))

    def test_guide_skipped_on_pr_when_enabled_fails_gate(self):
        needs = self._make_needs(self._full_outputs(), {"guide": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("guide: skipped unexpectedly" in e for e in errors))

    def test_cancelled_or_failed_job_fails_gate(self):
        for bad in ("failure", "cancelled"):
            needs = self._make_needs(self._full_outputs(), {"platform-native": bad})
            passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
            self.assertFalse(passed)
            self.assertTrue(any("platform-native" in e for e in errors))

    def test_failed_scope_fails_gate(self):
        needs = self._make_needs(self._full_outputs())
        needs["scope"]["result"] = "failure"
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("scope" in e for e in errors))


class RetryUnacquiredRunnerTests(unittest.TestCase):
    def _job(self, name, conclusion, runner_id=101, runner_name="ubuntu-runner", steps=None, status="completed"):
        return {
            "name": name,
            "status": status,
            "conclusion": conclusion,
            "runner_id": runner_id,
            "runner_name": runner_name,
            "steps": steps if steps is not None else [{"name": "Run", "started_at": "2026-01-01T00:00:00Z", "conclusion": "success"}],
        }

    def test_retries_when_only_unacquired_cancelled_job_and_gate_failed(self):
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/2)", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
            self._job("pages", "skipped", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, reason = retry_mod.decide_retry(1, jobs, is_current_head=True)
        self.assertTrue(should, reason)

    def test_retries_when_unacquired_steps_are_all_skipped(self):
        jobs = [
            self._job("scope", "success"),
            self._job(
                "platform-native (macos-15)",
                "cancelled",
                runner_id=0,
                runner_name="",
                steps=[{"name": "Checkout", "started_at": None, "conclusion": "skipped"}],
            ),
            self._job("ci-required", "failure"),
        ]
        should, reason = retry_mod.decide_retry(2, jobs, is_current_head=True)
        self.assertTrue(should, reason)

    def test_never_retries_on_attempt_3_or_higher(self):
        jobs = [
            self._job("scope", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(3, jobs, is_current_head=True)
        self.assertFalse(should)

    def test_never_retries_real_failure_or_flake(self):
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/2)", "failure"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=True)
        self.assertFalse(should)

    def test_never_retries_cancelled_job_that_acquired_runner_or_ran_steps(self):
        for bad_job in (
            self._job("candidate (macos-15)", "cancelled", runner_id=42, runner_name="mac-runner", steps=[]),
            self._job(
                "candidate (macos-15)",
                "cancelled",
                runner_id=None,
                runner_name=None,
                steps=[{"name": "Step", "started_at": "2026-01-01T00:00:00Z", "conclusion": "cancelled"}],
            ),
        ):
            jobs = [self._job("scope", "success"), bad_job]
            should, _ = retry_mod.decide_retry(1, jobs, is_current_head=True)
            self.assertFalse(should)

    def test_never_retries_draft_pr_gate_failure_without_unacquired_jobs(self):
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/2)", "success"),
            self._job("candidate (macos-15)", "skipped", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=True)
        self.assertFalse(should)

    def test_never_retries_superseded_or_early_cancelled_run(self):
        unacquired = [
            self._job("scope", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, unacquired, is_current_head=False)
        self.assertFalse(should)

        early_cancelled = [
            self._job("scope", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, early_cancelled, is_current_head=True)
        self.assertFalse(should)


if __name__ == "__main__":
    unittest.main()
