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


def write_capture(directory, name, linker, instances=6521):
    """Create the files read by the real fixed-point comparator."""
    artifacts = directory / "artifacts"
    artifacts.mkdir(parents=True)
    for filename in ("core.txt", "core.json", "program.o", "runtime.o"):
        (artifacts / filename).write_bytes(filename.encode())
    (directory / name).write_bytes(f"native-{linker}".encode())
    manifest = {
        "output": name,
        "seconds": 12.34,
        "coreInstances": instances,
        "toolchain": {"profile": "compiler-bootstrap", "optimization": "default-v1", "linker_sha256": linker},
    }
    (directory / "manifest.json").write_text(json.dumps(manifest))
    return manifest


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
                return write_capture(ns.directory, ns.name, "local")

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
                    "selfhost_bootstrap.suite",
                    return_value={"passed": 16, "failed": 0, "cases": {"values": "abc"}, "errors": {}},
                ),
                patch("selfhost_bootstrap.compiler_sources", return_value={"main.shiki": "deadbeef"}),
                patch("selfhost_bootstrap.metadata", return_value={"platform": "test", "profile": "release"}),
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
                    self.assertEqual(timings["bootstrapStage2"], saved["stage2"])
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


class SplitBootstrap(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        first, self.state, self.work = root / "first", root / "state", root / "verify"
        self.work.mkdir()
        write_capture(first / "s2", "stage2", "bootstrap-ld")
        lib = first / "libshiki_compiler.so"
        binaries = [first / "stage0", first / "stage1", first / "s2/stage2"]
        for path in [lib, *binaries[:2]]:
            path.write_bytes(path.name.encode())
        report = {
            "sources": {"main.shiki": "a"},
            "measurements": [{"platform": "bootstrap", "status": "unverified"}],
            "timings": {"stage2": {"totalMs": 12}, "totalMs": 123},
            "stages": {f"stage{i}": {} for i in range(3)},
        }
        self.revision = self.enterContext(patch("selfhost_bootstrap.git_revision", return_value="one"))
        save_state(first, binaries, lib, report, {"profile": "release"}, self.state)
        for name in ("stage0", "stage1", "s2/stage2"):
            (self.state / name).chmod(0o644)

        self.out = {}
        self.stage3_linker = "local-ld"
        self.instances = {"stage2": 6521, "stage3": 6521}
        self.change = None
        self.enterContext(patch("selfhost_bootstrap.metadata", return_value={"platform": "verify"}))
        self.enterContext(patch("selfhost_bootstrap.capture", side_effect=self.capture))
        self.sources = self.enterContext(patch("selfhost_bootstrap.compiler_sources", return_value=report["sources"]))
        self.suite = self.enterContext(patch("selfhost_bootstrap.suite",
                                             return_value={"passed": 1, "failed": 0, "cases": {"values": "ok"}}))

    def capture(self, ns, run_build=None):
        self.assertEqual(ns.compiler_host, self.work / "libshiki_compiler.so")
        stage = Path(ns.name).stem
        if stage == "stage2":
            self.assertEqual(ns.compiler, self.work / "stage1")
            self.assertTrue(os.access(ns.compiler, os.X_OK))
        else:
            self.assertEqual(ns.compiler.read_bytes(), b"native-local-ld")
        linker = "local-ld" if stage == "stage2" else self.stage3_linker
        manifest = write_capture(ns.directory, ns.name, linker, self.instances[stage])
        if self.change and self.change[0] == stage:
            (ns.directory / "artifacts" / self.change[1]).write_bytes(b"changed")
        return manifest

    def test_different_uploaded_linker_is_harmless(self):
        resume(self.state, self.work, self.out)
        self.assertEqual(self.out["toolchain"]["linker_sha256"], "local-ld")
        self.assertTrue(self.out["parity"]["stage2EqualsStage3"])
        self.assertEqual(set(self.out["parity"]["artifacts"]),
                         {"core_txt", "core_json", "program_o", "runtime_o", "executable"})
        self.assertEqual([(r["purpose"], r["platform"], r["status"]) for r in self.out["measurements"]],
                         [("stage1_to_stage2", "verify", "verified"), ("stage2_to_stage3", "verify", "verified")])
        self.assertEqual([c.args[0].stem for c in self.suite.call_args_list],
                         ["stage0", "stage1", "stage2", "stage3"])
        self.assertEqual([c.args[2] for c in self.suite.call_args_list], [None] + [{"values": "ok"}] * 3)
        for stage in ("stage2", "stage3"):
            self.assertEqual(self.out["stages"][stage]["coreInstances"], 6521)

    def test_local_linker_mismatch_is_fatal(self):
        self.stage3_linker = "different-ld"
        with self.assertRaisesRegex(ValueError, "first difference.*linker_sha256"):
            resume(self.state, self.work, self.out)
        self.assertEqual(self.out["parity"]["firstDifference"]["artifact"], "manifest.json")

    def test_local_object_mismatch_is_fatal(self):
        self.change = ("stage3", "program.o")
        with self.assertRaisesRegex(ValueError, "first difference.*program.o"):
            resume(self.state, self.work, self.out)
        self.assertEqual(self.out["parity"]["firstDifference"]["stage"], "object")

    def test_rebuilt_stage2_enforces_instance_limit(self):
        self.instances["stage2"] = 8193
        with self.assertRaisesRegex(ValueError, "hard limit exceeded"):
            resume(self.state, self.work, self.out)

    def test_stage3_instance_count_must_match(self):
        self.instances["stage3"] += 1
        with self.assertRaisesRegex(ValueError, "Core instance counts differ"):
            resume(self.state, self.work, self.out)

    def test_conformance_failure_is_fatal(self):
        self.suite.return_value = {"passed": 0, "failed": 1, "cases": {}}
        with self.assertRaisesRegex(ValueError, "conformance failure"):
            resume(self.state, self.work, self.out)

    def test_rebuilt_core_must_match_upload(self):
        for filename in ("core.txt", "core.json"):
            self.change = ("stage2", filename)
            with (self.subTest(filename=filename), tempfile.TemporaryDirectory() as tmp,
                  self.assertRaisesRegex(ValueError, f"uploaded and rebuilt Stage 2 differ in {filename}")):
                self.work = Path(tmp)
                resume(self.state, self.work, self.out)

    def test_changed_sources(self):
        self.sources.return_value = {"main.shiki": "b"}
        with self.assertRaisesRegex(ValueError, "sources changed"):
            resume(self.state, self.work, self.out)

    def test_other_commit(self):
        self.revision.return_value = "two"
        with self.assertRaisesRegex(ValueError, "another commit"):
            resume(self.state, self.work, self.out)

    def test_corrupt_upload(self):
        (self.state / "s2/artifacts/core.json").write_text("{ }")
        with self.assertRaisesRegex(ValueError, "another s2/artifacts/core.json"):
            resume(self.state, self.work, self.out)


if __name__ == "__main__":
    unittest.main()
