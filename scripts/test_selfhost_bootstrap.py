import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from candidate import reuse_stage2
from selfhost_bootstrap import (
    bootstrap,
    check_core_instances,
    keep_stage2_artifacts,
    keep_stage2_standalone,
    parity,
    resume,
    run_timed_cargo,
    rust_host,
    save_state,
    stage0_cargo_command,
)
from selfhost_determinism import raise_stack_limit


class Bootstrap(unittest.TestCase):
    def test_stage2_core_instance_limits(self):
        for count in (6999, 7000, 7001, 7500, 7501, 8192, 8193):
            for reviewed in (False, True):
                with (self.subTest(count=count, reviewed=reviewed),
                      patch("sys.stderr", new_callable=io.StringIO) as err):
                    if count > 8192 or (count > 7500 and not reviewed):
                        reason = "hard limit exceeded" if count > 8192 else "only after review"
                        with self.assertRaisesRegex(ValueError, reason):
                            check_core_instances(count, reviewed)
                    else:
                        check_core_instances(count, reviewed)
                    if count <= 7000:
                        self.assertEqual(err.getvalue(), "")
                    else:
                        self.assertIn("::warning::", err.getvalue())
                        self.assertIn(f"{count:,}", err.getvalue())

    @unittest.skipUnless(os.name == "posix", "POSIX stack limits")
    def test_stack_limit(self):
        import resource

        mib = 1024 * 1024
        unlimited = resource.RLIM_INFINITY
        for soft, hard, expected in [
            (8 * mib, unlimited, 64 * mib),
            (8 * mib, 32 * mib, 32 * mib),
            (128 * mib, unlimited, None),
            (unlimited, unlimited, None),
        ]:
            with (
                self.subTest(soft=soft, hard=hard),
                patch("resource.getrlimit", return_value=(soft, hard)),
                patch("resource.setrlimit") as setter,
            ):
                raise_stack_limit()
                if expected is None:
                    setter.assert_not_called()
                else:
                    setter.assert_called_once_with(resource.RLIMIT_STACK, (expected, hard))

    def test_first_difference(self):
        files = [
            ("ir", "core.txt"),
            ("ir", "core.json"),
            ("object", "program.o"),
            ("runtime-object", "runtime.o"),
            ("link", "executable"),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            roots = [Path(tmp) / name for name in ("s2", "longer-stage3")]
            for root in roots:
                (root / "artifacts").mkdir(parents=True)
                (root / "manifest.json").write_text(
                    json.dumps(
                        {"toolchain": {}, "producer": root.name, "output": root.name}
                    )
                )
                for stage, name in files:
                    path = (
                        root / root.name
                        if stage == "link"
                        else root / "artifacts" / name
                    )
                    path.write_bytes(b"0123456789")
            self.assertTrue(parity(*roots)["stage2EqualsStage3"])
            # Leave each later fault in place to test precedence too.
            for stage, name in reversed(files):
                path = (
                    root / root.name if stage == "link" else root / "artifacts" / name
                )
                path.write_bytes(b"01234X6789")
                result = parity(*roots)
                self.assertFalse(result["stage2EqualsStage3"])
                diff = result["firstDifference"]
                self.assertEqual(
                    (diff["stage"], diff["artifact"], diff["offset"]), (stage, name, 5)
                )
                self.assertEqual((diff["stage2Hex"], diff["stage3Hex"]), ("35", "58"))

    def test_keep_stage2_standalone(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / "s2/stage2"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"stage2-bin")
            dll = root / "shiki_compiler.dll"
            import_lib = root / "shiki_compiler.dll.lib"
            dll.write_bytes(b"bridge-dll")
            import_lib.write_bytes(b"import-lib")
            dest = root / "out"
            keep_stage2_standalone(binary, import_lib, dest)
            exe = "stage2.exe" if os.name == "nt" else "stage2"
            self.assertEqual((dest / exe).read_bytes(), b"stage2-bin")
            self.assertEqual((dest / "shiki_compiler.dll").read_bytes(), b"bridge-dll")
            self.assertFalse((dest / "shiki_compiler.dll.lib").exists())

    def test_keep_stage2_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifacts = root / "capture/artifacts"
            artifacts.mkdir(parents=True)
            content = {
                "core.json": b'{"profile":"compiler-bootstrap","host_abi":1}',
                "target": b"linux",
                "program.o": b"object",
                "runtime.c": b"runtime",
                "compiler_host.c": b"bridge",
            }
            for name, data in content.items():
                (artifacts / name).write_bytes(data)
            (artifacts / "core.txt").write_bytes(b"intermediate dump")
            host = "x86_64-unknown-linux-gnu"
            revision = "1234567890abcdef1234567890abcdef12345678"
            destination = root / "dist/stage2"
            keep_stage2_artifacts(artifacts, destination, host, revision=revision)
            self.assertEqual(
                {path.name: path.read_bytes() for path in destination.iterdir()},
                {**content, "host": host.encode(), "revision": revision.encode()},
            )
            # The exported bundle must feed candidate packaging without re-emission.
            with patch("sys.platform", "linux"), patch("candidate.emit_stage2") as emit:
                output = reuse_stage2(
                    destination, root / "work", root / "cargo", host, revision=revision
                )
                emit.assert_not_called()
            with self.assertRaisesRegex(ValueError, "revision mismatch"):
                reuse_stage2(
                    destination, root / "work-bad", root / "cargo", host, revision="0" * 40
                )
            self.assertEqual(
                {path.name: path.read_bytes() for path in output.iterdir()},
                {name: content[name] for name in ("program.o", "runtime.c", "compiler_host.c")},
            )

    def test_keep_stage2_artifacts_rejects_missing_or_empty(self):
        names = ("core.json", "target", "program.o", "runtime.c", "compiler_host.c")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifacts = root / "artifacts"
            artifacts.mkdir()
            for name in names:
                (artifacts / name).write_bytes(b"x")
            for name in names:
                for empty in (True, False):
                    path = artifacts / name
                    data = path.read_bytes()
                    if empty:
                        path.write_bytes(b"")
                    else:
                        path.unlink()
                    with (
                        self.subTest(name=name, empty=empty),
                        self.assertRaisesRegex(ValueError, name),
                    ):
                        keep_stage2_artifacts(artifacts, root / "out", "host")
                    path.write_bytes(data)

    @patch(
        "selfhost_bootstrap.subprocess.check_output",
        return_value="rustc 1.90.0\nhost: aarch64-apple-darwin\nrelease: 1.90.0\n",
    )
    def test_rust_host(self, check_output):
        self.assertEqual(rust_host(), "aarch64-apple-darwin")
        check_output.assert_called_once_with(["rustc", "-vV"], text=True)

    def test_stage0_cargo_command_unified_single_build(self):
        for release in (False, True):
            cmd = stage0_cargo_command(release)
            self.assertEqual(cmd[:5], ["cargo", "build", "--locked", "-p", "shiki-cli"])
            self.assertEqual("--release" in cmd, release)
            self.assertIn("--features", cmd)
            self.assertEqual(cmd[cmd.index("--features") + 1], "stage1-builder")
            self.assertIn("--lib", cmd)
            self.assertIn("--bin", cmd)
            self.assertIn("shiki", cmd)
            self.assertIn("stage1", cmd)
            self.assertNotIn("--example", cmd)

    def test_run_timed_cargo_counts_shiki_interpreter_compiles(self):
        class FakeProc:
            def __init__(self, lines, code):
                self.stderr = io.StringIO(lines)
                self._code = code

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def wait(self):
                return self._code

        stderr_text = (
            "   Compiling shiki-syntax v0.9.0\n"
            "   Compiling shiki-interpreter v0.9.0\n"
            "   Compiling shiki-cli v0.9.0\n"
        )
        with (
            patch("selfhost_bootstrap.subprocess.Popen", return_value=FakeProc(stderr_text, 0)),
            patch("selfhost_bootstrap.sys.stderr", new_callable=io.StringIO) as captured,
        ):
            rec = run_timed_cargo("stage0_unified", ["cargo", "build"])
        self.assertEqual(rec["label"], "stage0_unified")
        self.assertEqual(rec["args"], ["cargo", "build"])
        self.assertEqual(rec["shikiInterpreterCompiles"], 1)
        self.assertIsInstance(rec["elapsedMs"], int)
        self.assertGreaterEqual(rec["elapsedMs"], 0)
        self.assertEqual(captured.getvalue(), stderr_text)

        with (
            patch("selfhost_bootstrap.subprocess.Popen", return_value=FakeProc("error\n", 101)),
            patch("selfhost_bootstrap.sys.stderr", new_callable=io.StringIO),
            self.assertRaises(subprocess.CalledProcessError),
        ):
            run_timed_cargo("stage0_unified", ["cargo", "build"])

    def test_bootstrap_records_timings_and_single_stage0_cargo_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target_dir = root / "target"
            base = target_dir / "release"
            base.mkdir(parents=True)
            suffix = ".exe" if sys.platform == "win32" else ""
            lib_name = {
                "darwin": "libshiki_compiler.dylib",
                "win32": "shiki_compiler.dll.lib",
            }.get(sys.platform, "libshiki_compiler.so")
            (base / ("shiki" + suffix)).write_bytes(b"stage0-cli")
            (base / ("stage1" + suffix)).write_bytes(b"stage1-builder")
            (base / lib_name).write_bytes(b"bridge-lib")
            if suffix:
                (base / "shiki_compiler.dll").write_bytes(b"bridge-dll")

            stage1_phases = {
                "sourceLoadMs": 1,
                "parseMs": 200,
                "typecheckMs": 1400,
                "lowerEmitMs": 600,
                "writeSourceMs": 5,
                "cargoLibMs": 250,
                "rustcMs": 90000,
                "totalMs": 92456,
                "generatedBytes": 14000000,
                "generatedFiles": 33,
                "rustcFlags": [
                    "--edition=2024",
                    "-Awarnings",
                    "-Copt-level=1",
                    "-Clto=off",
                    "-Cdebuginfo=0",
                    "-Ccodegen-units=16",
                ],
            }
            stage1_runs = []

            def fake_run(args, env=None, check=False):
                stage1_runs.append((args, env))
                Path(args[1]).write_bytes(b"stage1-bin")
                timings_file = Path(env["SHIKI_STAGE1_TIMINGS_PATH"])
                timings_file.write_text(json.dumps(stage1_phases), encoding="utf-8")
                return subprocess.CompletedProcess(args, 0)

            def fake_capture(ns, run_build=None):
                ns.directory.mkdir(parents=True, exist_ok=True)
                (ns.directory / ns.name).write_bytes(b"native-stage-bin")
                return {
                    "seconds": 12.34,
                    "coreInstances": 6521,
                    "toolchain": {"profile": "compiler-bootstrap", "optimization": "default-v1"},
                }

            cargo_calls = []

            def fake_timed_cargo(label, args):
                cargo_calls.append((label, args))
                return {
                    "label": label,
                    "args": args,
                    "elapsedMs": 1234,
                    "shikiInterpreterCompiles": 1,
                }

            work = root / "work"
            work.mkdir()
            report = {"schemaVersion": 1, "host": {}, "stages": {}}
            with (
                patch("selfhost_bootstrap.run_timed_cargo", side_effect=fake_timed_cargo),
                patch(
                    "selfhost_bootstrap.subprocess.check_output",
                    return_value=json.dumps({"target_directory": str(target_dir)}).encode(),
                ),
                patch("selfhost_bootstrap.subprocess.run", side_effect=fake_run),
                patch("selfhost_bootstrap.capture", side_effect=fake_capture),
                patch(
                    "selfhost_bootstrap.parity",
                    return_value={"stage2EqualsStage3": True, "firstDifference": None, "artifacts": {}},
                ),
                patch(
                    "selfhost_bootstrap.suite",
                    return_value={"passed": 16, "failed": 0, "cases": {"values": "abc"}, "errors": {}},
                ),
                patch("selfhost_bootstrap.compiler_sources", return_value={"main.shiki": "deadbeef"}),
                patch("selfhost_bootstrap.metadata", return_value={"platform": "test"}),
            ):
                bootstrap(work, True, report, keep_stage1=None)
                self.assertEqual(report["stages"]["stage2"]["coreInstances"], 6521)
                self.assertEqual(len(cargo_calls), 1)
                self.assertEqual(cargo_calls[0][0], "stage0_unified")
                self.assertEqual(cargo_calls[0][1], stage0_cargo_command(True))
                self.assertEqual(len(stage1_runs), 1)
                self.assertEqual(Path(stage1_runs[0][0][0]), base / ("stage1" + suffix))

                split = root / "split"
                split.mkdir()
                state = root / "state"
                with patch("selfhost_bootstrap.git_revision", return_value="one"):
                    bootstrap(split, True, {"stages": {}}, keep_stage1=None, until_stage2=state)
                    saved = json.loads((state / "state.json").read_text())["report"]["timings"]
                    self.assertIn("exportMs", saved)
                    self.assertGreaterEqual(saved["totalMs"], saved["exportMs"])
                    resumed = root / "resumed"
                    resumed.mkdir()
                    out = {}
                    resume(state, resumed, out)
                    timings = out["timings"]
                    self.assertEqual(timings["exportMs"], saved["exportMs"])
                    self.assertEqual(timings["totalMs"], saved["totalMs"] + timings["verifyMs"])

            timings = report["timings"]
            self.assertEqual(timings["stage0"]["shikiInterpreterCompiles"], 1)
            self.assertEqual(len(timings["stage0"]["cargoBuilds"]), 1)
            self.assertEqual(timings["stage1"]["phases"], stage1_phases)
            self.assertIn("compileMs", timings["stage2"])
            self.assertIn("probeMs", timings["stage2"])
            self.assertIn("compileMs", timings["stage3"])
            self.assertIn("probeMs", timings["stage3"])
            self.assertIn("parityMs", timings)
            for key in ("stage0Ms", "stage1Ms", "stage2Ms", "stage3Ms", "totalMs"):
                self.assertIn(key, timings["conformance"])
            self.assertIn("exportMs", timings)
            self.assertIn("totalMs", timings)

    def test_stages_are_verified_by_another_job(self):
        """`--until-stage2` keeps the stages and `--verify` builds only Stage 3 from the same files."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first, state = root / "first", root / "state"
            artifacts = first / "s2/artifacts"
            artifacts.mkdir(parents=True)
            (artifacts / "core.json").write_text("{}")
            lib = first / "libshiki_compiler.so"
            binaries = [first / "stage0", first / "stage1", first / "s2/stage2"]
            for path in [lib, *binaries]:
                path.write_bytes(path.name.encode())
            report = {"sources": {"main.shiki": "a"}, "measurements": [], "timings": {"exportMs": 3, "totalMs": 123},
                      "stages": {f"stage{i}": {} for i in range(3)}}
            built = []

            def fake_capture(ns, run_build=None):
                built.append((ns.compiler.name, ns.compiler_host.name, ns.name, os.access(ns.compiler, os.X_OK)))
                ns.directory.mkdir()
                (ns.directory / ns.name).write_bytes(b"stage3")
                return {"seconds": 1.0, "coreInstances": 1, "toolchain": {"profile": "p", "optimization": "o"}}

            def verify(number, parity_result=None, sources="a"):
                work, out = root / f"work{number}", {"stages": {}}
                work.mkdir()
                with (
                    patch("selfhost_bootstrap.capture", side_effect=fake_capture),
                    patch("selfhost_bootstrap.parity",
                          return_value={"stage2EqualsStage3": not parity_result, "firstDifference": parity_result}),
                    patch("selfhost_bootstrap.suite", return_value={"passed": 1, "failed": 0, "cases": {}}) as suite,
                    patch("selfhost_bootstrap.compiler_sources", return_value={"main.shiki": sources}),
                    patch("selfhost_bootstrap.git_revision", return_value=revision),
                ):
                    resume(state, work, out)
                    self.assertEqual([c.args[0].name for c in suite.call_args_list],
                                     ["stage0", "stage1", "stage2", "stage3"])
                return out

            revision = "one"
            with patch("selfhost_bootstrap.git_revision", return_value="one"):
                save_state(first, binaries, lib, report, {"platform": "test"}, state)
            for name in ("stage0", "stage1", "s2/stage2"):
                (state / name).chmod(0o644)
            out = verify(1)
            self.assertEqual(built, [("stage2", "libshiki_compiler.so", "stage3", True)])
            self.assertEqual(out["measurements"][0]["status"], "verified")
            self.assertEqual(out["stages"]["stage3"]["conformance"]["passed"], 1)
            with self.assertRaisesRegex(ValueError, "first difference"):
                verify(2, {"stage": "object"})
            with self.assertRaisesRegex(ValueError, "sources changed"):
                verify(3, sources="b")
            revision = "two"
            with self.assertRaisesRegex(ValueError, "another commit"):
                verify(4)
            revision = "one"
            (state / "s2/artifacts/core.json").write_text("{ }")
            with self.assertRaisesRegex(ValueError, "another s2/artifacts/core.json"):
                verify(5)


if __name__ == "__main__":
    unittest.main()
