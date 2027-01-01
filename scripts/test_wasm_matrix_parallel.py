import argparse
import json
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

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

    def test_regressions_survive_even_when_the_reference_needs_a_retry(self):
        baseline = matrix.load(parallel.BASELINE)
        good = next(r for r in baseline["results"] if r["category"] == "required_ok" and r["status"] == "pass")
        entry = next(e for e in matrix.entries(self.manifest) if e["id"] == good["id"])
        name = matrix.input_id(entry["item"])
        ref = {"reference": baseline["references"][name]}
        build, run = good["build"], good["run"]
        fallback = dict(build, route=dict(build["route"], actualRoute="legacy_fallback"))
        for made, ran, expected in (
            (fallback, {"timeout": True}, "legacy_fallback"),
            (dict(build, bundled=True), None, "legacy_fallback"),
            (build, dict(run, stdout="wrong output EAGAIN"), "mismatch"),
            (dict(build, route=None, exit=1, published=False,
                  diagnostic={"code": "E", "message": "compile error"}), None, "gap"),
        ):
            with self.subTest(expected=expected):
                first = {"raw": {"build": made, "run": ran}}
                target = Mock(side_effect=[first, {"raw": {"build": build, "run": run}}])
                reference = Mock(side_effect=[{"reference": {"timeout": True}}, ref])
                rows = parallel.measure([(good["id"], False, target), (name, False, reference)], 2, {})
                target.assert_called_once()
                self.assertIn(ref, rows)
                raw = next(r["raw"] for r in rows if "raw" in r)
                status, _, _ = matrix.evaluate(entry, raw, ref["reference"])
                self.assertEqual(status, expected)
                report = {"results": [dict(good, **raw, status=status)]}
                self.assertTrue(matrix.check_regressions(report, {"results": [good]}))
                if expected == "legacy_fallback":
                    self.assertTrue(matrix.check_no_fallback(report))

    def test_only_parallel_transients_are_retried_once_and_logged(self):
        for failure, reason in (({"timeout": True}, "timeout"), ({"error": "EAGAIN"}, "EAGAIN"),
                                ({"exit": 1, "stderr": "Error: EAGAIN: resource temporarily unavailable, write\n"
                                                     "    at Module.writeSync (node:fs:923:3)"},
                                 "EAGAIN")):
            with self.subTest(failure=failure):
                threads = []
                good = {"raw": {"run": {"exit": 0}}}

                def measure():
                    threads.append(threading.current_thread())
                    return {"id": "x@wasm-gc", "raw": {"run": failure}} if len(threads) == 1 else good

                with patch("builtins.print") as log:
                    self.assertEqual(parallel.measure([("x", False, measure)], 2, {}), [good])
                self.assertEqual(len(threads), 2)
                self.assertIs(threads[1], threading.current_thread())
                self.assertTrue(any(reason in call.args[0] for call in log.call_args_list))

    def test_a_peer_port_in_use_is_measured_again_after_the_pool_drains(self):
        """The reference and the target are separate rows, and either can meet the listener of an earlier peer."""
        busy = {"exit": None, "error": "peer: [Errno 98] Address already in use"}
        ok = {"exit": 0, "stdout": "Hello"}
        cases = {"reference": ({"reference": busy}, {"reference": ok}),
                 "run": ({"raw": {"build": {"exit": 0}, "run": busy}}, {"raw": {"build": {"exit": 0}, "run": ok}}),
                 "probe": ({"probe": {**busy, "calls": 0}}, {"probe": {"calls": 1}})}
        for phase, (first, good) in cases.items():
            with self.subTest(phase=phase), patch("builtins.print") as log:
                threads = []

                def measure():
                    threads.append(threading.current_thread())
                    return first if len(threads) == 1 else good

                self.assertEqual(parallel.measure([("http-client", True, measure)], 2, {}), [good])
                self.assertEqual(len(threads), 2)
                self.assertIs(threads[1], threading.current_thread())
                self.assertIn(f"{phase}: {busy['error']}, retrying serially", log.call_args_list[0].args[0])
                # A port that stays in use is reported, not tried for ever.
                lasting = Mock(return_value=first)
                self.assertEqual(parallel.measure([("http-client", True, lasting)], 2, {}), [first])
                self.assertEqual(lasting.call_count, 2)

    def test_no_retry_for_serial_timeout_or_unrelated_environment_error(self):
        for jobs, error in ((1, {"timeout": True}), (2, {"error": "missing tool"}),
                            (1, {"error": "peer: [Errno 98] Address already in use"}),
                            (2, {"error": "guest: [Errno 98] Address already in use"}),
                            (2, {"error": "peer: [Errno 13] Permission denied"})):
            row = {"raw": {"build": error}}
            task = Mock(return_value=row)
            self.assertEqual(parallel.measure([("x", False, task)], jobs, {}), [row])
            task.assert_called_once()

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
        ms, late = parallel.previous()
        self.assertTrue(late)
        ids = {e["id"] for e in matrix.entries(self.manifest)}
        self.assertTrue(late <= ids)
        self.assertTrue(ids & ms.keys())


if __name__ == "__main__":
    unittest.main()
