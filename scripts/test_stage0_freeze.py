import json
import tempfile
import unittest
from pathlib import Path

from check_stage0_freeze import INTERPRETER, MANIFEST, ROOT, SYNTAX, inventory, verify


class FreezeTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for path in inventory(ROOT)["files"]:
            file = self.root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"seed")
        manifest = self.root / MANIFEST
        manifest.parent.mkdir()
        manifest.write_text(json.dumps(inventory(self.root)))
        verify(self.root)

    def test_line_endings_and_scope(self):
        files = inventory(self.root)["files"]
        for name in ("lib", "constant", "instances", "core_types"):
            self.assertIn(f"{SYNTAX}/{name}.rs", files)
        for name in ("types", "uniqueness", "affine"):
            self.assertIn(f"{INTERPRETER}/{name}.rs", files)
        file = self.root / INTERPRETER / "types.rs"
        file.write_bytes(b"a\nb\n")
        expected = inventory(self.root)
        file.write_bytes(b"a\r\nb\r\n")
        self.assertEqual(expected, inventory(self.root))

    def test_modified(self):
        (self.root / SYNTAX / "lexer.rs").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "lexer.rs"):
            verify(self.root)

    def test_missing(self):
        (self.root / SYNTAX / "comptime.rs").unlink()
        with self.assertRaises(FileNotFoundError):
            verify(self.root)

    def test_membership(self):
        for subdir in (SYNTAX + "/parser", INTERPRETER + "/check", INTERPRETER + "/types"):
            path = self.root / subdir / "nested/new.rs"
            path.parent.mkdir(parents=True)
            path.touch()
            with self.assertRaisesRegex(ValueError, "new.rs"):
                verify(self.root)
            path.unlink()
        next((self.root / SYNTAX / "parser").glob("*.rs")).unlink()
        with self.assertRaises(ValueError):
            verify(self.root)


if __name__ == "__main__":
    unittest.main()
