import json
import tempfile
import unittest
from pathlib import Path

from selfhost_bootstrap import parity


class Bootstrap(unittest.TestCase):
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
