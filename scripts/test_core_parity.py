"""Parity counts two equal results only when both compilers did their work."""
import os
import tempfile
import unittest
from pathlib import Path

import core_parity

REFUSAL = "echo 'a.shiki:1:2: error[SHK-T001]: expected Int, found Bool' >&2; exit 1"


@unittest.skipIf(os.name == "nt", "the compilers are shell scripts")
class CoreParity(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name).resolve()

    def script(self, name, body):
        path = self.dir / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
        return path

    def compare(self, before, after=None, target="wasip1"):
        before = before if isinstance(before, Path) else self.script("before", before)
        after = before if after is None else self.script("after", after)

        def copy(root):
            root.mkdir()
            (root / "a.shiki").write_text("fn main() {}\n")

        return core_parity.compare((("a", copy, "a.shiki"), target, before, after, self.dir))

    def broken(self, before, after=None, target="wasip1"):
        record = self.compare(before, after, target)
        self.assertEqual(record["outcome"], "broken", record)
        self.assertTrue(record["reason"])

    def test_equal_failures_without_a_diagnostic_are_broken(self):
        self.broken(next(p for p in map(Path, ("/bin/false", "/usr/bin/false")) if p.exists()))
        self.broken("echo 'cannot open shared object file' >&2; exit 127")
        self.broken("echo 'something about SHK-T001' >&2; exit 1")

    def test_abnormal_ends_are_broken_even_with_a_diagnostic(self):
        self.broken(REFUSAL.replace("exit 1", "kill -SEGV $$"))
        self.broken(REFUSAL.replace("exit 1", "exit 101"))
        self.broken("echo 'compiler/lower.shiki:9:1: error[SHK-R007]: index 3 out of bounds' >&2; exit 1")
        self.broken("echo 'SHK-B002 C link' >&2; exit 1")

    def test_one_broken_compiler_is_enough(self):
        self.broken(REFUSAL, "exit 1")
        self.broken("exit 1", REFUSAL)

    def test_refusals_need_a_diagnostic(self):
        for line in ("a.shiki:1:2: error[SHK-E001]: x", "SHK-B001 0:0:0 unsupported WASI x", "error: SHK-B001 x"):
            record = self.compare(f"echo '{line}' >&2; exit 1")
            self.assertEqual((record["outcome"], record["different"]), ("refused", {}), record)
        self.assertTrue(self.compare(REFUSAL, REFUSAL.replace("Bool", "Char"))["different"])

    def test_a_build_needs_the_outputs_of_its_target(self):
        self.broken("exit 0")
        self.broken("echo x > other.wasm")
        self.broken(": > out.wasm")
        self.broken("echo x > out.exe", target="native")
        record = self.compare("echo x > out.wasm")
        self.assertEqual((record["outcome"], record["files"], record["different"]), ("built", 1, {}))
        self.assertIn("out.wasm", self.compare("echo x > out.wasm", "echo y > out.wasm")["different"])

    def test_only_the_staging_directory_is_normalized(self):
        root = Path("/work/1")
        self.assertEqual(core_parity.unstaged(b"at /work/1/.shikiAb3dE9/app.o", root), b"at /work/1/.shiki*/app.o")
        for text in (b"/work/2/.shikiAb3dE9/app.o", b".shiki-abc", b"/work/1/.shiki-cache", b"/work/1/.shikiAb3dE9x/a"):
            self.assertEqual(core_parity.unstaged(text, root), text)


if __name__ == "__main__":
    unittest.main()
