"""Check a stdlib-only PR with the SHA-256 verified release from setup-shiki."""
import json
import os
import re
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from ci_scope import (
    STD_PATHS, STD_REFERENCE, STD_ROOT, STD_TESTS, code_only, dotted, exercised, imports,
    is_std_test, module_path, pr_paths, programs, pure_source, std_graph, stdlib_only,
)
from native_coverage import TEST

TARGETS = ("interpreter", "native", "js", "wasm-gc")


def affected(root, paths):
    """Walk the entire reverse graph, even if scope missed an outside importer."""
    graph = std_graph(root)
    changed = {Path(os.fsdecode(p)) for p in paths}
    seen = {name for name in graph if module_path(name) in changed}
    pending = list(seen)
    while pending:
        name = pending.pop()
        for importer, deps in graph.items():
            if name in deps and importer not in seen:
                seen.add(importer)
                pending.append(importer)
    subjects = {module_path(name) for name in seen}
    subjects.update(path for path in changed if STD_TESTS in path.parents)
    subjects.update(path for path, _ in programs(root, seen))
    return subjects


def rewrite(source, staged):
    # The released Stage 2 always resolves std.* from its embedded snapshot.
    # Replace only the namespace token, preserving trivia and literal text.
    pieces = []
    pos = 0
    code = code_only(source)
    for match in STD_REFERENCE.finditer(code):
        ref = dotted(match[0])
        declaration = re.search(r"\b(?:import|from|use|module)\s+$", code[:match.start()])
        if ref in staged or (not declaration and any(ref.startswith(n + ".") for n in staged)):
            pieces.extend((source[pos:match.start()], "cistd"))
            pos = match.start() + len("std")
    return "".join(pieces) + source[pos:]


def stage(root, work, modules):
    sources = {}
    pending = set(modules)
    while pending:
        name = pending.pop()
        sources[name] = pure_source(root, name)
        pending.update(imports(sources[name]) - sources.keys())
    for name, source in sources.items():
        path = work / "cistd" / module_path(name).relative_to(STD_ROOT)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(rewrite(source, sources), encoding="utf-8")
    return set(sources)


def shiki(work, *args, capture=False):
    print("+ shiki", *args, flush=True)
    try:
        return subprocess.run(
            ["shiki", *args], cwd=work, check=True, text=True,
            stdout=subprocess.PIPE if capture else None,
        ).stdout
    except subprocess.CalledProcessError as error:
        if error.stdout:
            print(error.stdout, flush=True)
        raise


def run_targets(work, program):
    (work / "run.shiki").write_text(program, encoding="utf-8")
    with ThreadPoolExecutor(max_workers=len(TARGETS)) as pool:
        jobs = [pool.submit(shiki, work, "run", "run.shiki", "--target", target, capture=True)
                for target in TARGETS]
        outputs = [job.result() for job in jobs]
    for target, output in zip(TARGETS, outputs):
        if output != outputs[0]:
            raise ValueError(f"{target} output {output!r} differs from interpreter {outputs[0]!r}")


def test_program(source, summary):
    """Replay exactly the successful zero-argument tests reported by the CLI."""
    code = code_only(source)
    tests = list(TEST.finditer(code))
    if (not tests or len(tests) != len(re.findall(r"@test\b", code))
            or re.search(r"@(?:before|after)_each\b|\bfn\s+main\b", code)
            or any(m[1] or m[0].startswith("@test(") for m in tests)
            or [(m[2], "passed") for m in tests] !=
            [(row["name"], row["status"]) for row in summary["tests"]]):
        raise ValueError("stdlib-fast requires plain, passing, zero-argument @test functions")

    calls = []
    plain = list(source)
    for match in tests:
        name, result = match[2], match[3].strip()
        plain[match.start():match.start() + 5] = " " * 5
        if kind := re.fullmatch(r"->\s*(Result|Option)\s*\[.+\]", result, re.S):
            ok, fail = ("Ok", "Err(_)") if kind[1] == "Result" else ("Some", "None")
            calls.append(f'match {name}() {{ {ok}(_) => (), {fail} => panic("{name} returned {fail}") }}')
        elif not result or re.fullmatch(r"->\s*Unit", result):
            calls.append(f"{name}()")
        else:
            raise ValueError(f"unsupported @test return type for {name}: {result}")
    effects = " effects { Console }" if any(m[4] for m in tests) else ""
    return "".join(plain) + f"\nfn main(){effects} {{\n  " + "\n  ".join(calls) + "\n}\n"


def check_program(work, source, *, module=False):
    entry = work / "entry.shiki"
    entry.write_text(source, encoding="utf-8")
    shiki(work, "check", entry.name)
    if re.search(r"@test\b", code_only(source)):
        result = shiki(work, "test", entry.name, "--format", "json", capture=True)
        source = test_program(source, json.loads(result))
    elif module:
        return
    run_targets(work, source)


def verify_shadow(root, work):
    # Use an existing method and signature. Adding a new symbol can force a
    # Stage 0 fallback, concealing a loader that ignored the local module.
    staged = stage(root, work, {"std.semver"})
    path = work / "cistd/semver.shiki"
    source = path.read_text(encoding="utf-8")
    match = re.search(r"\bpub\s+fn\s+compare\s*\([^)]*\)\s*->\s*Int\s*\{", code_only(source))
    if not match:
        raise ValueError("missing semver.Version.compare for the local-source probe")
    pos = match.end()
    path.write_text(source[:pos] + "\n    if self.major != other.major { return 1200 }" + source[pos:],
                    encoding="utf-8")
    check_program(work, rewrite("""import std.semver
@test
fn local_source() -> Result[Unit, String] {
  let first = semver.parse("1.0.0")?
  let second = semver.parse("2.0.0")?
  assert(first.compare(second) == 1200)
  Ok(())
}
""", staged))


def verify(root, paths):
    if not stdlib_only("pull_request", paths, root=root):
        raise ValueError("expected a covered, pure stdlib-only PR diff")
    subjects = affected(root, paths)
    subjects.update(Path(os.fsdecode(p)) for p in paths if p in STD_PATHS or is_std_test(p))
    module_files = sorted(p for p in subjects if STD_ROOT in p.parents)
    if any(os.fsencode(p) not in STD_PATHS for p in module_files):
        raise ValueError("outside stdlib importer requires full CI")
    modules = {STD_PATHS[os.fsencode(p)] for p in module_files}
    suites = sorted((p for p in subjects if STD_ROOT not in p.parents),
                    key=lambda p: (STD_TESTS not in p.parents, p))
    with tempfile.TemporaryDirectory(prefix="stdlib-fast-") as directory:
        work = Path(directory)
        probe = work / "probe"
        probe.mkdir()
        verify_shadow(root, probe)
        for raw in paths:
            if raw in STD_PATHS or is_std_test(raw):
                shiki(work, "fmt", "--check", root / os.fsdecode(raw))

        sources = {p: (root / p).read_text(encoding="utf-8") for p in suites}
        staged = stage(root, work, modules.union(*(imports(s) for s in sources.values())))
        for path in module_files:
            print(f"Checking {path}", flush=True)
            source = (root / path).read_text(encoding="utf-8")
            check_program(work, rewrite(source, staged), module=True)

        covered = set()
        for path, source in sources.items():
            print(f"Checking {path}", flush=True)
            check_program(work, rewrite(source, staged))
            covered.update(exercised(source, require_tests=STD_TESTS in path.parents))
        if missing := modules - covered:
            raise ValueError(f"no behavioural tests executed for {sorted(missing)}")


if __name__ == "__main__":
    verify(Path.cwd(), pr_paths())
