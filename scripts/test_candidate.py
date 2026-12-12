import tempfile
import unittest
import zipfile
from pathlib import Path

from candidate import EXE, pack, unpack


class CandidateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.zip = self.work / "test.zip"
        self.files = {EXE: b"cli", "examples/sample": b"example"}
        pack(self.zip, self.files)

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
