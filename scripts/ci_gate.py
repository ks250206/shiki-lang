"""Evaluate the single required CI gate (`ci-required`) from GitHub Actions `needs` JSON.

Succeeds ONLY when:
1. `scope` succeeded.
2. The run is NOT a Draft PR (`draft != true`), so Draft PRs can never merge without full CI.
3. Every required upstream job is `success`, OR `skipped` explicitly because its
   corresponding `scope` output is `'false'` (or `guide` on a non-pull_request event).
"""
import json
import os
import sys

# Maps each required job in `ci-required.needs` to the `scope` output that controls it:
# - None: always required (never legitimately skipped)
# - "guide_pr": required on pull_request when scope.outputs.guide == "true"
# - str: required when scope.outputs[<key>] == "true"
REQUIRED_JOBS = {
    "scope": None,
    "audit": None,
    "editor": None,
    "wasi-artifacts": "rust",
    "dev-build": "rust",
    "rust": "rust",
    "release-build": "rust",
    "release": "rust",
    "test-shards-gate": "rust",
    "linux-test-build": "selfhost",
    "selfhost-bootstrap": "selfhost",
    "selfhost-fixed-point": "selfhost",
    "native-baseline": "selfhost",
    "wasi-https-host": "selfhost",
    "linux-wasi-test-build": "selfhost",
    "selfhost": "selfhost",
    "native-coverage": "selfhost",
    "native-aot": "selfhost",
    "selfhost-wasi": "selfhost",
    "wasm-matrix": "selfhost",
    "wasm-matrix-gate": "selfhost",
    "backends": "selfhost",
    "portable": "selfhost",
    "component-helper": "selfhost",
    "candidate-prepare-linux": "selfhost",
    "package-linux": "selfhost",
    "candidate-linux": "selfhost",
    "conformance": "selfhost",
    "candidate-prepare-windows": "selfhost",
    "candidate-windows": "selfhost",
    "candidate-macos": "selfhost",
    "platform-native": "platform_native",
    "windows-stage1": "platform_native",
    "windows-host-net": "platform_native",
    "interop": "interop",
    "wac": "interop",
    "transports": "transports",
    "gpu-build": "gpu",
    "gpu": "gpu",
    "core": "core",
    "proof": "proof",
    "guide": "guide_pr",
}


def evaluate(needs, event_name, is_draft=False):
    """Return (passed: bool, errors: list[str])."""
    errors = []

    scope_info = needs.get("scope") or {}
    scope_result = scope_info.get("result")
    scope_outputs = scope_info.get("outputs") or {}

    if scope_result != "success":
        errors.append(f"scope: expected 'success', got {scope_result!r}")
        return False, errors

    if is_draft or scope_outputs.get("draft") == "true":
        errors.append(
            "Draft PR lightweight mode is active; mark this PR Ready for Review "
            "to run the full CI matrix before merging."
        )
        return False, errors

    # ci_scope enables both prerequisites for every interop change. Never allow a
    # contradictory scope to excuse a missing dev archive, bootstrap or shard gate.
    if scope_outputs.get("interop") == "true":
        for key in ("rust", "selfhost"):
            if scope_outputs.get(key) != "true":
                errors.append(f"interop: expected scope.{key}='true'")

    unknown = sorted(set(needs) - set(REQUIRED_JOBS))
    for job in unknown:
        errors.append(f"{job}: present in ci-required.needs but missing from REQUIRED_JOBS")

    for job, scope_key in REQUIRED_JOBS.items():
        info = needs.get(job)
        if not isinstance(info, dict):
            errors.append(f"{job}: missing from needs context")
            continue
        result = info.get("result")
        if result == "success":
            continue
        if result == "skipped":
            if scope_key is None:
                errors.append(f"{job}: skipped unexpectedly (always required)")
            elif scope_key == "guide_pr":
                if event_name == "pull_request" and scope_outputs.get("guide") != "false":
                    errors.append(
                        f"{job}: skipped unexpectedly on pull_request "
                        f"(scope.guide={scope_outputs.get('guide')!r})"
                    )
            else:
                if scope_outputs.get(scope_key) != "false":
                    errors.append(
                        f"{job}: skipped unexpectedly "
                        f"(scope.{scope_key}={scope_outputs.get(scope_key)!r})"
                    )
        else:
            errors.append(f"{job}: expected 'success', got {result!r}")

    return not errors, errors


def main():
    raw_needs = os.environ.get("NEEDS_JSON", "")
    if not raw_needs:
        print("::error::NEEDS_JSON environment variable is empty", file=sys.stderr)
        return 1
    needs = json.loads(raw_needs)
    event_name = os.environ.get("EVENT_NAME", "")
    is_draft = os.environ.get("IS_DRAFT", "").lower() == "true"

    passed, errors = evaluate(needs, event_name, is_draft=is_draft)
    if passed:
        print("ci-required: all required jobs passed or were explicitly out of scope.")
        return 0

    for msg in errors:
        print(f"::error::{msg}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
