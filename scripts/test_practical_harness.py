"""Negative self-tests of the practical-app harness (#663).

The runner, the complexity checker and the fuzzer are only useful if they fail when they should. A fake
compiler produces each kind of bad result, so these tests exercise the real process handling."""
import contextlib
import io
import json
import os
import random
import struct
import sys
import tempfile
import time
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

import check_practical_complexity as complexity
import diff_fuzz_native as fuzz
import test_practical_apps as apps

sys.path.insert(0, str(apps.APPS))
import oracle  # noqa: E402

CLI, STAGE2 = apps.default_tools()
BUILT = STAGE2.is_file() and CLI.is_file()

# Stands in for both `shiki` and the standalone Stage 2. PLAN describes the build and the program, which
# is Python too, so that the tests need no shell.
FAKE = """
import json, os, sys
plan = json.loads({plan!r})
args = sys.argv[1:]
if args[0] == "check":
    sys.stderr.write(plan.get("checkError", ""))
    sys.exit(1 if "checkError" in plan else 0)
if args[0] == "build":
    if plan.get("refuse"):
        sys.stderr.write(plan["refuse"])
        sys.exit(1)
    for record in plan["trace"] if "SHIKI_PIPELINE_TRACE" in os.environ else []:
        with open(os.environ["SHIKI_PIPELINE_TRACE"], "a") as f:
            f.write(json.dumps(record) + "\\n")
    with open(args[args.index("-o") + 1], "wb") as f:
        f.write(bytes.fromhex(plan["image"]))
if args[0] == "run":
    with open(os.environ["SHIKI_PIPELINE_TRACE"], "a") as f:
        f.write(json.dumps(dict(command="run", target="interpreter", actualRoute="core")))
    exec(plan["program"])
"""
HEADERS = {
    "mach-o": struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 2, 0, 0, 0, 0),
    "elf": b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + struct.pack("<HH", 3, 62),
    "pe": b"MZ".ljust(60, b"\0") + struct.pack("<I", 64) + b"PE\0\0",
}
IMAGE = HEADERS[apps.NATIVE_FORMAT] + b"\0" * 64
CORE_MODULE = b"\0asm\x01\0\0\0"
COMPONENT = b"\0asm\x0d\0\x01\0"


def record(**fields):
    return {**apps.CORE_ROUTE, "reason": None, **fields}


def component(name=b"wasi:cli/run@0.2.0", count=1):
    body = bytes([count, 0, len(name)]) + name + b"\x05\0\0"
    return COMPONENT + b"\x00\x03abc" + bytes([11, len(body)]) + body


class FakeRunner(apps.Runner):
    """Runs the fake compiler, and the planned program instead of the published image."""
    def __init__(self, script, program):
        super().__init__(script, script)
        self.program = program

    def compile(self, argv, work, **env):
        return super().compile([sys.executable, *argv], work, **env)

    def launch(self, executable):
        return [sys.executable, "-c", self.program]


SAY_42 = "print(42)"


class RunnerFailures(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        source = self.root / "app.shiki"
        apps.write_text(source, "fn main() {}\n")
        self.app = apps.App("app", source, b"42\n", b"", 0, [], None, {}, "test", 20)

    def fake(self, program=SAY_42, **plan):
        # Text streams translate newlines on Windows, and Shiki programs do not.
        program = "import sys, os, time, signal, subprocess\nsys.stdout.reconfigure(newline='\\n')\n" \
                  "sys.stderr.reconfigure(newline='\\n')\n" + program
        plan = {"program": program, "trace": [record()], "image": IMAGE.hex(), **plan}
        script = self.root / "shiki.py"
        apps.write_text(script, FAKE.format(plan=json.dumps(plan)))
        return FakeRunner(script, program)

    def run_native(self, app=None, gap=None, pipeline="core", **plan):
        runner = self.fake(**plan)
        with patch.object(runner, "native", lambda a, w, native=runner.native: native(a, w, pipeline)):
            return runner.run(app or self.app, "native", gap)

    def run_wasm(self, target, image, app=None, tool=None):
        """`tool` replaces node or wasmtime. Without it an artifact that reaches execution is an error."""
        real = apps.execute

        def execute(argv, *rest):
            if str(argv[0]) in ("node", "wasmtime"):
                self.command = [str(a) for a in argv]
                if tool is None:
                    raise AssertionError("a wrong artifact was executed")
                return tool
            return real(argv, *rest)

        with patch.object(apps.shutil, "which", return_value="tool"), patch.object(apps, "execute", execute):
            return self.fake(image=image.hex()).run(app or self.app, target)

    def assert_fails(self, row, status, reason):
        self.assertEqual(row["status"], status, row)
        self.assertIn(reason, row["reason"])
        self.assertEqual(row["verdict"], "unexpected")

    def test_correct_program_passes(self):
        row = self.run_native()
        self.assertEqual((row["status"], row["verdict"], row["reason"]), ("pass", "ok", None), row)
        self.assertEqual({k: row["route"][k] for k in apps.CORE_ROUTE}, apps.CORE_ROUTE)
        self.assertEqual(row["route"]["executableFormat"], apps.NATIVE_FORMAT)
        if apps.POSIX:
            self.assertGreater(row["run"]["peakRssBytes"], 0)

    # --- Native route ---

    def test_auto_fallback_is_not_a_core_pass(self):
        # Correct output and exit status. Only the route is wrong.
        row = self.run_native(pipeline="auto", trace=[record(actualRoute="legacy_fallback")])
        self.assert_fails(row, "route_mismatch", "legacy_fallback")

    def test_every_field_of_the_route_record_is_required(self):
        for field, wrong in (("command", "run"), ("target", "gpu"), ("requestedPipeline", "auto"),
                             ("requestedRoute", "auto"), ("actualRoute", "legacy"), ("frontend", "stage0")):
            for value in (wrong, None):
                with self.subTest(field=field, value=value):
                    self.assert_fails(self.run_native(trace=[record(**{field: value})]), "route_mismatch", field)

    def test_missing_duplicate_and_malformed_records_fail(self):
        self.assert_fails(self.run_native(trace=[]), "route_mismatch", "found 0")
        self.assert_fails(self.run_native(trace=[record(), record()]), "route_mismatch", "found 2")
        self.assert_fails(self.run_native(trace=[["core"]]), "route_mismatch", "found 1")

    def test_bundled_runner_is_found_in_the_binary_when_the_record_claims_core(self):
        # The trailing bytes stand for the macOS code signature.
        row = self.run_native(image=(IMAGE + apps.BUNDLE_MAGIC + b"\0" * 4096).hex())
        self.assert_fails(row, "route_mismatch", "bundledRunner")

    def test_artifact_must_be_an_executable_of_this_platform(self):
        other = next(k for k in HEADERS if k != apps.NATIVE_FORMAT)
        machine_object = struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 1, 0, 0, 0, 0)
        for name, image in (("script", b"#!/bin/sh\necho 42\n"), ("empty", b""), ("object", machine_object),
                            ("other platform", HEADERS[other] + b"\0" * 64), ("MZ only", b"MZ" + b"\0" * 100)):
            with self.subTest(name):
                self.assert_fails(self.run_native(image=image.hex()), "route_mismatch", "executableFormat")
        self.assertEqual({k: self.format_of(v) for k, v in HEADERS.items()}, {k: k for k in HEADERS})

    def format_of(self, data):
        path = self.root / "image"
        path.write_bytes(data)
        return apps.executable_format(path)

    # --- Wasm artifacts ---

    def test_wrong_wasm_artifacts_are_not_executed(self):
        preview1 = CORE_MODULE + b"\x02\x20wasi_snapshot_preview1"
        for target, image, reason in (
                ("wasm-gc", b"garbage!", "not a core module"), ("wasm-gc", b"", "not a core module"),
                ("wasm-gc", component(), "not a core module"), ("wasm-gc", preview1, "Preview 1"),
                ("wasip2", preview1, "not a component"), ("wasip2", CORE_MODULE + b"wasi:cli/run@0.2.0", "not a component"),
                ("wasip2", COMPONENT, "export is None"), ("wasip2", COMPONENT + b"\0\x12wasi:cli/run@0.2.0", "command"),
                ("wasip2", component(b"my:lib/api@1.0.0"), "my:lib/api@1.0.0"), ("wasip2", component(count=2), "None"),
                ("wasip2", component()[:-12], "truncated"), ("wasip2", component() + b"\0\x11shiki_abi_version", "runner")):
            with self.subTest(target=target, image=image):
                self.assert_fails(self.run_wasm(target, image), "route_mismatch", reason)

    def test_the_published_wasm_file_is_what_runs(self):
        ok = apps.Outcome(0, b"42\n", b"", 1, None)
        self.assertEqual(self.run_wasm("wasm-gc", CORE_MODULE, tool=ok)["status"], "pass")
        self.assertEqual(self.command[0], "node")
        self.assertTrue(self.command[2].endswith("app.wasm"), self.command)
        self.assertEqual(self.run_wasm("wasip2", component(), tool=ok)["status"], "pass")
        self.assertEqual((self.command[0], self.command[-1]), ("wasmtime", "app.wasm"))

    @unittest.skipUnless(BUILT and apps.shutil.which("node"), "needs a built Stage 2 and node")
    def test_real_corrupted_wasmgc_artifact_fails(self):
        real = apps.wasm_problem

        def corrupt(target, data):
            # The header stays valid, so only running this very file can find the damage.
            next(self.work.glob("app.wasm")).write_bytes(data[:len(data) // 2])
            return real(target, data)

        apps.write_text(self.app.source, "fn main() effects { Console } { println(42) }\n")
        for damage, status in ((None, "pass"), (corrupt, "runtime_mismatch")):
            self.work = self.root / str(status)
            self.work.mkdir()
            with patch.object(apps, "wasm_problem", damage or real):
                row = apps.Runner(CLI, STAGE2).direct("wasm-gc", self.app, self.work)
            self.assertEqual(row["status"], status, row)
        self.assertIn("error[SHK-B002]: failed to compile WasmGC module", row["differences"]["stderr"]["actual"])

    # --- WASI policy and exit status ---

    def test_policy_becomes_one_preopen_per_operation_class(self):
        grants = apps.wasi_grants({"files": {"root": "files", "allow": ["modify", "read"]}}, self.root)
        self.assertEqual(grants, [f"--dir={self.root / 'files'}::/read", "--env=SHIKI_WASI_READ=3",
                                  f"--dir={self.root / 'files'}::/modify", "--env=SHIKI_WASI_MODIFY=4"])
        self.assertEqual(apps.wasi_grants(None, self.root), [])
        with self.assertRaises(ValueError):
            apps.wasi_grants({"clock": True}, self.root)

    def test_wasip2_exit_status_is_success_or_failure(self):
        two = replace(self.app, exit=2, stderr=b"usage\n")
        out = lambda code, stderr=b"usage\n": apps.Outcome(code, b"42\n", stderr, 1, None)
        row = self.run_wasm("wasip2", component(), two, out(1))
        self.assertEqual(row["status"], "pass", row)
        self.assertIn("exit 2 becomes 1", row["exitSemantics"])
        self.assertNotIn("exitSemantics", self.run_wasm("wasip2", component(), tool=apps.Outcome(0, b"42\n", b"", 1, None)))
        for code in (0, 2, 134):  # Success, an impossible status, a Wasmtime trap.
            self.assert_fails(self.run_wasm("wasip2", component(), two, out(code)), "runtime_mismatch", "expected 1")
        self.assert_fails(self.run_wasm("wasip2", component(), two, out(1, b"other\n")), "runtime_mismatch", "stderr")
        self.assert_fails(self.run_wasm("wasip2", component(), tool=out(1, b"")), "runtime_mismatch", "exit 1, expected 0")
        self.assert_fails(self.run_wasm("wasm-gc", CORE_MODULE, two, out(1)), "runtime_mismatch", "exit 1, expected 2")

    @unittest.skipUnless(BUILT and apps.shutil.which("wasmtime"), "needs a built Stage 2 and wasmtime")
    def test_real_wasip2_command_uses_the_granted_files(self):
        # 11_files is refused on wasip2 today. This shows that its policy, arguments and exit status work.
        apps.write_text(self.app.source, """async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  let args = await Cli.args()?
  await Fs.write_text(args[1], await Fs.read_text(args[0])? + "!")?
  println(await Fs.read_text(args[1])?)
  await Cli.exit(2)
  Ok(())
}
""")
        apps.write_text(self.root / "input", "42")
        app = replace(self.app, stdout=b"42!\n", exit=2, args=["in.txt", "out.txt"],
                      files={"in.txt": self.root / "input"}, policy={"files": {"root": "files", "allow": ["read", "create"]}})
        runner = apps.Runner(CLI, STAGE2)
        for target in ("interpreter", "native", "wasip2"):
            with self.subTest(target):
                self.assertEqual((row := runner.run(app, target))["status"], "pass", row)
        denied = runner.run(replace(app, policy={"files": {"root": "files", "allow": ["read"]}}), "wasip2")
        self.assertIn("permission denied", denied["differences"]["stderr"]["actual"])

    # --- Execution ---

    def test_timeout_kills_the_whole_process_group(self):
        marker = self.root / "survivor"
        child = f"import time; time.sleep(3); open({str(marker)!r}, 'w')"
        start = time.monotonic()
        row = self.run_native(replace(self.app, timeout=1.5), program=f"subprocess.Popen([sys.executable, '-c', {child!r}])\n"
                              "print(42, flush=True)\ntime.sleep(30)")
        self.assertLess(time.monotonic() - start, 15)
        self.assert_fails(row, "timeout", "1.5 s")
        time.sleep(3.5)
        self.assertFalse(marker.exists(), "a grandchild outlived the timeout")

    def test_portable_process_handling(self):
        # The path that Windows takes, on every platform.
        with patch.object(apps, "POSIX", False):
            row = self.run_native()
            self.assertEqual((row["status"], row["run"]["peakRssBytes"]), ("pass", None), row)
            self.assert_fails(self.run_native(program="print(42); sys.exit(3)"), "runtime_mismatch", "exit 3")
            row = self.run_native(replace(self.app, timeout=1.5), program="print(42, flush=True)\ntime.sleep(30)")
            self.assert_fails(row, "timeout", "1.5 s")
            self.assertLess(row["run"]["elapsedMs"], 15000)

    def test_missing_partial_and_unterminated_stdout_fail(self):
        self.assert_fails(self.run_native(program="pass"), "runtime_mismatch", "stdout line 1: got '<missing>'")
        two = replace(self.app, stdout=b"42\n43\n")
        self.assert_fails(self.run_native(two), "runtime_mismatch", "stdout line 2: got '<missing>', expected '43'")
        self.assert_fails(self.run_native(program="print(42, end='')"), "runtime_mismatch", "trailing newline")

    def test_extra_stdout_fails(self):
        self.assert_fails(self.run_native(program="print(42); print(43)"), "runtime_mismatch", "expected '<missing>'")

    def test_unexpected_stderr_fails(self):
        self.assert_fails(self.run_native(program="print(42); print('warning', file=sys.stderr)"), "runtime_mismatch",
                          "stderr line 1: got 'warning'")

    def test_missing_expected_stderr_fails(self):
        self.assert_fails(self.run_native(replace(self.app, stderr=b"trap\n")), "runtime_mismatch", "expected 'trap'")

    def test_wrong_exit_status_fails_in_both_directions(self):
        self.assert_fails(self.run_native(program="print(42); sys.exit(3)"), "runtime_mismatch", "exit 3, expected 0")
        self.assert_fails(self.run_native(replace(self.app, exit=1)), "runtime_mismatch", "exit 0, expected 1")

    @unittest.skipUnless(apps.POSIX, "needs signals")
    def test_crash_is_a_failure(self):
        program = "print(42, flush=True); os.kill(os.getpid(), signal.SIGSEGV)"
        self.assert_fails(self.run_native(program=program), "runtime_mismatch", "exit -11")

    def test_default_tools_have_the_suffix_of_the_platform(self):
        environment = {k: v for k, v in os.environ.items() if k != "SHIKI_STAGE2_BIN"}
        for suffix in ("", ".exe"):
            with patch.object(apps, "EXE", suffix), patch.object(apps, "ROOT", self.root), \
                    patch.dict(os.environ, environment, clear=True):
                cli, stage2 = apps.default_tools()
                self.assertEqual((cli.name, stage2.name), (f"shiki{suffix}", f"stage2{suffix}"))
                # Every script uses these defaults: each one stops at the first that is missing.
                for script in (apps, complexity, fuzz):
                    for missing in (cli, stage2):
                        with self.subTest(script=script.__name__, missing=missing.name):
                            cli.parent.mkdir(parents=True, exist_ok=True)
                            cli.write_bytes(b"") if missing is stage2 else cli.unlink(missing_ok=True)
                            errors = io.StringIO()
                            with patch.object(sys, "argv", ["script"]), contextlib.redirect_stderr(errors), \
                                    self.assertRaises(SystemExit):
                                script.main()
                            self.assertIn(f"{missing} does not exist", errors.getvalue())
                with patch.dict(os.environ, SHIKI_STAGE2_BIN="elsewhere"):
                    self.assertEqual(apps.default_tools()[1], Path("elsewhere"))

    def test_child_environment_is_clean(self):
        hostile = {"SHIKI_BACKTRACE": "full", "SHIKI_PIPELINE": "auto", "SHIKI_WASMGC_JS_STRING": "off"}
        with patch.dict(os.environ, hostile):
            env = apps.clean_env()
        self.assertEqual({k: env.get(k) for k in hostile},
                         {"SHIKI_BACKTRACE": "0", "SHIKI_PIPELINE": None, "SHIKI_WASMGC_JS_STRING": None})

    # --- Refusals ---

    def test_refused_build_reports_its_first_reason(self):
        row = self.run_native(refuse="app.shiki:1:2: error[SHK-B001]: no Core: method cmp\n")
        self.assert_fails(row, "rejected", "SHK-B001 no Core: method cmp")
        self.assertEqual((row["phase"], row["diagnosticCode"], row["exitCode"]), ("build", "SHK-B001", 1))
        self.assert_fails(self.run_native(refuse="linker crashed"), "rejected", "linker crashed")
        self.assert_fails(self.run_native(refuse=" "), "rejected", "without a diagnostic")

    def test_rejection_message_has_no_position(self):
        for text, message in (
                ("SHK-N001 0:702:715 unknown value 'x'", "unknown value 'x'"),
                ("a.shiki:1:2: error[SHK-B001]: " + apps.NATIVE_PREFIX + "unsupported Core method cmp", "unsupported Core method cmp"),
                ("SHK-B001 unsupported Core verification f4 - b70 i1 v144 @0:1392..1416 ShapeMismatch(enum, Unit)",
                 "unsupported Core verification ShapeMismatch(enum, Unit)")):
            self.assertEqual(self.run_native(refuse=text)["message"], message)

    def test_missing_provider_archive_is_not_a_compiler_gap(self):
        for text in ("error[SHK-B002]: cannot stage native object: No such file or directory (os error 2)",
                     "cannot read shiki_providers.wasm: The system cannot find the path specified. (os error 3)"):
            row = self.run_native(refuse=text)
            self.assertEqual((row["status"], row["verdict"]), ("tool_unavailable", "skipped"), row)
        row = self.run_native(refuse="error[SHK-B002]: cannot stage native object: Permission denied (os error 13)")
        self.assertEqual(row["status"], "rejected")

    def test_program_refused_by_the_frontend_is_not_a_runtime_mismatch(self):
        row = self.fake(checkError="SHK-N001 0:1:2 unknown value 'x'").run(self.app, "interpreter")
        self.assertEqual((row["phase"], row["status"], row["diagnosticCode"]), ("build", "rejected", "SHK-N001"))

    # --- Known gaps ---

    def test_known_refusal_is_exact(self):
        gap = {"fingerprint": {"phase": "build", "status": "rejected", "diagnostic_code": "SHK-B001", "exit_code": 1,
                               "message": "method cmp"}, "issues": [657]}
        apps.check_known({"app": {"native": gap}}, {"app"})
        self.assertEqual(self.run_native(gap=gap, refuse="error[SHK-B001]: method cmp\n")["verdict"], "known")
        self.assertEqual(self.run_native(gap=gap)["verdict"], "fixed")
        for changed in ({"refuse": "error[SHK-B001]: method sum\n"}, {"refuse": "error[SHK-B001]: method cmp of Array\n"},
                        {"refuse": "error[SHK-B002]: method cmp\n"}, {"program": "print(41)"},
                        {"trace": [record(target="gpu")]}):
            self.assertEqual(self.run_native(gap=gap, **changed)["verdict"], "changed", changed)

    def test_known_mismatch_does_not_mask_anything_else(self):
        trap = replace(self.app, exit=1, stderr=b"a:1:42: error[SHK-R001]: overflow\n")
        gap = {"fingerprint": {"phase": "run", "status": "runtime_mismatch", "diagnostic_code": "SHK-R001", "exit_code": 1,
                               "allowed_diff": {"stderr": {"expected": "a:1:42: error[SHK-R001]: overflow\n",
                                                           "actual": "a:1:47: error[SHK-R001]: overflow\n"}}},
               "issues": [656]}
        apps.check_known({"app": {"native": gap}}, {"app"})
        end = lambda out="42", column=47, code=1, more="": (
            f"print({out!r}); sys.stderr.write('a:1:{column}: error[SHK-R001]: overflow\\n{more}'); sys.exit({code})")
        verdict = lambda program: self.run_native(trap, gap, program=program)["verdict"]
        self.assertEqual(verdict(end()), "known")
        self.assertEqual(verdict(end(column=42)), "fixed")
        self.assertEqual(verdict(end(out="41")), "changed", "a wrong stdout was masked")
        self.assertEqual(verdict(end(code=2)), "changed", "a wrong exit status was masked")
        self.assertEqual(verdict(end(code=0)), "changed", "a wrong exit status was masked")
        self.assertEqual(verdict(end(column=48)), "changed", "another column was masked")
        self.assertEqual(verdict(end(more="x")), "changed", "extra stderr was masked")

    def test_missing_tool_is_recorded_and_not_run(self):
        with patch.object(apps.shutil, "which", return_value=None):
            row = apps.Runner(self.root / "none", self.root / "none").run(self.app, "wasip2")
        self.assertEqual((row["status"], row["verdict"]), ("tool_unavailable", "skipped"))
        self.assertIn("wasmtime", row["reason"])

    @unittest.skipUnless(BUILT, "needs a built Stage 2")
    def test_real_native_refusal_and_explicit_legacy_bundle(self):
        source = self.root / "fallback.shiki"
        # ADR 0368 rejects unsupported programs on both auto and core. Only legacy bundles a runner.
        apps.write_text(source, "fn main() effects { Console } {\n  let x: Simd[Int, 4] = Simd.splat(2)\n"
                                "  println(x.reduce_add())\n}\n")
        app = replace(self.app, source=source, stdout=b"8\n")
        runner = apps.Runner(CLI, STAGE2)
        for pipeline, status in (("core", "rejected"), ("auto", "rejected"), ("legacy", "route_mismatch")):
            with tempfile.TemporaryDirectory() as tmp:
                row = runner.native(app, Path(tmp).resolve(), pipeline)
            self.assertEqual(row["status"], status, row)
            if status == "rejected":
                self.assertEqual(row["route"]["actualRoute"], "unsupported", row)
        self.assertTrue(row["route"]["bundledRunner"], row)


class Suite(unittest.TestCase):
    def test_every_expectation_has_an_independent_derivation(self):
        self.assertEqual(oracle.mismatches(), [])
        listed, _ = apps.load()
        self.assertEqual({a.id for a in listed}, set(oracle.expectations()))
        for app in listed:
            self.assertEqual(app.stdout.decode(), oracle.expectations()[app.id], app.id)

    def test_trap_position_is_counted_in_characters(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "t.shiki"
            apps.write_text(source, "// 式😀\nlet é = a + b\n")
            trap = {"code": "SHK-R001", "message": "m", "needle": "= a + b", "offset": 2}
            self.assertEqual(apps.trap_text(source, trap), "t.shiki:2:9: error[SHK-R001]: m\n")
            apps.write_text(source, "a + b, a + b")
            with self.assertRaisesRegex(ValueError, "once"):
                apps.trap_text(source, {**trap, "needle": "a + b"})

    def test_incomplete_known_gap_is_invalid(self):
        build = {"phase": "build", "status": "rejected", "diagnostic_code": "SHK-B001", "exit_code": 1, "message": "x"}
        ran = {"phase": "run", "status": "runtime_mismatch", "diagnostic_code": None, "exit_code": 0,
               "allowed_diff": {"stdout": {"expected": "1", "actual": "2"}}}
        triage = {"triage": "new-issue-candidate", "epic_context": 654, "group": "js-async"}
        check = lambda gap: apps.check_known({"a": {"js": gap}}, {"a"})
        for print_ in (build, ran):
            check({"fingerprint": print_, "issues": [657]})
            check({"fingerprint": print_, **triage})
        without = lambda d, k: {n: v for n, v in d.items() if n != k}
        bad = [{"fingerprint": without(p, k), "issues": [657]} for p in (build, ran) for k in p]
        bad += [{"fingerprint": {**build, **change}, "issues": [657]} for change in
                ({"message": ""}, {"status": "pass"}, {"status": "timeout"}, {"status": "route_mismatch"}, {"phase": "run"})]
        bad += [{"fingerprint": {**ran, "allowed_diff": d}, "issues": [657]} for d in
                ({}, {"exit": {"expected": "0", "actual": "1"}}, {"stdout": {"expected": "1"}})]
        bad += [{"fingerprint": build, **owner} for owner in
                ({}, {"issues": []}, {"issues": ["TBD"]}, {"issues": [654], **triage}, without(triage, "group"),
                 without(triage, "epic_context"), {**triage, "triage": "later"})]
        for gap in bad:
            with self.subTest(gap), self.assertRaises(ValueError):
                check(gap)
        with self.assertRaises(ValueError):
            apps.check_known({"gone": {"js": {"fingerprint": build, "issues": [657]}}}, {"a"})


class Complexity(unittest.TestCase):
    sizes = [1000, 2000, 4000, 8000]

    def classify(self, cost, seconds=lambda n: 1e-5 * n, noise=()):
        """`noise` holds a factor for the largest size of each successive measurement."""
        noise, self.measured = list(noise), []

        def clock(sizes):
            self.measured.append(sizes)
            times = [int(seconds(n) * 1e9) for n in sizes]
            times[-1] = int(times[-1] * (noise.pop(0) if noise else 1))
            return times

        return complexity.classify(self.sizes, {"copy_bytes": [cost(n) for n in self.sizes]}, clock)

    def test_exponent(self):
        self.assertAlmostEqual(complexity.exponent(self.sizes, [3 * n for n in self.sizes]), 1)
        self.assertAlmostEqual(complexity.exponent(self.sizes, [n * n for n in self.sizes]), 2)

    def test_linear_and_n_log_n_pass(self):
        import math
        log = lambda n: n * math.log2(n)
        for cost in (lambda n: 16 * n, lambda n: 16 * n + 5000, lambda n: int(80 * log(n)), lambda n: 0, lambda n: 7):
            self.assertEqual(self.classify(cost, lambda n: 1e-6 * log(n))["scaling"], "linear")

    def test_quadratic_counter_fails_however_small_or_fast_it_is(self):
        for cost in (lambda n: 4 * n * n, lambda n: n * n // 1024, lambda n: 100 * n + n * n // 1024):
            row = self.classify(cost)
            self.assertEqual((row["scaling"], row["exceeded"]), ("superlinear", ["copy_bytes"]))
        # Slow as well: the counters are proof enough, so the timing is not repeated.
        row = self.classify(lambda n: n * n, lambda n: 1e-9 * n * n)
        self.assertEqual((row["exceeded"], row["timeScaling"], len(self.measured)), (["copy_bytes"], "unconfirmed", 1))

    def test_quadratic_counter_below_one_unit_per_element_fails(self):
        sizes, costs = [2500, 5000, 10000, 20000], [250, 1000, 4000, 16000]
        row = complexity.classify(sizes, {"copy_bytes": costs}, lambda s: [n * 10_000 for n in s])
        self.assertEqual((row["scaling"], row["exceeded"]), ("superlinear", ["copy_bytes"]))
        self.assertEqual(row["exponents"]["copy_bytes"], 2)

    def test_confirmation_below_the_floor_is_inconclusive(self):
        measured = [[1, 2, 4, 32], [0.1, 0.2, 0.4, 0.8], [0.1, 0.2, 0.4, 0.8]]
        for runs in (measured, [measured[0], [3, 6, 12, 24], measured[1]]):
            runs = iter([int(ms * 1e6) for ms in run] for run in runs)
            row = complexity.classify(self.sizes, {"copy_bytes": self.sizes}, lambda s: next(runs))
            self.assertEqual((row["scaling"], len(row["timeAttemptsNs"])), ("inconclusive", 3))
            row = {"workload": "x", "issue": 660, "status": "measured", **row}
            self.assertIn("inconclusive", complexity.compare([row], {}, strict=True)[0])

    def test_quadratic_time_with_linear_counters_fails(self):
        for seconds in (lambda n: 1e-9 * n * n, lambda n: 1e-6 * n + 1e-9 * n * n):
            row = self.classify(lambda n: n, seconds)
            self.assertEqual((row["scaling"], row["exceeded"], len(self.measured)), ("superlinear", ["time"], 3))
            self.assertTrue(complexity.compare([{"workload": "x", "issue": 660, "status": "measured", **row}], {}, True))

    def test_fast_programs_are_measured_at_larger_sizes(self):
        # 0.064 ms at n = 8000, far below the floor.
        row = self.classify(lambda n: n, lambda n: 1e-12 * n * n)
        self.assertEqual((row["scaling"], row["exceeded"]), ("superlinear", ["time"]))
        self.assertEqual(row["sizes"], self.sizes)
        self.assertGreaterEqual(row["timesNs"][-1], complexity.TIME_FLOOR_NS)

    def test_program_that_stays_too_fast_is_inconclusive(self):
        row = self.classify(lambda n: n, lambda n: 1e-9)
        self.assertEqual(row["scaling"], "inconclusive")
        self.assertEqual(self.measured[-1][0], self.sizes[0] * complexity.MAX_GROWTH)
        for strict in (True, False):
            problems = complexity.compare([{"workload": "x", "issue": 660, "status": "measured", **row}], {}, strict)
            self.assertIn("inconclusive", problems[0])

    def test_one_disturbed_measurement_is_not_a_violation(self):
        self.assertEqual(self.classify(lambda n: n, noise=[9])["scaling"], "linear")
        self.assertEqual(self.classify(lambda n: n, noise=[9, 9, 1])["scaling"], "inconclusive")
        self.assertEqual(self.classify(lambda n: n, noise=[9, 9, 9])["scaling"], "superlinear")

    def test_baseline_and_strict_modes(self):
        row = lambda name, scaling: {"workload": name, "issue": 659, "status": "measured", "scaling": scaling,
                                     "exceeded": ["copy_bytes"], "exponents": {}}
        old, new, done = row("old", "superlinear"), row("new", "superlinear"), row("done", "linear")
        recorded = {"old": 659, "done": 659}
        self.assertEqual(complexity.compare([old], recorded, strict=False), [])
        self.assertIn("new: superlinear", complexity.compare([new], recorded, strict=False)[0])
        self.assertIn("done: now linear", complexity.compare([done], recorded, strict=False)[0])
        self.assertEqual(len(complexity.compare([old, new, done], recorded, strict=True)), 2)
        broken = {"workload": "x", "issue": 660, "status": "failed", "reason": "exit 1"}
        self.assertTrue(complexity.compare([broken], recorded, strict=False))


class Shrinker(unittest.TestCase):
    def test_ddmin_finds_the_two_responsible_items(self):
        calls = []

        def fails(items):
            calls.append(items)
            return {13, 57} <= set(items)

        self.assertEqual(sorted(fuzz.ddmin(list(range(100)), fails)), [13, 57])
        self.assertLess(len(calls), 200)

    def planted(self, fails, minimum=3):
        """Shrink the first generated programs that `fails`, and return them."""
        found = [p for i in range(400) if fails(p := fuzz.generate(1, i))][:minimum]
        self.assertEqual(len(found), minimum, "the generator no longer produces the planted pattern")
        out = []
        for program in found:
            small, asked = fuzz.shrink(program, fails, budget=2000)
            self.assertTrue(fails(small))
            self.assertLess(asked, 2000)
            self.assertLess(len(fuzz.render(small)), len(fuzz.render(program)))
            out.append(small)
        return out

    def test_planted_operator_failure_becomes_one_minimal_expression(self):
        # "Native" computes every remainder wrongly.
        for small in self.planted(lambda p: any(" % " in s.text() for s in p)):
            self.assertEqual(len(small), 1)
            self.assertEqual(small[0].expr.size(), 3, small[0].text())
            self.assertIn("(0 % 0)", small[0].text())

    def test_planted_failure_keeps_the_binding_it_needs(self):
        # The bug needs a match-bound variable to be used. A shrinker that ignored scope would leave the
        # name behind without its pattern.
        def uses_payload(program):
            text = fuzz.render(program)[len(fuzz.HEADER):]
            return any(f"Some({v}) => {v}" in text for v in (f"x{i}" for i in range(1, 80)))

        for small in self.planted(uses_payload):
            self.assertEqual(len(small), 1)
            self.assertLessEqual(small[0].expr.size(), 4, small[0].text())
            self.assertRegex(small[0].text(), r"\(match none\(\) \{ Some\((x\d+)\) => \1, None => ")

    def test_planted_large_operand_is_reduced_to_its_boundary(self):
        import re
        big = lambda p: any(int(n) >= 1000 for s in p for n in re.findall(r"\d+", re.sub(r"[a-z]\d+", "", s.text())))
        for small in self.planted(big):
            self.assertEqual((len(small), small[0].expr.size()), (1, 1), small[0].text())
            self.assertLess(max(int(n) for n in re.findall(r"\d+", small[0].text())), 2001)

    def test_shrinking_a_passing_program_is_an_error(self):
        with self.assertRaises(ValueError):
            fuzz.shrink(fuzz.generate(1, 0), lambda p: False)

    def test_budget_stops_with_a_program_that_still_fails(self):
        fails = lambda p: any(" % " in s.text() for s in p)
        program = next(p for i in range(400) if fails(p := fuzz.generate(1, i)))
        small, asked = fuzz.shrink(program, fails, budget=5)
        self.assertEqual(asked, 5)
        self.assertTrue(fails(small))


class Fuzzer(unittest.TestCase):
    def test_programs_are_reproducible_distinct_and_well_scoped(self):
        texts = set()
        for i in range(200):
            program = fuzz.generate(7, i)
            self.assertEqual(fuzz.render(program), fuzz.render(fuzz.generate(7, i)))
            texts.add(fuzz.render(program))
            names = set()
            for s in program:
                self.assertLessEqual(s.expr.free(), names)
                names |= {s.name} - {None}
        self.assertEqual(len(texts), 200)

    def test_every_reduction_is_smaller_in_meaning_and_in_scope(self):
        rng = random.Random(3)
        for i in range(30):
            program = fuzz.generate(7, i)
            scope = frozenset(s.name for s in program if s.name)
            reductions = list(fuzz.reductions(program[-1].expr, scope))
            for new in rng.sample(reductions, min(20, len(reductions))):
                self.assertEqual(new.type, program[-1].expr.type)
                self.assertLessEqual(new.free(), scope)
                self.assertNotEqual(new, program[-1].expr)

    def test_domains_are_covered(self):
        text = "".join(fuzz.render(fuzz.generate(663, i)) for i in range(100))
        for needle in (" + ", " / ", " % ", "9223372036854775807", "式😀é", "byte_len", "no_map()", ".insert(",
                       "no_set()", "match ", " if x", "Some(", "fold(", "[2..<"):
            self.assertIn(needle, text)

    ran = staticmethod(lambda **k: fuzz.Result("ran", **{"code": 0, "stdout": b"1\n", **k}))

    def test_each_kind_of_difference_is_detected(self):
        ran = self.ran
        trap = ran(code=1, diagnostic="SHK-R001", position="1:2")
        self.assertIsNone(fuzz.difference(ran(), ran()))
        self.assertEqual(fuzz.difference(ran(), ran(stdout=b"2\n")), "stdout")
        self.assertEqual(fuzz.difference(ran(), ran(code=1)), "exit")
        self.assertEqual(fuzz.difference(trap, replace(trap, diagnostic="SHK-R002")), "diagnostic")
        self.assertIsNone(fuzz.difference(ran(), fuzz.Result("rejected")))
        self.assertIsNone(fuzz.difference(trap, replace(trap, position="1:9")))
        self.assertEqual(fuzz.signature(trap, replace(trap, position="1:9")), ("position", "SHK-R001"))

    def test_same_abnormal_end_on_both_sides_is_a_failure(self):
        for kind in ("timeout", "crashed", "internal", "route_mismatch"):
            bad = fuzz.Result(kind, -11)
            self.assertEqual(fuzz.difference(bad, bad), f"interpreter {kind}")
            self.assertEqual(fuzz.difference(self.ran(), bad), f"native {kind}")
            self.assertIsNotNone(fuzz.signature(bad, bad))

    def test_native_refusal_does_not_hide_an_interpreter_failure(self):
        for kind in ("timeout", "crashed"):
            self.assertEqual(fuzz.difference(fuzz.Result(kind), fuzz.Result("rejected")), f"interpreter {kind}")

    def test_only_defined_endings_count_as_ran(self):
        kind = lambda code, stderr=b"", late=False: fuzz.observed_run(apps.Outcome(code, b"", stderr, 1, None, late)).kind
        trap = b"case.shiki:1:2: error[SHK-R001]: integer overflow\n"
        self.assertEqual(kind(0), "ran")
        self.assertEqual(kind(1, trap), "ran")
        self.assertEqual(kind(-9, b"", True), "timeout")
        for code, stderr in ((-11, b""), (0xC0000005, b""), (101, b"thread 'main' panicked at x.rs:1:2:\n"), (1, b""),
                             (0, b"noise\n"), (0, trap), (2, trap), (1, trap + b"noise\n"),
                             (1, b"case.shiki:1:2: error[SHK-T001]: type error\n")):
            self.assertEqual(kind(code, stderr), "crashed", (code, stderr))

    def test_internal_compiler_errors_are_not_unsupported_features(self):
        kind = lambda text, code=1, late=False: fuzz.refused_build(apps.Outcome(code, b"", text.encode(), 1, None, late)).kind
        prefix = "case.shiki:1:2: error[SHK-B001]: " + apps.NATIVE_PREFIX
        for text in ("method cmp", "prelude map_from", "call BinaryHeap.new", "binding F32.MAX", "effect State", "type Soa",
                     "type Channel[Int]", "field @inner", "expression", "constructor", "pattern", "format specifier", "**",
                     "..<", "U8", "T.Output", "Deque[Array[Int]]", "Map[(Int, Int), String]"):
            self.assertEqual(kind(prefix + "unsupported Core " + text + "\n"), "rejected", text)
        for text in (prefix + "unsupported Core verification f2 - b16 i1 v33 @0:86..110 ShapeMismatch(enum, Unit)",
                     prefix + "unsupported Core verification f1 - b2 @0:1..2 TypeMismatch(Int, a0[Int])",
                     prefix + self.EMISSION, "SHK-B001 " + self.EMISSION, "SHK-B001 invalid Core JSON",
                     prefix + "unsupported feature: unverified Core IR", prefix + "unsupported Core method cmp: broken",
                     prefix + "unsupported Core something new", prefix + "unsupported Core method cmp\nthread panicked",
                     "SHK-B002 unsupported Core method cmp", "SHK-B001 Core verification failed", "SHK-B002 internal compiler failure", "SHK-T001 0:1:2 expected Int",
                     "thread 'main' panicked at x.rs:1:2:", ""):
            self.assertEqual(kind(text), "internal", text)
        self.assertEqual(kind("", -11), "crashed")
        self.assertEqual(kind("", -9, True), "timeout")

    EMISSION = "native object emission failed: missing vector instruction in SIMD-lowered function"

    def test_backend_error_fails_a_run_that_is_above_the_floor(self):
        stderr = f"case.shiki:1:2: error[SHK-B001]: {apps.NATIVE_PREFIX}{self.EMISSION}\n".encode()
        broken = fuzz.refused_build(apps.Outcome(1, b"", stderr, 1, None))
        rows = [fuzz.examine(5, i, lambda _: (self.ran(), lambda: self.ran()), 50) for i in range(9)]
        rows.append(fuzz.examine(5, 9, lambda _: (self.ran(), lambda: broken), 50))
        self.assertEqual((rows[9]["status"], rows[9]["difference"]), ("mismatch", "native internal"))
        self.assertIn("missing vector instruction", rows[9]["nativeResult"]["detail"])
        self.assertEqual(fuzz.failures(rows, 0.9), ["1 programs: mismatch"])

    def test_too_few_compared_programs_fail(self):
        row = lambda native, status: {"interpreter": "ran", "native": native, "status": status}
        ran, refused = row("ran", "match"), row("rejected", "rejected")
        self.assertEqual(fuzz.failures([ran] * 9 + [refused], 0.9), [])
        self.assertIn("only 8 of 10", fuzz.failures([ran] * 8 + [refused] * 2, 0.9)[0])
        self.assertTrue(fuzz.failures([refused] * 10, 0.9))
        self.assertTrue(fuzz.failures([ran] * 9 + [row("ran", "mismatch")], 0.9))
        moved = [ran, row("ran", "position")]
        self.assertEqual((fuzz.failures(moved, 0.9), len(fuzz.failures(moved, 0.9, True))), ([], 1))

    def examine(self, needle, broken, fine=None):
        """Examine the first program that contains `needle`, where `broken(source)` gives native's result."""
        good = fine or self.ran()
        index = next(i for i in range(300) if needle in fuzz.render(fuzz.generate(5, i)))
        return fuzz.examine(5, index, lambda source: (good, lambda: broken(source) if needle in source else good), budget=1000)

    def test_mismatch_is_shrunk_end_to_end(self):
        row = self.examine(".to_upper()", lambda source: self.ran(stdout=b"2\n"))
        self.assertEqual((row["status"], row["difference"]), ("mismatch", "stdout"))
        self.assertIn('println("".to_upper())', row["shrunk"])
        self.assertLess(row["nodes"][1], row["nodes"][0])

    def test_shrinking_keeps_the_same_failure(self):
        # Without the second construct, another failure of the same kind appears. It must not replace the first.
        def broken(other):
            return lambda source: self.ran(stdout=b"2\n") if "println(" in source and " % " in source else other

        index = next(i for i in range(300) if all(n in fuzz.render(fuzz.generate(5, i)) for n in (".to_upper()", " % ")))
        for other in (self.ran(stdout=b""), self.ran(stdout=b"true\n"), self.ran(code=1, diagnostic="SHK-R002")):
            native = broken(other)
            row = fuzz.examine(5, index, lambda source: (self.ran(), lambda: native(source)), budget=1000)
            self.assertEqual(row["difference"], "stdout")
            self.assertIn(" % ", row["shrunk"])
            self.assertEqual(row["nativeResult"]["stdout"], "2\n")

    def test_interpreter_result_only_excludes_impossible_reductions(self):
        trap = self.ran(code=1, diagnostic="SHK-R001", position="1:2")
        results = [self.ran(), self.ran(stdout=b"x\n"), trap, replace(trap, position="1:9"), replace(trap, diagnostic="SHK-R002"),
                   *(fuzz.Result(k, 1, diagnostic=d) for k in ("timeout", "crashed", "internal", "rejected") for d in (None, "SHK-B001"))]
        pairs = [(i, n) for i in results if i.kind != "rejected" for n in results]
        wanted = {fuzz.signature(*p) for p in pairs} - {None}
        self.assertGreater(len(wanted), 15)
        for i, n in pairs:
            if signature := fuzz.signature(i, n):
                self.assertTrue(fuzz.may_have(i, signature), (i, n))
        self.assertFalse(fuzz.may_have(self.ran(), ("position", "SHK-R001")))

    def test_token_classes_survive_taking_an_element_out(self):
        self.assertEqual(fuzz.differing_tokens(b"[1, 5]\n", b"[1, 6]\n"), fuzz.differing_tokens(b"5\n", b"6\n"))
        self.assertNotEqual(fuzz.differing_tokens(b"5\n", b"6\n"), fuzz.differing_tokens(b"5\n", b""))

    def test_position_difference_is_shrunk_and_reported(self):
        at = lambda position: self.ran(code=1, diagnostic="SHK-R001", position=position)
        row = self.examine(".to_upper()", lambda source: at("1:9"), at("1:2"))
        self.assertEqual((row["status"], row["difference"]), ("position", "position"))
        self.assertIn('println("".to_upper())', row["shrunk"])


if __name__ == "__main__":
    unittest.main()
