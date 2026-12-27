#!/usr/bin/env python3
"""Fast local pre-push verifier catching common CI failures before GitHub Actions."""
import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHIKI_FMT_TARGETS = ("compiler", "examples", "tests/conformance", "benchmarks/langarena")


def changed_paths(base):
    result = subprocess.run(
        ["git", "diff", "--name-only", "-z", "--no-renames", f"{base}...HEAD"],
        cwd=ROOT,
        capture_output=True,
    )
    tracked = set()
    if result.returncode == 0 and result.stdout:
        tracked.update(
            p.decode("utf-8", "replace") for p in result.stdout.rstrip(b"\0").split(b"\0")
        )
    dirty = subprocess.run(
        ["git", "status", "--porcelain", "-z"],
        cwd=ROOT,
        capture_output=True,
    )
    if dirty.returncode == 0 and dirty.stdout:
        for entry in dirty.stdout.rstrip(b"\0").split(b"\0"):
            if len(entry) > 3:
                tracked.add(entry[3:].decode("utf-8", "replace"))
    return sorted(tracked)


def plan_checks(paths, force_all=False):
    plan = ["scope", "rust_fmt", "clippy_all", "suite_registration", "shiki_fmt"]
    if force_all or any(p.startswith(".github/workflows/") for p in paths):
        plan.append("actionlint")
    if force_all or any(
        p.startswith(("compiler/", "crates/shiki-syntax/std/")) for p in paths
    ):
        plan.append("selfhost_fast")
    if force_all or any(p.startswith("crates/shiki-syntax/std/") for p in paths):
        plan.append("wasmgc_stdlib")
    if force_all or any(
        p.startswith("docs/") or p == "specification/edition-2026.json" for p in paths
    ):
        plan.append("docs")
    return plan


def run_step(label, cmd, cwd=ROOT, env=None):
    print(f"==> {label}: {' '.join(str(c) for c in cmd)}", flush=True)
    subprocess.run(cmd, cwd=cwd, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--base", default="origin/main", help="git base ref used to detect changed paths"
    )
    parser.add_argument(
        "--all", action="store_true", help="run all optional targeted suites regardless of diff"
    )
    args = parser.parse_args()

    paths = changed_paths(args.base)
    steps = plan_checks(paths, force_all=args.all)
    print(f"Detected {len(paths)} changed path(s); planned checks: {', '.join(steps)}")

    for script in (
        "scripts/test_ci_scope.py",
        "scripts/test_ci_workflow.py",
        "scripts/test_pre_ci.py",
        "scripts/test_selfhost_bootstrap.py",
        "scripts/test_shard_tests.py",
        "scripts/test_wasm_matrix_parallel.py",
        "scripts/test_stage2_native.py",
        "scripts/test_native_coverage.py",
        "scripts/test_bench_regression.py",
        "scripts/test_native_aot.py",
        "scripts/test_cleanroom_e2e.py",
        "scripts/test_stage0_freeze.py",
        "scripts/check_stage0_freeze.py",
        "scripts/test_version_sync.py",
        "scripts/test_candidate.py",
    ):
        run_step("scope", [sys.executable, "-B", script])

    run_step("readme-sync", [sys.executable, "scripts/update_readme.py"])
    run_step("readme-diff", ["git", "diff", "--exit-code", "--", "README.md", "README.ja.md"])

    if "actionlint" in steps and shutil.which("actionlint"):
        run_step("actionlint", ["actionlint"])

    run_step("rust-fmt", ["cargo", "fmt", "--all", "--", "--check"])
    run_step(
        "clippy-all",
        [
            "cargo",
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )
    run_step(
        "suite-registration",
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "shiki-cli",
            "--test",
            "suite",
            "every_test_file_is_registered",
            "--",
            "--exact",
        ],
    )
    run_step(
        "shiki-fmt",
        ["cargo", "run", "--release", "--locked", "-p", "shiki-cli", "--bin", "shiki", "--", "fmt", "--check", *SHIKI_FMT_TARGETS],
    )

    if "wasmgc_stdlib" in steps:
        run_step(
            "wasmgc-stdlib",
            ["cargo", "test", "--release", "--locked", "-p", "shiki-cli", "--test", "wasmgc", "pure_standard_library"],
        )

    if "selfhost_fast" in steps:
        run_step(
            "selfhost-fast",
            [
                "cargo",
                "test",
                "--release",
                "--locked",
                "-p",
                "shiki-cli",
                "--test",
                "selfhost_parser",
                "--test",
                "selfhost_comptime",
            ],
        )

    if "docs" in steps:
        docs_dir = ROOT / "docs"
        docs_env = dict(os.environ, SHIKI_BASE="/shiki-lang/")
        run_step("docs-build", ["npm", "run", "build"], cwd=docs_dir, env=docs_env)
        run_step("docs-test", ["npm", "test"], cwd=docs_dir, env=docs_env)
        run_step(
            "docs-playground",
            ["node", "--test", "scripts/playground.test.mjs"],
            cwd=docs_dir,
            env=docs_env,
        )

    print("All planned pre-CI checks passed.")


if __name__ == "__main__":
    main()
