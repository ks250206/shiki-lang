import argparse
import json
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import wasm_matrix as matrix
import wasm_matrix_parallel as parallel
import wasm_matrix_run as runner


class Driver(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.work = self.root / "work"
        self.work.mkdir()
        (self.root / "standalone").mkdir()
        self.args = argparse.Namespace(
            cli=self.root / "shiki", stage2_object=self.root / "program.o",
            stage2_executable=self.root / "standalone/stage2", work=self.work, shard="3/8",
            only=None, budget=None, base_sha="a", merged_sha="b", report_out=self.root / "report.json")
        for path in (self.args.cli, self.args.stage2_object, self.args.stage2_executable,
                     self.root / "standalone/libshiki_compiler.so"):
            path.write_bytes(path.name.encode())
        self.manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
        for target, value in (("tool", "tool 1"), ("git", ""), ("embedded_section", ({}, True))):
            p = patch.object(runner, target, return_value=value)
            p.start()
            self.addCleanup(p.stop)

    def rows(self):
        return [json.loads(line) for line in (self.work / "results.jsonl").read_text("utf-8").splitlines()]

    def test_the_serial_run_finds_every_row_and_measures_only_what_is_missing(self):
        """The keys are those of wasm_matrix_run.py, so it resumes after the driver."""
        late = {e["id"] for e in matrix.shard_slice(list(matrix.entries(self.manifest)), (3, 8))[:2]}
        serial = []

        def measured(entry, *_):
            serial.append(entry["id"])
            return {}

        fakes = {"measure": lambda *_: {}, "reference": lambda *_: {}, "probe": lambda *_: {"calls": 1}}
        with patch.multiple(runner, **fakes):
            setting = parallel.conditions(self.args)
            todo = parallel.tasks(self.args, self.manifest, setting, self.work, late)
            self.assertEqual(parallel.measure(self.work, todo, 4, {}), len(todo))
        unexpected = unittest.mock.Mock(side_effect=AssertionError("measured again"))
        with (patch.multiple(runner, measure=measured, reference=unexpected, probe=unexpected, assemble=lambda *_, **__: {},
                             write_report=lambda *_: None),
              patch.object(matrix, "evaluate", return_value=("pass", None, None))):
            self.assertEqual(runner.main(self.args, self.manifest), 0)
        self.assertEqual(set(serial), late)

    def test_shards_cover_the_whole_matrix_once(self):
        found = []
        for i in range(1, 9):
            self.args.shard = f"{i}/8"
            found += [name for name, _, _ in parallel.tasks(self.args, self.manifest, {}, self.work)
                      if not name.startswith(("reference ", "probe "))]
        self.assertEqual(sorted(found), sorted(e["id"] for e in matrix.entries(self.manifest)))

    def test_a_time_limit_is_left_to_the_serial_run(self):
        todo = [("ok", False, lambda: {"id": "ok", "raw": {"build": {"ms": 1}}}),
                ("late", False, lambda: {"id": "late", "raw": {"run": {"timeout": True}}})]
        self.assertEqual(parallel.measure(self.work, todo, 2, {}), 1)
        self.assertEqual([r["id"] for r in self.rows()], ["ok"])

    def test_inputs_with_peers_never_overlap(self):
        active, most, lock = 0, 0, threading.Lock()

        def peer():
            nonlocal active, most
            with lock:
                active += 1
                most = max(most, active)
            time.sleep(0.01)
            with lock:
                active -= 1
            return {"id": "p"}

        parallel.measure(self.work, [(str(i), True, peer) for i in range(8)], 4, {})
        self.assertEqual(most, 1)
        with_peers = {matrix.input_id(i) for i in self.manifest["inputs"] if i.get("peers")}
        self.args.shard = None
        for name, ports, _ in parallel.tasks(self.args, self.manifest, {}, self.work):
            if not name.startswith("probe "):
                self.assertEqual(ports, name.removeprefix("reference ").split("@")[0] in with_peers, name)

    def test_an_error_stops_the_driver(self):
        def broken():
            raise OSError("no space")
        with self.assertRaisesRegex(OSError, "no space"):
            parallel.measure(self.work, [("x", False, broken)], 2, {})

    def test_the_baseline_gives_the_estimates(self):
        ms, late = parallel.previous()
        self.assertTrue(late)
        ids = {e["id"] for e in matrix.entries(self.manifest)}
        self.assertTrue(late <= ids)
        self.assertTrue(ids & ms.keys())


if __name__ == "__main__":
    unittest.main()
