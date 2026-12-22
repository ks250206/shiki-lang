#!/usr/bin/env python3
"""Routes, outputs and timings of the 12 Phase 12 programs (#580).

The programs are the LangArena runner in benchmarks/langarena and the 11 entries of
ks250206/benchmarks-shiki at 5c9e6c6. Inputs, output normalisation and expected
files come from that unmodified checkout. LangArena references come from
kostya/LangArena at d16f6f6.

    python3 scripts/bench_external.py --external DIR --check
    python3 scripts/bench_external.py --external DIR --langarena DIR \\
        --baseline-cli OLD/shiki --json report.json
    python3 scripts/bench_external.py --external DIR --diagnostics

Every program is built with --pipeline auto and --pipeline core, and both are
verified. If the two binaries are identical, only core is timed. A run whose
output differs from the expected file is reported as a failure and never timed.
Rounds visit the implementations in alternating order after the warmups.

--diagnostics negates each assertion of the external programs in turn and
requires the native binary to fail exactly like the interpreter.

Go may fuse x*y+z on arm64, which changes the last bits that the SciMark and
Julia references assert. The Go references are built with fusion off there.
"""
import argparse
import importlib.util
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from native_measure import ROOT, build, clean_env, digest, file_digest, metadata, observed, summary

EXTERNAL_SHA = "5c9e6c6"
LANGARENA_SHA = "d16f6f6"
ARENA = "langarena/main"
ARENA_DIR = ROOT / "benchmarks/langarena"
TASK_RE = re.compile(r"^(\S+): (\S+) in ([0-9.]+)s$", re.M)
ASSERT_RE = re.compile(r"^(\s*assert )(.+)$", re.M)
# An empty match pattern of the compiler's bisect hash: no expression may fuse.
GO_FLAGS = ["-gcflags=all=-d=fmahash=n"] if platform.machine() in ("arm64", "aarch64") else []
SUMMARY_RE = re.compile(r"^Summary: ([0-9.]+)s?, (\d+), (\d+), (\d+)$", re.M)


def pinned(folder, sha):
    """Refuse another revision or locally edited tracked files."""
    def git(*args):
        return subprocess.check_output(["git", "-C", folder, *args], text=True).strip()
    head = git("rev-parse", "HEAD")
    if not head.startswith(sha):
        raise SystemExit(f"{folder}: expected {sha}, found {head}")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise SystemExit(f"{folder}: tracked files were modified")
    return head


def external_module(folder):
    spec = importlib.util.spec_from_file_location("compare_langs", folder / "tools/compare_langs.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module


def arena_result(text, names):
    """All 50 tasks in order, each OK, and a matching summary."""
    tasks = TASK_RE.findall(text)
    total = SUMMARY_RE.search(text)
    ok = ([t[0] for t in tasks] == names and all(t[1] == "OK" for t in tasks)
          and total is not None
          and total.groups()[1:] == (str(len(names)), str(len(names)), "0"))
    return ok, {n: float(s) for n, _, s in tasks}, float(total[1]) if total else None


class Program:
    def __init__(self, name, source, cwd, args, verify):
        self.name, self.source, self.cwd, self.args, self.verify = name, source, cwd, args, verify


def programs(external, module, inputs, needle):
    result = []
    names = [c["name"] for c in json.loads((ARENA_DIR / inputs).read_text())]
    if needle in ARENA:
        def arena(text):
            ok, tasks, total = arena_result(text, names)
            return ok, dict(tasks=tasks, internalSeconds=total)
        result.append(Program(ARENA, ARENA_DIR / "main.shiki", ARENA_DIR,
                              ["--policy", "policy.json", "--", inputs], arena))
    for b in module.BENCHMARKS:
        if needle not in b.name:
            continue
        expected = (module.EXPECTED_DIR / f"{b.slug}.txt").read_text()

        def check(text, expected=expected, metric=b.metric):
            extra = {}
            if metric == "scimark_mflops" and (m := module.SCIMARK_RE.search(text)):
                extra["mflops"] = float(m[1])
            return module.normalise(text) == expected, extra
        args = (["--policy", b.policy, "--"] if b.policy else []) + b.args
        program = Program(b.name, external / b.suite / b.shiki, external / b.suite, args, check)
        program.bench = b
        result.append(program)
        if b.suite == "1brc":
            module.ensure_onebrc_data({"PYTHON": sys.executable}, module.ONEBRC_ROWS)
    return result


def run(cmd, program, cwd=None):
    """One process: wall time, peak RSS and verified output."""
    cwd = cwd or program.cwd
    # With this set, a bundled runner first asks that compiler to prepare its
    # source, which adds up to 0.4 s to a launch.
    env = clean_env()
    env.pop("SHIKI_STAGE2_BIN", None)
    # observed() inherits the directory, so change it only around the spawn.
    before = Path.cwd()
    os.chdir(cwd)
    try:
        result, _, wall, rss = observed([str(c) for c in cmd], env)
    finally:
        os.chdir(before)
    text = result.stdout.decode(errors="replace")
    ok, extra = program.verify(text) if not result.returncode else (False, {})
    row = dict(verified=ok, wallNs=wall, peakRssBytes=rss, **extra)
    if not ok:
        row["error"] = (f"exit {result.returncode}: " + result.stderr.decode(errors="replace")[-1500:]
                        or text[-1500:]) if result.returncode else "output mismatch: " + text[-1500:]
    return row


def go_build(package, module_dir, out):
    # The hash option logs every candidate expression, so show output on failure only.
    done = subprocess.run(["go", "build", "-buildvcs=false", *GO_FLAGS, "-o", out, package],
                          cwd=module_dir, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if done.returncode:
        raise SystemExit(f"go build {package}: " + done.stdout.decode(errors="replace")[-2000:])
    return out


def implementations(program, args, work):
    """name -> (command, cwd, build record). Shiki routes come first."""
    folder = work / program.name.replace("/", "_")
    profile = args.cli.parent.name
    found = {}

    def shiki(label, cli, route, env=None):
        saved = {k: os.environ.get(k) for k in env or {}}
        for k, v in (env or {}).items():
            os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)
        try:
            row, exe = build(cli, program.source, b"", folder / label, route, "cold",
                             "reachability", metadata(profile))
        finally:
            for k, v in saved.items():
                os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)
        record = {k: row.get(k) for k in ("requestedRoute", "actualRoute", "frontend", "reason",
                                          "diagnostic", "binaryBytes")}
        record.update(buildNs=row["build"]["medianNs"], inputSha256=row["inputSha256"],
                      span=row["trace"].get("span"),
                      binarySha256=file_digest(exe) if exe.is_file() else None)
        found[label] = ([exe, *program.args] if exe.is_file() else None, None, record)

    shiki("auto", args.cli, "auto")
    shiki("core", args.cli, "core")
    if args.check:
        return found
    if args.stage0:
        # The bundled runner of ADR 0314 with this revision's evaluator.
        shiki("legacy", args.cli, "legacy")
    if args.baseline_cli:
        shiki("baseline", args.baseline_cli, "auto", {"SHIKI_STAGE2_BIN": None})
    if program.name == ARENA:
        if args.langarena:
            inputs = args.langarena / args.inputs
            if shutil.which("go"):
                folder.mkdir(parents=True, exist_ok=True)
                exe = go_build(".", args.langarena / "golang", folder / "go")
                found["go"] = ([exe, inputs], args.langarena / "golang", None)
            if "python" not in args.skip:
                found["python"] = ([args.python, args.langarena / "python/main.py", inputs],
                                   args.langarena / "python", None)
        return found
    b = program.bench
    if shutil.which("go"):
        exe = go_build(b.go, args.external, folder / "go")
        found["go"] = ([exe, *b.args], None, None)
    if "python" not in args.skip:
        found["python"] = ([args.python, args.external / b.python, *b.args], None, None)
    return found


def measure(program, impls, warmup, iterations):
    rows = {}
    for label, (cmd, _, record) in impls.items():
        rows[label] = dict(build=record, verified=None, samples=[], warmup=0)
        if cmd is None:
            rows[label].update(verified=False, error=(record or {}).get("diagnostic") or "no executable")
    live = [k for k, v in impls.items() if v[0]]
    for timed, rounds in ((False, warmup), (True, iterations)):
        for i in range(rounds):
            for label in reversed(live) if i % 2 else list(live):
                row = rows[label]
                if row["verified"] is False:
                    continue
                cmd, cwd, _ = impls[label]
                sample = run(cmd, program, cwd)
                row["verified"] = sample.pop("verified")
                if not row["verified"]:
                    row["error"] = sample["error"]
                elif timed:
                    row["samples"].append(sample)
                else:
                    row["warmup"] += 1
        # The warmup verified both routes; time identical binaries once.
        builds = [rows[k]["build"] for k in ("auto", "core")]
        # Failed builds have no hash and are not in live.
        same = builds[0]["binarySha256"] and builds[0]["binarySha256"] == builds[1]["binarySha256"]
        if not timed and same and "auto" in live:
            rows["auto"]["sameBinaryAs"] = "core"
            live.remove("auto")
    for row in rows.values():
        s = row["samples"]
        row["wall"] = summary([x["wallNs"] for x in s])
        row["peakRssBytes"] = max((x["peakRssBytes"] or 0 for x in s), default=None)
        for key in ("internalSeconds", "mflops"):
            if s and key in s[0]:
                row[key] = summary([x[key] for x in s])
        if s and "tasks" in s[0]:
            row["tasks"] = {t: summary([x["tasks"][t] for x in s]) for t in s[0]["tasks"]}
            for x in s:
                del x["tasks"]
    return rows


def diagnostic(program, m, source, args, module, work):
    """Negate one assertion in a copy of its suite; return (name, stderr, mismatch)."""
    line = source.count("\n", 0, m.start(2)) + 1
    name, text = f"{program.name}:{line}", m[2]
    # Keep a plain comparison, so that both operands are reported.
    broken = (text.replace(" == ", " != ") if text.count(" == ") == 1 and "&&" not in text
              else f"!({text})")
    folder = work / f"{program.source.stem}-{line}"
    folder.mkdir()
    for path in program.cwd.iterdir():
        if path.suffix in (".shiki", ".json"):
            shutil.copy(path, folder)
    path = folder / program.source.name
    path.write_text(source[:m.start(2)] + broken + source[m.end(2):])
    row, exe = build(args.cli, path, b"", folder / "core", "core", "cold",
                     "reachability", metadata(args.cli.parent.name))
    if (row["frontend"], row["actualRoute"]) != ("stage2", "core") or not exe.is_file():
        return name, "", row.get("diagnostic") or f"route {row['frontend']} {row['actualRoute']}"
    for style in ([], ["--format=json"]):
        want, got = [
            (r.returncode, module.normalise(r.stdout), r.stderr) for r in
            (subprocess.run(list(map(str, cmd)), cwd=folder, env=clean_env(), capture_output=True, text=True)
             for cmd in ([args.cli, "run", path.name, "--target", "interpreter", *style, *program.args],
                         [exe, *style, *program.args]))]
        if want != got or want[0] == 0 or "SHK-R003" not in want[2]:
            return name, "", f"{style}\n  interpreter {want}\n  core        {got}"
        if not style:
            shown = got[2].strip()
    return name, shown, None


def diagnostics(selected, args, module, work):
    """Core and the interpreter must report every failing assertion alike."""
    jobs = [(p, m, source, args, module, work) for p in selected
            for source in [p.source.read_text()] for m in ASSERT_RE.finditer(source)]
    with ThreadPoolExecutor(4) as pool:
        rows = list(pool.map(lambda job: diagnostic(*job), jobs))
    for name, shown, _ in rows:
        print(f"{name}: {shown or 'MISMATCH'}")
    if failed := [f"{name}: {error}" for name, _, error in rows if error]:
        raise SystemExit("\n".join(failed))
    print(f"{len(rows)} failure diagnostics agree")


def table(report):
    labels = list(dict.fromkeys(k for p in report["programs"].values() for k in p))
    print("| Program | auto route | core route | " + " | ".join(labels) + " |")
    print("|---|---|---|" + "---:|" * len(labels))
    for name, rows in report["programs"].items():
        cells = []
        for label in labels:
            row = rows.get(label)
            if not row:
                cells.append("—")
            elif not row["verified"]:
                cells.append("FAIL")
            elif not row["samples"]:
                cells.append("= core" if "sameBinaryAs" in row else "OK")
            else:
                w = row["wall"]
                cells.append(f"{w['medianNs'] / 1e6:.1f} ({w['minNs'] / 1e6:.1f}–{w['maxNs'] / 1e6:.1f})")
        routes = [f"{b['frontend']} {b['actualRoute']}" for b in
                  (rows["auto"]["build"], rows["core"]["build"])]
        print(f"| {name} | {routes[0]} | {routes[1]} | " + " | ".join(cells) + " |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--external", type=Path, required=True, help="benchmarks-shiki checkout")
    parser.add_argument("--langarena", type=Path, help="kostya/LangArena checkout for Go and Python")
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--baseline-cli", type=Path, help="CLI of an earlier revision, built with its default route")
    parser.add_argument("--stage0", action="store_true", help="also time this revision with --pipeline legacy")
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--skip", action="append", default=[], choices=["python"])
    parser.add_argument("--filter", default="", help="only programs containing this text")
    parser.add_argument("--inputs", default="test.js", choices=["test.js", "run.js"], help="LangArena inputs")
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--check", action="store_true", help="only verify routes and outputs")
    parser.add_argument("--diagnostics", action="store_true", help="only compare failing assertions")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if args.warmup < 1 or args.iterations < 1:
        parser.error("need at least one warmup and one round")
    for key in ("external", "langarena", "cli", "baseline_cli"):
        if getattr(args, key):
            setattr(args, key, getattr(args, key).resolve())
    if os.name == "posix":
        os.umask(0o077)
    host = metadata(args.cli.parent.name)
    host.update(externalSha=pinned(args.external, EXTERNAL_SHA), cliSha256=file_digest(args.cli),
                langarenaSha=pinned(args.langarena, LANGARENA_SHA) if args.langarena else None,
                stage2Sha256=(file_digest(Path(p)) if (p := os.environ.get("SHIKI_STAGE2_BIN")) else None),
                python=subprocess.check_output([args.python, "--version"], text=True).strip(),
                go=(subprocess.check_output(["go", "version"], text=True).strip()
                    if shutil.which("go") else None),
                goFlags=GO_FLAGS, dataThreads=os.environ.get("SHIKI_DATA_THREADS"), loadBefore=os.getloadavg())
    module = external_module(args.external)
    selected = programs(args.external, module, args.inputs, args.filter)
    if not selected:
        parser.error("no program matches --filter")
    if args.diagnostics:
        with tempfile.TemporaryDirectory() as tmp:
            return diagnostics([p for p in selected if p.name != ARENA], args, module, Path(tmp))
    report = dict(schemaVersion=1, host=host, order="alternating", warmup=args.warmup,
                  iterations=0 if args.check else args.iterations, langarenaInputs=args.inputs, programs={})
    with tempfile.TemporaryDirectory() as tmp:
        for program in selected:
            print(program.name, file=sys.stderr, flush=True)
            impls = implementations(program, args, Path(tmp))
            report["programs"][program.name] = measure(
                program, impls, 1 if args.check else args.warmup, report["iterations"])
    host["loadAfter"] = os.getloadavg()
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n")
    table(report)
    failed = [f"{name} [{label}]: {row['error']}" for name, rows in report["programs"].items()
              for label, row in rows.items() if not row["verified"]]
    failed += [f"{name} [{label}]: route {row['build']['frontend']} {row['build']['actualRoute']}: "
               f"{row['build']['reason']}"
               for name, rows in report["programs"].items()
               for label, row in rows.items() if label in ("auto", "core")
               and (row["build"]["frontend"], row["build"]["actualRoute"]) != ("stage2", "core")]
    if failed:
        raise SystemExit("\n".join(failed))


if __name__ == "__main__":
    main()
