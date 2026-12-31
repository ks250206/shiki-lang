"""Black-box Edition 2026 checks. Uses only subprocesses and Python's standard library."""

import argparse
import cmath
import hashlib
import json
import math
import os
import platform
import random
import shutil
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SEED = 2026
TARGETS = ["interpreter", "native", "wasm"]
ALL_TARGETS = [*TARGETS, "js"]
MIN, MAX = -(2**63), 2**63 - 1


def require(ok, detail):
    if not ok:
        raise RuntimeError(detail)


def run(*args, status=0, env=None, cwd=None):
    full_env = None if env is None else {**os.environ, **env}
    result = subprocess.run(args, capture_output=True, timeout=90, env=full_env, cwd=cwd)
    require(result.returncode == status,
            f"{args} returned {result.returncode}, expected {status}\n{result.stderr.decode(errors='replace')}")
    return result


def digest(data):
    return hashlib.sha256(data).hexdigest()


# --- Pipeline route accounting and fallback detection (ADR 0262, #459) ---------------------------
#
# `shiki run|build --pipeline auto|core|legacy` appends one JSON line per process to the file named
# by SHIKI_PIPELINE_TRACE, written from inside the branch that actually ran. The harness reads that
# line for every invocation, so a run that silently fell back to a legacy backend is visible even
# when its output is byte-for-byte correct.

ROUTES = ["core", "legacy", "legacy_fallback", "unsupported"]
# Each requested pipeline may only end on these routes. A registered Core case accepts "core" alone.
ALLOWED_ROUTES = {"auto": {"core", "legacy_fallback"}, "legacy": {"legacy"}, "core": {"core", "unsupported"}}
FORCE_LEGACY_ENV = "SHIKI_TEST_FORCE_LEGACY_FALLBACK"
DEFAULT_FAILURE_ARTIFACTS = ROOT / "target" / "conformance" / "fallback-repro"


class RouteLedger:
    """Per-target route counts. Only a case explicitly run on "core" that matched its
    expectation is coreSucceeded; "unsupported" and "legacy_fallback" never are (#455)."""

    BUCKETS = ["coreSucceeded", "autoCore", "unsupported", "legacySucceeded", "legacyFallback"]

    def __init__(self, targets=ALL_TARGETS):
        self.counts = {t: {**{b: 0 for b in self.BUCKETS}, "runs": 0} for t in targets}
        self.reasons = {}

    def add(self, target, bucket, reason=None):
        row = self.counts[target]
        row[bucket] += 1
        row["runs"] += 1
        if reason:
            per_bucket = self.reasons.setdefault(bucket, {})
            per_bucket[reason] = per_bucket.get(reason, 0) + 1

    def report(self):
        for target, row in self.counts.items():
            require(sum(row[b] for b in self.BUCKETS) == row["runs"], f"route totals on {target}: {row}")
        totals = {b: sum(row[b] for row in self.counts.values()) for b in [*self.BUCKETS, "runs"]}
        return {"targets": self.counts, "totals": totals, "reasons": {b: dict(sorted(r.items())) for b, r in sorted(self.reasons.items())}}


_trace_serial = 0


def run_traced(cli, command, source, target, *extra, pipeline=None, status=None, env=None, trace_dir):
    """Run `shiki <command> <source> --target <target> [--pipeline P] ...` with a fresh trace file.
    Returns (CompletedProcess, trace record or None). Checks status only when `status` is given."""
    global _trace_serial
    _trace_serial += 1
    trace_dir.mkdir(parents=True, exist_ok=True)
    trace = trace_dir / f"route-{_trace_serial}.jsonl"
    trace.unlink(missing_ok=True)
    args = [cli, command, source, "--target", target, *extra]
    if pipeline is not None:
        args += ["--pipeline", pipeline]
    full_env = {**os.environ, **(env or {}), "SHIKI_PIPELINE_TRACE": str(trace)}
    full_env.pop("SHIKI_PIPELINE", None)
    if FORCE_LEGACY_ENV not in (env or {}):
        full_env.pop(FORCE_LEGACY_ENV, None)
    result = subprocess.run(args, capture_output=True, timeout=90, env=full_env)
    if status is not None:
        require(result.returncode == status,
                f"{args} returned {result.returncode}, expected {status}\n"
                f"{result.stderr.decode(errors='replace')}")
    lines = trace.read_text(encoding="utf-8").splitlines() if trace.exists() else []
    trace.unlink(missing_ok=True)
    require(len(lines) <= 1, f"{args}: expected one route record, got {lines}")
    record = json.loads(lines[0]) if lines else None
    if record is not None:
        require(record["schemaVersion"] == 1 and record["target"] == target and record["command"] == command
                and record["requestedPipeline"] == (pipeline or "auto") and record["actualRoute"] in ROUTES,
                f"{args}: malformed route record {record}")
        if target == "js":
            require(not any(event.get("event") == "handoff" for event in record.get("events", [])),
                    f"{args}: unexpected JS compiler handoff {record}")
    return result, record


def run_accounted(ledger, cli, command, source, target, *extra, pipeline="auto", status=0, trace_dir,
                  route_required=None):
    """A differential run: the route must be one that pipeline allows (and be
    `route_required` when given)."""
    result, record = run_traced(cli, command, source, target, *extra, pipeline=pipeline, status=status,
                                trace_dir=trace_dir)
    require(record is not None, f"{command} {source} on {target}: no route trace recorded")
    route = record["actualRoute"]
    if target == "js":
        require(route == "core", f"{command} {source}: unexpected JS route {record}")
    require(route in ALLOWED_ROUTES[pipeline], f"{command} on {target} --pipeline {pipeline}: route {record}")
    require(route_required in (None, route),
            f"{command} {source} on {target} --pipeline {pipeline}: route {record}, expected {route_required!r}")
    if route == "legacy_fallback":
        require(record["reason"], f"{command} on {target}: legacy_fallback without a reason {record}")
    bucket = {"core": "coreSucceeded" if pipeline == "core" else "autoCore", "legacy": "legacySucceeded", "legacy_fallback": "legacyFallback"}[route]
    ledger.add(target, bucket, record["reason"])
    return result


@dataclass
class CoreCase:
    """A program registered for the Core IR path. `--pipeline core` must run it on "core" and match
    stdout, exit status and (for traps) diagnostic code and UTF-8 byte span. Keep inputs minimal:
    a failing case is saved verbatim as its reproduction."""
    name: str
    text: str
    stdout: bytes
    targets: list = field(default_factory=lambda: list(ALL_TARGETS))
    status: int = 0
    code: str = None
    needle: str = None


# Registry for Phase 1b/1c (#463 interpreter; #469/#470/#473/#482 native, wasm, js): add a CoreCase
# here, with the targets whose Core path is wired, and conformance runs it with --pipeline core.
# Each registered run is also repeated with --pipeline auto (must stay on "core") and --pipeline
# legacy (must match byte for byte), and its `shiki build --target core-ir` dump must be
# deterministic (ADR 0263).
CORE_CONFORMANCE_CASES = [
    # The overflowing addition sits in the branch that is not taken; shadowed locals and a
    # self-recursive direct call run on the Phase 0 VM.
    CoreCase(
        name="phase1b-branch-guarded-add",
        text=(
            '\ufeff// 選ばれなかった分岐の加算は溢れない\r\n'
            'fn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n'
            '  if flag { a + b } else { a }\r\n'
            '}\r\n'
            'fn twice(go: Bool, x: Int) -> Int {\r\n'
            '  if go { twice(false, x + x) } else { x }\r\n'
            '}\r\n'
            'fn main() {\r\n'
            '  let x = choose(false, Int.MAX, 1)\r\n'
            '  let y = { let x = twice(true, 21); x + x }\r\n'
            '  let x = y + 1\r\n'
            '}\r\n'
        ),
        stdout=b"",
        targets=["interpreter", "native", "wasm", "js"],
    ),
    # The branch that is taken overflows: SHK-R001 at the original `a + b`, by UTF-8 byte offset
    # after a BOM, CRLF line ends and a Japanese comment.
    CoreCase(
        name="phase1b-branch-selected-overflow",
        text=(
            '\ufeff// 選ばれた分岐の加算だけが SHK-R001 になる\r\n'
            'fn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n'
            '  if flag { a + b } else { a }\r\n'
            '}\r\n'
            'fn main() {\r\n'
            '  let r = choose(true, Int.MAX, 1)\r\n'
            '}\r\n'
        ),
        stdout=b"",
        targets=["interpreter", "native", "wasm", "js"],
        status=1,
        code="SHK-R001",
        needle="a + b",
    ),
    CoreCase(
        name="phase1c-dispatch",
        text=(ROOT / "scripts/core_cases/dispatch.shiki").read_text(encoding="utf-8"),
        stdout=b"12\n1\nSome(1)\ny\n8\n3\n28\ny\n2\n5\n",
        targets=["interpreter", "native", "wasm", "js"],
    ),
    CoreCase(
        name="phase1c-cleanup",
        text=(ROOT / "scripts/core_cases/cleanup.shiki").read_text(encoding="utf-8"),
        stdout=b"1\n3\n2\n",
        targets=["interpreter", "native", "wasm", "js"],
        status=1,
        code="SHK-R004",
        needle="x > 0",
    ),
    CoreCase(
        name="phase1c-js-order",
        text=(ROOT / "crates/shiki-cli/tests/fixtures/core-js-order.shiki").read_text(encoding="utf-8"),
        stdout=b"1\n2\n1\n2\n7\nOk(10)\n8\n7\nErr(0)\n",
        targets=["interpreter", "native", "wasm", "js"],
    ),
    CoreCase(
        name="phase1c-js-ensures",
        text=(ROOT / "crates/shiki-cli/tests/fixtures/core-js-ensures.shiki").read_text(encoding="utf-8"),
        stdout=b"6\n3\n2\n",
        targets=["interpreter", "native", "wasm", "js"],
        status=1,
        code="SHK-R004",
        needle="result > x",
    ),
]

# One program per target that the Core path does not run yet. `--pipeline core` must refuse it before
# any side effect (no "式probe" on stdout) and record "unsupported". When a target's Core path covers
# this program, replace it with one using a feature still outside that path.
CORE_UNSUPPORTED_PROBE = (
    '\ufeffasync generator fn count() -> AsyncStream[Int] effects { Async } {\r\n'
    '  yield Simd.splat[Int, 4](1).reduce_add()\r\n'
    '}\r\n'
    'async fn main() effects { Async, Console } {\r\n'
    '  println("式probe")\r\n'
    '  let s = count()\r\n'
    '  println(await s.next())\r\n'
    '}\r\n'
)

# A Phase 1b-shaped program (if, checked +, direct call) used by the fallback self-test; format
# keeps it outside the Core interpreter now that it also supports F64 comparisons.
FALLBACK_SELF_TEST_CASE = CoreCase(
    name="self-test-if-add-call",
    text=(
        '\ufefffn add_one(x: Int) -> Int {\r\n'
        '  x + 1\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(format("{}", if add_one(1) == 2 && 0.5 < 1.0 { add_one(40) } else { 0 }))\r\n'
        '}\r\n'
    ),
    stdout=b"41\n",
)


class CoreRouteFailure(RuntimeError):
    """A registered Core case that did not run on "core" or did not match. `fallback` is true when a
    legacy backend ran it; `repro` is the saved minimal input."""

    def __init__(self, message, *, record, fallback, repro):
        super().__init__(message)
        self.record, self.fallback, self.repro = record, fallback, repro


def save_reproduction(artifacts, case, target, record, result, problems, env):
    artifacts.mkdir(parents=True, exist_ok=True)
    stem = f"{case.name}.{target}"
    repro = artifacts / f"{stem}.shiki"
    repro.write_bytes(case.text.encode("utf-8"))
    hook = {k: v for k, v in (env or {}).items() if k == FORCE_LEGACY_ENV}
    (artifacts / f"{stem}.json").write_text(json.dumps({
        "case": case.name, "target": target, "problems": problems, "route": record,
        "reproduce": " ".join([*(f"{k}={v}" for k, v in hook.items()),
                               "SHIKI_PIPELINE_TRACE=trace.jsonl", "shiki", "run", repro.name,
                               "--target", target, "--pipeline", "core", "--format=json"]),
        "status": result.returncode, "stdout": result.stdout.decode(errors="replace"),
        "stderr": result.stderr.decode(errors="replace"),
    }, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return repro


def verify_core_case(cli, case, target, work, artifacts, ledger=None, env=None):
    """Run a registered Core case strictly. Any route other than "core" (a silent fallback onto a
    legacy backend, or "unsupported") or any output mismatch is a hard failure that saves the input."""
    source = work / f"core-{case.name}-{target}.shiki"
    source.write_bytes(case.text.encode("utf-8"))
    result, record = run_traced(cli, "run", source, target, "--format=json", pipeline="core", env=env,
                                trace_dir=work / "traces")
    problems = []
    route = record["actualRoute"] if record else None
    if record is None:
        problems.append("no route trace recorded")
    elif route != "core":
        kind = "fallback detected" if route in ("legacy", "legacy_fallback") else "not run on core"
        problems.append(f"{kind}: actualRoute={route!r} (reason={record['reason']!r}), expected 'core'")
    if result.returncode != case.status:
        problems.append(f"exit status {result.returncode} != {case.status}")
    if result.stdout != case.stdout:
        problems.append(f"stdout {result.stdout!r} != {case.stdout!r}")
    if case.code is not None and result.returncode == case.status:
        try:
            d = json.loads(result.stderr)
        except ValueError:
            d = None
        start_byte, end_byte = utf8_span(case.text, case.needle)
        if not d or d.get("code") != case.code or d.get("span") != {
                "file": str(source), "startByte": start_byte, "endByte": end_byte}:
            problems.append(f"diagnostic {d} != {case.code} at {start_byte}..{end_byte}")
    elif case.code is None and result.stderr:
        problems.append(f"unexpected stderr {result.stderr!r}")
    if problems:
        repro = save_reproduction(artifacts, case, target, record, result, problems, env)
        raise CoreRouteFailure(
            f"core case {case.name!r} on {target}: {'; '.join(problems)}; minimal input saved to {repro}",
            record=record, fallback=route in ("legacy", "legacy_fallback"), repro=repro)
    if ledger is not None:
        ledger.add(target, "coreSucceeded")
    return source, result


def core_ir_dump(cli, source, work):
    """`shiki build <source> --target core-ir`, twice: the canonical dump must be identical."""
    dumps = []
    for _ in range(2):
        result = subprocess.run([cli, "build", source, "--target", "core-ir"], capture_output=True,
                                timeout=90, env={k: v for k, v in os.environ.items()
                                                 if k not in ("SHIKI_PIPELINE", "SHIKI_PIPELINE_TRACE")})
        require(result.returncode == 0 and not result.stderr,
                f"core-ir dump of {source} failed: {result.stderr.decode(errors='replace')}")
        dumps.append(result.stdout)
    require(dumps[0] == dumps[1] and dumps[0].startswith(b"shiki-core v1 "),
            f"core-ir dump of {source} is not deterministic")
    return dumps[0]


def check_core_cases(cli, work, artifacts, ledger, cases=None):
    """Every registered case on every registered target: strictly on "core"; again on `auto`, which
    must take the Core path once and match; on targets retaining `legacy`, which must match byte for byte; and its
    Core IR dump, saved beside the failure artifacts so a CI failure can be reproduced."""
    cases = CORE_CONFORMANCE_CASES if cases is None else cases
    report = []
    for case in cases:
        dump = None
        for target in case.targets:
            source, core = verify_core_case(cli, case, target, work, artifacts, ledger)
            for pipeline in (["auto"] if target == "js" else ["auto", "legacy"]):
                other = run_accounted(ledger, cli, "run", source, target, "--format=json",
                                      pipeline=pipeline, status=case.status, trace_dir=work / "traces",
                                      route_required="core" if pipeline == "auto" else "legacy")
                require((other.stdout, other.stderr) == (core.stdout, core.stderr),
                        f"core case {case.name!r} on {target}: --pipeline {pipeline} differs from core: "
                        f"{other.stdout!r} {other.stderr!r} != {core.stdout!r} {core.stderr!r}")
            if dump is None:
                dump = core_ir_dump(cli, source, work)
        if dump is not None:
            artifacts.mkdir(parents=True, exist_ok=True)
            (artifacts / f"{case.name}.core").write_bytes(dump)
        report.append({"name": case.name, "targets": list(case.targets),
                       "coreIrSha256": digest(dump) if dump is not None else None})
    return report


def check_core_unsupported(cli, work, ledger):
    """Every target must refuse an unwired program under --pipeline core: exit 1, no side effect,
    SHK-B001, and an "unsupported" route with its reason."""
    source = work / "core-unsupported-probe.shiki"
    for target in ALL_TARGETS:
        probe = "async fn main() effects { Async, Network, Console } { println(1)\n let _ = await Tcp.exchange(\"127.0.0.1:9\", \"\") }\n" if target == "js" else CORE_UNSUPPORTED_PROBE
        source.write_bytes(probe.encode("utf-8"))
        result, record = run_traced(cli, "run", source, target, "--format=json", pipeline="core", status=1,
                                    trace_dir=work / "traces")
        d = json.loads(result.stderr)
        require(not result.stdout, f"core probe on {target} ran side effects: {result.stdout!r}")
        require(d["schemaVersion"] == 1 and d["code"] == "SHK-B001" and ("Tcp.exchange" if target == "js" else "--pipeline core") in d["message"],
                f"core probe on {target}: {d}")
        require(record is not None and record["actualRoute"] == "unsupported" and record["reason"],
                f"core probe on {target}: route {record}")
        ledger.add(target, "unsupported", record["reason"])


def fallback_detection_self_test(cli, work):
    """Force a Core case onto the legacy backend (as a dispatch bug would) and confirm the harness
    fails it as a fallback and leaves the minimal input on disk, on every target."""
    artifacts = work / "self-test-repro"
    detected = []
    # A forced legacy route must have no effect on a Core-only target.
    verify_core_case(cli, FALLBACK_SELF_TEST_CASE, "js", work, artifacts, env={FORCE_LEGACY_ENV: "1"})
    for target in TARGETS:
        try:
            verify_core_case(cli, FALLBACK_SELF_TEST_CASE, target, work, artifacts,
                             env={FORCE_LEGACY_ENV: "1"})
        except CoreRouteFailure as failure:
            require(failure.fallback and failure.record["actualRoute"] == "legacy_fallback"
                    and "fallback detected" in str(failure), f"self-test on {target}: {failure}")
            require(failure.repro.is_file() and failure.repro.stat().st_size > 0
                    and failure.repro.read_bytes() == FALLBACK_SELF_TEST_CASE.text.encode("utf-8"),
                    f"self-test on {target}: reproduction {failure.repro} missing or wrong")
            detected.append(target)
            continue
        raise RuntimeError(f"self-test on {target}: forced legacy fallback was not detected")
    return {"forcedRuns": len(TARGETS), "detected": len(detected), "targets": detected,
            "hook": FORCE_LEGACY_ENV}


def oracle():
    """Python integers have no width limit. Convert out-of-range results to None."""
    rng = random.Random(SEED)
    pairs = [(MIN, -1), (MIN, 0), (MAX, 1), (MAX, -1), (0, 0), (-5, 2), (5, -2)]
    pairs.extend((rng.randint(MIN, MAX), rng.randint(-8, 8)) for _ in range(33))
    lines, expected = [], []
    for x, y in pairs:
        # Shiki division truncates towards zero. Avoid using a float quotient.
        q = (abs(x) // abs(y)) * (-1 if x * y < 0 else 1) if y else None
        r = x - q * y if q is not None and q != MAX + 1 else None
        for name, value in zip(["add", "sub", "mul", "div", "rem"], [x+y, x-y, x*y, q, r]):
            lines.append(f"  println(({x}).checked_{name}({y}))")
            expected.append(f"Some({value})" if value is not None and MIN <= value <= MAX else "None")
    for text in ["", "式", "🍎", "e\u0301", "👩‍💻", "a🧪日本語"]:
        literal = json.dumps(text, ensure_ascii=False)
        lines.extend([f"  println({literal}.len())", f"  println({literal}.byte_len())"])
        expected.extend([str(len(text)), str(len(text.encode()))])
        for i in [-1, 0, len(text)-1, len(text)]:
            lines.append(f"  println({literal}.get({i}))")
            expected.append(f"Some('{text[i]}')" if 0 <= i < len(text) else "None")
    # Compare independent Python iteration, including empty and singleton slices.
    def opt(x):
        return "None" if x is None else f"Some({x})"

    for size in [0, 1, 4, 9, 16]:
        values = [rng.randint(-8, 8) for _ in range(size)]
        name = f"xs{size}"
        lines.append(f"  let {name}: Array[Int] = {values}")
        pos = next((i for i, x in enumerate(values) if x > 0), None)
        for call, result in [
            ("first()", opt(values[0] if values else None)),
            ("last()", opt(values[-1] if values else None)),
            ("skip(1).take(4).count()", len(values[1:5])),
            ("any(fn(x: Int) { x > 0 })", str(any(x > 0 for x in values)).lower()),
            ("all(fn(x: Int) { x > 0 })", str(all(x > 0 for x in values)).lower()),
            ("find(fn(x: Int) { x > 0 })", opt(values[pos] if pos is not None else None)),
            ("position(fn(x: Int) { x > 0 })", opt(pos)),
            ("reduce(fn(a: Int, b: Int) { a + b })", opt(sum(values) if values else None)),
            ("skip_while(fn(x: Int) { x <= 0 }).collect()", values[pos:] if pos is not None else []),
            ("take_while(fn(x: Int) { x <= 0 }).collect()", values[:pos]),
        ]:
            lines.append(f"  println({name}.iter().{call})")
            expected.append(str(result))
    program = "fn main() effects { Console } {\n" + "\n".join(lines) + "\n}\n"
    return program.encode(), ("\n".join(expected) + "\n").encode()


def utf8_span(text, needle, context=None):
    if context is not None:
        require(text.count(context) == 1, f"expected unique span context {context!r}")
        require(context.count(needle) == 1, f"expected unique span target {needle!r} in {context!r}")
        start = text.index(context) + context.index(needle)
    else:
        require(text.count(needle) == 1, f"expected unique span target {needle!r}")
        start = text.index(needle)
    start_byte = len(text[:start].encode("utf-8"))
    end_byte = start_byte + len(needle.encode("utf-8"))
    return start_byte, end_byte


class JsModuleRunner:
    """Explicit Node.js ESM runner for `shiki build --target js` artifacts (ADR 0257)."""

    def __init__(self, cli, work, ledger):
        self.cli, self.work, self.ledger = cli, work, ledger
        self.bare_imports = self.bare_silent = self.trap_checks = self.main_checks = 0

    def check(self, source, name, text, expected_stdout, expected_trap=None):
        """Write `text` to `source`, build it as an ESM module, and verify that a bare import is
        silent while an explicit `main()` reproduces stdout (and the trap's code and byte span)."""
        source.write_bytes(text.encode("utf-8"))
        module_path = self.work / f"{name}.mjs"
        run_accounted(self.ledger, self.cli, "build", source, "js", "-o", module_path,
                      trace_dir=self.work / "traces")
        module_uri = json.dumps(module_path.resolve().as_uri())
        node = ("node", "--no-warnings", "--input-type=module", "-e")
        bare = run(*node, f"await import({module_uri});")
        self.bare_imports += 1
        require(not bare.stdout and not bare.stderr,
                f"js module {name}: bare import must not execute main ({bare.stdout!r}, {bare.stderr!r})")
        self.bare_silent += 1
        if expected_trap is None:
            called = run(*node, f"const mod = await import({module_uri}); await mod.main();")
            require(called.stdout == expected_stdout and not called.stderr,
                    f"js module {name}: explicit main() output mismatch")
            self.main_checks += 1
            return digest(called.stdout)
        code, start_byte, end_byte = expected_trap
        runner = (
            f"const mod = await import({module_uri});"
            "try { await mod.main(); } catch (e) {"
            "  process.stderr.write(JSON.stringify({ code: e?.code, span: e?.span, message: e?.message }) + '\\n');"
            "  process.exitCode = 1;"
            "}"
        )
        called = run(*node, runner, status=1)
        require(called.stdout == expected_stdout,
                f"js module {name}: effect order before trap ({called.stdout!r} != {expected_stdout!r})")
        lines = [line for line in called.stderr.decode("utf-8").splitlines() if line.strip()]
        require(len(lines) == 1, f"js module {name}: expected one diagnostic line, got {lines}")
        info = json.loads(lines[0])
        require(info["code"] == code and info["span"] == f"0:{start_byte}:{end_byte}" and info["message"],
                f"js module {name}: diagnostic mismatch {info}")
        self.trap_checks += 1
        self.main_checks += 1
        return info

    def report(self, oracle_sha):
        return {"oracleSha256": oracle_sha, "bareImports": self.bare_imports,
                "bareImportSilent": self.bare_imports > 0 and self.bare_silent == self.bare_imports,
                "mainChecks": self.main_checks, "trapChecks": self.trap_checks}


def check_differential_pass(cli, ledger, source, name, text, expected_stdout, target_pipelines=None):
    source.write_bytes(text.encode("utf-8"))
    for target in ALL_TARGETS:
        pipeline = (target_pipelines or {}).get(target, "auto")
        out = run_accounted(ledger, cli, "run", source, target, pipeline=pipeline,
                            trace_dir=source.parent / "traces")
        require(out.stdout == expected_stdout and not out.stderr,
                f"{name} on {target}: stdout={out.stdout!r}, stderr={out.stderr!r}")
    return {"name": name, "status": 0, "targets": list(ALL_TARGETS)}


def check_differential_trap(cli, ledger, source, name, text, needle, code, expected_stdout, context=None,
                            target_pipelines=None):
    source.write_bytes(text.encode("utf-8"))
    start_byte, end_byte = utf8_span(text, needle, context=context)
    expected_span = {"file": str(source), "startByte": start_byte, "endByte": end_byte}
    ref_diag = None
    for target in ALL_TARGETS:
        pipeline = (target_pipelines or {}).get(target, "auto")
        out = run_accounted(ledger, cli, "run", source, target, "--format=json", pipeline=pipeline, status=1,
                            trace_dir=source.parent / "traces")
        d = json.loads(out.stderr)
        require(out.stdout == expected_stdout,
                f"{name} on {target}: effect order ({out.stdout!r} != {expected_stdout!r})")
        require(d["schemaVersion"] == 1 and d["code"] == code and d["severity"] == "error"
                and d["suggestedFixes"] == [] and d["message"], f"{name} on {target}: {d}")
        require(d["span"] == expected_span, f"{name} on {target}: {d} != {expected_span}")
        if ref_diag is None:
            ref_diag = d
        else:
            require(d == ref_diag, f"{name} on {target}: diagnostic differs from interpreter ({d} != {ref_diag})")
    return {"name": name, "status": 1, "code": code, "targets": list(ALL_TARGETS)}


def check_backends(cli, work, artifacts=DEFAULT_FAILURE_ARTIFACTS):
    ledger = RouteLedger()
    traces = work / "traces"
    js_modules = JsModuleRunner(cli, work, ledger)
    source = work / "oracle.shiki"
    program, expected = oracle()
    source.write_bytes(program)
    results = {}
    for target in ALL_TARGETS:
        # Retired JS routes have no legacy oracle.
        for pipeline in ["auto", "core" if target == "js" else "legacy"]:
            out = run_accounted(ledger, cli, "run", source, target, pipeline=pipeline, trace_dir=traces)
            require(out.stdout == expected and not out.stderr, f"oracle mismatch on {target} ({pipeline})")
        results[target] = digest(out.stdout)
    js_oracle_sha = js_modules.check(source, "oracle", program.decode("utf-8"), expected)

    diff_cases = []
    # 1. BOM, CRLF, same-line Japanese + emoji UTF-8 spans with SHK-R001 and SHK-R002.
    r001_text = '\ufefffn main() effects { Console } {\r\n  println("式🍎"); println(Int.MAX + 1)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "bom-crlf-utf8-r001", r001_text, "Int.MAX + 1", "SHK-R001", "式🍎\n".encode("utf-8"),
    ))
    r001_start, r001_end = utf8_span(r001_text, "Int.MAX + 1")
    js_modules.check(
        source, "bom-crlf-utf8-r001", r001_text, "式🍎\n".encode("utf-8"),
        expected_trap=("SHK-R001", r001_start, r001_end),
    )

    r002_div_text = '\ufefffn main() effects { Console } {\r\n  println("式")\r\n  println(1 / 0)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "bom-crlf-utf8-r002-div", r002_div_text, "1 / 0", "SHK-R002", "式\n".encode("utf-8"),
    ))

    r002_rem_text = '\ufefffn main() effects { Console } {\r\n  println("式🍎")\r\n  println(1 % 0)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "bom-crlf-utf8-r002-rem", r002_rem_text, "1 % 0", "SHK-R002", "式🍎\n".encode("utf-8"),
    ))

    # 2. Short-circuit evaluation (&&, ||, ??, if/else): effect order and skipped traps.
    short_circuit_pass_text = (
        '\ufefffn step(label: String, v: Bool) -> Bool effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn opt_step(label: String, v: Option[Int]) -> Option[Int] effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn trap_bool() -> Bool effects { Console } {\r\n'
        '  println("boom_bool")\r\n'
        '  1 / 0 == 0\r\n'
        '}\r\n'
        'fn trap_int() -> Int effects { Console } {\r\n'
        '  println("boom_int")\r\n'
        '  Int.MAX + 1\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(step("式a1", false) && trap_bool())\r\n'
        '  println(step("式a2", true) && step("式a3", true))\r\n'
        '  println(step("式o1", true) || trap_bool())\r\n'
        '  println(step("式o2", false) || step("式o3", false))\r\n'
        '  println(opt_step("式c1", Some(7)) ?? trap_int())\r\n'
        '  println(opt_step("式c2", None) ?? { println("式c3"); 9 })\r\n'
        '  println(if step("式i1", true) { println("式i2"); 1 } else { trap_int() })\r\n'
        '  println(if step("式i3", false) { trap_int() } else { println("式i4"); 2 })\r\n'
        '}\r\n'
    )
    short_circuit_pass_stdout = (
        "式a1\nfalse\n式a2\n式a3\ntrue\n式o1\ntrue\n式o2\n式o3\nfalse\n"
        "式c1\n7\n式c2\n式c3\n9\n式i1\n式i2\n1\n式i3\n式i4\n2\n"
    ).encode("utf-8")
    diff_cases.append(check_differential_pass(
        cli, ledger, source, "short-circuit-pass", short_circuit_pass_text, short_circuit_pass_stdout,
    ))

    short_circuit_trap_text = (
        '\ufefffn step(label: String, v: Bool) -> Bool effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  let _ = step("式左", true) && (1 / 0 == 0)\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "short-circuit-rhs-trap", short_circuit_trap_text, "1 / 0", "SHK-R002", "式左\n".encode("utf-8"),
    ))

    # Each short-circuit operator whose right-hand side is evaluated must trap there, after the
    # left-hand effect, at the right-hand side's exact UTF-8 byte span.
    or_rhs_trap_text = (
        '\ufefffn step(label: String, v: Bool) -> Bool effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  let _ = step("式または", false) || (1 / 0 == 0)\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "short-circuit-or-rhs-trap", or_rhs_trap_text, "1 / 0", "SHK-R002",
        "式または\n".encode("utf-8"),
    ))

    coalesce_rhs_trap_text = (
        '\ufefffn main() effects { Console } {\r\n'
        '  let none_int: Option[Int] = None\r\n'
        '  println("式なし")\r\n'
        '  println(none_int ?? (Int.MAX + 1))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "short-circuit-coalesce-rhs-trap", coalesce_rhs_trap_text, "(Int.MAX + 1)",
        "SHK-R001", "式なし\n".encode("utf-8"),
    ))

    if_then_trap_text = (
        '\ufefffn main() effects { Console } {\r\n'
        '  println("式もし")\r\n'
        '  println(if true { 1 / 0 } else { 0 })\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "short-circuit-if-then-trap", if_then_trap_text, "1 / 0", "SHK-R002",
        "式もし\n".encode("utf-8"),
    ))

    # 3. Contract violations (requires / ensures) with caller/callee defer & errdefer ordering.
    contract_requires_text = (
        '\ufefffn positive(x: Int) -> Int effects { Console }\r\n'
        '  requires x > 0\r\n'
        '{\r\n'
        '  println("body")\r\n'
        '  x\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  defer { println("caller_defer") }\r\n'
        '  errdefer { println("caller_errdefer") }\r\n'
        '  println("式前")\r\n'
        '  println(positive(0))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "contract-requires", contract_requires_text, "x > 0", "SHK-R004",
        "式前\ncaller_errdefer\ncaller_defer\n".encode("utf-8"),
    ))

    contract_ensures_text = (
        '\ufefffn bad(x: Int) -> Int effects { Console }\r\n'
        '  requires x >= 0\r\n'
        '  ensures result > x\r\n'
        '{\r\n'
        '  defer { println("defer:式") }\r\n'
        '  errdefer { println("errdefer:式") }\r\n'
        '  println("body:式")\r\n'
        '  x\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println("before:式")\r\n'
        '  println(bad(1))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "contract-ensures", contract_ensures_text, "result > x", "SHK-R004",
        "before:式\nbody:式\ndefer:式\n".encode("utf-8"),
    ))

    # 4. Async Task cancellation (Task.timeout, Task.select, Task.join sibling cancellation)
    # with Channel synchronization for deterministic LIFO errdefer/defer effect ordering.
    # ADR 0367: direct Wasm tasks are cooperative and never preempt tight loops
    # (`while true {}` without an `await`). These two cases explicitly test
    # preempting a spinning task, so on `wasm` they exercise the preemptive
    # bundled runner (`--pipeline legacy`), matching `backends.rs`.
    preemptive_wasm = {"wasm": "legacy"}
    cancel_pass_text = (
        '\ufeffasync fn spin_timeout(label: String) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  println(format("start:{}", label))\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn spin_clean(label: String, ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  println(format("start:{}", label))\r\n'
        '  let _ = await Channel.send(ready, 1)\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn win_after_ready(label: String, ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  let _ = await Channel.recv(ready)\r\n'
        '  println(format("done:{}", label))\r\n'
        '  42\r\n'
        '}\r\n'
        'async fn main() -> Result[Unit, String] effects { Async, Console } {\r\n'
        '  println(await Task.timeout(250, spin_timeout("式1")))\r\n'
        '  let q = (await Channel.new[Int](1))?\r\n'
        '  println(await Task.select(spin_clean("式2", q), win_after_ready("式3", q)))\r\n'
        '  Ok(())\r\n'
        '}\r\n'
    )
    cancel_pass_stdout = (
        'start:式1\nerrdefer:式1\ndefer:式1\nErr("timeout")\n'
        'start:式2\nerrdefer:式2\ndefer:式2\ndone:式3\ndefer:式3\n(1, 42)\n'
    ).encode("utf-8")
    diff_cases.append(check_differential_pass(
        cli, ledger, source, "cancellation-timeout-select", cancel_pass_text, cancel_pass_stdout,
        target_pipelines=preemptive_wasm,
    ))

    cancel_join_trap_text = (
        '\ufeffasync fn waiter(ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println("defer:waiter") }\r\n'
        '  errdefer { println("errdefer:waiter") }\r\n'
        '  println("start:式waiter")\r\n'
        '  let _ = await Channel.send(ready, 1)\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn failer(ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println("defer:failer") }\r\n'
        '  errdefer { println("errdefer:failer") }\r\n'
        '  let _ = await Channel.recv(ready)\r\n'
        '  println("boom:式failer")\r\n'
        '  1 / 0\r\n'
        '}\r\n'
        'async fn main() -> Result[Unit, String] effects { Async, Console } {\r\n'
        '  let q = (await Channel.new[Int](1))?\r\n'
        '  let _ = await Task.join(waiter(q), failer(q))\r\n'
        '  Ok(())\r\n'
        '}\r\n'
    )
    cancel_join_trap_stdout = (
        "start:式waiter\nerrdefer:waiter\ndefer:waiter\n"
        "boom:式failer\nerrdefer:failer\ndefer:failer\n"
    ).encode("utf-8")
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "cancellation-join-trap", cancel_join_trap_text, "1 / 0", "SHK-R002",
        cancel_join_trap_stdout, target_pipelines=preemptive_wasm,
    ))

    # 5. Call depth limit (SHK-R005): CALL_DEPTH_LIMIT = 10,000 across all 4 CLI targets
    # (interpreter, native, WASI wasm, and js worker; ADR 0117, 0153, 0177).
    depth_ok_text = (
        '\ufefffn count(n: Int) -> Int {\r\n'
        '  if n == 0 { 0 } else { 1 + count(n - 1) }\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println("式")\r\n'
        '  println(count(9990))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_pass(
        cli, ledger, source, "call-depth-below-limit", depth_ok_text, "式\n9990\n".encode("utf-8"),
    ))

    depth_trap_text = (
        '\ufefffn dive(n: Int) -> Int effects { Console } {\r\n'
        '  if n == 0 { println("式深") }\r\n'
        '  1 + dive(n + 1)\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(dive(0))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, ledger, source, "call-depth-r005", depth_trap_text, "dive", "SHK-R005",
        "式深\n".encode("utf-8"), context="fn dive(",
    ))

    # 6. Pipeline routes (ADR 0262): registered Core cases must run on "core"; unwired programs must
    # be refused as "unsupported"; and a forced legacy fallback must be caught with its input saved.
    core_cases = check_core_cases(cli, work, artifacts, ledger)
    check_core_unsupported(cli, work, ledger)
    self_test = fallback_detection_self_test(cli, work)
    pipeline_accounting = {
        **ledger.report(),
        "coreCases": core_cases,
        "unsupportedProbes": len(ALL_TARGETS),
        "fallbackDetection": self_test,
    }
    require(pipeline_accounting["totals"]["coreSucceeded"]
            == 1 + sum(len(c["targets"]) for c in core_cases),
            "coreSucceeded must equal registered Core runs plus the JS oracle")

    trapping_cases = sum(1 for c in diff_cases if c["status"] != 0)
    passing_cases = len(diff_cases) - trapping_cases
    return {
        "seed": SEED,
        "targets": list(ALL_TARGETS),
        "valuesPerTarget": len(expected.splitlines()),
        "programSha256": digest(program),
        "expectedSha256": digest(expected),
        "observedSha256": results,
        "trapChecks": trapping_cases * len(ALL_TARGETS),
        "jsModuleRunner": js_modules.report(js_oracle_sha),
        "differentialChecks": {
            "passingCases": passing_cases,
            "trappingCases": trapping_cases,
            "totalRuns": len(diff_cases) * len(ALL_TARGETS),
            "cases": diff_cases,
        },
        "pipelineAccounting": pipeline_accounting,
    }


def scalar_text(cli, work):
    """Exercise the portable scalar and text extensions, including JavaScript."""
    source = work / "scalar-text.shiki"
    source.write_text(r'''fn main() effects { Console } {
  println([(-2.7).floor(), (-2.7).ceil(), (-2.7).trunc(), (-0.5).round(), 0.5.round()])
  println([(-2.7).to_int(), Int.MAX.to_f64().to_int(), (1.0 / 0.0).to_int()])
  println([(-2).pow(63), (-2).abs(), (-2).min(3), (-2).max(3)])
  println([2.0.powi(-3), 9.0.pow(0.5), (-0.0).signum(), 4.0.hypot(3.0)])
  let nan = (-1.0).sqrt()
  println([nan.min(2.0), 1.0.max(nan), 3.0.clamp(0.0, 2.0)])
  assert !nan.to_int().is_some() && !nan.signum().is_finite()
  assert (1.0.atan2(-1.0) - F64.PI * 0.75).abs() < 1.0e-14
  assert (1.0.atan().tan() - 1.0).abs() < 1.0e-14
  assert (0.5.asin() + 0.5.acos() - F64.PI / 2.0).abs() < 1.0e-14
  assert (1.0.sinh() + 1.0.cosh() - F64.E).abs() < 1.0e-14
  assert 100.0.log10() == 2.0 && 8.0.log2() == 3.0
  println("🍎式ABC".substring(1, 4))
  println("🍎式ABC".find("A"))
  println("🍎式".chars().collect())
  println("🍎式".chars().rev().collect())
  assert "a🚀".chars().map(fn(c: Char) { assert c != 'a'; c }).rev().first() == Some('🚀')
  println([3, 5].iter().max().map(fn(v: Int) { v.min(4) ** 2 }).unwrap())
  println("　a  b　".split_whitespace())
  println("Straße".to_upper() + "É".to_lower())
  println("🍎式".replace("", "|"))
  println("a".repeat(2).pad_start(4, '🍎').pad_end(6, "式"))
  println("".substring(0, 0))
  println(format("{{v = {:8.2e}}} {}", 0.0125, true))
  println([3.125.format("5.2"), 9.99.format(".1E"), 5.0e-324.format(".3e")])
  let (_, captured) = Console.capture(fn() effects { Console } { eprintln("inside") })
  print(captured)
  eprintln("注意")
}
''', encoding="utf-8")
    expected = """[-3, -2, -2, -1, 1]
[Some(-2), None, None]
[-9223372036854775808, 2, -2, 3]
[0.125, 3, -1, 5]
[2, 1, 2]
Some("式AB")
Some(2)
['🍎', '式']
['式', '🍎']
16
["a", "b"]
STRASSEé
|🍎|式|
🍎🍎aa式式
Some("")
{v =  1.25e-2} true
[Some(" 3.12"), Some("1.0E1"), Some("4.941e-324")]
inside
""".encode()
    targets = ALL_TARGETS
    observed = {}
    for target in targets:
        result = run(cli, "run", source, "--target", target)
        require(result.stdout == expected and result.stderr == "注意\n".encode(),
                f"scalar/text output on {target}: {result.stdout!r}, {result.stderr!r}")
        observed[target] = digest(result.stdout)
    source.write_text('fn main() effects { Console } { eprintln("before"); println(Int.MIN.abs()) }')
    for target in targets:
        result = run(cli, "run", source, "--target", target, "--format=json", status=1)
        line, _, diagnostic = result.stderr.partition(b"\n")
        require(not result.stdout and line == b"before" and json.loads(diagnostic)["code"] == "SHK-R001",
                f"stderr before checked overflow on {target}: {result.stderr!r}")
    return {"expectedSha256": digest(expected), "observedSha256": observed,
            "stderrAndTrapChecks": len(targets)}


def fourier(cli, work):
    """Compare both directions to the definition, independent of butterfly order."""
    samples = [complex((i * 17) % 11 - 5, (i * 7) % 13 - 6) for i in range(32)]
    n = len(samples)
    values = ", ".join(f"Complex({z.real}, {z.imag})" for z in samples)
    lines = ["fn main() effects { Console } {", f"  let xs = [{values}]"]
    expected = []
    for method, sign, scale in [("fft", -1, 1), ("ifft", 1, 1 / n)]:
        lines.extend([f"  match xs.{method}() {{",
                      "    Ok(ys) => for y in ys { println(y.real()); println(y.imag()) },",
                      "    Err(e) => println(e),", "  }"])
        for k in range(n):
            expected.append(scale * sum(z * cmath.exp(sign * 2j * cmath.pi * k * j / n)
                                        for j, z in enumerate(samples)))
    source = work / "fourier.shiki"
    source.write_text("\n".join(lines + ["}"]), encoding="utf-8")
    errors = {}
    tolerance = 1e-10
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        parts = [float(x) for x in result.stdout.splitlines()]
        require(len(parts) == 2 * len(expected) and not result.stderr, f"FFT output on {target}")
        differences = [abs(complex(re, im) - z)
                       for re, im, z in zip(parts[::2], parts[1::2], expected)]
        require(all(x <= tolerance for x in differences), f"FFT mismatch on {target}")
        errors[target] = max(differences)
    return {"valuesPerTarget": len(expected), "tolerance": tolerance, "maxAbsoluteError": errors}


def linear_systems(cli, work):
    """Compare square solves to known solutions and tall systems to a closed-form fit."""
    source = work / "linear.shiki"
    lines = ["fn main() effects { Console } {"]
    expected = []
    rng = random.Random(SEED)

    def emit(matrix, rhs, method):
        lines.extend([f"  match {matrix}.{method}({rhs}) {{",
                      "    Ok(xs) => for x in xs.data() { println(x) },",
                      "    Err(e) => println(e),", "  }"])

    for _ in range(4):
        # Two right-hand sides. The largest column is not the first.
        a = [[0, 5, 1], [1, 0, 2], [1, 2, 0]]
        x = [rng.randint(-15, 15) for _ in range(6)]
        b = [float(sum(v * x[2 * k + j] for k, v in enumerate(row)))
             for row in a for j in range(2)]
        emit("Tensor[F64,3,3](" + str([float(v) for row in a for v in row]) + ")",
             f"Tensor[F64,3,2]({b})", "solve")
        expected.extend(x)
        # The abscissas sum to zero. Slope and intercept are independent.
        xs = [-3, -2, -1, 0, 1, 2, 3]
        ys = [float(rng.randint(-20, 20)) for _ in xs]
        rows = [value for t in xs for value in (float(t), 1.0)]
        emit(f"Tensor[F64,7,2]({rows})", f"Tensor[F64,7]({ys})", "least_squares")
        expected.extend([sum(x * y for x, y in zip(xs, ys)) / sum(x * x for x in xs),
                         sum(ys) / len(xs)])
    source.write_text("\n".join(lines + ["}"]) + "\n", encoding="utf-8")
    tolerance, errors = 1e-11, {}
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        actual = [float(x) for x in result.stdout.splitlines()]
        require(len(actual) == len(expected) and not result.stderr, f"linear output on {target}")
        diff = [abs(x - y) for x, y in zip(actual, expected)]
        require(all(e <= tolerance for e in diff), f"linear error on {target}: {diff}")
        errors[target] = max(diff)
    return {"valuesPerTarget": len(expected), "tolerance": tolerance, "maxAbsoluteError": errors}


def gradients(cli, work):
    """Check shared subexpressions against a closed form and centered differences."""
    source = work / "gradients.shiki"
    lines = ["fn loss(p: Array[F64]) -> F64 {",
             "  let z = p[0] * p[1]",
             "  z * z + z.sin() + p[0].exp() / p[1] + p[2].ln()", "}",
             "fn main() effects { Console } {"]
    analytic, numeric = [], []
    for i in range(12):
        a, b, c = i / 6 - 1, (i + 4) / 8, (i + 1) / 4
        lines.extend([f"  match [{a}, {b}, {c}].value_and_grad(loss) {{",
                      "    Ok(r) => { println(r.0); for v in r.1 { println(v) } },",
                      "    Err(e) => println(e),", "  }"])

        def f(x, y, z):
            return (x * y) ** 2 + math.sin(x * y) + math.exp(x) / y + math.log(z)

        d = 2 * a * b + math.cos(a * b)
        analytic.extend([f(a, b, c), b * d + math.exp(a) / b,
                         a * d - math.exp(a) / b ** 2, 1 / c])
        numeric.append(f(a, b, c))
        for j in range(3):
            plus, minus = [a, b, c], [a, b, c]
            plus[j] += 1e-5
            minus[j] -= 1e-5
            numeric.append((f(*plus) - f(*minus)) / 2e-5)

        # Also check H @ (2, -1, 1) using an analytic Hessian and the
        # centered difference of an independently evaluated gradient.
        lines.extend([f"  match [{a}, {b}, {c}].hvp(loss, [2.0,-1.0,1.0]) {{",
                      "    Ok(row) => for v in row { println(v) },",
                      "    Err(e) => println(e),", "  }"])
        curvature = 2 - math.sin(a*b)
        xx = b*b*curvature + math.exp(a)/b
        xy = d + a*b*curvature - math.exp(a)/b**2
        yy = a*a*curvature + 2*math.exp(a)/b**3
        analytic.extend([2*xx - xy, 2*xy - yy, -1/c**2])

        def g(h):
            x, y, z = a + 2*h, b - h, c + h
            t = 2*x*y + math.cos(x*y)
            return y*t + math.exp(x)/y, x*t - math.exp(x)/y**2, 1/z

        numeric.extend((u-v)/2e-6 for u, v in zip(g(1e-6), g(-1e-6)))
    source.write_text("\n".join(lines + ["}"]) + "\n", encoding="utf-8")
    tolerance, errors = 1e-11, {}
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        values = [float(x) for x in result.stdout.splitlines()]
        require(len(values) == len(analytic) and not result.stderr, f"gradient output on {target}")
        diff = [abs(x - y) for x, y in zip(values, analytic)]
        require(all(e <= tolerance for e in diff), f"analytic gradient mismatch on {target}")
        require(all(abs(x - y) < 1e-7 for x, y in zip(values, numeric)),
                f"finite difference mismatch on {target}")
        errors[target] = max(diff)
    return {"valuesPerTarget": len(analytic), "tolerance": tolerance, "maxAbsoluteError": errors}


def migrate(cli, previous, work, expected):
    """Use a real older CLI to generate the lock, registry and both build records."""
    version = run(previous, "--version").stdout.decode().strip()
    require(version == f"shiki {expected}", version)
    work.mkdir()
    app, store, lib = work / "app", work / "store", work / "numbers"
    run(previous, "new", app)
    run(previous, "new", lib, "--lib")
    run(previous, "publish", lib, "--registry", store)
    with (app / "shiki.toml").open("a", encoding="utf-8") as manifest:
        manifest.write('numbers = "^0.1"\n')
    (app / "src/main.shiki").write_text(
        'import numbers\nfn main() effects { Console } { println(numbers.double(21)) }\n',
        encoding="utf-8")
    run(previous, "lock", app, "--registry", store)
    lock = (app / "shiki.lock").read_bytes()
    require(json.loads(lock)["abiVersion"] == 3, "previous lock ABI")
    run(cli, "check", app, "--locked", "--offline", status=1)
    require((app / "shiki.lock").read_bytes() == lock, "rejected lock was rewritten")
    migrated = work / "migrated"
    shutil.copytree(app, migrated, ignore=shutil.ignore_patterns("shiki.lock"))
    run(cli, "lock", migrated, "--registry", store)
    require(json.loads((migrated / "shiki.lock").read_bytes())["abiVersion"] == 4, "new lock ABI")
    store.rename(work / "unavailable")
    for tool, project in [(previous, app), (cli, migrated)]:
        require(run(tool, "run", project, "--offline").stdout == b"42\n", "offline execution")
    require((app / "shiki.lock").read_bytes() == lock, "lock was rewritten")
    artifacts = {}
    for target in ["native", "wasm"]:
        binary, record = work / target, work / (target + ".json")
        metadata = run(previous, "build", app, "--offline", "--target", target,
                       "-o", binary, "--format=json").stdout
        record.write_bytes(metadata)
        info = json.loads(metadata)
        require(info["sha256"] == digest(binary.read_bytes()) and info["abiVersion"] == 3, info)
        verify = [cli, "abi", binary, "--metadata", record]
        run(*verify, status=1)
        run(*verify, "--compatible", status=1)
        require(json.loads(run(previous, *verify[1:]).stdout) == info, target)
        artifacts[target] = info["sha256"]
        # Mutations must be rejected for their own reason, on an otherwise
        # valid ABI 4 artifact. Old records already fail the version guard.
        metadata = run(cli, "build", migrated, "--offline", "--target", target,
                       "-o", binary, "--format=json").stdout
        record.write_bytes(metadata)
        info = json.loads(metadata)
        require(json.loads(run(*verify, "--compatible").stdout) == info, target)
        for key, value in [("abiVersion", 3), ("target", "unknown"), ("features", ["experimental"]),
                           ("compilerVersion", "2.0.0"), ("compilerVersion", "1.0.0-unknown")]:
            record.write_text(json.dumps({**info, key: value}), encoding="utf-8")
            run(*verify, "--compatible", status=1)
        record.write_bytes(metadata)
        with binary.open("ab") as f:
            f.write(b"\0")
        run(*verify, "--compatible", status=1)
    return {"previous": version, "lockSha256": digest(lock), "artifacts": artifacts}


def direct_backends(cli, work, selected=None):
    """ADR 0312. No trace or --pipeline flags, which select the Stage 0 driver."""
    source = work / "direct.shiki"
    program, expected = oracle()
    cases = [CoreCase(name="oracle", text=program.decode(), stdout=expected, targets=ALL_TARGETS),
             *CORE_CONFORMANCE_CASES,
             CoreCase(name="decimal", targets=ALL_TARGETS, stdout=b"-0\n0.125\n3.5\nNaN\ninf\n",
                      text="""fn main() effects { Console } {
  println((-0.0).to_string())
  println(0.125.to_string())
  println(3.5.to_string())
  println((-1.0).sqrt().to_string())
  println((1.0 / 0.0).to_string())
}
""")]
    results = {}
    for case in cases:
        source.write_bytes(case.text.encode())
        # Both WASI formats must run as standalone artifacts. Preserve the
        # historical --pipeline route ledger, which includes legacy runners.
        targets = [*case.targets, "wasip2"] if "wasm" in case.targets else case.targets
        if selected:
            targets = [t for t in targets if t == selected]
        for target in targets:
            if target in ("wasm", "wasip2"):
                module = work / f"{case.name}.{target}.wasm"
                run(cli, "build", source.name, "--target", target, "-o", module.name, cwd=work)
                binary = module.read_bytes()
                if target == "wasip2":
                    require(binary.startswith(b"\0asm\x0d\0\x01\0")
                            and b"wasi:cli/run@0.2." in binary,
                            f"{case.name}: expected WASI 0.2 command component")
                else:
                    require(binary.startswith(b"\0asm") and b"wasi_snapshot_preview1" in binary
                            and b"shiki_abi_version" not in binary, f"{case.name}: expected direct Preview 1")
                out = run("wasmtime", "run", "-W", "gc=y,function-references=y,exceptions=y",
                          "--env=SHIKI_DIAGNOSTIC_FORMAT=json", module.name, status=case.status, cwd=work)
            else:
                out = run(cli, "run", source.name, "--target", target, "--format=json",
                          status=case.status, cwd=work)
            require(out.stdout == case.stdout,
                    f"{case.name} on {target}: {out.stdout[:256]!r} != {case.stdout[:256]!r}")
            if case.code:
                diagnostic = json.loads(out.stderr)
                start, end = utf8_span(case.text, case.needle)
                require(diagnostic["code"] == case.code and diagnostic["span"] == {
                    "file": source.name, "startByte": start, "endByte": end}, diagnostic)
            else:
                require(not out.stderr, out.stderr)
        results[case.name] = targets
    return results


def main():
    os.environ.update(RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo")
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--target", choices=[*ALL_TARGETS, "wasip2"],
                        help="Limit direct conformance to one target.")
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--development", type=Path)
    parser.add_argument("--backends-only", action="store_true",
                        help="Run only the 4-target differential backend oracle and diagnostic suite.")
    parser.add_argument("--failure-artifacts", type=Path, default=DEFAULT_FAILURE_ARTIFACTS,
                        help="Where a failing Core case leaves its minimal .shiki input (ADR 0262).")
    args = parser.parse_args()
    if args.target and (args.backends_only or args.previous or args.development):
        parser.error("--target applies to direct conformance only")
    cli = args.cli.resolve()
    artifacts = args.failure_artifacts.resolve()
    if not args.backends_only and args.previous is None and args.development is None:
        with tempfile.TemporaryDirectory() as tmp:
            results = direct_backends(cli, Path(tmp), args.target)
        print(json.dumps({"schemaVersion": 1, "status": "passed", "direct": results}, indent=2))
        return
    if args.backends_only:
        with tempfile.TemporaryDirectory() as tmp:
            checks = check_backends(cli, Path(tmp), artifacts)
        print(json.dumps({"schemaVersion": 1, "status": "passed", "oracle": checks}, indent=2, sort_keys=True))
        return
    if args.previous is None or args.development is None:
        parser.error("--previous and --development are required unless --backends-only is set")
    snapshot = ROOT / "specification/edition-2026.json"
    comparison = json.loads(run(cli, "compat", "--against", snapshot).stdout)
    require(comparison["compatible"] and comparison["edition"] == "2026", comparison)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        checks = check_backends(cli, work, artifacts)
        text_math = scalar_text(cli, work)
        fft = fourier(cli, work)
        linear = linear_systems(cli, work)
        grad = gradients(cli, work)
        migration = migrate(cli, args.previous.resolve(), work / "v09", "0.9.0-dev")
        development = args.development.resolve()
        old_snapshot = work / "development.json"
        old_snapshot.write_bytes(run(development, "compat").stdout)
        # Cross-ABI compatibility must fail. Compare the language surface separately.
        old = json.loads(old_snapshot.read_bytes())
        require(old["abiVersion"] == 3, old["abiVersion"])
        run(cli, "compat", "--against", old_snapshot, status=1)
        language = work / "development-language.json"
        language.write_text(json.dumps({**old, "abiVersion": 4}), encoding="utf-8")
        legacy = json.loads(run(cli, "compat", "--against", language).stdout)
        require(legacy["compatible"] and legacy["edition"] == comparison["edition"]
                and legacy["methodsChecked"] == len(json.loads(old_snapshot.read_bytes())["methods"]),
                "development snapshot mismatch")
        dev_migration = migrate(cli, development, work / "dev", "1.0.0-dev")
    report = {
        "schemaVersion": 1, "status": "passed", "kind": "black-box",
        "revision": os.environ.get("GITHUB_SHA"), "runId": os.environ.get("GITHUB_RUN_ID"),
        "compiler": run(cli, "--version").stdout.decode().strip(), "cliSha256": digest(cli.read_bytes()),
        "platform": platform.platform(), "python": platform.python_version(),
        "node": run("node", "--version").stdout.decode().strip(),
        "compatibility": comparison, "oracle": checks, "scalarText": text_math, "fourier": fft,
        "gradients": grad, "linearSystems": linear, "migration": migration,
        "developmentMigration": dev_migration, "developmentCompatibility": legacy,
    }
    print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
