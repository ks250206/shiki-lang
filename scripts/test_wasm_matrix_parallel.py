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
            rows = parallel.measure(todo, 4, {})
            self.assertEqual(len(rows), len(todo))
            (self.work / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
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
        self.assertEqual([r["id"] for r in parallel.measure(todo, 2, {})], ["ok"])

    def test_an_unexpected_failure_is_left_to_the_serial_run_with_its_reference(self):
        entries = [e for e in matrix.entries(self.manifest) if e["category"] == "required_ok"]
        entries = list({matrix.input_id(e["item"]): e for e in entries}.values())[:4]
        same, better, worse, new = entries
        rows = [{"id": e["id"], "raw": {}} for e in entries]
        rows += [{"id": matrix.input_id(e["item"]), "reference": {}} for e in entries] + [{"id": "std.x", "probe": {}}]
        verdict = {same["id"]: ("gap", "stdout differs", None), better["id"]: ("pass", None, None),
                   worse["id"]: ("mismatch", "EAGAIN", {"stdout": False}), new["id"]: ("gap", "new", None)}
        before = {same["id"]: ("gap", "A", None), better["id"]: ("gap", "A", None), worse["id"]: ("gap", "A", None)}
        with (patch.object(matrix, "evaluate", side_effect=lambda e, *_: verdict[e["id"]]),
              patch.object(matrix, "classify", side_effect=lambda reason, _: "A" if reason == "stdout differs" else "unassigned")):
            kept = [r["id"] for r in parallel.settled(rows, self.manifest, before)]
        self.assertEqual(kept, [same["id"], better["id"], *(matrix.input_id(e["item"]) for e in (same, better)), "std.x"])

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

        parallel.measure([(str(i), True, peer) for i in range(8)], 4, {})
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
            parallel.measure([("x", False, broken)], 2, {})

    def test_the_baseline_gives_the_estimates(self):
        ms, late, verdicts = parallel.previous()
        self.assertTrue(late)
        ids = {e["id"] for e in matrix.entries(self.manifest)}
        self.assertTrue(late <= ids)
        self.assertTrue(ids & ms.keys())
        self.assertTrue(late <= verdicts.keys())


if __name__ == "__main__":
    unittest.main()
