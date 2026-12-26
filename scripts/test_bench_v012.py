#!/usr/bin/env python3
"""Unit tests for the v0.12.0 baseline & bottleneck attribution harness (Issue #765)."""
from __future__ import annotations

import getpass
import json
import math
import os
import platform
import socket
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import bench_v012 as bv  # noqa: E402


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

    def test_collect_provenance_has_no_leaks(self):
        prov = bv.collect_provenance()
        blob = json.dumps(prov)
        self.assertIn("gitSha", prov)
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

        # Checksum error must fail validation.
        bad = text.replace("OK in 3.500s", "ERR[actual=1, expected=2] in 3.500s").replace("2, 2, 0", "2, 1, 1")
        ok2, _, _ = bv.parse_langarena_output(bad, ["Binarytrees::Obj", "CSV::Parse"])
        self.assertFalse(ok2)

        # Missing task or wrong order must fail validation.
        ok3, _, _ = bv.parse_langarena_output(text, ["CSV::Parse", "Binarytrees::Obj"])
        self.assertFalse(ok3)

    def test_parse_native_counts_full_and_basic(self):
        full_stderr = (
            "alloc_count=1000 free_count=1000\n"
            "retain_count=500 release_count=1500\n"
            "native_counts alloc_count=1000 free_count=1000 retain_count=500 release_count=1500 "
            "malloc_count=10 malloc_bytes=4096 calloc_count=990 calloc_bytes=64000 "
            "realloc_count=2 realloc_bytes=1024 payload_bytes=32000 zero_init_bytes=16000 "
            "frame_count=200 chunk_count=1 chunk_reuse_count=0 frame_init_bytes=48000 "
            "copy_bytes=8192 cow_count=4 cow_bytes=2048 opcode_count=10000 worker_count=0 "
            "frameless_count=800 sync_count=120 reload_count=80 vector_checks_elided=5 "
            "inline_count=12 reuse_candidate_count=10 reuse_hit_count=7 "
            "reuse_shared_count=2 reuse_incompatible_count=1 reuse_abandoned_count=0 folded_checks=3\n"
        )
        parsed = bv.parse_native_counts(full_stderr)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["derived"]["leaked_allocs"], 0)
        self.assertEqual(parsed["derived"]["rc_ops"], 2000)
        self.assertAlmostEqual(parsed["derived"]["frameless_rate"], 0.8)
        self.assertEqual(parsed["derived"]["total_alloc_bytes"], 4096 + 64000 + 1024)
        self.assertEqual(parsed["derived"]["total_copy_bytes"], 8192 + 2048)
        self.assertEqual(parsed["derived"]["total_zero_bytes"], 48000 + 16000)

        basic_stderr = "alloc_count=50 free_count=48\nretain_count=10 release_count=12\n"
        basic = bv.parse_native_counts(basic_stderr)
        self.assertIsNotNone(basic)
        self.assertEqual(basic["derived"]["leaked_allocs"], 2)
        self.assertEqual(basic["derived"]["rc_ops"], 22)

        # Negative counter must be rejected.
        self.assertIsNone(bv.parse_native_counts("native_counts alloc_count=-1 free_count=0\n"))
        self.assertIsNone(bv.parse_native_counts("nothing relevant here\n"))

    def test_classify_bottlenecks(self):
        # CoW + copy dominated
        cow_counts = bv.parse_native_counts(
            "native_counts alloc_count=10 free_count=10 retain_count=20 release_count=20 "
            "frame_count=5 frameless_count=5 worker_count=0 frame_init_bytes=128 zero_init_bytes=0 "
            "cow_count=5000 cow_bytes=10485760 copy_bytes=4194304 opcode_count=100 sync_count=0 reload_count=0\n"
        )
        attr = bv.classify_bottlenecks(cow_counts, elapsed_ms=100.0)
        self.assertEqual(attr["primary"][0], "cow_copy")
        self.assertGreater(attr["ratesPerMs"]["cowCopyKiBPerMs"], 100.0)

        # Leak tagging
        leak_counts = bv.parse_native_counts("alloc_count=10 free_count=7\nretain_count=0 release_count=0\n")
        attr_leak = bv.classify_bottlenecks(leak_counts, elapsed_ms=10.0)
        self.assertIn("memory_leak", attr_leak["primary"])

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


class TestRankingComparisonAndMarkdown(unittest.TestCase):
    def _sample_report(self, label: str, scale: float) -> dict:
        counts = bv.parse_native_counts(
            "native_counts alloc_count=50000 free_count=50000 retain_count=200000 release_count=200000 "
            "frame_count=10000 frameless_count=2000 worker_count=0 frame_init_bytes=2000000 "
            "zero_init_bytes=500000 cow_count=200 cow_bytes=1000000 copy_bytes=500000 "
            "opcode_count=400000 sync_count=10000 reload_count=5000\n"
        )
        return {
            "schemaVersion": bv.SCHEMA_VERSION,
            "label": label,
            "provenance": {
                "gitSha": "6df52c9206c1774550810919cc04bab4ba32ad57",
                "gitShortSha": "6df52c92",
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
                "env": {"SHIKI_DATA_THREADS": "2"},
            },
            "suites": {
                "langarena": {
                    "inputs": {
                        "run.js": {
                            "taskCount": 2,
                            "warmup": 1,
                            "iterations": 1,
                            "shikiInternalSeconds": 100.0 * scale,
                            "goInternalSeconds": 2.0,
                            "totalRatioVsGo": 50.0 * scale,
                            "geomeanRatioVsGo": 20.0 * scale,
                            "geomeanTaskCount": 2,
                            "within3xGoCount": 0,
                            "shikiPeakRssBytes": 16 * 1024 * 1024,
                            "goPeakRssBytes": 12 * 1024 * 1024,
                            "tasks": {
                                "CSV::Parse": {
                                    "shikiSeconds": 80.0 * scale,
                                    "goSeconds": 1.0,
                                    "ratioVsGo": 80.0 * scale,
                                },
                                "Sort::Quick": {
                                    "shikiSeconds": 5.0 * scale,
                                    "goSeconds": 1.0,
                                    "ratioVsGo": 5.0 * scale,
                                },
                            },
                        }
                    },
                    "attribution": {
                        "CSV::Parse": {
                            "counts": counts,
                            "attribution": bv.classify_bottlenecks(counts, 80000.0 * scale),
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
                            "goPeakRssBytes": 18 * 1024 * 1024,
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
                            "goPeakRssBytes": 10 * 1024 * 1024,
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

    def test_rank_slowest_vs_go(self):
        rep = self._sample_report("baseline-a", 1.0)
        top = bv.rank_slowest_vs_go(rep, top_n=10)
        self.assertEqual(top[0]["workload"], "CSV::Parse")
        self.assertEqual(top[1]["workload"], "clbg/k_nucleotide")
        self.assertEqual(top[0]["ratioVsGo"], 80.0)

        # Timed-out tasks must rank above finite ratios and render clearly in Markdown.
        rep["suites"]["langarena"]["inputs"]["run.js"]["tasks"]["Maze::Generator"] = {
            "status": "timeout",
            "timedOut": True,
            "timeoutSeconds": 300,
            "shikiSeconds": None,
            "goSeconds": 0.5,
            "ratioVsGo": None,
        }
        rep["suites"]["langarena"]["inputs"]["run.js"]["timedOutTasks"] = ["Maze::Generator"]
        rep["suites"]["langarena"]["inputs"]["run.js"]["completedTaskCount"] = 2
        top2 = bv.rank_slowest_vs_go(rep, top_n=10)
        self.assertEqual(top2[0]["workload"], "Maze::Generator")
        self.assertTrue(top2[0]["timedOut"])
        md = bv.render_markdown(rep)
        self.assertIn("TIMEOUT (>300s)", md)
        self.assertIn("timed out (1): Maze::Generator", md)

    def test_compare_reports_and_markdown(self):
        base = self._sample_report("baseline-a", 1.0)
        curr = self._sample_report("baseline-b", 0.5)
        comp = bv.compare_reports(base, curr)
        self.assertAlmostEqual(comp["langarena"]["run.js"]["geomeanSpeedup"], 2.0)
        self.assertAlmostEqual(comp["external"]["programs"]["scimark/scimark"]["speedup"], 2.0)
        self.assertAlmostEqual(comp["collections"]["map_accumulate"]["speedup"], 2.0)
        self.assertAlmostEqual(comp["http"]["/plaintext"]["shiki_serve_concurrent"]["speedup"], 2.0)

        curr["comparison"] = comp
        md = bv.render_markdown(curr)
        self.assertIn("# v0.12.0 Performance Report — baseline-b", md)
        self.assertIn("CSV::Parse", md)
        self.assertIn("shiki_serve_async", md)
        self.assertIn("shiki_serve_concurrent", md)
        self.assertIn("Running Baseline B", md)
        self.assertIn("Comparison vs `baseline-a`", md)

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
