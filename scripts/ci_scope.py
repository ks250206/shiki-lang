"""Conservative, fail-open path scoping for pull_request CI jobs.

Non-pull_request runs (push to main, workflow_dispatch) and any unrecognized,
shared, or build-config paths always enable the full CI matrix so a PR cannot
pass while a main merge fails.
"""
import os
import subprocess

from native_coverage import PAGES, fences, module_title, page_examples

ALL_JOBS = (
    "rust",
    "selfhost",
    "platform_native",
    "gpu",
    "proof",
    "core",
    "transports",
    "interop",
    "guide",
)

_ROOT_DOCS = {
    b"README.md",
    b"README.ja.md",
    b"SECURITY.md",
    b"CHANGELOG.md",
    b"SPECIFICATION.md",
}
# Docs pages rendered with Candidate/conformance/status artifacts or asserted by
# the artifact-dependent tests in docs/scripts/links.test.mjs.
_ARTIFACT_SENSITIVE_DOCS = {
    b"docs/src/content/docs/guide/rc.mdx",
    b"docs/src/content/docs/en/guide/rc.mdx",
    b"docs/src/content/docs/reference/compatibility.mdx",
    b"docs/src/content/docs/en/reference/compatibility.mdx",
    b"docs/src/content/docs/reference/status.mdx",
    b"docs/src/content/docs/en/reference/status.mdx",
}
# Docs pages whose fenced examples are executed by selfhost_phase8_1.rs
# (which runs in the selfhost job, not the lightweight guide runner).
_SELFHOST_SENSITIVE_DOCS = {
    b"docs/src/content/docs/guide/start.md",
    b"docs/src/content/docs/en/guide/start.md",
    b"docs/src/content/docs/guide/text.md",
    b"docs/src/content/docs/en/guide/text.md",
}
# shiki-cli/build.rs embeds summaries, prose and code. Even a marker-only
# change needs the Rust cli_guide tests in addition to the guide runner.
_CLI_GUIDE_DOCS = {
    b"docs/src/content/docs/en/guide/async.md",
    b"docs/src/content/docs/en/guide/effects.md",
    b"docs/src/content/docs/en/guide/errors.md",
    b"docs/src/content/docs/en/guide/files.md",
    b"docs/src/content/docs/en/guide/local-views.md",
    b"docs/src/content/docs/en/guide/no-alloc.md",
    b"docs/src/content/docs/en/guide/science.md",
    b"docs/src/content/docs/en/guide/text.md",
    b"docs/src/content/docs/en/guide/tools.md",
    b"docs/src/content/docs/en/guide/values.md",
    b"docs/src/content/docs/en/next/traits.md",
    b"docs/src/content/docs/guide/async.md",
    b"docs/src/content/docs/guide/contracts.md",
    b"docs/src/content/docs/guide/effects.md",
    b"docs/src/content/docs/guide/errors.md",
    b"docs/src/content/docs/guide/files.md",
    b"docs/src/content/docs/guide/local-views.md",
    b"docs/src/content/docs/guide/no-alloc.md",
    b"docs/src/content/docs/guide/science.md",
    b"docs/src/content/docs/guide/text.md",
    b"docs/src/content/docs/guide/values.md",
    b"docs/src/content/docs/next/functions.md",
    b"docs/src/content/docs/next/traits.md",
}
_SENSITIVE_DOCS = _ARTIFACT_SENSITIVE_DOCS | _SELFHOST_SENSITIVE_DOCS | _CLI_GUIDE_DOCS
_BUILD_CONFIG_BASENAMES = {b"Cargo.toml", b"Cargo.lock", b"build.rs"}


def _is_safe_path(path):
    if not path or b"\n" in path or b"\r" in path or b"\0" in path:
        return False
    return b".." not in path.split(b"/")


def _is_build_config(path):
    return path.rsplit(b"/", 1)[-1] in _BUILD_CONFIG_BASENAMES


def _is_guide_markdown(path):
    return (
        path.startswith(b"docs/src/content/docs/")
        and path.endswith((b".md", b".mdx"))
        and path not in _SENSITIVE_DOCS
    )


def _is_spec_markdown(path):
    # ADR & review markdown under specification/; specification/*.json and other files fail open.
    return path.startswith(b"specification/") and path.endswith(b".md")


def _is_benchmark_markdown(path):
    # Markdown benchmark reports only; executable benchmarks fail open.
    return path.startswith(b"benchmarks/") and path.endswith(b".md")


def compared_examples(path, text):
    """The examples of a page that scripts/native_coverage.py compares, each with
    the module that its fence declares for the later ones (`title="..."`), or
    None for a page it cannot read."""
    parts = path.split(b"/")
    if parts[:-2] != [b"docs", b"src", b"content", b"docs"] or parts[-2].decode() not in PAGES:
        return []
    try:
        found = page_examples(text, parts[-2].decode() + "/" + parts[-1].decode())
        return [(e.id, module_title(opener)) for e, (_, opener, _) in zip(found, fences(text), strict=True)]
    except ValueError:
        return None


def examples_changed(path, old, new):
    before, after = compared_examples(path, old), compared_examples(path, new)
    return before is None or after is None or before != after


def docs_only(event, paths, examples=frozenset()):
    return event == "pull_request" and bool(paths) and not examples and all(
        _is_safe_path(path)
        and (
            path in _ROOT_DOCS
            or _is_guide_markdown(path)
            or _is_spec_markdown(path)
            or _is_benchmark_markdown(path)
        )
        for path in paths
    )


def _full():
    out = {"docs_only": False}
    for job in ALL_JOBS:
        out[job] = True
    return out


def classify(event, paths, examples=frozenset()):
    """Return CI job enable flags for an event and list of repo-relative byte paths.

    `examples` are the pages whose examples changed: only a Stage 2 build can
    compare them with the interpreter."""
    if event != "pull_request" or not paths:
        return _full()
    if docs_only(event, paths, examples):
        out = {"docs_only": True}
        for job in ALL_JOBS:
            out[job] = job == "guide"
        return out

    flags = {"docs_only": False}
    for job in ALL_JOBS:
        flags[job] = False
    flags["rust"] = True

    for path in paths:
        if not _is_safe_path(path) or _is_build_config(path):
            return _full()

        if path in _ROOT_DOCS or _is_guide_markdown(path):
            flags["guide"] = True
            if path in examples:
                flags["selfhost"] = True
        elif _is_spec_markdown(path):
            # ADR/review markdown only; specification/*.json and other files fall through.
            pass
        elif path.startswith(b"editors/"):
            flags["guide"] = True
        elif path.startswith(b"formal/"):
            flags["core"] = True
            flags["proof"] = True
        elif path.startswith(
            (b"crates/shiki-providers/tests/", b"crates/shiki-providers/include/",
             b"crates/shiki-host-providers/tests/")
        ):
            # Test-only fixtures & headers are exercised by rust + release; never linked into CLI.
            pass
        elif _is_benchmark_markdown(path):
            # Markdown benchmark reports only; executable benchmarks fail open.
            pass
        elif path.startswith(b"compiler/"):
            # Compiler changes affect Stage 2, macOS/Windows selfhost_link, gpu_core_stage2,
            # interop dev CLI (wit/component/browser/wasip2), and guide oracle/signatures.
            flags["selfhost"] = True
            flags["platform_native"] = True
            flags["gpu"] = True
            flags["interop"] = True
        elif path.startswith(b"crates/shiki-rt/"):
            flags["selfhost"] = True
            flags["platform_native"] = True
            flags["gpu"] = True
            flags["interop"] = True
            flags["transports"] = True
        elif path.startswith(b"crates/shiki-gpu/"):
            flags["selfhost"] = True
            flags["platform_native"] = True
            flags["gpu"] = True
        elif path.startswith(
            (b"crates/shiki-host-providers/src/", b"crates/shiki-host-providers/include/")
        ):
            # Linked by Native task programs only. The CLI embeds the headers in their C runtime.
            flags["selfhost"] = True
            flags["platform_native"] = True
            flags["guide"] = True
        elif path.startswith(b"crates/shiki-providers/src/"):
            flags["selfhost"] = True
            flags["platform_native"] = True
            flags["gpu"] = True
            flags["interop"] = True
            flags["guide"] = True
        else:
            # Fail open for non-markdown docs/, artifact-sensitive docs pages,
            # executable benchmarks/, crates/shiki-{syntax,interpreter,cli,jose},
            # tests/, examples/, Cargo.*/build.rs, scripts/, .github/,
            # specification/*.json, and any unknown or newly added path.
            return _full()

    # Enforce DAG & main-parity invariants:
    # - gpu depends on selfhost-bootstrap.
    # - wac (interop) reuses prebuilt CLI & test archive from linux-test-build (selfhost).
    # - platform_native needs wasi-artifacts (rust) and candidate-prepare-windows (selfhost).
    # - selfhost/runtime changes can affect conformance.json & docs/scripts/links.test.mjs
    #   (checkBackendOracle & compiler/signatures.shiki) enforced by pages on main.
    if flags["gpu"] or flags["interop"] or flags["platform_native"]:
        flags["selfhost"] = True
    if flags["selfhost"]:
        flags["guide"] = True
    if flags["platform_native"]:
        flags["rust"] = True
    return flags


def format_outputs(flags):
    lines = [f"docs_only={str(flags['docs_only']).lower()}"]
    for job in ALL_JOBS:
        lines.append(f"{job}={str(flags[job]).lower()}")
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    event = os.environ.get("GITHUB_EVENT_NAME")
    paths = []
    examples = set()
    if event == "pull_request":
        # Compare the tested merge commit to its base. Retain both sides of renames.
        result = subprocess.run(
            ["git", "diff", "--name-only", "-z", "--no-renames", "HEAD^1", "HEAD"],
            capture_output=True,
        )
        if result.returncode == 0:
            raw = result.stdout.rstrip(b"\0")
            paths = raw.split(b"\0") if raw else []
        for path in filter(_is_guide_markdown, paths):
            old, new = (
                subprocess.run(["git", "show", side + b":" + path], capture_output=True).stdout.decode(errors="replace")
                for side in (b"HEAD^1", b"HEAD")
            )
            if examples_changed(path, old, new):
                examples.add(path)
    print(format_outputs(classify(event, paths, examples)), end="")
