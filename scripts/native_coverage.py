"""Compare the interpreter with Native Core on every documented example (#657).

Every ```shiki fence of docs/src/content/docs/{guide,next,reference} and every
tests/conformance/*.shiki becomes one record. An example counts as `pass` only
when `shiki build --target native --pipeline core` reported `actualRoute=core`
from Stage 2 and the executable wrote, byte for byte, the stdout and stderr of
the interpreter behind the Stage 0 frontend, with the same exit code. A bundled
runner is never a pass, and neither is a run that hit the time limit.
A declaration without an entry point is `check_only` when both frontends accept it.

The rest must be listed in scripts/native_coverage.json, either under the issue
that owns the gap (`assigned_issue`) or as `intentional_out_of_scope` with its
reason. The check fails on

- `rejected` / `mismatch` / `timeout`: an unlisted example no longer passes,
- `promoted`: a listed example passes now, so its entry must go,
- `changed`: a listed example fails in another way: another outcome or
  diagnostic, or, after a mismatch, output other than the recorded one,
- `timeout` / `crash` / `invalid`: a process hit the time limit, died, or the
  interpreter itself did not run the example properly. No entry excuses these,
- `stale`: an entry names an example that no longer exists,
- `route`: with `--auto`, one of the two builds breaks ADR 0368 (`route_problem`).

Entries are keyed by the page and a digest of the source, so moving an example
keeps its classification and editing it asks for a new one.
"""

import argparse
import concurrent.futures
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs/src/content/docs"
PAGES = ("guide", "next", "reference")
MANIFEST = ROOT / "scripts/native_coverage.json"
STATUSES = ("assigned_issue", "intentional_out_of_scope")
# What an entry can excuse. `timeout`, `crash` and `invalid` never are.
OUTCOMES = ("rejected", "mismatch")
STREAMS = ("exit", "stdout", "stderr")
TIMEOUT = 60
MAIN = re.compile(r"^\s*(?:pub\s+)?(?:async\s+)?fn\s+main\s*\(", re.M)
MODULE = re.compile(r"^\s*module\s+([\w.]+)", re.M)
TEST = re.compile(r"@test(?:\([^)]*\))?\s*(async\s+)?fn\s+(\w+)\s*\(\s*\)([^{]*?)(?:effects\s*\{([^}]*)\})?\s*\{", re.S)


@dataclass
class Example:
    id: str
    location: str
    source: str
    kind: str  # "run", "tests" (a main that calls every @test) or "check"
    modules: dict = field(default_factory=dict)


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()[:10]


def runnable(source):
    """The program to build, and how it is entered."""
    if MAIN.search(source):
        return source, "run"
    tests = TEST.findall(source)
    if not tests:
        return source, "check"
    # `shiki test` has no native target. Call the tests from a main instead.
    labels = {x.strip() for _, _, _, row in tests for x in row.split(",") if x.strip()}
    calls = "".join(f"  let _ = {'await ' if a else ''}{name}()\n" for a, name, _, _ in tests)
    wait = any(a for a, *_ in tests)
    if wait:
        labels.add("Async")
    row = f" effects {{ {', '.join(sorted(labels))} }}" if labels else ""
    return f"{source}\n{'async ' if wait else ''}fn main(){row} {{\n{calls}}}\n", "tests"


def fences(text):
    """(line, opener, body) of each ```shiki fence, which may be indented."""
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        stripped = lines[i].strip()
        if not stripped.startswith("```"):
            i += 1
            continue
        start, indent = i, len(lines[i]) - len(lines[i].lstrip())
        # Only a run of backticks as long as the opening one closes a fence.
        close = re.match(r"`+", stripped).group()
        body = []
        i += 1
        while i < len(lines) and lines[i].strip() != close:
            body.append(lines[i][indent:] if not lines[i][:indent].strip() else lines[i])
            i += 1
        if i == len(lines):
            raise ValueError(f"unclosed fence at line {start + 1}")
        i += 1
        if stripped.split()[0] == close + "shiki":
            yield start + 1, stripped, "\n".join(body) + "\n"


def module_title(opener):
    """The module of a fence with title="NAME/src/lib.shiki", or None."""
    library = re.search(r'title="([\w-]+)/src/lib\.shiki"', opener)
    return library.group(1) if library else None


def page_examples(page, name):
    """Later fences of a page may import the modules of the earlier ones, as in
    crates/shiki-interpreter/tests/guide.rs."""
    modules = {}
    found = []
    for line, opener, source in fences(page):
        # The Stage 0 interpreter has no result to compare these with.
        if "stage2" in opener.split():
            continue
        text, kind = runnable(source)
        found.append(Example(f"{name}#{digest(source)}", f"{name}:{line}", text, kind, dict(modules)))
        declared = MODULE.search(source)
        key = declared.group(1) if declared else module_title(opener)
        if key:
            modules[key] = source
    return found


def examples():
    found = []
    for folder in PAGES:
        for path in sorted((DOCS / folder).iterdir()):
            if path.suffix in (".md", ".mdx"):
                found += page_examples(path.read_text(encoding="utf-8"), f"{folder}/{path.name}")
    for path in sorted((ROOT / "tests/conformance").glob("*.shiki")):
        source = path.read_text(encoding="utf-8")
        text, kind = runnable(source)
        name = f"conformance/{path.name}"
        found.append(Example(f"{name}#{digest(source)}", name, text, kind))
    seen = Counter(e.id for e in found)
    again = Counter()
    for e in found:  # identical fences on one page stay separate examples
        if seen[e.id] > 1:
            again[e.id] += 1
            e.id += f"-{again[e.id]}"
    return found


def text(data):
    """Lossless: two outputs are equal only when their bytes are."""
    return (data or b"").decode("utf-8", errors="surrogateescape")


def execute(args, cwd, env=None, timeout=TIMEOUT):
    try:
        p = subprocess.run(args, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired as e:
        return {"exit": "timeout", "stdout": text(e.stdout), "stderr": text(e.stderr)}
    return {"exit": p.returncode, "stdout": text(p.stdout), "stderr": text(p.stderr)}


def observed(result):
    """Everything a run shows, undecoded: a diagnostic that differs only in its
    file, its fixes or a field this script does not know is still different."""
    return {key: result[key] for key in STREAMS}


def difference(native, reference):
    names = {"exit": "exit code"}
    return ", ".join(names.get(key, key) for key in STREAMS if native[key] != reference[key])


def materialize(e, root):
    root.mkdir(parents=True)
    for name, source in e.modules.items():
        path = root / (name.replace(".", "/") + ".shiki")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")
    # A page may repeat a module it declared before.
    (root / "example_main.shiki").write_text(e.source, encoding="utf-8")


def abnormal(result):
    """How a process ended when it did not end by itself, or ""."""
    code = result["exit"]
    if code == "timeout":
        return "timeout"
    if not 0 <= code <= 255:
        return f"signal {-code}" if code < 0 else f"status {code:#x}"
    return "panic" if code == 101 and "panicked at" in result["stderr"] else ""


def ended(runs):
    """The outcome of the runs, (name, result), that did not end by themselves."""
    bad = [(name, abnormal(run)) for name, run in runs if run and abnormal(run)]
    if not bad:
        return None
    if all(why == "timeout" for _, why in bad):
        return "timeout", ", ".join(name for name, _ in bad)
    return "crash", ", ".join(f"{name}: {why}" for name, why in bad)


def build(cli, root, pipeline, extra_env=None, source="example_main.shiki"):
    """`auto` is the default, so that build leaves out the option."""
    trace = root / f"{pipeline}.trace"
    env = {**os.environ, **(extra_env or {}), "SHIKI_PIPELINE_TRACE": str(trace)}
    env.pop("SHIKI_PIPELINE", None)
    args = [str(cli), "build", str(source), "--target", "native",
            *([] if pipeline == "auto" else ["--pipeline", pipeline]),
            "--format", "json", "-o", f"{pipeline}.exe"]
    result = execute(args, root, env, timeout=300)
    routes = [json.loads(x) for x in trace.read_text().splitlines()] if trace.exists() else []
    exe = root / f"{pipeline}.exe"
    record = {"command": args[1:], **result, "executable": exe.exists()}
    if exe.is_file():
        record["artifact"] = {"bytes": exe.stat().st_size, "sha256": hashlib.sha256(exe.read_bytes()).hexdigest()}
    if len(routes) > 1:
        raise ValueError(f"{root}: more than one route record: {routes}")
    if routes:
        record.update({k: routes[0].get(k) for k in ("frontend", "actualRoute", "reason", "code", "message", "span")})
    return record


def reason(record):
    """The first diagnostic of a refused build."""
    if d := diagnostic(record):
        message = d.get("message") or ""
        return f"{d['code']} {message.split(' native build: ')[-1]}"
    return (record["stderr"].strip().splitlines() or [f"exit {record['exit']}"])[0]


def diagnostic(record):
    """The first JSON diagnostic of a build, or None."""
    for line in record["stderr"].splitlines():
        try:
            d = json.loads(line)
        except ValueError:
            continue
        if isinstance(d, dict) and d.get("code"):
            return d
    return None


def positioned(d):
    return bool(d) and all(isinstance(d.get(k), int) and d[k] > 0 for k in ("line", "column")) \
        and bool((d.get("span") or {}).get("file"))


def runtime_problem(result):
    """Why a run is not a trap, which exits with 1 after a positioned runtime
    diagnostic, or ""."""
    d = diagnostic(result) or {}
    if result["exit"] != 1 or not re.fullmatch(r"SHK-R\d{3}", d.get("code", "")):
        return f"exit {result['exit']} and {d.get('code')} instead of a runtime diagnostic"
    return "" if positioned(d) else f"{d['code']} without a position"


def host_target():
    machine = {"arm64": "aarch64", "AMD64": "x86_64"}.get(platform.machine(), platform.machine())
    return machine + {"Darwin": "-apple-darwin", "Linux": "-unknown-linux-gnu", "Windows": "-pc-windows-msvc"}[platform.system()]


BUILD_FIELDS = {"abiVersion": int, "backend": str, "compilerVersion": str, "features": list,
                "schemaVersion": int, "sha256": str, "target": str}


def metadata(b):
    """What a successful build says about its file, or None."""
    try:
        found = json.loads(b["stdout"])
    except ValueError:
        return None
    if not isinstance(found, dict) or found.keys() != BUILD_FIELDS.keys():
        return None
    return found if all(type(found[k]) is t for k, t in BUILD_FIELDS.items()) else None


def artifact_problem(b, target=None):
    """Why the report of a successful build does not describe the file that it
    wrote for this host, or ""."""
    file, found, target = b.get("artifact"), metadata(b), target or host_target()
    if not b["executable"] or not file:
        return "no executable"
    if file["bytes"] == 0:
        return "empty executable"
    if found is None:
        return f"no build report: {b['stdout'][:200]!r}"
    if found["backend"] != "native":
        return f"backend {found['backend']}"
    if found["target"] != target:
        return f"target {found['target']} instead of {target}"
    if found["sha256"] != file["sha256"]:
        return "the reported SHA-256 is not the one of the file"
    return ""


def portable(b):
    """What a build shows, without what depends on the host. A manifest records
    this; `artifact_problem` checks the rest."""
    shown, found = observed(b), metadata(b) if b["exit"] == 0 else None
    if found:
        found.update(sha256="<sha256>", target="<target>")
        shown["stdout"] = json.dumps(found, sort_keys=True, separators=(",", ":")) + "\n"
    return shown


def build_problem(b, target=None):
    """Why a build is neither pure AOT nor a proper refusal, or ""."""
    route = b.get("actualRoute")
    if bad := abnormal(b):
        return bad
    if route is None:
        return "no route record"
    if route not in ("core", "unsupported"):
        return f"actualRoute={route}"
    if b.get("frontend") != "stage2":
        return f"frontend={b.get('frontend')}"
    if route == "core":
        return f"exit {b['exit']} on the Core route" if b["exit"] != 0 else artifact_problem(b, target)
    d = diagnostic(b) or {}
    if b["executable"]:
        return "refused, but wrote an executable"
    if d.get("code") != "SHK-B001" or b["exit"] != 1:
        return f"refused with exit {b['exit']} and {d.get('code')} instead of SHK-B001"
    if not positioned(d):
        return "SHK-B001 without a position"
    return "" if d.get("feature") else "SHK-B001 without its feature"


def refusal(b):
    """A refusal without the words that name the pipeline."""
    return {k: v for k, v in diagnostic(b).items() if k not in ("message", "requestedPipeline", "requestedRoute")}


def route_problem(core, auto, target=None):
    """Why these two builds break ADR 0368, or "". The default takes the route of
    an explicit `core`: Stage 2 and Core for a program, and for a refusal the same
    positioned SHK-B001 without an output file. No manifest entry excuses this."""
    for name, b in (("core", core), ("auto", auto)):
        if problem := build_problem(b, target):
            return f"{name}: {problem}"
    if core["actualRoute"] != auto["actualRoute"]:
        return f"core took {core['actualRoute']}, auto took {auto['actualRoute']}"
    if core["actualRoute"] == "unsupported" and refusal(core) != refusal(auto):
        one, two = refusal(core), refusal(auto)
        return "core and auto refuse differently: " + ", ".join(
            f"{k} {one.get(k)!r} and {two.get(k)!r}" for k in sorted({*one, *two}) if one.get(k) != two.get(k))
    return ""


def reference_problem(reference, status=None):
    """Why a run of the interpreter is no reference, or "". It succeeds, traps, or
    exits with the `status` that the inventory states."""
    if status is not None:
        return "" if reference["exit"] == status else f"exit {reference['exit']} instead of {status}"
    return runtime_problem(reference) if reference["exit"] != 0 else ""


def judge(core, reference, native, status=None):
    """(outcome, detail). Only the Stage 2 Core route can pass: a program that
    `auto` runs by bundling the interpreter also prints the right text. The
    reference must be sound even when the program is a known gap."""
    if bad := ended((("interpreter", reference), ("build", core), ("native", native))):
        return bad
    if problem := reference_problem(reference, status):
        return "invalid", "interpreter: " + problem
    if core.get("actualRoute") == "unsupported" or core["exit"] != 0:
        return "rejected", reason(core)
    if core.get("actualRoute") != "core" or core.get("frontend") != "stage2":
        return "rejected", f"route {core.get('frontend')}/{core.get('actualRoute')} is not stage2/core"
    if observed(native) != observed(reference):
        return "mismatch", difference(native, reference)
    return "pass", ""


def judge_check(stage0, stage2):
    """An example without an entry point. Two equal rejections agree, but they
    show a broken example, not one that both frontends accept."""
    if bad := ended((("stage0", stage0), ("stage2", stage2))):
        return bad
    if stage0["exit"] != 0 and stage2["exit"] != 0:
        return "rejected", "both frontends: " + reason(stage2)
    if observed(stage0) != observed(stage2):
        return "mismatch", "check: " + (reason(stage2) if stage2["exit"] != 0 else difference(stage2, stage0))
    return "check_only", ""


def auto_differs(root, core, auto, native, args, run=None):
    """Run the binary of `auto` too, unless it is the one of `core`."""
    if core["actualRoute"] != "core":
        return ""
    auto["sameBinary"] = (root / "core.exe").read_bytes() == (root / "auto.exe").read_bytes()
    if auto["sameBinary"]:
        return ""
    again = (run or execute)([str(root / "auto.exe"), *args], root)
    return "" if observed(again) == observed(native) else "auto: " + difference(again, native) + " differ from core"


def compare(e, cli, work, auto=False, extra_env=None):
    root = work / hashlib.sha256(e.id.encode()).hexdigest()[:16]
    materialize(e, root)
    record = {"id": e.id, "location": e.location, "kind": e.kind}
    # The reference is the Stage 0 frontend and the evaluator, which does not
    # share the frontend under test. Name it: a packaged CLI has Stage 2 built in.
    plain = {k: v for k, v in os.environ.items() if k not in ("SHIKI_STAGE2_BIN", "SHIKI_PIPELINE")}
    stage0 = ["--frontend", "stage0"]
    try:
        if e.kind == "check":
            command = [str(cli), "check", "example_main.shiki", "--format", "json"]
            record["interpreter"] = execute(command + stage0, root, plain)
            record["native"] = execute(command, root)
            record["outcome"], record["detail"] = judge_check(record["interpreter"], record["native"])
            return record
        reference = execute([str(cli), "run", "example_main.shiki", "--format", "json", *stage0], root, plain)
        core = build(cli, root, "core", extra_env)
        native = execute([str(root / "core.exe"), "--format=json"], root) if core["exit"] == 0 and core["executable"] else None
        outcome, detail = judge(core, reference, native)
        record.update(interpreter=reference, core=core, native=native, outcome=outcome, detail=detail)
        if auto:
            both = build(cli, root, "auto", extra_env)
            record.update(auto=both, autoRoute=both.get("actualRoute"))
            record["routeProblem"] = route_problem(core, both) or auto_differs(root, core, both, native, ["--format=json"])
        return record
    finally:
        shutil.rmtree(root, ignore_errors=True)


def classify(records, manifest, known=None):
    """Attach a status to every record and return the problems. `known` are the
    ids of all examples when `records` cover only a part of them."""
    problems = []
    entries = manifest["examples"]
    for r in records:
        entry = entries.get(r["id"])
        if r.get("routeProblem"):
            r["status"] = "unclassified"
            problems.append(("route", r["id"], r["routeProblem"]))
            continue
        if r["outcome"] == "check_only":
            r["status"] = "intentional_out_of_scope"
            r["why"] = "declares no entry point: nothing to execute; both frontends accept it"
            if entry:
                problems.append(("promoted", r["id"], "remove its entry"))
        elif r["outcome"] == "pass":
            r["status"] = "pass"
            if entry:
                problems.append(("promoted", r["id"], "passes now: remove its entry"))
        elif entry is None or r["outcome"] not in OUTCOMES:
            r["status"] = "unclassified"
            problems.append((r["outcome"], r["id"], f"{r['location']}: {r['detail']}"))
        else:
            r["status"] = entry["status"]
            r["why"] = entry.get("reason", "")
            r["issue"] = entry.get("issue")
            for name, was, now in (
                ("outcome", entry["outcome"], r["outcome"]),
                ("diagnostic", entry["diagnostic"], r["detail"]),
                # An allowed difference is one exact output, not any output.
                ("native", entry.get("native"), entry.get("native") and r.get("native") and observed(r["native"])),
            ):
                if was != now:
                    problems.append(("changed", r["id"], f"{name} {was!r} became {now!r}"))
    if known is None:
        known = {r["id"] for r in records}
    problems += [("stale", key, "no such example") for key in entries if key not in known]
    return problems


def require_complete(records, chosen):
    """One record per example, none missing and none twice."""
    counts = Counter(r["id"] for r in records)
    wrong = [e.id for e in chosen if counts[e.id] != 1]
    if wrong or len(records) != len(chosen):
        raise ValueError(f"expected one record per example: {wrong or sorted(counts)}")


def unique(pairs):
    found = dict(pairs)
    if len(found) != len(pairs):
        raise ValueError(f"keys that occur twice: {[k for k, n in Counter(k for k, _ in pairs).items() if n > 1]}")
    return found


def load_json(path):
    """Python keeps the last of two equal keys, which would hide an entry."""
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)


def shard(value):
    """K/N with 1 <= K <= N, as (K, N)."""
    found = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", value)
    if not found or int(found[1]) > int(found[2]):
        raise argparse.ArgumentTypeError(f"{value!r} is not K/N with 1 <= K <= N")
    return int(found[1]), int(found[2])


def select(every, part, only, ids):
    """The items of a shard whose ids match `only`. Fewer than one is an error: a
    check of nothing would succeed."""
    twice = [k for k, n in Counter(i for e in every for i in ids(e)).items() if n > 1]
    if twice:
        raise ValueError(f"inputs with the same id: {twice}")
    chosen = [e for i, e in enumerate(every) if i % part[1] == part[0] - 1]
    if only:
        chosen = [e for e in chosen if any(re.search(only, i) for i in ids(e))]
    if not chosen:
        raise SystemExit(f"nothing to check: shard {part[0]}/{part[1]} of {len(every)} inputs, --only {only}")
    return chosen


def load_manifest(path, section="examples"):
    manifest = {"examples": load_json(path)[section]}
    for key, entry in manifest["examples"].items():
        if entry.get("status") not in STATUSES:
            raise ValueError(f"{key}: status {entry.get('status')!r}")
        if not entry.get("reason") or not entry.get("diagnostic"):
            raise ValueError(f"{key}: needs a reason and its expected diagnostic")
        if entry.get("outcome") not in OUTCOMES:
            raise ValueError(f"{key}: outcome {entry.get('outcome')!r}")
        # A wrong output is excused only as it was recorded.
        pinned = entry.get("native")
        if entry["outcome"] == "rejected" and pinned is not None:
            raise ValueError(f"{key}: a rejected example has no native output")
        if entry["outcome"] != "rejected" and (not isinstance(pinned, dict) or sorted(pinned) != sorted(STREAMS)):
            raise ValueError(f"{key}: needs the exact native exit, stdout and stderr")
        if entry["status"] == "assigned_issue" and not re.fullmatch(r"#\d+", entry.get("issue") or ""):
            raise ValueError(f"{key}: needs the owning issue")
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--report", type=Path, default=ROOT / "target/native-coverage.json")
    parser.add_argument("--only", help="regular expression over example locations")
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--shard", type=shard, default="1/1", help="K/N: every N-th example")
    parser.add_argument("--auto", action="store_true", help="also build and check with `--pipeline auto`")
    args = parser.parse_args()
    if not os.environ.get("SHIKI_STAGE2_BIN") and not os.environ.get("SHIKI_EMBEDDED_STAGE2"):
        print("warning: SHIKI_STAGE2_BIN is unset; only a packaged CLI has Stage 2", file=sys.stderr)
    args.cli = args.cli.resolve()
    every = examples()
    chosen = select(every, args.shard, None, lambda e: [e.id])
    if args.only:
        chosen = [e for e in chosen if re.search(args.only, e.location)] or parser.error(f"--only {args.only}: no such example")
    with tempfile.TemporaryDirectory(prefix="shiki-coverage-") as tmp:
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            records = list(pool.map(lambda e: compare(e, args.cli, Path(tmp), args.auto), chosen))
    require_complete(records, chosen)
    problems = classify(records, load_manifest(args.manifest), {e.id for e in every})
    totals = Counter(r["status"] for r in records)
    sha = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    report = {
        "schemaVersion": 2,
        "sha": sha,
        "extracted": len(every),
        "compared": len(records),
        "totals": dict(sorted(totals.items())),
        "problems": [dict(zip(("kind", "id", "detail"), p)) for p in problems],
        "examples": records,
    }
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    for kind, key, detail in problems:
        print(f"{kind}: {key}: {detail}", file=sys.stderr)
    print(f"{len(every)} extracted, {len(records)} compared: "
          + ", ".join(f"{k} {v}" for k, v in sorted(totals.items())) + f"; {len(problems)} problems")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
