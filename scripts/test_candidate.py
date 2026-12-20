import json
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from candidate import EXE, build, pack, smoke, target_dependencies, unpack


class CandidateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.zip = self.work / "test.zip"
        self.files = {EXE: b"cli", "examples/sample": b"example"}
        pack(self.zip, self.files)

    @patch("candidate.run")
    @patch("candidate.subprocess.run")
    def test_inventory_uses_built_packages_only(self, cargo, metadata):
        cargo.return_value.stdout = b"\n".join(json.dumps(a).encode() for a in [
            {"reason": "compiler-artifact", "package_id": "cli", "executable": EXE},
            {"reason": "compiler-artifact", "package_id": "normal"},
            {"reason": "compiler-artifact", "package_id": "normal"},
            {"reason": "build-finished", "success": True},
        ])
        metadata.return_value = json.dumps({"packages": [
            {"id": "cli", "source": None},
            {"id": "normal", "source": "registry"},
            {"id": "dev-only", "source": "registry"},
            {"id": "provider-only", "source": "registry"},
        ]})
        cli, dependencies = build("host", {"normal", "provider-only"})
        self.assertEqual(cli, Path(EXE))
        self.assertEqual([p["id"] for p in dependencies], ["normal", "provider-only"])

    @patch("candidate.run")
    def test_preview_covers_runner_and_both_providers(self, cargo):
        packages = []
        def output(*args):
            if args[1] == "metadata":
                return json.dumps({"packages": packages})
            name = args[args.index("-p") + 1] + "-" + args[args.index("--target") + 1]
            packages.append({"name": name, "version": "1", "source": "registry"})
            return name + " v1\n"
        cargo.side_effect = output
        self.assertEqual({p["name"] for p in target_dependencies("host")},
                         {f"{crate}-{target}" for crate in ("shiki-cli", "shiki-providers")
                          for target in ("host", "wasm32-wasip1")})

    @patch("candidate.os.cpu_count", return_value=2)
    @patch("candidate.subprocess.run")
    @patch("candidate.run")
    def test_smoke_joins_parallel_checks_before_writing_reports(self, run, trap, cpu):
        trap.return_value.returncode = 1
        trap.return_value.stderr = b'{"code":"SHK-R002"}'
        pair = threading.Barrier(2, timeout=5)
        completed = threading.Event()

        def probe(exe, command, *args, cwd):
            if command == "check" and args[0] in {"examples/text.shiki", "examples/eis/nonlinear.shiki"}:
                self.assertTrue((cwd / "probe.shiki").exists())
                self.assertFalse((cwd / "reports").exists())
                pair.wait()
                if args[0] == "examples/text.shiki":
                    raise ValueError("parallel check failed")
                completed.set()
            if command == "abi":
                return json.dumps({"primaryPipeline": "stage2",
                                   "targets": {"native": "host"}, "compilerVersion": "1"})
            return {"--version": "shiki 1", "doctor": '{"version":"1","primaryPipeline":"stage2"}',
                    "--frontend": '{"primaryPipeline":"stage0"}', "compat": '{"compatible":true}',
                    "build": "shiki-core"}.get(command, "")

        run.side_effect = probe
        with self.assertRaisesRegex(ValueError, "parallel check failed"):
            smoke(self.work, "1", "host")
        self.assertTrue(completed.is_set())
        self.assertFalse((self.work / "reports").exists())

    def test_deterministic_order_and_roundtrip(self):
        expected = self.zip.read_bytes()
        pack(self.zip, dict(reversed(list(self.files.items()))))
        self.assertEqual(self.zip.read_bytes(), expected)
        unpack(self.zip, self.files, self.work)
        self.assertEqual((self.work / EXE).read_bytes(), b"cli")

    def test_reject_changed_executable(self):
        pack(self.zip, {**self.files, EXE: b"changed"})
        with self.assertRaisesRegex(ValueError, "content mismatch"):
            unpack(self.zip, self.files, self.work)
        self.assertFalse((self.work / EXE).exists())

    def test_reject_missing_file(self):
        pack(self.zip, {EXE: b"cli"})
        with self.assertRaisesRegex(ValueError, "member mismatch"):
            unpack(self.zip, self.files, self.work)

    def test_reject_unexpected_path_before_writing(self):
        with zipfile.ZipFile(self.zip, "a") as archive:
            archive.writestr("../outside", b"unexpected")
        with self.assertRaisesRegex(ValueError, "member mismatch"):
            unpack(self.zip, self.files, self.work)
        self.assertFalse((self.work / EXE).exists())


if __name__ == "__main__":
    unittest.main()
