#!/usr/bin/env python3
"""Unit tests for the v0.12.0 baseline & bottleneck attribution harness (Issue #765)."""
from __future__ import annotations

import copy
import getpass
import http.server
import json
import os
import platform
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import bench_v012 as bv  # noqa: E402
import bench_v013 as v13  # noqa: E402


class TestProvenanceAndPrivacy(unittest.TestCase):
    def test_parse_glibc_version_banners(self):
        ver, banner = bv.parse_glibc_version("ldd (Ubuntu GLIBC 2.43-2ubuntu2.9) 2.43")
        self.assertEqual(ver, "2.43")
        self.assertIn("2.43", banner)

        ver2, _ = bv.parse_glibc_version("ldd (GNU libc) 2.39")
        self.assertEqual(ver2, "2.39")

    def test_sanitize_redacts_home_user_and_hostname(self):
        home = os.path.expanduser("~")
        host = platform.node() or socket.gethostname()
        user = getpass.getuser()
        sample = f"build failed at {home}/project on {host} by {user}"
        cleaned = bv.sanitize_text(sample)
        if home not in ("/", "~", "\\"):
            self.assertNotIn(home, cleaned)
        if host and len(host) >= 3 and host.lower() not in ("localhost", "linux"):
            self.assertNotIn(host, cleaned)
        if user and len(user) >= 3 and user.lower() not in ("root", "user", "admin", "runner"):
            self.assertNotIn(user, cleaned)

    def test_collect_provenance_has_no_leaks_and_records_dirty_and_harness(self):
        prov = bv.collect_provenance()
        blob = json.dumps(prov)
        self.assertIn("gitSha", prov)
        self.assertIn("gitDirty", prov)
        self.assertIn("harnessSha256", prov)
        self.assertEqual(len(prov["harnessSha256"]), 64)
        self.assertIn("osSummary", prov)
        self.assertIn("cpu", prov)
        home = os.path.expanduser("~")
        host = platform.node()
        if home not in ("/", "~", "\\"):
            self.assertNotIn(home, blob)
        if host and len(host) >= 3 and host.lower() not in ("localhost", "linux"):
            self.assertNotIn(host, blob)


class TestMathAndParsers(unittest.TestCase):
    def test_geometric_mean(self):
        self.assertAlmostEqual(bv.geometric_mean([1.0, 4.0]), 2.0, places=9)
        self.assertAlmostEqual(bv.geometric_mean([2.0, 8.0, 0.0, -5.0, float("nan")]), 4.0, places=9)
        self.assertIsNone(bv.geometric_mean([]))
        self.assertIsNone(bv.geometric_mean([0.0, -1.0]))

    def test_parse_langarena_output(self):
        text = (
            "start: 1700000000000\n"
            "Binarytrees::Obj: OK in 1.250s\n"
            "CSV::Parse: OK in 3.500s\n"
            "Summary: 4.7500s, 2, 2, 0\n"
        )
        ok, tasks, total = bv.parse_langarena_output(text, ["Binarytrees::Obj", "CSV::Parse"])
        self.assertTrue(ok)
        self.assertEqual(tasks, {"Binarytrees::Obj": 1.25, "CSV::Parse": 3.5})
        self.assertAlmostEqual(total, 4.75)

        bad = text.replace("OK in 3.500s", "ERR[actual=1, expected=2] in 3.500s").replace("2, 2, 0", "2, 1, 1")
        ok2, _, _ = bv.parse_langarena_output(bad, ["Binarytrees::Obj", "CSV::Parse"])
        self.assertFalse(ok2)

        ok3, _, _ = bv.parse_langarena_output(text, ["CSV::Parse", "Binarytrees::Obj"])
        self.assertFalse(ok3)

    def test_parse_native_counts_exact_memory_c_formulas(self):
        # Match crates/shiki-rt/c/memory.c & collections.c:
        # - cow_bytes (2048) is a subset of copy_bytes (8192), never summed!
        # - frame_init_bytes (48000) is disjoint from heap zero_init_bytes (16000)!
        # - 1 frame chunk (262184 B) is subtracted from malloc_bytes (300000) for heap_alloc_bytes!
        full_stderr = (
            "alloc_count=1000 free_count=1000\n"
            "retain_count=500 release_count=1500\n"
            "native_counts alloc_count=1000 free_count=1000 retain_count=500 release_count=1500 "
            "malloc_count=10 malloc_bytes=300000 calloc_count=990 calloc_bytes=64000 "
            "realloc_count=2 realloc_bytes=1024 payload_bytes=32000 zero_init_bytes=16000 "
            "frame_count=200 chunk_count=1 chunk_reuse_count=0 frame_init_bytes=48000 "
            "copy_bytes=8192 cow_count=4 cow_bytes=2048 opcode_count=10000 worker_count=0 "
            "frameless_count=800 sync_count=120 reload_count=80 vector_checks_elided=5 "
            "inline_count=12 reuse_candidate_count=10 reuse_hit_count=7 "
            "reuse_shared_count=2 reuse_incompatible_count=1 reuse_abandoned_count=0 folded_checks=3\n"
        )
        parsed = bv.parse_native_counts(full_stderr)
        self.assertIsNotNone(parsed)
        der = parsed["derived"]
        self.assertEqual(der["leaked_allocs"], 0)
        self.assertEqual(der["rc_ops"], 2000)
        self.assertAlmostEqual(der["frameless_rate"], 0.8)
        # No CoW double-counting: copy_bytes is total, cow_bytes is subset.
        self.assertEqual(der["copy_bytes"], 8192)
        self.assertEqual(der["cow_bytes"], 2048)
        self.assertEqual(der["non_cow_copy_bytes"], 8192 - 2048)
        # Disjoint frame_init vs heap_zero_init.
        self.assertEqual(der["frame_init_bytes"], 48000)
        self.assertEqual(der["heap_zero_init_bytes"], 16000)
        # Frame chunk separated from non-frame heap malloc.
        self.assertEqual(der["frame_chunk_bytes_est"], bv.FRAME_CHUNK_MIN_BYTES)
        self.assertEqual(der["non_frame_malloc_bytes_est"], 300000 - bv.FRAME_CHUNK_MIN_BYTES)
        self.assertEqual(
            der["heap_alloc_bytes"],
            (300000 - bv.FRAME_CHUNK_MIN_BYTES) + 64000 + 1024,
        )
        self.assertEqual(der["total_allocator_bytes"], 300000 + 64000 + 1024)

        basic_stderr = "alloc_count=50 free_count=48\nretain_count=10 release_count=12\n"
        basic = bv.parse_native_counts(basic_stderr)
        self.assertIsNotNone(basic)
        self.assertEqual(basic["derived"]["leaked_allocs"], 2)
        self.assertEqual(basic["derived"]["rc_ops"], 22)

        self.assertIsNone(bv.parse_native_counts("native_counts alloc_count=-1 free_count=0\n"))
        self.assertIsNone(bv.parse_native_counts("nothing relevant here\n"))

    def test_classify_bottlenecks_disjoint_categories(self):
        # CoW + copy dominated (cow_bytes is a subset of copy_bytes).
        cow_counts = bv.parse_native_counts(
            "native_counts alloc_count=10 free_count=10 retain_count=20 release_count=20 "
            "frame_count=5 frameless_count=5 worker_count=0 frame_init_bytes=128 zero_init_bytes=0 "
            "cow_count=5000 copy_bytes=10485760 cow_bytes=8388608 opcode_count=100 sync_count=0 reload_count=0\n"
        )
        attr = bv.classify_bottlenecks(cow_counts, elapsed_ms=1.0)
        self.assertEqual(attr["primary"][0], "cow_copy")
        self.assertAlmostEqual(attr["ratesPerMs"]["copyKiBPerMs"], 10240.0, places=1)
        self.assertAlmostEqual(attr["ratesPerMs"]["cowKiBPerMs"], 8192.0, places=2)
        self.assertIn("frame_init", attr["shares"])
        self.assertNotIn("frame_zero_init", attr["shares"])

        # Pure heap calloc zero-init must charge heap_alloc, NOT frame_init.
        calloc_counts = bv.parse_native_counts(
            "native_counts alloc_count=10000 free_count=10000 retain_count=0 release_count=0 "
            "frame_count=1 frameless_count=0 worker_count=0 frame_init_bytes=48 "
            "calloc_bytes=50000000 zero_init_bytes=50000000 copy_bytes=0 cow_count=0 cow_bytes=0 "
            "opcode_count=10 sync_count=0 reload_count=0\n"
        )
        attr_c = bv.classify_bottlenecks(calloc_counts, elapsed_ms=1.0)
        self.assertEqual(attr_c["primary"][0], "heap_alloc")
        self.assertLess(attr_c["shares"]["frame_init"], 0.01)

        # Leak tagging
        leak_counts = bv.parse_native_counts("alloc_count=10 free_count=7\nretain_count=0 release_count=0\n")
        attr_leak = bv.classify_bottlenecks(leak_counts, elapsed_ms=10.0)
        self.assertIn("memory_leak", attr_leak["primary"])

    def test_compute_residual_and_invalid_wall(self):
        # ABI v4 wasm_micro grows buffers even with only 18 object allocations.
        counts = bv.parse_native_counts(
            "native_counts alloc_count=18 free_count=18 opcode_count=92 "
            "realloc_bytes=7136966 frame_count=14 retain_count=6 release_count=24"
        )
        attr = bv.classify_bottlenecks(counts, 130.968)
        self.assertEqual(attr["primary"], ["unexplained_compute"])
        self.assertEqual(attr["source"], "counter_estimate")
        self.assertEqual(attr["status"], "estimated")
        self.assertGreater(attr["shares"]["unexplained_compute"], .999)
        self.assertLess(attr["shares"]["heap_alloc"], .001)
        self.assertFalse(attr["capped"])
        zero = bv.parse_native_counts("native_counts alloc_count=0")
        self.assertEqual(bv.classify_bottlenecks(zero, 10)["shares"]["unexplained_compute"], 1)
        for invalid in (None, 0, -1, float("nan"), float("inf"), 1e305):
            with self.subTest(elapsed_ms=invalid):
                result = bv.classify_bottlenecks(counts, invalid)
                self.assertEqual(result["status"], "unmeasured")
                self.assertIsNone(result["wallNs"])
                self.assertEqual(result["shares"], {})
                self.assertEqual(result["ratesPerMs"], {})
        self.assertEqual(bv.classify_bottlenecks(None, 1)["primary"], ["unmeasured"])

    def test_counter_only_ranking_preserves_estimated_cost_order(self):
        counts = bv.parse_native_counts(
            "native_counts alloc_count=100 free_count=100 release_count=1000 opcode_count=5"
        )
        attr = bv.classify_bottlenecks(counts)
        self.assertEqual(attr["status"], "unmeasured")
        self.assertEqual(attr["estimatedOverheadNs"], 10010)
        self.assertEqual(attr["primary"], ["rc_traffic", "heap_alloc"])
        self.assertEqual(attr["shares"], {})

    def test_runtime_overshoot_preserves_relative_cost(self):
        counts = bv.parse_native_counts(
            "native_counts alloc_count=30000 free_count=30000 release_count=100000"
        )
        attr = bv.classify_bottlenecks(counts, 1)
        self.assertTrue(attr["capped"])
        self.assertAlmostEqual(sum(attr["shares"].values()), 1)
        self.assertEqual(attr["shares"]["unexplained_compute"], 0)
        self.assertAlmostEqual(attr["shares"]["heap_alloc"], 2 / 3)
        self.assertAlmostEqual(attr["shares"]["rc_traffic"], 1 / 3)

    def test_scimark_requires_all_five(self):
        scores = "".join(f"{k}:   {i}.5 MFLOPS\n" for i, k in enumerate(bv.SCIMARK_KERNELS))
        self.assertEqual(bv.parse_scimark_kernels(scores)["SparseMatMult"], 3.5)
        with self.assertRaises(ValueError):
            bv.parse_scimark_kernels(scores.split("LU")[0])

    @patch.object(v13.shutil, "which", return_value="/usr/bin/perf")
    def test_perf_record_and_report(self, _which):
        sample = b"# Overhead|Symbol\n  1.23%|[.] second\nnoise\n42.5|[.] hot loop\n"
        record = subprocess.CompletedProcess([], 0, b"", b"")
        report = subprocess.CompletedProcess([], 0, sample, b"")
        with patch.object(bv, "observed", side_effect=[(r, 0, 1, None) for r in (record, report)]) as run:
            profile = v13.perf_record(["app", "--flag"], None)
        self.assertEqual(profile["status"], "measured")
        self.assertEqual(profile["symbols"][0], {"selfPercent": 42.5, "symbol": "[.] hot loop"})
        self.assertIn("--no-children", run.call_args.args[0])
        self.assertIn("--stdio", run.call_args.args[0])
        self.assertEqual(run.call_args.args[0][-2:], ["-t", "|"])
        self.assertEqual(v13.parse_perf_report("# no samples\n100.01|invalid\nNaN|bad"), [])
        self.assertEqual(run.call_args_list[0].args[0][-3:], ["--", "app", "--flag"])
        denied = subprocess.CompletedProcess([], 255, b"", b"Access to performance monitoring and observability operations is limited.")
        denied.timed_out = False
        with patch.object(bv, "observed", return_value=(denied, 0, 1, None)) as run:
            profile = v13.perf_record(["app"], None)
        self.assertEqual(run.call_count, 1)
        self.assertEqual(profile["status"], "unavailable")
        self.assertEqual(profile["reason"], "cycles:u access denied")
        self.assertNotIn("symbols", profile)

    def test_timeout_floor_uses_matching_process_times(self):
        summary = v13.arena_summary({
            "finished": dict(timedOut=False, shikiWallMedianNs=8e9, goWallMedianNs=2e9, ratioVsGo=3),
            "censored": dict(timedOut=True, timeoutSeconds=300, goWallMedianNs=3e9, ratioVsGo=None),
        })
        self.assertEqual(summary["completedTaskCount"], 1)
        self.assertEqual(summary["timedOutTasks"], ["censored"])
        self.assertAlmostEqual(summary["geomeanRatioVsGo"], 3)
        self.assertAlmostEqual(summary["allTaskWallGeomeanFloorVsGo"], 20)

    def test_profile_timeout_uses_matched_small_input(self):
        counts = bv.parse_native_counts("native_counts alloc_count=10 free_count=10")
        with tempfile.TemporaryDirectory() as tmp, \
             patch.object(v13, "perf_record", return_value={"status": "unavailable"}) as perf, \
             patch.object(v13, "arena_run", side_effect=[
                 {"timedOut": True},
                 {"wallNs": 1_200_000},
                 {"wallNs": 9_000_000, "counts": counts, "timedOut": False},
             ]) as run:
            data = v13.profile_arena(Path(tmp), "Etc::NeuralNet", {"shikiWallMedianNs": 100e9},
                                     Path("instrumented"), "0")
        self.assertEqual(run.call_count, 3)
        self.assertEqual(data["input"], "test.js")
        self.assertEqual(perf.call_args.args[1].parent.name, "test.js")
        self.assertEqual(data["perfRecord"]["input"], "test.js")
        self.assertEqual(data["counterEstimate"]["wallNs"], 1_200_000)
        self.assertNotIn("shares", data["perfRecord"])

    def test_perf_skips_known_run_timeout(self):
        counts = bv.parse_native_counts("native_counts alloc_count=1 free_count=1")
        with tempfile.TemporaryDirectory() as tmp, \
             patch.object(v13, "perf_record", return_value={"status": "measured"}) as perf, \
             patch.object(v13, "arena_run", side_effect=[
                 {"wallNs": 1_200_000},
                 {"wallNs": 9_000_000, "counts": counts, "timedOut": False},
             ]):
            data = v13.profile_arena(Path(tmp), "Maze::Generator", {"shikiWallMedianNs": None},
                                     Path("instrumented"), "0")
        self.assertEqual(perf.call_count, 1)
        self.assertEqual(perf.call_args.args[1].parent.name, "test.js")
        self.assertEqual(data["perfRecord"]["input"], "test.js")

    def test_perf_only_timeout_labels_smaller_input(self):
        counts = bv.parse_native_counts("native_counts alloc_count=1 free_count=1")
        with tempfile.TemporaryDirectory() as tmp, \
             patch.object(v13, "perf_record", side_effect=[
                 {"status": "unavailable", "reason": "timeout"}, {"status": "measured"},
             ]) as perf, \
             patch.object(v13, "arena_run", return_value={
                 "wallNs": 90_000_000, "counts": counts, "timedOut": False,
             }):
            data = v13.profile_arena(Path(tmp), "CSV::Parse", {"shikiWallMedianNs": 70_000_000},
                                     Path("instrumented"), "0")
        self.assertEqual([c.args[1].parent.name for c in perf.call_args_list], ["run.js", "test.js"])
        self.assertEqual(data["input"], "run.js")
        self.assertEqual(data["perfRecord"]["input"], "test.js")
        self.assertEqual(data["counterEstimate"]["wallNs"], 70_000_000)

    def test_baseline_renderers_and_common_task_comparison(self):
        old = v13.read(bv.ROOT / "benchmarks/v012/baseline-a.json")
        self.assertIn("baseline-a", bv.render_markdown(old))
        path = bv.ROOT / "benchmarks/v013/baseline-abiv4.json"
        report = v13.read(path)
        self.assertEqual(report["schemaKind"], v13.SCHEMA_KIND)
        with self.assertRaisesRegex(ValueError, "bench_v013.render"):
            bv.render_markdown(report)
        arena = report["suites"]["langarena"]
        comparison = v13.compare_v012(arena["inputs"]["run.js"]["tasks"])
        for key in ("previousCommonRatio", "currentCommonRatio", "previousWallFloor"):
            self.assertAlmostEqual(comparison[key], arena["comparisonV012"][key])
        self.assertEqual(comparison["commonCount"], 47)
        self.assertEqual(set(comparison["newTimeouts"]), {"Etc::NeuralNet", "Etc::CacheSimulation"})
        self.assertEqual(v13.render(report), path.with_suffix(".md").read_text())

    def test_parse_perf_stat(self):
        supported = (
            "123.45,msec,task-clock,123450000,100.00\n"
            "400000000,,cycles,123450000,100.00\n"
            "600000000,,instructions,123450000,100.00\n"
            "10000000,,branches,123450000,100.00\n"
            "50000,,branch-misses,123450000,100.00\n"
        )
        m = bv.parse_perf_stat(supported)
        self.assertAlmostEqual(m["cycles"], 4e8)
        self.assertAlmostEqual(m["instructions"], 6e8)
        self.assertAlmostEqual(m["ipc"], 1.5)

        unsupported = (
            "<not supported>,,cpu-cycles:u,0,100.00\n"
            "<not counted>,,instructions:u,0,0.00\n"
        )
        m2 = bv.parse_perf_stat(unsupported)
        self.assertEqual(m2["cpu-cycles:u"], "<not supported>")
        self.assertNotIn("ipc", m2)

    def test_parse_image_peak_bytes(self):
        stderr = "shiki_main_start_ns=10 shiki_main_ns=20 image_peak_bytes=4194304\n"
        self.assertEqual(bv.parse_image_peak_bytes(stderr, 99999999), 4194304)
        with patch("bench_v012.sys.platform", "linux"):
            self.assertIsNone(bv.parse_image_peak_bytes("", 35000000))
        with patch("bench_v012.sys.platform", "darwin"):
            self.assertEqual(bv.parse_image_peak_bytes("", 123456), 123456)


class TestCheckpointAndAttributionMatching(unittest.TestCase):
    def test_serial_arena_measures_every_pair_once(self):
        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(bv, "verify_pinned_checkout"),
              patch.object(bv, "_build_go", return_value="go"),
              patch.object(bv, "_build_shiki_core", return_value=({}, "app")),
              patch.object(bv, "file_digest", return_value="sha"),
              patch.object(v13, "measure_task") as measure,
              patch.object(v13.concurrent.futures, "ThreadPoolExecutor", side_effect=AssertionError)):
            work = Path(tmp)
            v13.measure_arena(work, "cli", bv.ARENA_DIR, serial=True)
            expected = [(work, name, "0-15" if name.startswith("Matmul::") else "0,1", "app", "go")
                        for name in v13.configs("run.js")]
            self.assertEqual([call.args for call in measure.call_args_list], expected)


    def test_checkpoint_key_and_row_validation(self):
        prov = {
            "gitSha": "abc123",
            "gitDirty": False,
            "harnessSha256": "h" * 64,
            "cliSha256": "c" * 64,
            "stage2Sha256": "s" * 64,
            "bridgeSha256": "b" * 64,
            "langarenaSha": "d16f6f6",
            "rustcVersion": "rustc 1.100.1",
            "goVersion": "go1.27.4",
            "ccVersion": "gcc 15",
            "glibcVersion": "2.43",
            "cpu": "Ryzen",
            "env": {"SHIKI_DATA_THREADS": "2"},
        }
        key = bv.build_checkpoint_key(
            prov, shiki_exe_sha="e" * 64, go_exe_sha="g" * 64, run_iterations=1, timeout=300
        )
        for required in (
            "gitSha", "gitDirty", "harnessSha256", "cliSha256", "stage2Sha256",
            "bridgeSha256", "shikiExeSha256", "goExeSha256", "glibcVersion", "cpu", "env",
        ):
            self.assertIn(required, key)

        good_row = {
            "status": "ok",
            "timedOut": False,
            "shikiSeconds": 10.5,
            "shikiWallMedianNs": 10_650_000_000,
            "shikiPeakRssBytes": 8_388_608,
            "goSeconds": 1.0,
            "goWallMedianNs": 1_050_000_000,
        }
        self.assertTrue(bv.validate_checkpoint_row(good_row, timeout=300, require_go=True))

        # Reject missing RSS on Linux (derived/imported row).
        no_rss = {**good_row, "shikiPeakRssBytes": None}
        with patch("bench_v012.sys.platform", "linux"):
            self.assertFalse(bv.validate_checkpoint_row(no_rss, timeout=300, require_go=True))

        # Reject wall < measured internal time.
        bad_wall = {**good_row, "shikiWallMedianNs": 5_000_000_000}
        self.assertFalse(bv.validate_checkpoint_row(bad_wall, timeout=300, require_go=True))

        # Accept valid timeout row matching timeoutSeconds, reject mismatched timeoutSeconds.
        to_row = {
            "status": "timeout",
            "timedOut": True,
            "timeoutSeconds": 300,
            "shikiSeconds": None,
            "goSeconds": 1.07,
            "goWallMedianNs": 1_100_000_000,
        }
        self.assertTrue(bv.validate_checkpoint_row(to_row, timeout=300, require_go=True))
        self.assertFalse(bv.validate_checkpoint_row(to_row, timeout=600, require_go=True))

    def test_attribution_rates_use_matching_input_time(self):
        # Verify P1-1: when run.js ranks a task (e.g. 200s) and --attribute-input test.js
        # runs counts on test.js (0.050s), ratesPerMs must divide by test.js (50 ms), NOT 200,000 ms.
        fake_counts_stderr = (
            b"native_counts alloc_count=5000 free_count=5000 retain_count=10000 release_count=10000 "
            b"frame_count=1000 frameless_count=0 worker_count=0 frame_init_bytes=102400 zero_init_bytes=0 "
            b"copy_bytes=0 cow_count=0 cow_bytes=0 opcode_count=1000 sync_count=0 reload_count=0\n"
        )

        def fake_build(cli, source, folder, *, instrumented=False, timeout=600, extra_env=None):
            exe = folder / ("inst" if instrumented else "core")
            exe.parent.mkdir(parents=True, exist_ok=True)
            exe.write_bytes(b"fake")
            return {"binarySha256": "a" * 64, "binaryBytes": 4}, exe

        def fake_observed(cmd, env=None, cwd=None, timeout=None):
            if env and env.get("SHIKI_NATIVE_COUNTS") == "full":
                out = b"start: 1\nCSV::Parse: OK in 0.080s\nSummary: 0.0800s, 1, 1, 0\n"
                return subprocess.CompletedProcess(cmd, 0, out, fake_counts_stderr), 0, 90_000_000, None
            # Distinguish test.js (0.050s) vs run.js (200.000s) by argument.
            arg = cmd[-1]
            if arg == "test.js":
                out = b"start: 1\nCSV::Parse: OK in 0.050s\nSummary: 0.0500s, 1, 1, 0\n"
                err = b"shiki_main_start_ns=1 shiki_main_ns=50000000 image_peak_bytes=4096000\n"
                return subprocess.CompletedProcess(cmd, 0, out, err), 0, 60_000_000, None
            out = b"start: 1\nCSV::Parse: OK in 200.000s\nSummary: 200.0000s, 1, 1, 0\n"
            err = b"shiki_main_start_ns=1 shiki_main_ns=200000000000 image_peak_bytes=16000000\n"
            return subprocess.CompletedProcess(cmd, 0, out, err), 0, 200_100_000_000, None

        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(bv, "_build_shiki_core", side_effect=fake_build), \
                 patch.object(bv, "observed", side_effect=fake_observed):
                res = bv.measure_langarena(
                    Path("/bin/true"),
                    Path(tmp),
                    langarena_dir=None,
                    input_mode="both",
                    task_filter="CSV::Parse",
                    warmup=0,
                    iterations=1,
                    run_iterations=1,
                    attribute=True,
                    attribute_top=1,
                    attribute_input="test.js",
                    perf_stat=False,
                    timeout=300,
                    continue_on_timeout=True,
                    checkpoint_path=None,
                    provenance={},
                    allow_unpinned=True,
                    extra_env=None,
                )
        attr = res["attribution"]["CSV::Parse"]
        self.assertEqual(attr["input"], "test.js")
        self.assertEqual(attr["rankedByInput"], "run.js")
        self.assertAlmostEqual(attr["rateElapsedMs"], 50.0)
        # 5000 allocs / 50 ms == 100.0 allocs/ms (NOT 5000 / 200000 == 0.025!).
        self.assertAlmostEqual(attr["attribution"]["ratesPerMs"]["allocsPerMs"], 100.0)


class TestRankingComparabilityComparisonAndMarkdown(unittest.TestCase):
    def _sample_report(self, label: str, scale: float) -> dict:
        counts = bv.parse_native_counts(
            "native_counts alloc_count=50000 free_count=50000 retain_count=200000 release_count=200000 "
            "frame_count=10000 frameless_count=2000 worker_count=0 frame_init_bytes=2000000 "
            "zero_init_bytes=500000 cow_count=200 copy_bytes=1500000 cow_bytes=1000000 "
            "opcode_count=400000 sync_count=10000 reload_count=5000\n"
        )
        return {
            "schemaVersion": bv.SCHEMA_VERSION,
            "label": label,
            "provenance": {
                "gitSha": "6df52c9206c1774550810919cc04bab4ba32ad57",
                "gitShortSha": "6df52c92",
                "gitDirty": False,
                "harnessSha256": "1" * 64,
                "os": "Linux",
                "arch": "x86_64",
                "osSummary": "Linux 7.0.0 (x86_64) glibc 2.43",
                "cpu": "Test CPU",
                "cores": 8,
                "glibcVersion": "2.43",
                "glibcBanner": "ldd (GNU libc) 2.43",
                "rustcVersion": "rustc 1.100.1",
                "goVersion": "go version go1.27.4 linux/amd64",
                "ccVersion": "cc (GCC) 14.2.0",
                "cliSha256": "deadbeef" * 8,
                "stage2Sha256": "cafebabe" * 8,
                "bridgeSha256": "feedface" * 8,
                "langarenaSha": "d16f6f6902c7",
                "externalSha": "5c9e6c6da4d3",
                "env": {"SHIKI_DATA_THREADS": "2", "RAYON_NUM_THREADS": "2"},
            },
            "settings": {
                "suites": ["langarena", "external", "collections", "native", "http"],
                "langarenaInput": "both",
                "warmup": 1,
                "iterations": 3,
                "langarenaRunIterations": 1,
                "attribute": True,
                "attributeTop": 10,
                "attributeInput": "test.js",
                "timeout": 300,
                "continueOnTimeout": True,
                "checkpointUsed": False,
                "httpConnections": 32,
                "httpLimit": 16,
                "httpWarmupSeconds": 1.0,
                "httpDurationSeconds": 2.0,
                "httpRounds": 3,
                "httpEndpoints": ["/plaintext", "/json", "/db", "/fortunes"],
            },
            "suites": {
                "langarena": {
                    "inputs": {
                        "run.js": {
                            "taskCount": 2,
                            "completedTaskCount": 2,
                            "timedOutTasks": [],
                            "resumedTaskCount": 0,
                            "warmup": 0,
                            "iterations": 1,
                            "shikiInternalSeconds": 85.0 * scale,
                            "goInternalSeconds": 2.0,
                            "goAllTasksSeconds": 2.0,
                            "totalRatioVsGo": 42.5 * scale,
                            "geomeanRatioVsGo": 20.0 * scale,
                            "geomeanLowerBoundRatioVsGo": 20.0 * scale,
                            "geomeanTaskCount": 2,
                            "within3xGoCount": 0,
                            "shikiPeakRssBytes": 16 * 1024 * 1024,
                            "goPeakRssBytes": None,
                            "tasks": {
                                "CSV::Parse": {
                                    "status": "ok",
                                    "timedOut": False,
                                    "resumed": False,
                                    "shikiSeconds": 80.0 * scale,
                                    "shikiPeakRssBytes": 16 * 1024 * 1024,
                                    "goSeconds": 1.0,
                                    "ratioVsGo": 80.0 * scale,
                                },
                                "Sort::Quick": {
                                    "status": "ok",
                                    "timedOut": False,
                                    "resumed": False,
                                    "shikiSeconds": 5.0 * scale,
                                    "shikiPeakRssBytes": 8 * 1024 * 1024,
                                    "goSeconds": 1.0,
                                    "ratioVsGo": 5.0 * scale,
                                },
                            },
                        }
                    },
                    "attribution": {
                        "CSV::Parse": {
                            "input": "test.js",
                            "rateElapsedMs": 12.0,
                            "counts": counts,
                            "attribution": bv.classify_bottlenecks(counts, 12.0),
                        }
                    },
                },
                "external": {
                    "programCount": 2,
                    "geomeanRatioVsGo": 10.0 * scale,
                    "programs": {
                        "clbg/k_nucleotide": {
                            "metric": "time",
                            "shikiWallMs": 400.0 * scale,
                            "goWallMs": 20.0,
                            "ratioVsGo": 20.0 * scale,
                            "shikiPeakRssBytes": 40 * 1024 * 1024,
                            "goPeakRssBytes": None,
                            "counts": counts,
                            "attribution": bv.classify_bottlenecks(counts, 400.0 * scale),
                        },
                        "scimark/scimark": {
                            "metric": "scimark_mflops",
                            "shikiWallMs": 10000.0,
                            "goWallMs": 10000.0,
                            "shikiMflops": 400.0 / scale,
                            "goMflops": 2000.0,
                            "ratioVsGo": 5.0 * scale,
                            "shikiPeakRssBytes": 4 * 1024 * 1024,
                            "goPeakRssBytes": None,
                        },
                    },
                },
                "collections": {
                    "cases": {
                        "map_accumulate": {
                            "fullMedianMs": 120.0 * scale,
                            "quarterMedianMs": 30.0 * scale,
                            "scalingRatio": 4.0,
                            "peakRssBytes": 4 * 1024 * 1024,
                        }
                    }
                },
                "native": {
                    "cases": {
                        "native/slots": {
                            "executionMedianMs": 20.0 * scale,
                            "processMedianMs": 23.0 * scale,
                            "peakRssBytes": 3 * 1024 * 1024,
                            "binaryBytes": 350000,
                        }
                    }
                },
                "http": {
                    "generator": "go-net-http",
                    "goReference": "benchmarks-shiki/techempower/go",
                    "connections": 32,
                    "concurrentLimit": 16,
                    "warmupSeconds": 1.0,
                    "durationSeconds": 2.0,
                    "rounds": 3,
                    "endpoints": {
                        "/plaintext": {
                            "servers": {
                                "shiki_serve_async": {
                                    "rpsMedian": 10000.0 / scale,
                                    "rpsMin": 9500.0 / scale,
                                    "rpsMax": 10500.0 / scale,
                                    "p50MedianMs": 2.5,
                                    "p99MedianMs": 5.0,
                                },
                                "shiki_serve_concurrent": {
                                    "rpsMedian": 25000.0 / scale,
                                    "rpsMin": 24000.0 / scale,
                                    "rpsMax": 26000.0 / scale,
                                    "p50MedianMs": 1.1,
                                    "p99MedianMs": 2.2,
                                },
                                "go": {
                                    "rpsMedian": 100000.0,
                                    "rpsMin": 98000.0,
                                    "rpsMax": 102000.0,
                                    "p50MedianMs": 0.2,
                                    "p99MedianMs": 0.8,
                                },
                            },
                            "ratios": {
                                "concurrentVsAsync": 2.5,
                                "goVs_shiki_serve_async": 10.0 * scale,
                                "goVs_shiki_serve_concurrent": 4.0 * scale,
                            },
                        }
                    },
                },
            },
        }

    def test_comparability_check(self):
        base = self._sample_report("baseline-a", 1.0)
        curr = self._sample_report("baseline-b", 0.5)
        self.assertEqual(bv.check_comparability(base, curr), [])

        # Mutate glibc, runtime env, iterations, and Go HTTP reference.
        curr["provenance"]["glibcVersion"] = "2.39"
        curr["provenance"]["env"]["SHIKI_DATA_THREADS"] = "4"
        curr["settings"]["iterations"] = 5
        curr["suites"]["http"]["goReference"] = "benchmarks/v012/http/go_server.go"
        issues = bv.check_comparability(base, curr)
        self.assertEqual(len(issues), 4)
        joined = "\n".join(issues)
        self.assertIn("glibcVersion", joined)
        self.assertIn("SHIKI_DATA_THREADS", joined)
        self.assertIn("settings.iterations", joined)
        self.assertIn("http.goReference", joined)

    def test_timeout_comparison_common_completed_and_transitions(self):
        base = self._sample_report("baseline-a", 1.0)
        curr = self._sample_report("baseline-b", 0.5)
        # Maze::Generator timed out in baseline-a, but passes in baseline-b at 10x.
        # Even though Maze::Generator is 10x in current, common-completed geomean must ONLY
        # compare {CSV::Parse, Sort::Quick} (20x -> 10x, exact 2.0x speedup) and list
        # Maze::Generator in resolvedTimeouts!
        base["suites"]["langarena"]["inputs"]["run.js"]["tasks"]["Maze::Generator"] = {
            "status": "timeout",
            "timedOut": True,
            "timeoutSeconds": 300,
            "shikiSeconds": None,
            "goSeconds": 1.0,
            "ratioVsGo": None,
            "lowerBoundRatioVsGo": 300.0,
        }
        curr["suites"]["langarena"]["inputs"]["run.js"]["tasks"]["Maze::Generator"] = {
            "status": "ok",
            "timedOut": False,
            "shikiSeconds": 10.0,
            "goSeconds": 1.0,
            "ratioVsGo": 10.0,
        }
        comp = bv.compare_reports(base, curr)
        ldiff = comp["langarena"]["run.js"]
        self.assertEqual(ldiff["commonCompletedTaskCount"], 2)
        self.assertAlmostEqual(ldiff["baselineGeomeanVsGo"], 20.0)
        self.assertAlmostEqual(ldiff["currentGeomeanVsGo"], 10.0)
        self.assertAlmostEqual(ldiff["geomeanSpeedup"], 2.0)
        self.assertEqual(ldiff["timeoutTransitions"]["resolvedTimeouts"], ["Maze::Generator"])
        self.assertEqual(ldiff["timeoutTransitions"]["newTimeouts"], [])
        self.assertEqual(ldiff["timeoutTransitions"]["stillTimedOut"], [])

    def test_rank_slowest_vs_go_and_markdown(self):
        base = self._sample_report("baseline-a", 1.0)
        curr = self._sample_report("baseline-b", 0.5)
        base["suites"]["langarena"]["inputs"]["run.js"]["tasks"]["Maze::Generator"] = {
            "status": "timeout",
            "timedOut": True,
            "timeoutSeconds": 300,
            "shikiSeconds": None,
            "goSeconds": 1.0,
            "ratioVsGo": None,
            "lowerBoundRatioVsGo": 300.0,
        }
        base["suites"]["langarena"]["inputs"]["run.js"]["timedOutTasks"] = ["Maze::Generator"]
        base["suites"]["langarena"]["inputs"]["run.js"]["completedTaskCount"] = 2
        base["suites"]["langarena"]["inputs"]["run.js"]["taskCount"] = 3
        base["suites"]["langarena"]["inputs"]["run.js"]["geomeanLowerBoundRatioVsGo"] = 49.32

        top = bv.rank_slowest_vs_go(base, top_n=10)
        self.assertEqual(top[0]["workload"], "Maze::Generator")
        self.assertTrue(top[0]["timedOut"])
        self.assertEqual(top[1]["workload"], "CSV::Parse")

        md = bv.render_markdown(base)
        self.assertIn("working tree: clean", md)
        self.assertIn("TIMEOUT (>300s)", md)
        self.assertIn("timed out (1): Maze::Generator", md)
        self.assertIn(">=49.32x", md)
        self.assertIn("--timeout 300 --continue-on-timeout", md)
        self.assertIn("Copy (CoW subset)", md)
        self.assertIn("Unexplained", md)
        self.assertIn("counter estimates", md)
        self.assertIn("Running Baseline B", md)
        self.assertIn("100,000 rows", md)
        self.assertIn("VmHWM", md)

        comp = bv.compare_reports(base, curr)
        curr["comparison"] = comp
        md2 = bv.render_markdown(curr)
        self.assertIn("Comparison vs `baseline-a`", md2)
        self.assertIn("common-completed geomean vs Go", md2)


class TestHttpVerificationAndLifecycle(unittest.TestCase):
    def test_verify_http_endpoints_and_fortunes_canonical(self):
        canonical = bv.expected_fortunes_html()
        self.assertEqual(canonical.count("<tr><td>"), 13)
        self.assertIn("&lt;script&gt;", canonical)
        self.assertNotIn("<script>", canonical)
        self.assertIn("Additional fortune added at request time.", canonical)

        state = {"server_header": "Shiki", "fortunes_body": canonical}

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def do_GET(self):
                if self.path == "/plaintext":
                    body, ct, code = b"Hello, World!", "text/plain; charset=utf-8", 200
                elif self.path == "/json":
                    body, ct, code = b'{"message":"Hello, World!"}', "application/json", 200
                elif self.path == "/db":
                    body, ct, code = b'{"id":42,"randomnumber":99}', "application/json", 200
                elif self.path == "/fortunes":
                    body, ct, code = state["fortunes_body"].encode("utf-8"), "text/html; charset=utf-8", 200
                else:
                    body, ct, code = b"", "text/plain", 404
                self.send_response_only(code)
                self.send_header("Server", state["server_header"])
                self.send_header("Content-Type", ct)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            eps = ["/plaintext", "/json", "/db", "/fortunes"]
            self.assertIsNone(bv._verify_http_endpoints(port, eps, expected_server="Shiki"))

            # Wrong Server header must fail.
            state["server_header"] = "OtherServer"
            err = bv._verify_http_endpoints(port, eps, expected_server="Shiki")
            self.assertIsNotNone(err)
            self.assertIn("Server header", err)

            # Wrong /fortunes body (e.g. missing row or wrong sort order) must fail.
            state["server_header"] = "Shiki"
            state["fortunes_body"] = "<!DOCTYPE html><html><body>&lt;script&gt;</body></html>"
            err2 = bv._verify_http_endpoints(port, eps, expected_server="Shiki")
            self.assertIsNotNone(err2)
            self.assertIn("/fortunes", err2)
        finally:
            srv.shutdown()
            srv.server_close()

    def test_with_http_server_does_not_retry_visit_oserror_and_cleans_up(self):
        # Start a tiny real TCP listener subprocess, raise OSError inside visit(port),
        # and assert visit() is called exactly once (NOT retried) and the child is reaped.
        port = bv._free_port()
        py_server = (
            "import socket, time; "
            f"s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); "
            f"s.bind(('127.0.0.1', {port})); s.listen(4); "
            "time.sleep(60)"
        )
        calls = [0]

        def failing_visit(_port):
            calls[0] += 1
            raise OSError("simulated measurement socket error")

        with self.assertRaisesRegex(OSError, "simulated measurement socket error"):
            bv._with_http_server([sys.executable, "-c", py_server], Path.cwd(), port, failing_visit)
        self.assertEqual(calls[0], 1)

    def test_seed_techempower_db_and_scaling(self):
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "techempower.sqlite3"
            bv.seed_techempower_db(db)
            conn = sqlite3.connect(str(db))
            world_count = conn.execute("SELECT COUNT(*) FROM world").fetchone()[0]
            fortune_count = conn.execute("SELECT COUNT(*) FROM fortune").fetchone()[0]
            xss_row = conn.execute("SELECT message FROM fortune WHERE id = 11").fetchone()[0]
            conn.close()
            self.assertEqual(world_count, 10000)
            self.assertEqual(fortune_count, 12)
            self.assertIn("<script>", xss_row)

        src = "fn main() {\n  let n = 400000\n  println(n)\n}\n"
        self.assertIn("let n = 100000", bv._scaled_collection_source(src, 4))


if __name__ == "__main__":
    unittest.main()
