import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from selfhost_bootstrap import keep_stage2_standalone, parity
from selfhost_determinism import raise_stack_limit


class Bootstrap(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
