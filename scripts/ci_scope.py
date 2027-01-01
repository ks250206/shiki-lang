"""Conservative, fail-open path scoping for pull_request CI jobs.

Non-pull_request runs (push to main, workflow_dispatch) and any unrecognized,
shared, or build-config paths always enable the full CI matrix so a PR cannot
pass while a main merge fails.
"""
import os
import re
import subprocess
from pathlib import Path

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

# Only reviewed, reverse-closed subjects may change. The two additional
# dependencies are pure but have other importers or compiler coupling.
ROOT = Path(__file__).resolve().parents[1]
STD_ROOT = Path("crates/shiki-syntax/std")
STD_TESTS = Path("crates/shiki-syntax/tests/std")
PURE_STDLIB = {"battery", "constants", "crystal", "semver"}
STD_PATHS = {
    os.fsencode(STD_ROOT / (name.replace(".", "/") + ".shiki")): "std." + name
    for name in PURE_STDLIB
}
PURE_IMPORTS = set(STD_PATHS.values()) | {"std.math", "std.spectroscopy"}


# Keep offsets into the original source so the runner can edit only code.
_DELIMITER = re.compile(r'''//[^\r\n]*|/\*|\br#*(?=")|\bf(?=")|"""|"|'|[{}]''')
_COMMENT = re.compile(r"/\*|\*/")
_LABEL = re.compile(r"\w+\b(?!')")
_IMPORT = re.compile(r"\b(?:import|from|use)\s+(\w+(?:\s*\.\s*\w+)*)(?:\s+as\s+(\w+))?")
STD_REFERENCE = re.compile(r"\bstd(?:\s*\.\s*\w+)+")


def code_only(source):
    """Mask literals and nested comments, keeping f-string expressions visible."""
    masked = list(source)

    def hide(start, end):
        masked[start:end] = re.sub(r"[^\r\n]", " ", source[start:end])

    def string(start, pos, quote, formatted):
        part = start
        while pos < len(source):
            if source.startswith(quote, pos):
                pos += len(quote)
                hide(part, pos)
                return pos
            if source[pos] == "\\" or (formatted and source.startswith("{{", pos)):
                pos += 2
            elif formatted and source[pos] == "{":
                hide(part, pos + 1)
                pos = code(pos + 1, True)
                part = pos - 1
            else:
                pos += 1
        raise ValueError("unterminated Shiki literal")

    def code(pos, interpolation=False):
        depth = 0
        while match := _DELIMITER.search(source, pos):
            start, pos = match.span()
            token = match[0]
            if token == "{":
                depth += 1
            elif token == "}":
                if interpolation and not depth:
                    return pos
                depth -= 1
            elif token.startswith("//"):
                hide(start, pos)
            elif token == "/*":
                nesting = 1
                while nesting:
                    mark = _COMMENT.search(source, pos)
                    if not mark:
                        raise ValueError("unterminated Shiki comment")
                    nesting += 1 if mark[0] == "/*" else -1
                    pos = mark.end()
                hide(start, pos)
            elif token.startswith("r"):
                quote = '"""' if source.startswith('"""', pos) else '"'
                close = quote + token[1:]
                pos = source.index(close, pos + len(quote)) + len(close)
                hide(start, pos)
            elif token == "'" and (label := _LABEL.match(source, pos)):
                pos = label.end()  # 'loop, as opposed to 'a'
            else:
                quote = token
                if token == "f":
                    quote = '"""' if source.startswith('"""', pos) else '"'
                    pos += len(quote)
                pos = string(start, pos, quote, token == "f")
        if interpolation:
            raise ValueError("unterminated Shiki interpolation")

    code(0)
    return "".join(masked)


def dotted(text):
    return re.sub(r"\s+", "", text)


def imports(source):
    names = (dotted(m[1]) for m in _IMPORT.finditer(code_only(source)))
    return {name for name in names if name.startswith("std.")}


def host_calls(source, *, console=False):
    code = code_only(source)
    for match in _IMPORT.finditer(code):
        if dotted(match[1]) not in PURE_IMPORTS:
            yield match[0]
    for match in STD_REFERENCE.finditer(code):
        ref = dotted(match[0])
        if not any(ref == name or ref.startswith(name + ".") for name in PURE_IMPORTS):
            yield ref
    yield from re.findall(
        r"\b(?:extern|intrinsic\w*|__\w+|await|async|read_line)\b|@\s*(?:host|builtin)\b", code)
    if not console:
        yield from re.findall(r"\b(?:effects|print|println)\b", code)
    else:
        yield from re.findall(r"\beffects\b(?!\s*\{\s*Console\s*\})", code)
    local = set(re.findall(r"\b(?:struct|enum|type)\s+(\w+)", code))
    constructors = {"Array.filled", "Deque.new", "Map.new"}
    for owner, member in re.findall(r"\b([A-Z]\w*)\s*\.\s*([a-z_]\w*)", code):
        call = f"{owner}.{member}"
        if call not in constructors and not (owner in local and member == "try_from"):
            yield call


def std_graph(root):
    graph = {}
    for file in (root / STD_ROOT).rglob("*.shiki"):
        name = "std." + ".".join(file.relative_to(root / STD_ROOT).with_suffix("").parts)
        graph[name] = imports(file.read_text(encoding="utf-8"))
    return graph


def module_path(name):
    return STD_ROOT / (name.removeprefix("std.").replace(".", "/") + ".shiki")


def pure_source(root, name):
    path = root / module_path(name)
    source = path.read_text(encoding="utf-8")
    if (name not in PURE_IMPORTS or path.is_symlink()
            or not re.search(rf"(?m)^module {re.escape(name)}\s*$", code_only(source))
            or any(host_calls(source))):
        raise ValueError(f"unreviewed module or host dependency: {name}")
    return source


def entry_code(code, require_tests):
    """Follow calls from plain entry points so unused helpers cannot count as tests."""
    pending = set(re.findall(r"@test\s+fn\s+(\w+)\s*\(\s*\)", code))
    if not pending and not require_tests and re.search(r"\bfn\s+main\s*\(\s*\)", code):
        pending.add("main")
    bodies = {}
    code = re.sub(r"\beffects\s*\{\s*Console\s*\}", "", code)
    for fn in re.finditer(r"\bfn\s+(\w+)\s*\([^{}]*\)[^{}]*\{", code):
        depth = 1
        for brace in re.finditer(r"[{}]", code[fn.end():]):
            depth += 1 if brace[0] == "{" else -1
            if depth == 0:
                bodies[fn[1]] = code[fn.end():fn.end() + brace.start()]
                break
    reached = []
    while pending:
        body = bodies.pop(pending.pop(), "")
        reached.append(body)
        pending.update(set(re.findall(r"\b(\w+)\s*\(", body)) & bodies.keys())
    return "\n".join(reached)


def exercised(source, *, require_tests=False):
    """Return modules called by a standalone test or example, ignoring bare imports."""
    code = code_only(source)
    body = entry_code(code, require_tests)
    if not body.strip():
        return set()
    used = set()
    for match in _IMPORT.finditer(code):
        name = dotted(match[1])
        alias = match[2] or name.split(".")[-1]
        rest = code[match.end():]
        selected = re.match(r"\s*\.\s*\{([^}]+)\}", rest)
        if selected:
            names = [item.split()[-1] for item in selected[1].split(",") if item.strip()]
            if any(re.search(rf"\b{re.escape(n)}\s*\(", body) for n in names):
                used.add(name)
        elif re.search(rf"\b{re.escape(alias)}\s*\.\s*\w+\s*\(", body):
            used.add(name)
    return used if used and not any(host_calls(source, console=True)) else set()


def programs(root, modules):
    """Find standalone tests and programs that actually use a subject."""
    for directory in ("tests", "examples", "crates"):
        for file in (root / directory).rglob("*.shiki"):
            path = file.relative_to(root)
            if STD_ROOT in path.parents or file.is_symlink():
                continue
            source = file.read_text(encoding="utf-8")
            if not any(name.split(".")[-1] in source for name in modules):
                continue
            used = modules & exercised(source, require_tests=STD_TESTS in path.parents)
            if used:
                yield path, used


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
    return all(part not in (b"", b".", b"..") for part in path.split(b"/"))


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


def is_std_test(path):
    return path.startswith(os.fsencode(STD_TESTS) + b"/") and path.endswith(b".shiki")


def stdlib_only(event, paths, examples=frozenset(), *, root=ROOT):
    if event != "pull_request" or examples or not all(
        _is_safe_path(path)
        and (path in STD_PATHS or is_std_test(path))
        for path in paths
    ):
        return False
    changed = {STD_PATHS[p] for p in paths if p in STD_PATHS}
    tests = {Path(os.fsdecode(p)) for p in paths if is_std_test(p)}
    if not changed and not tests:
        return False
    allowed = set(STD_PATHS.values())
    try:
        graph = std_graph(root)
        if any(deps & allowed for name, deps in graph.items() if name not in allowed):
            return False
        for name in PURE_IMPORTS:
            pure_source(root, name)
        coverage = dict(programs(root, allowed))
        return tests <= coverage.keys() and changed <= set().union(*coverage.values())
    except (OSError, ValueError):
        return False


def _full():
    out = {"docs_only": False, "stdlib_only": False}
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
        out = {"docs_only": True, "stdlib_only": False}
        for job in ALL_JOBS:
            out[job] = job == "guide"
        return out

    flags = {"docs_only": False, "stdlib_only": False}
    for job in ALL_JOBS:
        flags[job] = False
    if stdlib_only(event, paths, examples):
        flags["stdlib_only"] = True
        return flags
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
    lines = []
    for job in ("docs_only", "stdlib_only", *ALL_JOBS):
        lines.append(f"{job}={str(flags[job]).lower()}")
    return "\n".join(lines) + "\n"


def pr_paths():
    # Compare the tested merge commit to its base. Retain both sides of renames.
    result = subprocess.run(
        ["git", "diff", "--name-only", "-z", "--no-renames", "HEAD^1", "HEAD"],
        capture_output=True,
    )
    if result.returncode or not result.stdout:
        return []
    return result.stdout.rstrip(b"\0").split(b"\0")


if __name__ == "__main__":
    event = os.environ.get("GITHUB_EVENT_NAME")
    paths = pr_paths() if event == "pull_request" else []
    examples = set()
    for path in filter(_is_guide_markdown, paths):
        old, new = (
            subprocess.run(["git", "show", side + b":" + path], capture_output=True).stdout.decode(errors="replace")
            for side in (b"HEAD^1", b"HEAD")
        )
        if examples_changed(path, old, new):
            examples.add(path)
    flags = classify(event, paths, examples)
    # Deleted or redirected sources cannot be verified by a local shadow.
    if flags["stdlib_only"]:
        for path in map(Path, map(os.fsdecode, paths)):
            if not path.is_file() or path.is_symlink():
                flags = _full()
                break
    print(format_outputs(flags), end="")
