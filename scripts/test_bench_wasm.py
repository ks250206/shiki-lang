"""Self-tests of the Wasm size gate: every kind of regression has to fail it.

The first classes need neither a compiler nor an engine. `Live` repeats the
important cases with real ones: SHIKI_BENCH_WASM_CLI=target/release/shiki.
"""
import contextlib
import copy
import inspect
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

if __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import bench_wasm as bench
import bench_wasm_cross as cross
import wasm_sections
from native_measure import digest

LIVE = os.environ.get("SHIKI_BENCH_WASM_CLI")


def leb(value):
    out = b""
    while value > 0x7f:
        out += bytes([value & 0x7f | 0x80])
        value >>= 7
    return out + bytes([value])


def section(kind, payload):
    return bytes([kind]) + leb(len(payload)) + payload


def named(text):
    return leb(len(text)) + text.encode()


def module(code=100, export="_start", extra=b""):
    """Section sizes are what matters here, so the bodies are filler."""
    data = wasm_sections.MODULE_HEADER + section(1, b"\1\x60\0\0")
    data += section(7, leb(1) + named(export) + b"\0\0") + section(10, bytes(code))
    return data + extra


def component(main, *others):
    return wasm_sections.COMPONENT_HEADER + b"".join(section(1, m) for m in (main, *others)) + section(7, bytes(40))


ADAPTER = module(300, "run")
SHIM = module(20, "$imports")

# Stands in for the CLI, Node and Wasmtime. FAKE selects one defect. With
# FAKE_GAP, Stage 2 refuses the program: the host generates it for wasm-gc, and
# `auto` bundles the interpreter for wasm.
FAKE = r'''#!PYTHON -SE
import json, os, sys, time
from pathlib import Path
import fixture as t
mode, tool, args = os.environ.get("FAKE", ""), Path(sys.argv[0]).name, sys.argv[1:]
gap = "FAKE_GAP" in os.environ
RESULT = "42\n"
def option(name): return args[args.index(name) + 1]
if tool == "shiki" and args[0] == "run":
    print(RESULT, end="")
elif tool == "shiki":
    source, target, asked = Path(args[1]).read_text(encoding="utf-8"), option("--target"), option("--pipeline")
    fake = dict(export="SHIKI_BUNDLE") if mode == "masquerade" else {}
    code = {"grow": 400, "nudge": 130}.get(mode, 100)
    extra = t.section(0, t.named("debug") + bytes(200)) if mode == "new_section" else b""
    if 'println("start")' in source: extra += t.section(0, t.named("timed"))
    data = t.module(code, extra=extra, **fake)
    if target == "wasip2" and mode != "module_for_component": data = t.component(data, t.ADAPTER, t.SHIM)
    if target != "wasip2" and mode == "component_for_module": data = t.component(data)
    if mode == "truncated": data = data[:-3]
    if mode == "unstable": data += t.section(0, t.named("x%d" % (os.getpid() % 90 + 10)))
    status, error, route, reason = 0, "", "core", None
    by = "host" if mode == "host" else "stage2"
    output = dict(event="output", by=by, artifact="direct", bytes=len(data) + (mode == "wrong_bytes"))
    adapter = dict(event="adapter_attached", by=by, adapter="wasi_snapshot_preview1",
                   world="proxy" if mode == "wrong_world" else "command")
    feature = "another subset" if mode == "other_reason" else "fake subset"
    refusal = dict(code="SHK-B001", feature=feature, phase="generate")
    first = dict(feature=feature, line=1, column=1, span=dict(file=args[1], startByte=0, endByte=2))
    handed = [{**refusal, **first, "event": "stage2_rejected", "by": "stage2"},
              {"event": "handoff", "by": "stage2", "from": "stage2", "to": "host"}]
    refused = dict(refusal, event="host_rejected", by="host")
    if mode == "host_reason": refused["feature"] = "unverified Core IR"
    if mode == "host_code": refused["code"] = "SHK-R011"
    fallback = dict(event="fallback", by="host", to="bundled_runner", permittedBy="auto")
    events = [adapter, output] if target == "wasip2" else [output]
    if gap and target == "wasm-gc":
        events = [*handed, dict(output, by="host")]
    elif gap and target == "wasm" and asked == "auto" and mode in ("auto_fallback", "auto_fails", "auto_refuses", "not_a_bundle", "wrong_bundle"):
        if mode != "not_a_bundle": data = t.module(code, export="SHIKI_BUNDLE")
        events = [*handed, refused, fallback, dict(output, by="host", artifact="bundled_runner", bytes=len(data))]
        route, reason = "legacy_fallback", "core_unsupported"
        if mode == "auto_fails": data, status = None, 1
        if mode == "auto_refuses":
            events[-1] = dict(refused, phase="bundle", code="SHK-N001", feature="missing")
            data, status, error = None, 1, "SHK-N001]: missing"
    elif gap:
        events, route, reason = [*handed, refused], "unsupported", "core_unsupported"
        data, status = data if mode == "leftover" else None, 101 if mode == "crash" else 1
        error = "SHK-B001]: " + refused["feature"]
    if mode == "fallback_then_core" and asked == "auto":
        events = [*handed, refused, fallback, *events]
    if mode == "fallback":
        events = [*handed, refused, fallback, dict(output, by="host", artifact="bundled_runner")]
        route, reason = "legacy_fallback", "core_unsupported"
    row = dict(schemaVersion=1, command="build", target=target, requestedPipeline=asked, requestedRoute=asked,
               actualRoute=route, route=route, reason=reason, frontend="stage2", stage2="embedded", events=events,
               **(first if len(events) > 2 else {}))
    if mode == "stage0": row.update(frontend="stage0", stage2="absent")
    if mode == "wrong_target": row["target"] = "native"
    if mode == "no_events": del row["events"]
    if mode == "odd_route": row["actualRoute"] = ["core"]
    lines = {"no_trace": 0, "two_traces": 2}.get(mode, 1)
    if lines: Path(os.environ["SHIKI_PIPELINE_TRACE"]).write_text((json.dumps(row) + "\n") * lines, encoding="utf-8")
    if data is not None: Path(option("-o")).write_bytes(data)
    if mode == "chatty": print("warning: odd", file=sys.stderr)
    if mode == "build_fails": sys.exit("error[SHK-B001]: no")
    if error: print(args[1] + ":1:1: error[" + error, file=sys.stderr)
    sys.exit(status)
elif args[0] == "--version":
    print("wasmtime 0.0.0")
elif args[0] == "-e":
    pass
elif args[0] == "-p":
    print('{"node": "0", "v8": "0"}')
elif mode == "engine_fails":
    sys.exit("engine: unsupported proposal")
elif args[0] == "compile" and tool == "wasmtime":
    Path(option("-o")).write_bytes(Path(args[-3]).read_bytes())
elif args[0] == "serve":
    from http.server import BaseHTTPRequestHandler, HTTPServer
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        def do_GET(self):
            self.rfile.read(int(self.headers.get("content-length", 0)))
            body = b"no" if mode == "bad_uncached" and "-C" in args else b"ok"
            if mode == "guest_error": print("stderr [0] :: guest trap", file=sys.stderr, flush=True)
            self.wfile.write(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n" + body)
        do_POST = do_GET
        def log_message(self, *args): pass
    with HTTPServer(("127.0.0.1", 0), Handler) as listener:
        print("Serving HTTP on http://127.0.0.1:%d/" % listener.server_port, file=sys.stderr, flush=True)
        listener.serve_forever()
else:
    if mode == "wrong_output": RESULT = "41\n"
    if gap and tool == "node": RESULT = {"empty": "", "garbage": "??\n", "fixed": RESULT}.get(mode, "24\n")
    if gap and tool == "wasmtime" and mode == "wrong_bundle": RESULT = "41\n"
    if mode == "stderr": print("warning", file=sys.stderr)
    if tool == "wasmtime":
        if mode == "slow": time.sleep(0.05)
        if b"timed" in Path(args[-1]).read_bytes():
            lines = ["start\n", *[RESULT] * (31 - (mode == "few_samples"))]
            once = Path(sys.argv[0]).with_name("coalesced")
            if mode == "coalesce" or mode == "coalesce_once" and not once.exists():
                once.touch()
                lines = ["".join(lines)]
            for line in lines:
                print(line, end="", flush=True)
                time.sleep(0.003)
        else:
            print(RESULT, end="")
    else:
        at = next(i for i, a in enumerate(args) if a.endswith(".mjs"))
        steady = [9] * int((args[at + 4:] + ["0", "0"])[1])
        if mode != "no_report": Path(args[at + 3]).write_text(json.dumps(dict(
            compileNs=5, instantiateNs=0 if mode == "zero_time" else 5, firstNs=5, steadyNs=steady,
            jsStringMode="native")), encoding="utf-8")
        if args[at + 1] == "run": print(RESULT, end="")
'''

HANDED = ["stage2:stage2_rejected", "stage2:handoff"]
REASON = dict(code="SHK-B001", phase="generate", feature="fake subset")
FIRST = dict(REASON, line=1, column=1, span=dict(file="numeric.shiki", startByte=0, endByte=2))
REFUSED = dict(route="unsupported", exit=1, code="SHK-B001", artifact=None, events=[*HANDED, "host:host_rejected"],
               rejections=[FIRST, REASON])


def published(*events, route="core", artifact="direct", rejections=()):
    return dict(route=route, exit=0, code=None, artifact=artifact, events=list(events), rejections=list(rejections))


class Fakes(unittest.TestCase):
    """The whole script against a fake compiler and fake engines."""

    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.root = Path(folder.name)
        # The fakes start often. Give them the builders without this module's imports.
        (cls.root / "fixture.py").write_text("\n".join(["# -*- coding: utf-8 -*-",
            *(f"{k} = {getattr(wasm_sections, k)!r}" for k in ("MODULE_HEADER", "COMPONENT_HEADER")),
            *(inspect.getsource(f).replace("wasm_sections.", "") for f in (leb, section, named, module, component)),
            f"ADAPTER = {ADAPTER!r}\nSHIM = {SHIM!r}\n"]), encoding="utf-8")
        text = FAKE.replace("PYTHON", sys.executable)
        for name in ("shiki", "node", "wasmtime"):
            (cls.root / name).write_text(text, encoding="utf-8")
            (cls.root / name).chmod(0o755)
        source = digest((bench.SUITE / "numeric.shiki").read_bytes())

        def budgets(entries):
            return dict(schemaVersion=1, tolerance=dict(bytes=64, percent=1), maxDirectBytes=1 << 20,
                        cases={"numeric": {t: dict(e, inputSha256=source) for t, e in entries.items()}})

        direct = {}
        for target in bench.TARGETS:
            data = module() if target != "wasip2" else component(module(), ADAPTER, SHIM)
            result = published(*["stage2:adapter_attached"] * (target == "wasip2"), "stage2:output")
            direct[target] = dict(core=result, auto=result, bytes=len(data),
                                  sections=wasm_sections.breakdown(data)[1])
        cls.budgets = budgets(direct)
        why = dict(issue=1)
        hosted = published(*HANDED, "host:output", rejections=[FIRST])
        cls.gaps = budgets({"wasm-gc": dict(why, core=hosted, auto=hosted, knownOutput="24\n"),
                            "wasm": dict(why, core=REFUSED, auto=REFUSED),
                            "wasip2": dict(why, core=REFUSED, auto=REFUSED)})

    def fakes(self, mode, path=None, **more):
        return patch.dict(os.environ, {
            "FAKE": mode, "PATH": path or f"{self.root}{os.pathsep}{os.environ['PATH']}", **more})

    def run_bench(self, mode="", *flags, budgets=None, path=None, gap=False):
        file = self.root / "budgets.json"
        file.write_text(json.dumps(budgets or (self.gaps if gap else self.budgets)), encoding="utf-8")
        out, err = io.StringIO(), io.StringIO()
        with (self.fakes(mode, path, **({"FAKE_GAP": "1"} if gap else {})),
              contextlib.redirect_stdout(out), contextlib.redirect_stderr(err)):
            code = bench.main(["--cli", str(self.root / "shiki"), "--budgets", str(file), "--case", "numeric",
                               *(flags or ["--check"])])
        return code, err.getvalue()

    checked = {}  # Results of `--check` by defect: several tests read the same run

    def fails(self, mode, message, *flags, targets=bench.TARGETS, **options):
        key = None if flags or set(options) - {"gap"} else (mode, options.get("gap"))
        code, errors = self.checked.get(key) or self.run_bench(mode, *flags, **options)
        if key:
            self.checked[key] = code, errors
        self.assertEqual(code, 1, mode)
        for target in targets:
            self.assertRegex(errors, f"FAIL numeric {target}: .*{message}", mode)

    def test_good_build_passes(self):
        self.assertEqual(self.run_bench(), (0, ""))

    def test_output_mismatch(self):
        self.fails("wrong_output", "differs from the interpreter")
        self.fails("stderr", "unexpected standard error")

    def test_route_record(self):
        self.fails("no_trace", "expected one route record, found 0")
        self.fails("two_traces", "expected one route record, found 2")
        self.fails("wrong_target", "route record has target='native'")
        self.fails("no_events", "route record is incomplete")
        self.fails("odd_route", "route record is incomplete")
        self.fails("wrong_bytes", r"output bytes is \d+, expected \d+")
        self.fails("build_fails", "build exited 1")

    def test_other_routes_are_not_direct(self):
        self.fails("fallback", "route is legacy_fallback")
        self.fails("masquerade", "artifact is the bundled interpreter")
        self.fails("stage0", "not compiled by Stage 2")
        self.fails("host", "Stage 2 did not publish a direct artifact")
        self.fails("fallback_then_core", r"auto: route record: .*fallback.*stage2:output'\] cannot lead to route 'core'")
        self.fails("wrong_world", "adapter_attached world is 'proxy', expected 'command'", targets=("wasip2",))
        self.fails("chatty", "successful build printed warning: odd")

    def test_artifact_kind(self):
        """The records of these builds are perfect. Only the file is wrong."""
        self.fails("module_for_component", "artifact is a module, wasip2 needs a component", targets=("wasip2",))
        self.fails("component_for_module", "artifact is a component, wasm(-gc)? needs a module",
                   targets=("wasm-gc", "wasm"))

    def test_recorded_gap(self):
        self.assertEqual(self.run_bench(gap=True), (0, ""))

    def test_gap_conceals_no_crash(self):
        """Each of these prints the expected diagnostic or leaves the expected record."""
        self.fails("crash", "core: build exited 101, its route record means 1", gap=True, targets=("wasm", "wasip2"))
        self.fails("crash", "core exit is 101, the budget file expects 1", gap=True, targets=("wasm", "wasip2"))
        self.fails("leftover", r"core: build published \['out.wasm'\], its route record means none", gap=True,
                   targets=("wasip2",))
        self.fails("other_reason", "core rejections is .*another subset", gap=True)

    def test_gap_conceals_no_new_host_rejection(self):
        """Stage 2 gives its old reason, the host a new one. Both pipelines,
        the records and the diagnostics agree: only the pinned list tells."""
        for mode, message in (("host_reason", "unverified Core IR"), ("host_code", "SHK-R011")):
            self.fails(mode, f"core rejections is .*{message}", gap=True, targets=("wasm", "wasip2"))
            errors = self.run_bench(mode, gap=True)[1].splitlines()
            self.assertEqual(len(errors), 4)
            for line in errors:
                self.assertRegex(line, "^FAIL numeric (wasm|wasip2): (core|auto) rejections is ")

    def test_gap_conceals_no_failed_fallback(self):
        self.fails("auto_fallback", "route record: --pipeline auto may not fall back", gap=True, targets=("wasm",))
        self.fails("auto_fallback", "auto fell back to bundled interpreter", gap=True, targets=("wasm",))
        self.fails("auto_fails", "auto: build exited 1, its route record means 0", gap=True, targets=("wasm",))
        self.fails("auto_fails", r"auto: build published \[\]", gap=True, targets=("wasm",))
        self.fails("auto_refuses", "auto route is 'legacy_fallback', the budget file expects 'unsupported'", gap=True,
                   targets=("wasm",))
        self.fails("not_a_bundle", "auto: fallback artifact is not the bundled interpreter", gap=True,
                   targets=("wasm",))
        self.fails("wrong_bundle", "auto: output b'41.*differs from the interpreter's", gap=True, targets=("wasm",))

    def test_gap_conceals_no_wrong_output(self):
        for mode in ("empty", "garbage", "fixed"):
            self.fails(mode, r"core: output b'.*' differs from the recorded b'24", gap=True, targets=("wasm-gc",))
        # An update may not accept another wrong output either.
        code, errors = self.run_bench("garbage", "--update-budgets", gap=True)
        self.assertEqual(code, 1)
        self.assertIn("differs from the recorded", errors)

    def test_size(self):
        self.assertEqual(self.run_bench("nudge"), (0, ""))
        self.fails("grow", r"total grew from \d+ to \d+ bytes")
        self.fails("grow", "code grew")
        self.fails("new_section", "custom.debug grew from 0 to")
        self.fails("truncated", "invalid artifact")

    def test_missing_budget(self):
        case = self.budgets["cases"]["numeric"]
        partial = dict(self.budgets, cases={"numeric": {t: case[t] for t in ("wasm", "wasip2")}})
        code, errors = self.run_bench(budgets=partial)
        self.assertEqual(code, 1)
        self.assertIn("budgets.json must list", errors)
        damaged = copy.deepcopy(self.budgets)
        del damaged["cases"]["numeric"]["wasm"]["bytes"]
        damaged["tolerance"]["percent"] = 1000
        code, errors = self.run_bench("engine_fails", budgets=damaged)
        self.assertEqual(code, 1)
        self.assertRegex(errors, "^FAIL budgets.json: tolerance.percent is 1000, .*numeric wasm: has the keys")
        self.assertNotIn("engine", errors)  # Refused before the first build
        self.fails("", "source differs", budgets=dict(self.budgets, cases={"numeric": {
            t: dict(e, inputSha256="0" * 64) for t, e in case.items()}}))

    def test_broken_engine(self):
        self.fails("engine_fails", "engine: unsupported proposal")
        only_cli = self.root / "bin"
        only_cli.mkdir()
        self.fails("", "cannot start (node|wasmtime)", path=str(only_cli))

    def test_timing_is_complete_and_never_a_verdict(self):
        report, text = self.root / "r.json", self.root / "r.md"
        flags = ["--rounds", "5", "--iterations", "20", "--json", str(report), "--markdown", str(text)]
        self.assertEqual(self.run_bench("slow", *flags), (0, ""))
        data = json.loads(report.read_text(encoding="utf-8"))
        for r in data["records"]:
            self.assertEqual(len(r["measurements"]["steady"]["samplesNs"]), 100)
            self.assertEqual(len(r["measurements"]["build"]["samplesNs"]), 5)
        shown = text.read_text(encoding="utf-8")
        self.assertIn("## First and steady runs", shown)
        self.assertLess(shown.index("| Case | Target | Build |") - shown.index("not the same measurement"), 400)
        self.assertEqual(bench.compare(data, data)["status"], "compared")
        other = json.loads(json.dumps(data))
        other["provenance"]["cpu"] = "another"
        self.assertEqual(bench.compare(data, other), dict(status="incompatible", differences=["cpu"]))
        # The file is checked before the first build, the content when it is compared.
        old = self.root / "old.json"
        for content, message in (("{", "cannot read"), ('{"schemaVersion": 1}', "damaged")):
            old.write_text(content, encoding="utf-8")
            code, errors = self.run_bench("", "--check", "--compare", str(old))
            self.assertEqual(code, 1)
            self.assertIn(message, errors)

    def test_coalesced_lines_are_no_samples(self):
        flags = ["--rounds", "5"]
        self.fails("coalesce", "output lines arrived together in 20 runs", *flags, targets=("wasm", "wasip2"))
        report = self.root / "r.json"
        (self.root / "coalesced").unlink()
        self.assertEqual(self.run_bench("coalesce_once", *flags, "--json", str(report)), (0, ""))
        rows = [r for r in json.loads(report.read_text(encoding="utf-8"))["records"] if r["target"] != "wasm-gc"]
        self.assertGreaterEqual(sum(r["discardedRuns"] for r in rows), 1)
        for r in rows:
            for name, count in (("firstRun", 5), ("steady", 100)):
                self.assertEqual(len(r["measurements"][name]["samplesNs"]), count)

    def test_http_server(self):
        job = object.__new__(bench.Job)
        job.artifact = job.precompiled = self.root / "none.wasm"
        job.expected = b"200\n[111, 107]\n" * 2
        job.warmup, job.iterations = 1, 5

        def serve(mode):
            job.samples, job.rss = {}, {}
            with self.fakes(mode):
                job.serve()

        serve("")
        self.assertEqual({k: len(v) for k, v in job.samples.items()},
                         dict(firstRun=1, steady=5, coldPrecompiled=1, coldUncached=1))
        with self.assertRaisesRegex(bench.Failure, "server answered b'200.n.110, 111"):
            serve("bad_uncached")
        self.assertNotIn("coldUncached", job.samples)
        with self.assertRaisesRegex(bench.Failure, "wasmtime serve printed .*guest trap"):
            serve("guest_error")

    def test_missing_measurement(self):
        flags = ["--rounds", "5"]
        self.fails("few_samples", "printed 30 of 31 expected lines", *flags, targets=("wasm", "wasip2"))
        self.fails("no_report", "Node wrote no report", *flags, targets=("wasm-gc",))
        self.fails("zero_time", "instantiate has 5 of 5 samples", *flags, targets=("wasm-gc",))
        self.fails("unstable", "artifacts?", *flags)

    def test_update_never_hides_a_lost_route(self):
        code, errors = self.run_bench("fallback", "--update-budgets")
        self.assertEqual(code, 1)
        self.assertIn("no longer generated by Stage 2", errors)
        self.assertEqual(json.loads((self.root / "budgets.json").read_text(encoding="utf-8")), self.budgets)
        self.assertEqual(self.run_bench("wrong_output", "--update-budgets")[0], 1)
        empty = dict(self.budgets, cases={})
        code, errors = self.run_bench("stage0", "--update-budgets", budgets=empty)
        self.assertEqual(code, 1)
        self.assertIn("not compiled by Stage 2", errors)
        self.assertEqual(self.run_bench("grow", "--update-budgets"), (0, ""))
        grown = json.loads((self.root / "budgets.json").read_text(encoding="utf-8"))
        self.assertEqual(self.run_bench("grow", budgets=grown), (0, ""))


class Rules(unittest.TestCase):
    def test_sections_add_up(self):
        data = module(200, extra=section(0, named("shiki.sites") + bytes(9)))
        kind, parts = wasm_sections.breakdown(data)
        self.assertEqual((kind, sum(parts.values())), ("module", len(data)))
        self.assertEqual(parts["code"], 203)
        self.assertEqual(parts["custom.shiki.sites"], 23)
        whole = component(data, ADAPTER, SHIM)
        kind, parts = wasm_sections.breakdown(whole)
        self.assertEqual((kind, sum(parts.values())), ("component", len(whole)))
        self.assertEqual((parts["main.code"], parts["adapter"], parts["glue"]), (203, len(ADAPTER), len(SHIM)))
        self.assertTrue(bench.is_bundle(component(module(export="SHIKI_BUNDLE"), ADAPTER)))

    def test_malformed_wasm(self):
        good = module()
        for bad in (b"", b"\0asm", good[:-1], good + b"\x0a", good + b"\x63\0", good + b"\x0a\xff\xff\xff\xff\xff\x01",
                    component(b""), component(good[:-1]), wasm_sections.COMPONENT_HEADER):
            with self.subTest(bad[-8:]), self.assertRaises(ValueError):
                wasm_sections.breakdown(bad)

    def test_integers_have_32_bits(self):
        read = lambda *b: wasm_sections.leb(bytes(b), 0, len(b))
        self.assertEqual(read(0xff, 0xff, 0xff, 0xff, 0x0f), (2**32 - 1, 5))
        self.assertEqual(read(0x80, 0x80, 0x80, 0x80, 0x08), (2**31, 5))
        self.assertEqual(read(0x80, 0), (0, 2))  # Padding is valid
        for bad in ((0x80, 0x80, 0x80, 0x80, 0x10), (0xff, 0xff, 0xff, 0xff, 0x7f),
                    (0x80, 0x80, 0x80, 0x80, 0x80, 0), (0x80,), ()):
            with self.subTest(bad), self.assertRaises(ValueError):
                read(*bad)

    def test_arrivals(self):
        def arrive(*chunks):
            reads, clock = iter([*chunks, b""]), iter(range(10, 1000, 10))
            return bench.arrivals(lambda: next(reads), lambda: next(clock))

        self.assertEqual(arrive(b"start\n", b"42\n", b"42\n"), ([b"start", b"42", b"42"], [10, 10], b""))
        # One line in two reads has arrived with its end.
        self.assertEqual(arrive(b"start\n", b"4", b"2\n"), ([b"start", b"42"], [20], b""))
        for chunks in ([b"start\n42\n"], [b"start\n", b"42\n42\n", b"42\n"], [b"start\n4", b"2\n"],
                       [b"start\n", b"4", b"2\n42\n"]):
            with self.subTest(chunks):
                self.assertIsNone(arrive(*chunks)[1])

    def test_discarded_run_leaves_no_sample(self):
        """With a given clock: exactly the times of the one good run remain."""
        lines = [b"start\n", *[b"42\n"] * 4]
        late, half_late = [b"".join(lines)], [b"start\n", b"42\n42\n", b"42\n", b"42\n"]

        def calls(runs, clock=()):
            job = object.__new__(bench.Job)
            job.target, job.driver, job.expected = "wasm", "driver", b"42\n"
            job.warmup, job.iterations, job.samples, job.rss = 1, 2, {}, {}
            job.record = dict(discardedRuns=0)
            runs, clock = iter(runs), iter(clock)

            def stamped(_):
                reads = iter([*next(runs), b""])
                return *bench.arrivals(lambda: next(reads), lambda: next(clock))[:2], 1

            with patch.object(bench, "stamped", stamped):
                try:
                    job.calls()
                except bench.Failure as error:
                    self.assertIn("arrived together", str(error))
            return job.samples, job.record["discardedRuns"]

        self.assertEqual(calls([late, half_late, lines], [0, 1, 2, 3, 4, 100, 107, 118, 131, 148]),
                         (dict(firstRun=[7], steady=[13, 17]), 2))
        self.assertEqual(calls([late] * bench.ATTEMPTS, range(bench.ATTEMPTS)), ({}, bench.ATTEMPTS))

    def test_coalesced_pipe(self):
        """A real pipe: nothing here may become 0 ns or a share of the whole time."""
        text = "import os; os.write(1, b'start\\n42\\n42\\n')"
        lines, times, _ = bench.stamped([sys.executable, "-c", text])
        self.assertEqual((lines, times), ([b"start", b"42", b"42"], None))

    def test_compare(self):
        def report(**change):
            row = dict(case="numeric", target="wasm", status="verified", inputSha256="a", bytes=100,
                       measurements=dict(steady=dict(medianNs=5, samplesNs=[5] * 5)))
            return dict(schemaVersion=1, mode="measure", settings=dict(rounds=5), records=[row], provenance=dict(
                cpu="c", cores=1, arch="a", engines={}, platform="Linux-6.1", environment={}, gitSha="s")) | change

        now = report()
        self.assertEqual(bench.compare(now, report())["notes"], [])
        for key, old in (("schemaVersion", report(schemaVersion=2)), ("settings", report(settings=dict(rounds=9))),
                         ("mode", report(mode="check")),
                         ("platform", report(provenance=now["provenance"] | dict(platform="macOS-27")))):
            self.assertEqual(bench.compare(now, old), dict(status="incompatible", differences=[key]))
        self.assertEqual(bench.compare(now, report(provenance=now["provenance"] | dict(platform="Linux-6.2")))["notes"],
                         ["platform was Linux-6.2, is Linux-6.1"])
        self.assertIn("numeric wasm is only in the current report", bench.compare(now, report(records=[]))["notes"])
        fewer = report()
        fewer["records"][0]["measurements"]["steady"]["samplesNs"].pop()
        result = bench.compare(now, fewer)
        self.assertEqual(result["notes"], ["numeric wasm steady has another number of samples"])
        self.assertEqual(result["rows"][0]["medianDeltaNs"], {})
        self.assertRaises(bench.Failure, bench.compare, now, report(provenance={}))

    def test_tolerance(self):
        rule = dict(bytes=64, percent=1)
        self.assertEqual([bench.allowed(n, rule) for n in (0, 6400, 100000)], [64, 6464, 101000])
        budget = dict(bytes=1000, sections=dict(code=900, data=100))
        # A shift between sections must not cancel out in the total.
        record = dict(bytes=1000, sections=dict(code=700, data=300))
        self.assertEqual(bench.size_problems(record, budget, rule), ["data grew from 100 to 300 bytes (limit 164)"])
        self.assertEqual(bench.stale_parts(record, budget, rule), ["code"])
        self.assertEqual(bench.size_problems(dict(bytes=1064, sections=dict(code=964, data=100)), budget, rule), [])
        self.assertEqual(len(bench.size_problems(dict(bytes=1065, sections=dict(code=965, data=100)), budget, rule)), 2)

    def test_committed_budgets_cover_the_corpus(self):
        budgets = bench.load_budgets(bench.BUDGETS)
        records = [dict(case=n, target=t, domain=c["domain"], status="unsupported", issue=1, note=None,
                        problems=[])
                   for n, c in bench.CASES.items() for t in bench.TARGETS]
        self.assertEqual(bench.coverage_problems(records, list(bench.CASES), budgets), [])
        self.assertIn("exactly one record", bench.coverage_problems(records[1:], list(bench.CASES), budgets)[0])
        fewer = dict(budgets, cases={k: v for k, v in budgets["cases"].items() if k != "adt"})
        self.assertIn("adt", str(bench.coverage_problems(records, list(bench.CASES), fewer)))
        with patch.dict(bench.CASES):
            del bench.CASES["http"]
            left = [r for r in records if r["case"] != "http"]
            self.assertIn("no case for ['http']", bench.coverage_problems(left, list(bench.CASES), budgets))
        for name, targets in budgets["cases"].items():
            source = (bench.SUITE / f"{name}.shiki").read_bytes()
            for target, entry in targets.items():
                with self.subTest(name, target=target):
                    self.assertEqual(entry["inputSha256"], digest(source))
                    if not bench.is_direct(entry):
                        self.assertTrue(entry["issue"] or entry["note"])

    def test_budget_schema(self):
        good = json.loads(bench.BUDGETS.read_text(encoding="utf-8"))
        self.assertEqual(bench.budget_problems(good), [])
        hello, http = ("cases", "hello", "wasm"), ("cases", "http")
        changes = [
            (("schemaVersion",), 2), (("schemaVersion",), True), (("schemaVersion",), "1"),
            (("tolerance",), {}), (("tolerance", "bytes"), -1), (("tolerance", "bytes"), 1e3),
            (("tolerance", "bytes"), 1 << 30), (("tolerance", "percent"), 100), (("tolerance", "percent"), "1"),
            (("tolerance", "percent"), float("nan")), (("tolerance", "percent"), True), (("tolerance", "extra"), 1),
            (("maxDirectBytes",), 1 << 30), (("maxDirectBytes",), 0), (("maxDirectBytes",), None),
            (("cases",), []), (("cases", "other"), {"wasm": {}}), (("cases", "hello"), None),
            (("cases", "hello", "native"), {}), (hello, None), ((*hello, "bytes"), 7400), ((*hello, "bytes"), "7401"),
            ((*hello, "bytes"), True), ((*hello, "sections"), []), ((*hello, "sections", "code"), "6113"),
            ((*hello, "sections", "code"), 6113.0), ((*hello, "sections", "code"), -6113),
            ((*hello, "sections", "code"), 6114), ((*hello, "inputSha256"), "x"), ((*hello, "typo"), 1),
            ((*hello, "core", "exit"), 1), ((*hello, "core", "exit"), False), ((*hello, "core", "route"), "legacy"),
            ((*hello, "core", "events"), ["stage2:adapter_attached"]), ((*hello, "core", "events"), "stage2:output"),
            ((*hello, "auto", "artifact"), "bundled_runner"), ((*hello, "rejection"), {}),
            ((*hello, "core", "rejections"), [{}]), ((*hello, "core", "rejections"), None),
            ((*http, "wasm", "auto", "route"), "legacy_fallback"),
            ((*http, "wasm", "auto", "exit"), 0), ((*http, "wasm", "core", "code"), None),
            ((*http, "wasm", "core", "rejections"), []), ((*http, "wasm", "issue"), "638"),
            ((*http, "wasm-gc", "knownOutput"), ""), ((*http, "wasm-gc", "knownOutput"), False),
        ]
        for path, value in changes:
            bad = copy.deepcopy(good)
            at = bad
            for key in path[:-1]:
                at = at[key]
            at[path[-1]] = value
            with self.subTest(".".join(path), value=value):
                self.assertTrue(bench.budget_problems(bad))
        # The same change in both pipelines, so that only its own rule can object.
        first, last = (0, "is not in http.shiki"), (1, "host_rejected")
        for (i, message), fields in (
                (first, dict(span="10-14")), (first, dict(span=dict(file="http.shiki", startByte=10))),
                (first, dict(span=dict(file="other.shiki", startByte=10, endByte=14))),
                (first, dict(span=dict(file="http.shiki", startByte="10", endByte=14))),
                (first, dict(span=dict(file="http.shiki", startByte=14, endByte=10))),
                ((0, "is incomplete"), dict(line="10")), ((0, "is incomplete"), dict(column=0)),
                ((0, "is not a rejection"), dict(line=None)), ((0, "is not a rejection"), dict(typo=1)),
                ((0, "phase is 'unknown'"), dict(phase="unknown")), ((0, "without a code"), dict(code="B001")),
                (last, dict(feature=" ")), (last, dict(feature=["x"])), (last, dict(code=None)),
                (last, dict(phase="bundle"))):
            bad = copy.deepcopy(good)
            for pipeline in bench.PIPELINES:
                bad["cases"]["http"]["wasm-gc"][pipeline]["rejections"][i].update(fields)
            with self.subTest(rejection=i, fields=fields):
                self.assertIn(message, "\n".join(bench.budget_problems(bad)))
        for case, target, events in (
                ("hello", "wasm", ["host:output"]), ("hello", "wasm", ["linker:output"]),
                ("hello", "wasip2", ["host:adapter_attached", "stage2:output"]),
                ("http", "wasm-gc", ["host:stage2_rejected", "stage2:handoff", "host:host_rejected"]),
                ("http", "wasm-gc", ["stage2:stage2_rejected", "stage2:handoff", "stage2:host_rejected"])):
            bad = copy.deepcopy(good)
            for pipeline in bench.PIPELINES:
                bad["cases"][case][target][pipeline]["events"] = events
            with self.subTest(events=events):
                self.assertIn("their producers can only be", "\n".join(bench.budget_problems(bad)))
        swapped = copy.deepcopy(good)
        swapped["cases"]["hello"]["wasip2"].update(
            {k: good["cases"]["hello"]["wasm"][k] for k in ("bytes", "sections")})
        self.assertEqual(bench.budget_problems(swapped), ["hello wasip2: sections are not those of a component"])
        for missing in good:
            self.assertTrue(bench.budget_problems({k: v for k, v in good.items() if k != missing}))
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "budgets.json"
            for text in ("{", '{"schemaVersion": 1, "schemaVersion": 1}'):
                file.write_text(text, encoding="utf-8")
                self.assertRaises(bench.Failure, bench.load_budgets, file)

    def test_route_contract(self):
        """Every rule of ADR 0262 that a single changed field can break."""
        source = "// 雪\nfn main() {}\n"
        at = source.encode().index(b"main")
        where = dict(line=2, column=4, span=dict(file="hello.shiki", startByte=at, endByte=at + 4))
        no = dict(code="SHK-B001", feature="why", phase="generate")
        rejected = {"event": "stage2_rejected", "by": "stage2", **no, **where}
        handoff = {"event": "handoff", "by": "stage2", "from": "stage2", "to": "host"}
        refused = {"event": "host_rejected", "by": "host", **no}
        fallback = {"event": "fallback", "by": "host", "to": "bundled_runner", "permittedBy": "auto"}
        adapter = {"event": "adapter_attached", "by": "stage2", "adapter": "wasi_snapshot_preview1",
                   "world": "command"}
        output = {"event": "output", "by": "stage2", "artifact": "direct", "bytes": 8}
        bundle = {**output, "by": "host", "artifact": "bundled_runner"}
        with tempfile.TemporaryDirectory() as folder:
            file, none = Path(folder) / "out.wasm", Path(folder) / "none"
            file.write_bytes(bytes(8))

            def check(target, asked, route, events, change=None, **build):
                event = dict(schemaVersion=1, command="build", target=target, requestedPipeline=asked,
                             requestedRoute=asked, actualRoute=route, route=route, frontend="stage2",
                             reason=None if route == "core" else "core_unsupported", stage2="embedded",
                             events=copy.deepcopy(events))
                if events[0].get("feature"):
                    event.update(copy.deepcopy({k: events[0].get(k) for k in ("feature", "span", "line", "column")}))
                if change:
                    change(event)
                done = events[-1]["event"] == "output"
                stderr = b"" if done else b"hello.shiki:1:1: error[SHK-B001]: why\n"
                result = bench.subprocess.CompletedProcess([], 0 if done else 1, b"", stderr)
                return bench.route_problems(dict(
                    target=target, pipeline=asked, out=file if done else none, result=result, source=source,
                    input="hello.shiki", files=["out.wasm"] if done else [], world="command") | build, event)

            routes = dict(
                direct=("wasm", "core", "core", [output]), component=("wasip2", "auto", "core", [adapter, output]),
                hosted=("wasm-gc", "core", "core", [rejected, handoff, {**output, "by": "host"}]),
                refused=("wasm", "core", "unsupported", [rejected, handoff, refused]))
            for name, route in routes.items():
                self.assertEqual(check(*route), [], name)
            bundled = ("wasm", "auto", "legacy_fallback", [rejected, handoff, refused, fallback, bundle])
            self.assertIn("--pipeline auto may not fall back", "\n".join(check(*bundled)))
            routes["bundled"] = bundled
            generated = dict(file="hello.shiki", startByte=1 << 31, endByte=1 << 31)

            def both(**fields):
                """Change the first rejection and its copy at the top."""
                def change(row):
                    row["events"][0].update(fields)
                    row.update({k: v for k, v in fields.items() if k in ("feature", "span", "line", "column")})
                return change

            self.assertEqual(check(*routes["refused"], both(span=generated, line=3, column=1)), [])
            self.assertEqual(check(*routes["refused"], both(span=None, line=None, column=None)), [])

            def top(**fields):
                return lambda row: row.update(fields)

            def nth(i, **fields):
                return lambda row: row["events"][i].update(fields)

            def insert(i, event):
                return lambda row: row["events"].insert(i, copy.deepcopy(event))

            wrong = [
                ("direct", top(schemaVersion=2), "schemaVersion is 2"),
                ("direct", top(schemaVersion=True), "schemaVersion is True"),
                ("direct", top(requestedRoute="auto"), "requestedRoute is 'auto'"),
                ("direct", top(requestedRoute=None), "requestedRoute is None"),
                ("direct", top(route="legacy"), "route is 'legacy'"),
                ("direct", top(reason="core_unsupported"), "reason is 'core_unsupported'"),
                ("direct", top(actualRoute="legacy", route="legacy"), "cannot lead to route 'legacy'"),
                ("direct", top(feature="why"), "first feature is 'why'"),
                ("direct", nth(0, by="host"), "output by is 'host'"),
                ("direct", nth(0, bytes=9), "output bytes is 9"),
                ("direct", nth(0, artifact="bundled_runner"), "output artifact is 'bundled_runner'"),
                ("direct", insert(0, output), "duplicate event"),
                ("direct", insert(0, adapter), "only a published wasip2 component has an adapter"),
                ("direct", insert(0, dict(event="new", by="stage2")), "cannot lead to route 'core'"),
                ("component", nth(0, world="proxy"), "world is 'proxy', expected 'command'"),
                ("component", nth(0, world="http-proxy"), "world is 'http-proxy'"),
                ("component", nth(0, adapter="other"), "adapter is 'other'"),
                ("component", nth(0, by="host"), "adapter_attached by is 'host'"),
                ("component", lambda row: row["events"].pop(0), "only a published wasip2 component has an adapter"),
                ("component", lambda row: row["events"].reverse(), "cannot lead to route 'core'"),
                ("hosted", nth(2, by="stage2"), "output by is 'stage2', expected 'host'"),
                ("hosted", nth(1, to="stage2"), "handoff to is 'stage2'"),
                ("hosted", insert(2, fallback), "cannot lead to route 'core'"),
                ("hosted", lambda row: row["events"].pop(1), "cannot lead to route 'core'"),
                ("refused", top(reason=None), "reason is None"),
                ("refused", top(feature="else"), "first feature is 'else'"),
                ("refused", top(line=1), "first line is 1"),
                ("refused", both(feature=""), "without a code or a reason"),
                ("refused", nth(0, code="B001"), "without a code or a reason"),
                ("refused", nth(0, phase="unknown"), "phase is 'unknown'"),
                ("refused", nth(2, phase="bundle"), "phase is 'bundle', expected generate or link"),
                ("refused", nth(2, feature="else"), "refusal is not one SHK-B001 diagnostic"),
                ("refused", both(line=1), "position 1:4 is not that of its span, 2:4"),
                ("refused", both(column=6), "position 2:6 is not that of its span"),
                ("refused", both(line=None), "position None:4"),
                ("refused", both(span=None), "span None is not in"),
                ("refused", both(span=dict(where["span"], file="other.shiki")), "is not in hello.shiki"),
                ("refused", both(span=dict(where["span"], endByte=999)), "is not in hello.shiki"),
                ("refused", both(span=dict(where["span"], startByte="1")), "is not in hello.shiki"),
                ("bundled", top(requestedRoute="core"), "requestedRoute is 'core'"),
                ("bundled", nth(3, permittedBy=None), "permittedBy is None"),
                ("bundled", nth(3, permittedBy="test_hook"), "permittedBy is 'test_hook'"),
                ("bundled", nth(3, to="legacy_backend"), "fallback to is 'legacy_backend'"),
                ("bundled", nth(4, artifact="direct"), "output artifact is 'direct'"),
                ("bundled", nth(4, by="stage2"), "output by is 'stage2'"),
                # The counterexample of the review: a fallback, then a claim of direct output.
                ("bundled", lambda row: (top(actualRoute="core", route="core", reason=None)(row),
                                         nth(4, by="stage2", artifact="direct")(row)),
                 "cannot lead to route 'core'"),
            ]
            for name, change, message in wrong:
                with self.subTest(name, message=message):
                    self.assertIn(message, "\n".join(check(*routes[name], change)))
            self.assertIn("--pipeline core may not fall back", "\n".join(
                check("wasm", "core", *routes["bundled"][2:])))
            Done = bench.subprocess.CompletedProcess
            line = b"hello.shiki:1:1: error[SHK-B001]: why\n"
            for name, build, message in (
                    ("direct", dict(files=[]), "published []"),
                    ("direct", dict(files=["out.wasm", "out.wasm.tmp"]), "published ['out.wasm', 'out.wasm.tmp']"),
                    ("direct", dict(result=Done([], 1, b"", b"")), "build exited 1, its route record means 0"),
                    ("component", dict(world="proxy"), "world is 'command', expected 'proxy'"),
                    ("refused", dict(result=Done([], 101, b"", line)), "build exited 101"),
                    ("refused", dict(result=Done([], -6, b"", line)), "build exited -6"),
                    ("refused", dict(result=Done([], 0, b"", line)), "build exited 0"),
                    ("refused", dict(result=Done([], 1, b"", line + b"panicked\n")), "refusal is not one"),
                    ("refused", dict(result=Done([], 1, b"out.wasm\n", line)), "refusal is not one"),
                    ("refused", dict(result=Done([], 1, b"", b"")), "refusal is not one"),
                    ("refused", dict(files=["out.wasm"]), "its route record means none")):
                with self.subTest(name, build=str(build)):
                    self.assertIn(message, "\n".join(check(*routes[name], **build)))

    def test_missing_samples(self):
        record = dict(case="numeric", target="wasm", status="verified", problems=[], measurements={})
        self.assertEqual(len(bench.measurement_problems([record], 5, 20)), 6)
        record["measurements"] = {n: dict(bench.stats([1] * (100 if n == "steady" else 5)), peakRssBytes=1)
                                  for n in bench.required(record)[0]}
        self.assertEqual(bench.measurement_problems([record], 5, 20), [])
        record["measurements"]["coldUncached"]["peakRssBytes"] = None
        self.assertIn("no peak memory", bench.measurement_problems([record], 5, 20)[0])

    def test_statistics(self):
        s = bench.stats(list(range(1, 21)))
        self.assertEqual((s["medianNs"], s["p95Ns"], s["iqrNs"]), (10.5, 19, 9.5))
        self.assertEqual(s["samplesNs"], list(range(1, 21)))

    def test_timing_driver(self):
        for name, case in bench.CASES.items():
            source = (bench.SUITE / f"{name}.shiki").read_text(encoding="utf-8")
            if case["timed"] and not case.get("proxy"):
                self.assertIn("0..<31 {", bench.timed_source(source, 31))
            else:
                self.assertRaises(bench.Failure, bench.timed_source, source, 31)


@unittest.skipUnless(LIVE, "needs SHIKI_BENCH_WASM_CLI, Node and Wasmtime")
class Live(unittest.TestCase):
    """The same defects with the real compiler and engines."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.budgets = bench.load_budgets(bench.BUDGETS)
        self.cli = Path(LIVE).resolve()

    def check(self, name="hello", cli=None, source=None):
        suite = self.root / "suite"
        suite.mkdir()
        text = source or (bench.SUITE / f"{name}.shiki").read_text(encoding="utf-8")
        (suite / f"{name}.shiki").write_text(text, encoding="utf-8")
        for entry in self.budgets["cases"][name].values():
            entry["inputSha256"] = digest(text.encode())
        with patch.object(bench, "SUITE", suite):
            records = bench.check_all(cli or self.cli, [name], self.budgets, self.root)[0]
        return {r["target"]: r for r in records}

    def test_unchanged_program_passes(self):
        for target, r in self.check().items():
            self.assertEqual((r["status"], r["problems"]), ("verified", []), target)

    def test_intentional_growth_fails(self):
        source = (bench.SUITE / "hello.shiki").read_text(encoding="utf-8").replace(
            "{ println(", '{\n  let xs = [3, 1, 2].iter().map(fn(x) { x * 7 }).collect()\n  if xs.len() == 9 { println("'
            + "never" * 40 + '") }\n  println(')
        for target, r in self.check(source=source).items():
            self.assertTrue(r["outputVerified"], r["problems"])
            self.assertIn("total grew from", " ".join(r["problems"]), target)
            self.assertEqual(r["status"], "failed")

    def test_wrong_output_fails(self):
        real = bench.oracle
        with patch.object(bench, "oracle", lambda *a: real(*a) + b"more\n"):
            for target, r in self.check().items():
                self.assertIn("differs from the interpreter", " ".join(r["problems"]), target)
                self.assertIs(r["outputVerified"], False)

    def wrapper(self, body):
        """A CLI that runs the real one through `real(args)` and then lies."""
        file = self.root / "wrapper"
        file.write_text(f"""#!{sys.executable}
import json, os, subprocess, sys
from pathlib import Path
CLI, args = {str(self.cli)!r}, sys.argv[1:]
out, trace = Path("out.wasm"), Path(os.environ.get("SHIKI_PIPELINE_TRACE", "none"))
def option(name): return args[args.index(name) + 1] if name in args else None
def real(args): return subprocess.run([CLI, *args]).returncode
def swap(name, value): return [value if i and args[i - 1] == name else a for i, a in enumerate(args)]
def forge(*events):
    trace.write_text(json.dumps(dict(
        schemaVersion=1, command="build", target=option("--target"), requestedPipeline=option("--pipeline"),
        requestedRoute=option("--pipeline"), actualRoute="core", route="core", reason=None, frontend="stage2",
        stage2="embedded", events=[*events, dict(event="output", by="stage2", artifact="direct",
                                                 bytes=out.stat().st_size)])), encoding="utf-8")
target, asked = option("--target"), option("--pipeline")
{body}
sys.exit(real(args))
""", encoding="utf-8")
        file.chmod(0o755)
        return file

    def test_real_bundle_with_a_forged_record_fails(self):
        """A bundled interpreter prints the right output. Only its file tells."""
        rows = self.check(cli=self.wrapper("""
if args[0] == "build" and target == "wasm":
    code = real(swap("--pipeline", "legacy"))
    forge()
    sys.exit(code)"""))
        problems = " ".join(rows["wasm"]["problems"])
        self.assertIn("artifact is the bundled interpreter", problems)
        self.assertIn("byte ceiling of direct output", problems)
        self.assertNotIn("route record", problems)
        self.assertTrue(rows["wasm"]["outputVerified"])
        self.assertEqual([rows[t]["status"] for t in ("wasm-gc", "wasip2")], ["verified"] * 2)

    def test_real_preview1_module_is_no_component(self):
        """Wasmtime runs it all the same, so the output cannot tell."""
        rows = self.check(cli=self.wrapper("""
if args[0] == "build" and target == "wasip2":
    code = real(swap("--target", "wasm"))
    forge(dict(event="adapter_attached", by="stage2", adapter="wasi_snapshot_preview1", world="command"))
    sys.exit(code)"""))
        problems = " ".join(rows["wasip2"]["problems"])
        self.assertIn("artifact is a module, wasip2 needs a component", problems)
        self.assertNotIn("route record", problems)
        self.assertTrue(rows["wasip2"]["outputVerified"])
        self.assertEqual(rows["wasip2"]["status"], "failed")
        self.assertEqual([rows[t]["status"] for t in ("wasm-gc", "wasm")], ["verified"] * 2)

    def test_real_gaps_pass(self):
        rows = self.check("http")
        self.assertEqual({t: (r["status"], r["problems"]) for t, r in rows.items()}, {
            "wasm-gc": ("unsupported", []), "wasm": ("unsupported", []), "wasip2": ("verified", [])})

    def test_real_refusal_that_crashes_fails(self):
        rows = self.check("http", self.wrapper("""
if args[0] == "build":
    code = real(args)
    if code == 1: os.abort()
    if target == "wasip2" and asked == "auto": out.unlink(); sys.exit(1)
    sys.exit(code)"""))
        for target in ("wasm-gc", "wasm"):
            self.assertIn("core: build exited -6, its route record means 1", " ".join(rows[target]["problems"]))
        self.assertIn("auto: build exited 1, its route record means 0", " ".join(rows["wasip2"]["problems"]))

    def test_real_refusal_with_a_new_host_reason_fails(self):
        rows = self.check("http", self.wrapper("""
if args[0] == "build" and target == "wasm-gc":
    done = subprocess.run([CLI, *args], capture_output=True, encoding="utf-8")
    row = json.loads(trace.read_text(encoding="utf-8"))
    old, new = row["events"][-1]["feature"], "unverified Core IR"
    row["events"][-1]["feature"] = new
    trace.write_text(json.dumps(row), encoding="utf-8")
    sys.stderr.write(done.stderr.replace(old, new))
    sys.exit(done.returncode)"""))
        problems = rows["wasm-gc"]["problems"]
        self.assertEqual([p.partition(" is ")[0] for p in problems], ["core rejections", "auto rejections"])
        self.assertIn("unverified Core IR", problems[0])
        self.assertEqual(rows["wasip2"]["status"], "verified")

    def test_real_known_output_is_exact(self):
        source = "fn main() effects { Console } {\n  println(Simd.splat[Int, 4](1).reduce_add())\n}\n"
        entry = self.budgets["cases"]["hello"]["wasm-gc"]
        entry.clear()
        entry.update(
            inputSha256=digest(source.encode()),
            core=dict(route="core", exit=0, code=None, artifact="direct",
                      events=["stage2:stage2_rejected", "stage2:handoff", "host:output"],
                      rejections=[dict(code="SHK-B001", phase="requirement", feature="Simd",
                                       span=dict(file="hello.shiki", startByte=42, endByte=46), line=2, column=11)]),
            auto=dict(route="core", exit=0, code=None, artifact="direct",
                      events=["stage2:stage2_rejected", "stage2:handoff", "host:output"],
                      rejections=[dict(code="SHK-B001", phase="requirement", feature="Simd",
                                       span=dict(file="hello.shiki", startByte=42, endByte=46), line=2, column=11)]),
            issue=652,
            knownOutput="5\n",
        )
        problems = " ".join(self.check("hello", source=source)["wasm-gc"]["problems"])
        self.assertIn("differs from the recorded", problems)

    def test_real_fallback_fails_when_direct_output_is_expected(self):
        for target, entry in self.budgets["cases"]["http"].items():
            entry.update(self.budgets["cases"]["hello"][target])
        rows = self.check("http")
        self.assertIn("auto: route is unsupported", " ".join(rows["wasm"]["problems"]))
        self.assertNotIn("legacy_fallback", " ".join(rows["wasm"]["problems"]))
        for target, r in rows.items():
            self.assertEqual(r["status"], "failed", target)

    def test_closed_gap_must_be_recorded(self):
        gap = next(e for t in self.budgets["cases"].values() for e in t.values()
                   if e["core"]["route"] == "unsupported")
        for target in bench.TARGETS:
            self.budgets["cases"]["hello"][target] = dict(gap)
        for target, r in self.check().items():
            self.assertIn("route is 'core', the budget file expects", " ".join(r["problems"]), target)

    def test_engine_that_cannot_load_the_module_fails(self):
        with patch.object(bench, "WASM_FLAGS", ["-W", "gc=n,function-references=n,exceptions=n"]):
            rows = self.check()
        for target in ("wasm", "wasip2"):
            self.assertIn("wasmtime run exited", " ".join(rows[target]["problems"]))


class Cross(unittest.TestCase):
    def test_default_and_explicit_repeat_counts(self):
        for options, runner, counts in [
            ([], "suite", (3, 10, 20)),
            (["--external", "checkout"], "external_suite", (1, 1, 2)),
            (["--rounds", "2", "--warmup", "0", "--iterations", "4"], "suite", (2, 0, 4)),
        ]:
            with (self.subTest(options=options), patch.object(cross, runner) as run,
                  patch.object(bench, "provenance", return_value=dict(environment={}, harnessSha256={})),
                  contextlib.redirect_stdout(io.StringIO())):
                self.assertEqual(cross.main(options), 0)
                args = run.call_args.args[0]
                self.assertEqual((args.rounds, args.warmup, args.iterations), counts)

    def test_timing_driver(self):
        for name, info in bench.CASES.items():
            if info.get("proxy"):
                continue
            source = (bench.SUITE / f"{name}.shiki").read_text()
            driver = cross.clock_driver(source, 7)
            self.assertIn("0..<7", driver)
            call = "await work()" if name.startswith("async_") else "work()"
            self.assertIn(("let value = " if info["timed"] else "") + call, driver)
            self.assertEqual(driver.count("fn main()"), 1)
            self.assertEqual(driver.count("Clock.monotonic_nanos()"), 2)

    def test_all_calls_must_match(self):
        parse = cross.driver_times
        self.assertEqual(parse(b"7\n10\n7\n0\n", b"7\n", 2), [10, 0])
        self.assertEqual(parse(b"a\nb\n123\n", b"a\nb\n", 1), [123])
        for bad in [b"7\n10\n", b"7\n10\n8\n0\n", b"7\n-1\n7\n0\n", b"7\n10\n7\n0\nextra"]:
            with self.assertRaises(bench.Failure):
                parse(bad, b"7\n", 2)

    def test_normalise_every_external_call_including_warmup(self):
        external = SimpleNamespace(normalise=lambda text: text.replace("2 ms", "# ms").replace("3 ms", "# ms"))
        data = dict(outputs=["7 # ms\n"] * 3, firstNs=4, steadyNs=[1])
        result = subprocess.CompletedProcess([], 0, b"7 2 ms\n", b"")
        with (patch.object(cross.wasm, "succeed", return_value=(result, 20, 512)),
              patch.object(cross.wasm, "load_json", return_value=data)):
            args = ("path", "report", b"7 # ms\n", 1, 1, external)
            self.assertEqual(cross.node_sample(*args), (20, 512, [4, 1]))
            data["outputs"][1] = "8 3 ms\n"
            with self.assertRaises(bench.Failure):
                cross.node_sample(*args)
            data["outputs"].pop()
            with self.assertRaises(bench.Failure):
                cross.node_sample(*args)

    def test_unsupported_collector_is_never_relabelled(self):
        def probe(args):
            self.assertIn("cache=n", args)
            status = int("collector=copying" in args)
            return subprocess.CompletedProcess(args, status, b"", b"unsupported"), 1, 2
        with tempfile.TemporaryDirectory() as tmp, patch.object(cross.wasm, "command", side_effect=probe):
            self.assertEqual(cross.collectors(Path(tmp)), (["drc"], {"copying": "unsupported"}))

    def test_alternation_and_metric_boundaries(self):
        args = SimpleNamespace(rounds=2)
        path = cross.REF / "main.mjs"
        targets = [(t, None, path, None) for t in ("js", "wasm-gc")]
        with patch.object(cross, "sample", side_effect=[(i, i*2, [5, 6, 7]) for i in range(1, 5)]) as run:
            a, b = cross.measure("tak", targets, b"7\n", args, None, 42)
        self.assertEqual([c.args[1] for c in run.call_args_list], ["js", "wasm-gc", "wasm-gc", "js"])
        self.assertEqual(a["cold"]["samplesNs"], [1, 4])
        self.assertEqual(b["firstRun"]["samplesNs"], [5, 5])
        self.assertEqual(a["steady"]["samplesNs"], [6, 7, 6, 7])
        self.assertEqual((a["peakRssBytes"], a["hostBytes"], b["hostBytes"]), (8, 0, 42))


if __name__ == "__main__":
    unittest.main()
