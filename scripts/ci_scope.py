"""Conservative, fail-open path scoping for pull_request CI jobs.

Non-pull_request runs (push to main, workflow_dispatch) and any unrecognized or
shared/build-config paths always enable the full CI matrix so a PR cannot pass
while a main merge fails.
"""
import os
import subprocess

ALL_JOBS = (
    "rust",
    "selfhost",
    "gpu_check",
    "gpu",
    "proof",
    "core",
    "transports",
    "interop",
    "guide",
)

_ROOT_DOCS = {b"README.md", b"README.ja.md", b"SECURITY.md"}
_SPEC_ROOT_DOCS = _ROOT_DOCS | {b"SPECIFICATION.md"}


def _is_guide_markdown(path):
    return path.startswith(b"docs/src/content/docs/") and path.endswith(
        (b".md", b".mdx")
    )


def _is_safe_path(path):
    if not path or b"\n" in path or b"\r" in path or b"\0" in path:
        return False
    return b".." not in path.split(b"/")


def docs_only(event, paths):
    return event == "pull_request" and bool(paths) and all(
        _is_safe_path(path)
        and (path in _ROOT_DOCS or _is_guide_markdown(path))
        for path in paths
    )


def _full():
    out = {"docs_only": False}
    for job in ALL_JOBS:
        out[job] = True
    return out


def classify(event, paths):
    """Return CI job enable flags for an event and list of repo-relative byte paths."""
    if event != "pull_request" or not paths:
        return _full()
    if docs_only(event, paths):
        out = {"docs_only": True}
        for job in ALL_JOBS:
            out[job] = job == "guide"
        return out

    flags = {"docs_only": False}
    for job in ALL_JOBS:
        flags[job] = False
    flags["rust"] = True

    for path in paths:
        if not _is_safe_path(path):
            return _full()

        if path in _SPEC_ROOT_DOCS or _is_guide_markdown(path):
            flags["guide"] = True
        elif path.startswith(b"docs/"):
            flags["guide"] = True
            flags["interop"] = True
        elif (
            path.startswith(b"specification/")
            and path.endswith(b".md")
            and b"/" not in path[len(b"specification/"):]
        ):
            # Top-level ADR markdown only; specification/*.json and subdirs fall through.
            pass
        elif path.startswith(b"editors/"):
            flags["guide"] = True
        elif path.startswith(b"formal/"):
            flags["core"] = True
            flags["proof"] = True
        elif path.startswith(
            (b"crates/shiki-providers/tests/", b"crates/shiki-providers/include/")
        ):
            # Test-only fixtures & headers are exercised by rust + release; never linked into CLI.
            pass
        elif path.startswith(b"benchmarks/gpu/"):
            flags["gpu"] = True
            flags["selfhost"] = True
        elif path.startswith(b"benchmarks/langarena/"):
            return _full()
        elif path.startswith(b"benchmarks/"):
            if not path.endswith(b".md"):
                flags["selfhost"] = True
        elif path.startswith(b"compiler/"):
            flags["selfhost"] = True
            flags["gpu"] = True
        elif path.startswith(b"crates/shiki-rt/"):
            flags["selfhost"] = True
            flags["gpu_check"] = True
            flags["gpu"] = True
            flags["interop"] = True
        elif path.startswith(b"crates/shiki-gpu/"):
            flags["selfhost"] = True
            flags["gpu_check"] = True
            flags["gpu"] = True
        elif path.startswith(b"crates/shiki-providers/src/"):
            flags["selfhost"] = True
            flags["gpu_check"] = True
            flags["gpu"] = True
            flags["interop"] = True
            flags["guide"] = True
        else:
            # Fail open for crates/shiki-{syntax,interpreter,cli,jose}, tests/,
            # examples/, Cargo.*, scripts/, .github/, specification/*.json, and
            # any unknown or newly added path.
            return _full()

    # Enforce DAG invariants: gpu depends on selfhost-bootstrap.
    if flags["gpu"]:
        flags["selfhost"] = True
    return flags


def format_outputs(flags):
    lines = [f"docs_only={str(flags['docs_only']).lower()}"]
    for job in ALL_JOBS:
        lines.append(f"{job}={str(flags[job]).lower()}")
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    event = os.environ.get("GITHUB_EVENT_NAME")
    paths = []
    if event == "pull_request":
        # Compare the tested merge commit to its base. Retain both sides of renames.
        result = subprocess.run(
            ["git", "diff", "--name-only", "-z", "--no-renames", "HEAD^1", "HEAD"],
            capture_output=True,
        )
        if result.returncode == 0:
            raw = result.stdout.rstrip(b"\0")
            paths = raw.split(b"\0") if raw else []
    print(format_outputs(classify(event, paths)), end="")
