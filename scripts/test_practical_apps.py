"""Run tests/apps on every output target and classify the result (#663).

Each app has an expected stdout, stderr and exit status that tests/apps/oracle.py derives without
running Shiki. A target counts as passed only when the *route* is verified as well:

  interpreter  the route record of `shiki run --target interpreter`
  native       `--pipeline core`, every field of its route record, an executable of this platform, and
               no bundled runner (ADR 0314) in it
  js, wasm-gc, wasip2
               the standalone Stage 2 compiler without a parent host. It has nothing to hand the
               program to, so an artifact can only be its own direct output. SHIKI_PIPELINE_TRACE is
               deliberately not set here: it changes the route of these targets (#635). The published
               file itself is checked and executed, never a second compilation.

Known gaps live in tests/apps/known.json as exact fingerprints with their owning issue. An unlisted
failure, a failure that differs in any part and a listed gap that now passes all fail the run.

  SHIKI_STAGE2_BIN=target/selfhost-bootstrap/standalone/stage2 \\
    python3 scripts/test_practical_apps.py --json target/apps.json
"""
import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from pathlib import Path

from native_measure import ROOT, file_digest, metadata

APPS = ROOT / "tests/apps"
TARGETS = ("interpreter", "native", "js", "wasm-gc", "wasip2")
STATUSES = ("pass", "rejected", "runtime_mismatch", "route_mismatch", "timeout", "tool_unavailable")
TOOLS = {"js": "node", "wasm-gc": "node", "wasip2": "wasmtime"}
WASM_FEATURES = "gc=y,function-references=y,exceptions=y"
# A bundled runner holds this marker as a constant and after its snapshot (crates/shiki-cli/src/bundle.rs).
# On macOS the code signature follows the snapshot, so the end of the file is not enough to look at.
BUNDLE_MAGIC = b"SHIKI_BUNDLE_V1\0"
# Variables that select another compiler route or change what a run prints.
ROUTE_ENV = ("SHIKI_PIPELINE", "SHIKI_PIPELINE_TRACE", "SHIKI_FRONTEND", "SHIKI_STAGE2_HANDOFF",
             "SHIKI_TEST_FORCE_LEGACY_FALLBACK", "SHIKI_DIAGNOSTIC_FORMAT", "SHIKI_NATIVE_TIMINGS",
             "SHIKI_NATIVE_COUNTS", "SHIKI_NATIVE_INSTRUMENT", "SHIKI_OPT_DISABLE", "SHIKI_CACHE_TRACE",
             "SHIKI_WASMGC_JS_STRING")
POSIX = hasattr(os, "wait4") and hasattr(os, "killpg")
EXE = ".exe" if sys.platform == "win32" else ""


@dataclass
class Outcome:
    code: int
    stdout: bytes
    stderr: bytes
    elapsed_ms: float
    peak_rss: int | None
    timed_out: bool = False

    def cost(self):
        return {"elapsedMs": round(self.elapsed_ms, 1), "peakRssBytes": self.peak_rss}


def execute(argv, cwd, timeout, env=None):
    """Run one process group to completion. A timeout kills the whole group, so a compiler's node or
    wasmtime child cannot survive it. Output goes to files: a pipe held by a survivor would block."""
    argv = [str(a) for a in argv]
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic()
        child = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                 **({"start_new_session": True} if POSIX else {}))
        code, rss, timed_out = (wait_group if POSIX else wait_tree)(child, timeout)
        elapsed = (time.monotonic() - start) * 1000
        out.seek(0)
        err.seek(0)
        return Outcome(code, out.read(), err.read(), elapsed, rss, timed_out)


def wait_group(child, timeout):
    expired = threading.Event()

    def expire():
        expired.set()
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass

    timer = threading.Timer(timeout, expire)
    timer.start()
    try:
        _, status, usage = os.wait4(child.pid, 0)
        # Not derived from the exit status: a shell can report its killed child and exit normally.
        timed_out = expired.is_set()
    finally:
        timer.cancel()
    child.returncode = os.waitstatus_to_exitcode(status)
    return child.returncode, usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024), timed_out


def wait_tree(child, timeout):
    """Windows has neither wait4 nor process groups to signal. The peak RSS is not measured there."""
    try:
        return child.wait(timeout), None, False
    except subprocess.TimeoutExpired:
        if sys.platform == "win32":
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(child.pid)], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=False)
        child.kill()
        return child.wait(), None, True


def crashed(code):
    """Ended by a signal, or by an NTSTATUS error on Windows."""
    return code < 0 or code >= 0xC0000000


def write_text(path, text):
    path.write_bytes(text.encode("utf-8"))  # No newline translation: positions and output are compared exactly.


def clean_env(**extra):
    # A backtrace would follow the diagnostic on stderr.
    return {**{k: v for k, v in os.environ.items() if k not in ROUTE_ENV}, "SHIKI_BACKTRACE": "0", **extra}


# --- Manifest -------------------------------------------------------------------------------------

@dataclass
class App:
    id: str
    source: Path
    stdout: bytes
    stderr: bytes
    exit: int
    args: list
    policy: dict | None
    files: dict
    covers: str
    timeout: float


def trap_text(source, trap):
    """`file:line:column: error[CODE]: message` for the only occurrence of `needle` in the source."""
    text = source.read_text(encoding="utf-8")
    if text.count(trap["needle"]) != 1:
        raise ValueError(f"{source.name}: trap needle must occur once: {trap['needle']!r}")
    before = text[:text.index(trap["needle"]) + trap.get("offset", 0)]
    line, column = before.count("\n") + 1, len(before) - (before.rfind("\n") + 1) + 1
    return f"{source.name}:{line}:{column}: error[{trap['code']}]: {trap['message']}\n"


def load(root=APPS):
    data = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    apps = []
    for row in data["apps"]:
        source = (root / row["source"]).resolve()
        name = row.get("stdout", row["id"] + ".stdout")
        stderr = trap_text(source, row["trap"]) if "trap" in row else row.get("stderr", "")
        apps.append(App(row["id"], source, (root / name).read_bytes(), stderr.encode(), row.get("exit", 0),
                        row.get("args", []), row.get("policy"),
                        {k: root / v for k, v in row.get("files", {}).items()}, row["covers"],
                        row.get("timeoutSeconds", data["timeoutSeconds"])))
    if len({a.id for a in apps}) != len(apps):
        raise ValueError("duplicate app id")
    listed = {a.source for a in apps}
    if missing := [p.name for p in sorted(root.glob("*.shiki")) if p.resolve() not in listed]:
        raise ValueError(f"apps without a manifest entry: {missing}")
    known = json.loads((root / "known.json").read_text(encoding="utf-8"))["gaps"]
    check_known(known, {a.id for a in apps})
    return apps, known


def check_known(known, ids):
    """Every entry is an exact fingerprint with an owner. A gap that no issue covers must say so with
    `triage` instead of borrowing an issue number."""
    for app, gaps in known.items():
        for target, gap in gaps.items():
            where, print_ = f"{app} on {target}", gap.get("fingerprint", {})
            if app not in ids or target not in TARGETS:
                raise ValueError(f"known gap for an unknown app or target: {where}")
            shape = {("build", "rejected"): "message", ("run", "runtime_mismatch"): "allowed_diff"}.get(
                (print_.get("phase"), print_.get("status")))
            if shape is None or set(print_) != {"phase", "status", "diagnostic_code", "exit_code", shape} \
                    or not print_[shape]:
                raise ValueError(f"known gap needs a complete fingerprint: {where}")
            if shape == "allowed_diff" and not all(
                    k in ("stdout", "stderr") and set(v) == {"expected", "actual"} for k, v in print_[shape].items()):
                raise ValueError(f"allowed_diff needs the expected and actual text of each stream: {where}")
            owned = bool(gap.get("issues")) and all(isinstance(i, int) for i in gap["issues"])
            triaged = gap.get("triage") == "new-issue-candidate" and gap.get("group") \
                and isinstance(gap.get("epic_context"), int)
            if owned == bool(triaged) or "issues" in gap and "triage" in gap:
                raise ValueError(f"known gap needs either owning issues or a triage group: {where}")


# --- Verdicts -------------------------------------------------------------------------------------

def first_difference(actual, expected):
    a, b = actual.decode(errors="replace").splitlines(), expected.decode(errors="replace").splitlines()
    for i in range(max(len(a), len(b))):
        x, y = (rows[i] if i < len(rows) else "<missing>" for rows in (a, b))
        if x != y:
            return f"line {i + 1}: got {x[:200]!r}, expected {y[:200]!r}"
    return "line endings or trailing newline differ"


def diagnostic_code(text):
    found = re.search(r"SHK-[A-Z]\d{3}", text)
    return found[0] if found else None


def expected_exit(app, target):
    """The exit status that `app` must have on `target`. A published wasip2 command only knows success
    and failure (ADR 0335, `wasi:cli/exit.exit`), so there every other status is exactly 1. The report
    marks these rows, and stderr must still be exact."""
    return int(app.exit != 0) if target == "wasip2" else app.exit


def judge(outcome, app, target="native"):
    """The outcome fields of one execution. stdout, stderr and the exit status must all be exact."""
    stderr = outcome.stderr.decode(errors="replace")
    row = {"phase": "run", "exitCode": outcome.code, "diagnosticCode": diagnostic_code(stderr), "run": outcome.cost()}
    want = expected_exit(app, target)
    if want != app.exit:
        row["exitSemantics"] = f"success or failure only (ADR 0335): exit {app.exit} becomes {want}"
    if outcome.timed_out:
        return dict(row, status="timeout", reason=f"exceeded {app.timeout:g} s")
    differences, problems = {}, []
    for name in ("stdout", "stderr"):
        actual, expected = getattr(outcome, name), getattr(app, name)
        if actual != expected:
            differences[name] = {"expected": expected.decode(errors="replace"), "actual": actual.decode(errors="replace")}
            problems.append(f"{name} " + first_difference(actual, expected))
    if outcome.code != want:
        problems.append(f"exit {outcome.code}, expected {want}")
    if not problems:
        return dict(row, status="pass", reason=None)
    return dict(row, status="runtime_mismatch", reason="; ".join(problems), differences=differences)


def executable_format(path):
    """'mach-o', 'elf' or 'pe' for a linked program, otherwise None. Objects and scripts are None."""
    with path.open("rb") as stream:
        head = stream.read(4096)
    if head[:4] == b"\xcf\xfa\xed\xfe" and head[12:16] == b"\x02\0\0\0":  # MH_EXECUTE
        return "mach-o"
    if head[:4] == b"\x7fELF" and head[16:18] in (b"\x02\0", b"\x03\0"):   # ET_EXEC, ET_DYN
        return "elf"
    start = int.from_bytes(head[60:64], "little")
    if head[:2] == b"MZ" and head[start:start + 4] == b"PE\0\0":
        return "pe"
    return None


NATIVE_FORMAT = {"darwin": "mach-o", "win32": "pe"}.get(sys.platform, "elf")
CORE_ROUTE = {"command": "build", "target": "native", "requestedPipeline": "core", "requestedRoute": "core",
              "actualRoute": "core", "frontend": "stage2"}


def native_route(trace, executable):
    """Two independent facts: what the compiler recorded, and what the binary is. Returns
    (route, problem). `--pipeline auto` succeeds with a bundled interpreter, so an exit status of 0
    says nothing about the Core path."""
    lines = trace.read_text(encoding="utf-8").splitlines() if trace.is_file() else []
    try:
        record, = map(json.loads, lines)
        route = {**{k: record.get(k) for k in CORE_ROUTE}, "reason": record.get("reason")}
    except (ValueError, AttributeError):
        return {"actualRoute": None}, f"expected one route record, found {len(lines)}: {lines[:2]}"
    expected = dict(CORE_ROUTE)
    if executable.is_file():
        route["executableFormat"] = executable_format(executable)
        route["bundledRunner"] = BUNDLE_MAGIC in executable.read_bytes()
        expected.update(executableFormat=NATIVE_FORMAT, bundledRunner=False)
    wrong = {k: route[k] for k, v in expected.items() if route[k] != v}
    return route, f"not the Stage 2 Core route: {wrong}" if wrong else None


def leb128(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        value, shift, at = value | (byte & 127) << shift, shift + 7, at + 1
        if byte < 128:
            return value, at


def command_export(data):
    """The name of the only export of a component. A Shiki command has exactly one (ADR 0335)."""
    at, found = 8, []
    while at < len(data):
        section, (size, at) = data[at], leb128(data, at + 1)
        if at + size > len(data):
            raise IndexError("section past the end")
        if section == 11:
            count, name = leb128(data, at)
            length, start = leb128(data, name + 1)
            found.append((count, data[start:start + length].decode(errors="replace")))
        at += size
    return found[0][1] if len(found) == 1 and found[0][0] == 1 else None


def wasm_problem(target, data):
    """Why a published file is not a direct artifact of `target`, or None."""
    if target == "wasip2":
        if data[:8] != b"\0asm\x0d\0\x01\0":
            return f"not a component: header {data[:8].hex()}"
        try:
            name = command_export(data)
        except IndexError:
            return "truncated component"
        if not re.fullmatch(r"wasi:cli/run@0\.2\.\d+", name or ""):
            return f"not a WASI 0.2 command: its export is {name!r}"
    else:
        if data[:8] != b"\0asm\x01\0\0\0":
            return f"not a core module: header {data[:8].hex()}"
        if b"wasi_snapshot_preview1" in data:
            return "a WASI Preview 1 module, not a WasmGC module for the ES host"
    return "contains the bundled runner" if b"shiki_abi_version" in data else None


# A std module backed by a Rust provider links an archive that a separate cargo build produces. Without
# it a build says nothing about the compiler, so it is a missing tool and not a gap.
MISSING_PROVIDERS = re.compile(r"cannot (read shiki_providers\.wasm|stage native object): .*\(os error [23]\)")
NATIVE_PREFIX = "stage2 unsupported: --pipeline core does not support this native build: "
# The verifier names the function, block, instruction and span that it stopped at.
VERIFIER_PLACE = re.compile(r"(?<=Core verification )f\d+ - (?:[a-z]\d+ )*@\d+:\d+\.\.\d+ ")


def rejection(outcome):
    """The outcome fields of a refused build. The message is that of the first diagnostic without path
    and position, which move with every edit of the app or of std."""
    text = outcome.stderr.decode(errors="replace").strip()
    row = {"phase": "build", "status": "rejected", "exitCode": outcome.code, "diagnosticCode": None}
    if missing := MISSING_PROVIDERS.search(text):
        return dict(row, status="tool_unavailable", message=missing[0],
                    reason=f"provider archive is not built ({missing[0]}); see tests/apps/README.md")
    lines = text.splitlines()
    line = next((s for s in lines if "SHK-" in s), lines[0] if lines else None)
    if line is None:
        message = f"compiler exited {outcome.code} without a diagnostic"
    elif found := re.search(r"(?:error\[)?(SHK-[A-Z]\d{3})(?:\]:)?(?: \d+:\d+:\d+)? ?", line):
        row["diagnosticCode"] = found[1]
        message = VERIFIER_PLACE.sub("", line[found.end():].removeprefix(NATIVE_PREFIX)).strip()
    else:
        message = line.strip()
    return dict(row, message=message, reason=" ".join(filter(None, [row["diagnosticCode"], message])))


def fingerprint(row):
    """Everything about a failure that must stay the same for it to be the recorded one."""
    out = {"phase": row["phase"], "status": row["status"], "diagnostic_code": row["diagnosticCode"],
           "exit_code": row["exitCode"]}
    if row["phase"] == "build":
        return {**out, "message": row["message"]}
    return {**out, "allowed_diff": row.get("differences", {})}


def verdict(row, gap):
    """How a result relates to known.json. Only `ok`, `known` and `skipped` are acceptable."""
    if row["status"] == "tool_unavailable":
        return "skipped"
    if gap is None:
        return "ok" if row["status"] == "pass" else "unexpected"
    if row["status"] == "pass":
        return "fixed"  # The gap must be removed, so that a later regression is seen.
    if row["status"] not in ("rejected", "runtime_mismatch"):
        return "changed"
    return "known" if fingerprint(row) == gap["fingerprint"] else "changed"


# --- Targets --------------------------------------------------------------------------------------

def wasi_grants(policy, base):
    """The preopens that the host makes from a `files` policy: one per operation class, in this order and
    from descriptor 3, each named to the guest (ADR 0335, crates/shiki-cli/src/backend/wasi_policy.rs)."""
    if policy is None:
        return []
    if set(policy) != {"files"}:
        raise ValueError(f"only `files` policies are supported here: {sorted(policy)}")
    root = (base / policy["files"]["root"]).resolve()
    classes = [c for c in ("read", "create", "modify") if c in policy["files"]["allow"]]
    return [arg for fd, name in enumerate(classes, 3)
            for arg in (f"--dir={root}::/{name}", f"--env=SHIKI_WASI_{name.upper()}={fd}")]


# The ES host is not part of the published module. These are the files that `shiki run` unpacks.
BACKEND = ROOT / "crates/shiki-cli/src/backend"
ES_HOST = {"javascript/fmath.mjs": "javascript/fmath.mjs", "javascript/regex.mjs": "javascript/regex.mjs",
           **{f"wasmgc/{n}.mjs": f"wasmgc/{n}.mjs" for n in ("host", "crypto", "json", "regex")},
           "wasmgc/run.mjs": "wasmgc.js"}


def unpack_es_host(work):
    for name, origin in ES_HOST.items():
        path = work / "es-host" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(BACKEND / origin, path)
    return work / "es-host/wasmgc/run.mjs"


def with_trap(outcome, report, source):
    """The ES host reports a trap as data. Print it as the CLI does (compiler_host.rs)."""
    if not report.is_file() or outcome.timed_out:
        return outcome
    _, file, start, _, code, message = json.loads(report.read_text(encoding="utf-8"))[0]
    if file:
        line = f"{code} in file {file} at byte {start}: {message}\n"
    else:
        before = source.read_bytes()[:start].decode("utf-8")
        line = f"{source.name}:{before.count(chr(10)) + 1}:{len(before) - before.rfind(chr(10))}: error[{code}]: {message}\n"
    return replace(outcome, code=1, stderr=outcome.stderr + line.encode())


class Runner:
    def __init__(self, cli, stage2, build_timeout=120):
        self.cli, self.stage2, self.build_timeout = cli, stage2, build_timeout

    def compile(self, argv, work, **env):
        # A private cache: an artifact of another checkout must not stand in for this compiler.
        return execute(argv, work, self.build_timeout, clean_env(
            SHIKI_CACHE_DIR=str(work / "cache"), SHIKI_BUILD_CACHE=str(work / "cache"), **env))

    def launch(self, executable):
        return [executable]

    def prepare(self, app, work):
        source = work / app.source.name
        shutil.copyfile(app.source, source)
        for name, origin in app.files.items():
            (work / "files").mkdir(exist_ok=True)
            shutil.copyfile(origin, work / "files" / name)
        extra = []
        if app.policy is not None:
            write_text(work / "policy.json", json.dumps(app.policy))
            extra = ["--policy", "policy.json"]
        return source.name, extra, (["--", *app.args] if app.args else [])

    def refused(self, built, artifact):
        """The failure of a build, or None when it published the artifact."""
        if built.timed_out:
            return {"phase": "build", "status": "timeout", "exitCode": built.code, "diagnosticCode": None,
                    "reason": f"build exceeded {self.build_timeout} s"}
        return rejection(built) if built.code or not artifact.is_file() else None

    @staticmethod
    def misrouted(problem):
        return {"phase": "build", "status": "route_mismatch", "exitCode": 0, "diagnosticCode": None, "reason": problem}

    def interpreter(self, app, work):
        source, policy, args = self.prepare(app, work)
        # `run` prints a refused program and a failed run in the same way. Only `check` tells them apart.
        checked = self.compile([self.cli, "check", source], work, SHIKI_STAGE2_BIN=str(self.stage2))
        row = {"route": {"actualRoute": None}, "build": checked.cost()}
        if checked.timed_out or checked.code:
            return {**row, **self.refused(checked, work)}
        trace = work / "trace.jsonl"
        outcome = execute([self.cli, "run", source, "--target", "interpreter", *policy, *args], work,
                          app.timeout, clean_env(SHIKI_STAGE2_BIN=str(self.stage2), SHIKI_PIPELINE_TRACE=str(trace)))
        lines = trace.read_text(encoding="utf-8").splitlines() if trace.is_file() else []
        record = json.loads(lines[0]) if len(lines) == 1 else {}
        row["route"] = {k: record.get(k) for k in ("command", "target", "actualRoute", "frontend", "reason")}
        row.update(judge(outcome, app, "interpreter"))
        if row["status"] == "pass" and (record.get("command") != "run" or record.get("target") != "interpreter"
                                        or not record.get("actualRoute")):
            return {**row, **self.misrouted(f"no interpreter route record: {lines}")}
        return row

    def native(self, app, work, pipeline="core"):
        source, policy, args = self.prepare(app, work)
        trace, exe = work / "trace.jsonl", work / f"app{EXE}"
        built = self.compile([self.cli, "build", source, "--target", "native", "--pipeline", pipeline,
                              "--release", "-o", exe.name], work,
                             SHIKI_STAGE2_BIN=str(self.stage2), SHIKI_PIPELINE_TRACE=str(trace))
        route, problem = native_route(trace, exe)
        row = {"route": route, "build": built.cost()}
        if failure := self.refused(built, exe):
            return {**row, **failure}
        if problem:
            return {**row, **self.misrouted(problem)}
        return {**row, **judge(execute([*self.launch(exe), *policy, *args], work, app.timeout, clean_env()), app)}

    def direct(self, target, app, work):
        source, policy, args = self.prepare(app, work)
        artifact = work / ("app.mjs" if target == "js" else "app.wasm")
        # Only the Stage 2 binary: no SHIKI_STAGE2_HANDOFF, so it cannot ask a host to take over.
        built = self.compile([self.stage2, "build", source, "--target", target, "-o", artifact.name], work)
        row = {"route": {"actualRoute": None, "frontend": "stage2"}, "build": built.cost()}
        if failure := self.refused(built, artifact):
            return {**row, **failure}
        if target != "js" and (problem := wasm_problem(target, artifact.read_bytes())):
            return {**row, **self.misrouted(problem)}
        row["route"].update(actualRoute="stage2_direct", artifactSha256=file_digest(artifact))
        report = work / "trap.json"
        if target == "js":
            command = ["node", artifact.name, *policy, *args]
        elif target == "wasm-gc":
            # The host takes no arguments or policy yet, so an app that needs them cannot pass by accident.
            command = ["node", unpack_es_host(work), artifact, report, ""]
        else:
            command = ["wasmtime", "run", "-C", "cache=n", "-W", WASM_FEATURES + ",max-wasm-stack=8388608",
                       *wasi_grants(app.policy, work), artifact.name, *app.args]
        outcome = execute(command, work, app.timeout, clean_env())
        return {**row, **judge(with_trap(outcome, report, work / source), app, target)}

    def run(self, app, target, gap=None):
        tool = TOOLS.get(target)
        if tool and not shutil.which(tool):
            row = {"status": "tool_unavailable", "reason": f"{tool} is not on PATH", "route": {"actualRoute": None}}
        else:
            with tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp).resolve()
                if target in ("interpreter", "native"):
                    row = getattr(self, target)(app, work)
                else:
                    row = self.direct(target, app, work)
        owner = {k: v for k, v in (gap or {}).items() if k != "fingerprint"}
        return {"app": app.id, "target": target, **row, "verdict": verdict(row, gap), "owner": owner}


def owner_text(owner):
    if "triage" in owner:
        return f"{owner['triage']}: {owner['group']} (epic #{owner['epic_context']})"
    return " ".join(f"#{i}" for i in owner.get("issues", []))


def summarize(records):
    return {t: {s: n for s in STATUSES if (n := sum(r["target"] == t and r["status"] == s for r in records))}
            for t in TARGETS if any(r["target"] == t for r in records)}


def default_tools():
    """The built `shiki` and standalone Stage 2, whose names end in .exe on Windows."""
    return (ROOT / f"target/release/shiki{EXE}",
            Path(os.environ.get("SHIKI_STAGE2_BIN") or ROOT / f"target/selfhost-bootstrap/standalone/stage2{EXE}"))


def add_tool_arguments(parser):
    cli, stage2 = default_tools()
    parser.add_argument("--cli", type=Path, default=cli)
    parser.add_argument("--stage2", type=Path, default=stage2)


def tool_paths(parser, args):
    for path in (args.cli, args.stage2):
        if not path.is_file():
            parser.error(f"{path} does not exist; see tests/apps/README.md")
    return args.cli.resolve(), args.stage2.resolve()


def tool_versions():
    versions = {}
    for tool in ("node", "wasmtime"):
        path = shutil.which(tool)
        versions[tool] = subprocess.run([path, "--version"], capture_output=True, text=True,
                                        encoding="utf-8", errors="replace").stdout.strip() \
            if path else None
    return versions


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    add_tool_arguments(parser)
    parser.add_argument("--target", action="append", choices=TARGETS)
    parser.add_argument("--app", action="append", help="app id, may be repeated")
    parser.add_argument("--jobs", type=int, default=2, help="apps running at the same time")
    parser.add_argument("--json", type=Path)
    parser.add_argument("--require-tools", action="store_true", help="fail when node or wasmtime is missing")
    args = parser.parse_args()
    cli, stage2 = tool_paths(parser, args)
    apps, known = load()
    if args.app:
        if unknown := set(args.app) - {a.id for a in apps}:
            parser.error(f"unknown app: {sorted(unknown)}")
        apps = [a for a in apps if a.id in args.app]
    runner = Runner(cli, stage2)
    jobs = [(a, t) for a in apps for t in args.target or TARGETS]
    with ThreadPoolExecutor(args.jobs) as pool:
        records = list(pool.map(lambda job: runner.run(*job, known.get(job[0].id, {}).get(job[1])), jobs))
    report = {"schemaVersion": 2, "host": {**metadata(cli.parent.name), "tools": tool_versions(),
              "cliSha256": file_digest(cli), "stage2Sha256": file_digest(stage2)},
              "summary": summarize(records), "records": records}
    if args.json:
        args.json.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    for r in records:
        if r["verdict"] != "ok":
            print(f"{r['verdict']:10} {r['app']:24} {r['target']:11} {r['status']}: {r['reason']} "
                  f"[{owner_text(r['owner'])}]")
    print(json.dumps(report["summary"], indent=2))
    bad = [r for r in records if r["verdict"] in ("unexpected", "changed", "fixed")
           or args.require_tools and r["verdict"] == "skipped"]
    if bad:
        raise SystemExit(f"{len(bad)} results differ from tests/apps/known.json. Fix the regression, or update "
                         "the entry; a 'fixed' gap must be deleted.")


if __name__ == "__main__":
    main()
