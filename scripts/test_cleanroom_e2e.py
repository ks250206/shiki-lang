import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from candidate import pack
from cleanroom_e2e import (EXE, LSP_URI, ROOT, RUST, WINDOWS, environment, frame, gpu_result, rust_free,
                           unlink_after_exit, unpack, verify_lsp, verify_offline_isolation, verify_package_tests)


class Cleanroom(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="shiki test ")
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)

    def test_mixed_path(self):
        host = self.work / "host tools"
        host.mkdir()
        for name in ("node", "clang", "cargo", "rustc", "rustup", "unrelated"):
            path = host / (name + (".exe" if WINDOWS else ""))
            path.touch(mode=0o755)
        with patch.dict(os.environ, PATH=str(host), SHIKI_PROVIDERS_DIR="checkout",
                        NODE_OPTIONS="--inspect", NO_PROXY="*", CARGO_HOME="cached"):
            env = environment(self.work)
        for name in ("node", "clang"):
            self.assertTrue(shutil.which(name, path=env["PATH"]))
        for name in (*RUST, "unrelated"):
            self.assertIsNone(shutil.which(name, path=env["PATH"]))
        for key in ("NODE_OPTIONS", "SHIKI_PROVIDERS_DIR"):
            self.assertNotIn(key, env)
        for key in ("RUSTC", "CARGO", "CARGO_HOME", "RUSTUP_HOME"):
            self.assertTrue(env[key].startswith("/nonexistent/"))
        for key in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
            self.assertEqual(env[key], "http://127.0.0.1:1")
            self.assertEqual(env[key.lower()], env[key])
        self.assertEqual(env["NO_PROXY"], "")
        self.assertEqual(env["SHIKI_OFFLINE"], "1")
        self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
        self.assertEqual(env["HOME"], str(self.work))

    def test_windows_extensions(self):
        for name in RUST:
            for ext in ("", ".exe", ".cmd", ".bat", ".com"):
                p = self.work / (name + ext)
                p.touch()
                self.assertFalse(rust_free(self.work))
                p.unlink()

    def test_archive(self):
        version = json.loads((ROOT / "capabilities.json").read_bytes())["version"]
        path = self.work / "candidate.zip"
        files = {EXE: b"binary"}
        revision = "a" * 40
        manifest = dict(version=version, target="host", revision=revision,
                        files={EXE: hashlib.sha256(files[EXE]).hexdigest()})
        files["manifest.json"] = json.dumps(manifest).encode()
        pack(path, files)
        with self.assertRaisesRegex(ValueError, "target"):
            unpack(path, self.work, "other")
        with self.assertRaisesRegex(ValueError, "revision"):
            unpack(path, self.work, "host", revision="b" * 40)
        cli, actual = unpack(path, self.work, None, revision=revision)
        self.assertEqual(cli.read_bytes(), files[EXE])
        self.assertEqual(actual, version)
        pack(path, {**files, EXE: b"broken"})
        with self.assertRaises(ValueError):
            unpack(path, self.work, "host")
        manifest["files"]["../escape"] = "bad"
        pack(path, {**files, "../escape": b"", "manifest.json": json.dumps(manifest).encode()})
        with self.assertRaisesRegex(ValueError, "unsafe"):
            unpack(path, self.work, None)

    def test_gpu_execution_requires_cpu_parity_or_an_adapter_error(self):
        def result(code, stdout=b"", reason="no compatible WebGPU adapter: disabled"):
            return subprocess.CompletedProcess([], code, stdout, json.dumps(
                {"code": "SHK-B002", "message": reason}).encode())

        self.assertTrue(gpu_result(result(0, b"42\n"), b"42\n"))
        self.assertFalse(gpu_result(result(1), b"42\n", disabled=True))
        self.assertFalse(gpu_result(result(1, reason="no compatible WebGPU adapter: none"), b"42\n"))
        for failure in (result(0, b"4\n"), result(-11), result(1, b"partial"), result(1, reason="shader")):
            with self.assertRaises(ValueError):
                gpu_result(failure, b"42\n")
        with self.assertRaises(ValueError):
            gpu_result(result(0, b"42\n"), b"42\n", disabled=True)

    def test_lsp(self):
        caps = dict(hoverProvider=True, definitionProvider=True, completionProvider={},
                    documentFormattingProvider=True)
        shutdown = frame(dict(id=2, result=None))
        initialize = frame(dict(id=1, result=dict(capabilities=caps)))
        published = frame(dict(method="textDocument/publishDiagnostics", params=dict(
            uri=LSP_URI, version=1, diagnostics=[dict(code="SHK-T001")])))
        verify_lsp(initialize + published + shutdown)
        with self.assertRaisesRegex(ValueError, "missing LSP diagnostics"):
            verify_lsp(initialize + shutdown)
        with self.assertRaisesRegex(ValueError, "unexpected LSP diagnostics"):
            verify_lsp(initialize + published.replace(b"SHK-T001", b"SHK-T002") + shutdown)
        with self.assertRaises(ValueError):
            verify_lsp(initialize + published + shutdown[:-1])
        caps["hoverProvider"] = False
        with self.assertRaisesRegex(ValueError, "hover"):
            verify_lsp(frame(dict(id=1, result=dict(capabilities=caps))) + shutdown)

    def test_verify_package_tests(self):
        calls = []
        expected = [
            "lib.doubles",
            "tests.a.b.nested_first",
            "tests.a.flat_second",
            "tests.integ.doubles_twice",
            "tests.root_case",
            "tests.nested.deep.deep_ok",
        ]
        summary = json.dumps({
            "schemaVersion": 1,
            "passed": 6,
            "skipped": 0,
            "tests": [{"name": name, "status": "passed"} for name in expected],
        }).encode()
        fail_summary = json.dumps({
            "schemaVersion": 1,
            "passed": 5,
            "failed": 1,
            "skipped": 0,
            "failures": ["tests.nested.deep.deep_ok"],
            "tests": [{"name": name, "status": "passed"} for name in expected],
        }).encode()
        rerun_summary = json.dumps({
            "schemaVersion": 1,
            "passed": 0,
            "failed": 1,
            "skipped": 5,
            "failures": ["tests.nested.deep.deep_ok"],
            "tests": [{"name": name, "status": "skipped"} for name in expected],
        }).encode()
        cleared_summary = json.dumps({
            "schemaVersion": 1,
            "passed": 0,
            "skipped": 6,
            "tests": [{"name": name, "status": "skipped"} for name in expected],
        }).encode()

        def fake_run(*args, fails=False):
            calls.append((args[1:], fails))
            if args[1] == "check" and fails:
                return subprocess.CompletedProcess(args, 1, b"", b"deep.shiki:1:19: error[SHK-T001]: expected Int")
            if args[1] == "test":
                if "--failed" in args:
                    return subprocess.CompletedProcess(args, 1 if fails else 0, rerun_summary if fails else cleared_summary, b"")
                return subprocess.CompletedProcess(args, 1 if fails else 0, fail_summary if fails else summary, b"")
            return subprocess.CompletedProcess(args, 0, b"", b"")

        verify_package_tests(self.work, self.work / EXE, fake_run)
        self.assertEqual([c[0][0] for c in calls], ["check", "test", "test", "test", "test", "test", "test", "check"])
        self.assertEqual([c[1] for c in calls], [False, False, False, True, True, False, False, True])
        self.assertTrue((self.work / "pkg-dep" / "src" / "helper.shiki").is_file())
        self.assertTrue((self.work / "pkg-e2e" / "tests" / "lib.shiki").is_file())
        self.assertTrue((self.work / "pkg-e2e" / "tests" / "a" / "b.shiki").is_file())
        self.assertTrue((self.work / "pkg-e2e" / "tests" / "a.shiki").is_file())

        bad_summary = json.dumps({
            "schemaVersion": 1,
            "passed": 1,
            "skipped": 0,
            "tests": [{"name": "lib.doubles", "status": "passed"}],
        }).encode()
        work2 = self.work / "mismatch"
        work2.mkdir()
        with self.assertRaisesRegex(ValueError, "unexpected cleanroom package test summary"):
            verify_package_tests(
                work2,
                work2 / EXE,
                lambda *args, fails=False: subprocess.CompletedProcess(
                    args, 0, bad_summary if args[1] == "test" else b"", b""
                ),
            )

    def test_verify_offline_isolation(self):
        env = {}
        fake_node = self.work / ("node.exe" if WINDOWS else "node")
        fake_node.write_bytes(b"node")
        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop("SHIKI_OFFLINE_VERIFY", None)
            verify_offline_isolation(env, str(fake_node), self.work)

        with patch.dict(os.environ, SHIKI_OFFLINE_VERIFY="1"), \
                patch("cleanroom_e2e.socket.create_connection", side_effect=OSError("blocked")), \
                patch("cleanroom_e2e.subprocess.run", return_value=subprocess.CompletedProcess([], 3)):
            verify_offline_isolation(env, str(fake_node), self.work)
        self.assertFalse((self.work / ("dynamic-offline-probe.exe" if WINDOWS else "dynamic-offline-probe")).exists())

        fake_sock = type("Sock", (), {"close": lambda self: None})()
        with patch.dict(os.environ, SHIKI_OFFLINE_VERIFY="1"), \
                patch("cleanroom_e2e.socket.create_connection", return_value=fake_sock), \
                self.assertRaisesRegex(ValueError, "Python opened an outbound connection"):
            verify_offline_isolation(env, str(fake_node), self.work)

        with patch.dict(os.environ, SHIKI_OFFLINE_VERIFY="1"), \
                patch("cleanroom_e2e.socket.create_connection", side_effect=OSError("blocked")), \
                patch("cleanroom_e2e.subprocess.run", return_value=subprocess.CompletedProcess([], 0)), \
                self.assertRaisesRegex(ValueError, "Node opened an outbound connection"):
            verify_offline_isolation(env, str(fake_node), self.work)

        with patch.dict(os.environ, SHIKI_OFFLINE_VERIFY="1"), \
                patch("cleanroom_e2e.socket.create_connection", side_effect=OSError("blocked")), \
                patch(
                    "cleanroom_e2e.subprocess.run",
                    side_effect=[
                        subprocess.CompletedProcess([], 3),
                        subprocess.CompletedProcess([], 0),
                    ],
                ), \
                self.assertRaisesRegex(ValueError, "dynamically created executable"):
            verify_offline_isolation(env, str(fake_node), self.work)
        self.assertFalse((self.work / ("dynamic-offline-probe.exe" if WINDOWS else "dynamic-offline-probe")).exists())

    def test_unlink_waits_for_a_scanned_executable(self):
        probe = self.work / "probe.exe"
        unlink = Path.unlink

        def locked(times):
            def attempt(path, missing_ok=False):
                attempt.calls += 1
                if attempt.calls <= times:
                    raise PermissionError(13, "in use")
                unlink(path, missing_ok=missing_ok)
            attempt.calls = 0
            return attempt

        for windows, times, calls in ((True, 0, 1), (True, 4, 5), (True, 5, 5), (False, 1, 1)):
            with self.subTest(windows=windows, times=times):
                probe.touch()
                attempt = locked(times)
                with patch("cleanroom_e2e.WINDOWS", windows), patch.object(Path, "unlink", attempt), \
                        patch("cleanroom_e2e.time.sleep") as sleep:
                    if calls > times:
                        unlink_after_exit(probe)
                    else:
                        self.assertRaises(PermissionError, unlink_after_exit, probe)
                self.assertEqual((attempt.calls, sleep.call_count), (calls, calls - 1))
                self.assertEqual(probe.exists(), calls <= times)


if __name__ == "__main__":
    unittest.main()
