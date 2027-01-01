"""Check that every job in ci-required.needs ran or skipped as scoped."""
import json
import os
import sys

from ci_scope import ALL_JOBS

# Maps each required job in `ci-required.needs` to the `scope` output that controls it:
# - None: required on every route except stdlib-only (scope itself is always required)
# - "guide_pr": required on pull_request when scope.outputs.guide == "true"
# - str: required when scope.outputs[<key>] == "true"
REQUIRED_JOBS = {
    "scope": None,
    "stdlib-fast": "stdlib_only",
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

    for key in ("draft", "docs_only", "stdlib_only", *ALL_JOBS):
        if scope_outputs.get(key) not in ("true", "false"):
            errors.append(f"scope: missing or invalid {key}")
    if errors:
        return False, errors

    enabled = {key for key in ALL_JOBS if scope_outputs[key] == "true"}
    fast = scope_outputs["stdlib_only"] == "true"
    docs = scope_outputs["docs_only"] == "true"
    if event_name not in ("pull_request", "push", "workflow_dispatch"):
        errors.append(f"scope: unknown event {event_name!r}")
    elif event_name != "pull_request":
        if fast or docs or enabled != set(ALL_JOBS):
            errors.append("scope: non-PR events require the full matrix")
    elif fast:
        if docs or enabled:
            errors.append("scope: stdlib_only must exclude docs_only and all regular jobs")
    elif docs:
        if enabled != {"guide"}:
            errors.append("scope: docs_only requires only guide among the scoped jobs")
    else:
        # Check the path classifier's implications even when a contradictory
        # skip would also remove the job that consumes the missing artifact.
        if "rust" not in enabled:
            errors.append("scope: expected rust for a regular PR")
        if ("core" in enabled) != ("proof" in enabled):
            errors.append("scope: formal changes require core and proof together")
        for job, prerequisite in (
            ("transports", "interop"), ("interop", "gpu"), ("gpu", "platform_native"),
            ("platform_native", "selfhost"), ("selfhost", "guide"),
        ):
            if job in enabled and prerequisite not in enabled:
                errors.append(f"{job}: expected scope.{prerequisite}='true'")

    unknown = sorted(set(needs) - set(REQUIRED_JOBS))
    for job in unknown:
        errors.append(f"{job}: present in ci-required.needs but missing from REQUIRED_JOBS")

    for job, scope_key in REQUIRED_JOBS.items():
        info = needs.get(job)
        if not isinstance(info, dict):
            errors.append(f"{job}: missing from needs context")
            continue
        result = info.get("result")
        if job == "scope":
            continue  # Already checked before reading its outputs.
        if fast:
            required = job == "stdlib-fast"
        elif scope_key == "guide_pr":
            required = event_name == "pull_request" and "guide" in enabled
        else:
            required = scope_key is None or scope_key in enabled
        expected = "success" if required else "skipped"
        if result != expected:
            if result == "skipped":
                errors.append(f"{job}: skipped unexpectedly")
            else:
                errors.append(f"{job}: expected {expected!r}, got {result!r}")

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
