"""Compare what two Shiki compilers generate for the same programs (ADR 0367).

A change to the shared Core lowering must leave the targets it does not mean to
change alone. For every documented example, conformance program, example and
benchmark this builds with `--before` and with `--after` and compares, byte for
byte, the exit code, the diagnostics and each output:

- native: the Core request (codec specialization included) and dump, the
  objects, the generated C and the executable of `--pipeline core`,
- js, wasm-gc, wasip1, wasip2 and component: the artifact.

    python3 scripts/core_parity.py --before OLD/stage2 --after NEW/stage2

A build that stops for a missing tool or library fails the comparison, so build
the provider archives (`-p shiki-providers -p shiki-host-providers`) first.
Both compilers are standalone Stage 1 or Stage 2 binaries next to their bridge
library, as `selfhost_bootstrap.py --keep-stage2-standalone` exports them.
"""

import argparse
import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

from native_coverage import MAIN, ROOT, examples, materialize

TARGETS = {
    "native": ["--target", "native", "--pipeline", "core", "--save-temps", "temps", "-o", "out.exe"],
    "js": ["--target", "js", "-o", "out.mjs"],
    "wasm-gc": ["--target", "wasm-gc", "-o", "out.wasm"],
    "wasip1": ["--target", "wasm", "-o", "out.wasm"],
    "wasip2": ["--target", "wasip2", "-o", "out.wasm"],
    "component": ["--target", "component", "-o", "out.component.wasm"],
}
FOLDERS = ("examples", "benchmarks")
# Libraries without `main`, which `component` exports.
LIBRARIES = ("examples", "crates/shiki-cli/tests/interop")


def programs():
    """(name, copy into an empty directory, entry file)."""
    for e in examples():
        yield e.location, lambda root, e=e: materialize(e, root), "example_main.shiki"
    for folder, has_main in [(f, True) for f in FOLDERS] + [(f, False) for f in LIBRARIES]:
        for path in sorted((ROOT / folder).rglob("*.shiki")):
            if bool(MAIN.search(path.read_text(encoding="utf-8"))) != has_main:
                continue
            # Programs may import and read their siblings.
            yield (str(path.relative_to(ROOT)),
                   lambda root, path=path: shutil.copytree(path.parent, root), path.name)


def snapshot(compiler, copy, entry, target, root):
    """Exit code, output and files of one build in a fresh directory. The path
    is the same for both compilers, because outputs may name it."""
    shutil.rmtree(root, ignore_errors=True)
    copy(root)
    before = {p for p in root.rglob("*") if p.is_file()}
    env = {k: v for k, v in os.environ.items() if not k.startswith("SHIKI_")}
    env.update(LD_LIBRARY_PATH=str(compiler.parent), SHIKI_CACHE_DIR=str(root / ".cache"))
    try:
        p = subprocess.run([compiler, "build", entry, "--no-cache", *TARGETS[target]], cwd=root, env=env,
                           stdin=subprocess.DEVNULL, capture_output=True, timeout=600)
    except subprocess.TimeoutExpired:
        return {"exit": "timeout"}
    # Staging directories have random names.
    clean = lambda data: re.sub(rb"\.shiki-\w+", b".shiki-*", data)
    out = {"exit": p.returncode, "stdout": clean(p.stdout), "stderr": clean(p.stderr)}
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root)
        if path.is_file() and path not in before and name.parts[0] != ".cache":
            out[name.as_posix()] = path.read_bytes()
    return out


def compare(job):
    (name, copy, entry), target, before, after, work = job
    root = work / hashlib.sha256(f"{name} {target}".encode()).hexdigest()[:16]
    try:
        a = snapshot(before, copy, entry, target, root)
        b = snapshot(after, copy, entry, target, root)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    different = [key for key in sorted(a.keys() | b.keys()) if a.get(key) != b.get(key)]
    # Two failures of the machine are equal, but they compare nothing.
    # A build that succeeds without a file means that the outputs were missed.
    broken = any(s["exit"] == "timeout" or b"SHK-B002" in s["stdout"] + s["stderr"]
                 or s["exit"] == 0 and len(s) == 3 for s in (a, b))
    outcome = "broken" if broken else "built" if a["exit"] == 0 else "refused"
    show = lambda v: v if v is None or isinstance(v, (int, str)) else v[:400].decode("utf-8", "replace")
    return {
        "program": name, "target": target, "outcome": outcome, "files": sum(isinstance(v, bytes) for v in a.values()) - 2,
        "different": {k: [show(a.get(k)), show(b.get(k))] for k in different},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--target", action="append", choices=TARGETS, help="default: all")
    parser.add_argument("--filter", default="", help="only programs whose name contains this text")
    parser.add_argument("--shard", default="1/1", metavar="K/N", help="every Nth program, starting with the Kth")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    k, n = map(int, args.shard.split("/"))
    if not 1 <= k <= n:
        parser.error("--shard needs 1 <= K <= N")
    chosen = [p for p in programs() if args.filter in p[0]][k - 1::n]
    if not chosen:
        raise SystemExit("no program matches")
    with tempfile.TemporaryDirectory() as tmp:
        jobs = [(p, t, args.before.resolve(), args.after.resolve(), Path(tmp).resolve())
                for t in args.target or TARGETS for p in chosen]
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            records = []
            for record in pool.map(compare, jobs):
                records.append(record)
                if len(records) % 50 == 0:
                    print(f"{len(records)}/{len(jobs)}", file=sys.stderr, flush=True)
    counts = Counter((r["target"], r["outcome"]) for r in records)
    for (target, outcome), n in sorted(counts.items()):
        print(f"{target}: {n} {outcome}")
    wrong = [r for r in records if r["different"] or r["outcome"] == "broken"]
    for r in wrong:
        print("BROKEN" if r["outcome"] == "broken" else "DIFFERENT", r["target"], r["program"], json.dumps(r["different"], ensure_ascii=False)[:1200])
    print(f"{len(records)} builds, {len(wrong)} different or broken")
    if args.report:
        args.report.write_text(json.dumps(records, indent=1, ensure_ascii=False) + "\n")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main())
