import json
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from candidate import EXE, build, pack, target_dependencies, unpack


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
