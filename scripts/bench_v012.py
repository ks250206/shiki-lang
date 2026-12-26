#!/usr/bin/env python3
"""v0.12.0 Performance Baseline & Bottleneck Attribution Harness (#765).

Measures Shiki Stage 2 Native AOT (`--pipeline core`) against Go references and
in-repo benchmarks under fixed machine/toolchain provenance, and attributes
bottlenecks using `SHIKI_NATIVE_COUNTS=full` (plus optional `perf stat`).

Two-stage protocol (Issue #765 / Epic #764):
  - Baseline A: before Track 0 PRs (#787, #789, #767)
  - Baseline B: after Track 0 PRs, with Top-10 bottleneck attribution
  - Phase 1-4:  re-measure with `--compare benchmarks/v012/baseline-a.json`

Examples:
  # Quick in-repo smoke (LangArena test.js + collections + native + HTTP)
  python3 -B scripts/bench_v012.py --cli target/release/shiki --suites langarena,collections,native,http

  # Full Baseline A / Baseline B with Go references + Top-10 attribution
  python3 -B scripts/bench_v012.py --label baseline-b --cli target/release/shiki \\
      --langarena /path/to/LangArena --langarena-input both \\
      --external /path/to/benchmarks-shiki --attribute --attribute-top 10 \\
      --compare benchmarks/v012/baseline-a.json \\
      --json benchmarks/v012/baseline-b.json --markdown benchmarks/v012/baseline-b.md
"""
from __future__ import annotations

import argparse
import getpass
import http.client
import importlib.util
import json
import math
import os
import platform
import random
import re
import shutil
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import native_measure  # noqa: E402
from native_measure import (  # noqa: E402
    ROOT,
    build as native_build,
    clean_env,
    cpu_name,
    execute as native_execute,
    file_digest,
    kill as kill_proc,
    observed,
    summary as stats_summary,
)

SCHEMA_VERSION = 2
LANGARENA_PINNED_SHA = "d16f6f6"
EXTERNAL_PINNED_SHA = "5c9e6c6"
ARENA_DIR = ROOT / "benchmarks" / "langarena"
COLLECTIONS_DIR = ROOT / "benchmarks" / "collections"
V012_HTTP_DIR = ROOT / "benchmarks" / "v012" / "http"

TASK_RE = re.compile(r"^(\S+): (\S+) in ([0-9.]+)s$", re.M)
SUMMARY_RE = re.compile(r"^Summary: ([0-9.]+)s?, (\d+), (\d+), (\d+)$", re.M)
GLIBC_VER_RE = re.compile(r"\b(\d+\.\d+(?:\.\d+)?)\s*$")
SIMPLE_COUNT_RE = re.compile(r"\b([a-z0-9_]+)=(\d+)\b")
IMAGE_PEAK_RE = re.compile(r"\bimage_peak_bytes=(\d+)\b")
GO_FLAGS = ["-gcflags=all=-d=fmahash=n"] if platform.machine() in ("arm64", "aarch64") else []

COLLECTIONS_CASES = {
    "map_accumulate": "575828121\n",
    "map_remove": "1799997\n",
    "set_update": "3070000\n",
    "map_nested": "50751\n",
}

NATIVE_CASES = [
    ("native/slots", "benchmarks/native/baseline/slots.shiki", "499964\n"),
    ("native/arrays", "benchmarks/native/baseline/arrays.shiki", "1413788180\n"),
    ("native/adt", "benchmarks/native/baseline/adt.shiki", "502500\n"),
    ("native/parallel", "benchmarks/native/baseline/parallel.shiki", "1048576\n"),
    ("native/value_adt", "benchmarks/native/value_adt.shiki", "100883\n9424000\n"),
    (
        "native/value_text",
        "benchmarks/native/value_text.shiki",
        "52200\ncount=400\nelse=400\nfn=400\nif=400\nlet=400\nmatch=400\n"
        "price=400\nreturn=400\ntax=400\ntotal_sum=400\n雪=400\n",
    ),
    (
        "regression/iterators",
        "benchmarks/regression/iterators.shiki",
        "2363638\n(0, 50000, 100002, 26999, 6000)\n",
    ),
    (
        "regression/containers",
        "benchmarks/regression/containers.shiki",
        '(20000, 39998, 20000, "state", 200119024)\n(50, 400, 207)\n',
    ),
    (
        "regression/text",
        "benchmarks/regression/text.shiki",
        "(14890, 8834817, 8001, 12003, 1602000)\n",
    ),
    (
        "regression/json",
        "benchmarks/regression/json.shiki",
        '(152788, 2000, 499750, "item 7", Some(2))\n',
    ),
]

HTTP_ENDPOINTS = {
    "/plaintext": {
        "content_type": "text/plain",
        "exact_body": "Hello, World!",
        "contains": None,
        "needs_db": False,
    },
    "/json": {
        "content_type": "application/json",
        "exact_body": '{"message":"Hello, World!"}',
        "contains": None,
        "needs_db": False,
    },
    "/db": {
        "content_type": "application/json",
        "exact_body": None,
        "contains": '"randomnumber":',
        "needs_db": True,
    },
    "/fortunes": {
        "content_type": "text/html",
        "exact_body": None,
        "contains": "&lt;script&gt;",
        "needs_db": True,
    },
}

FORTUNES_SEED = [
    (1, "fortune: No such file or directory"),
    (2, "A computer scientist is someone who fixes things that aren't broken."),
    (3, "After enough decimal places, nobody gives a damn."),
    (4, "A bad random number generator: 1, 1, 1, 1, 1, 4.33e+67, 1, 1, 1"),
    (5, "A computer program does what you tell it to do, not what you want it to do."),
    (6, "Emacs is a nice operating system, but I prefer UNIX. — Tom Christaensen"),
    (7, "Any program that runs right is obsolete."),
    (8, "A list is only as strong as its weakest link. — Donald Knuth"),
    (9, "Feature: A bug with seniority."),
    (10, "Computers make very fast, very accurate mistakes."),
    (11, '<script>alert("This should not be displayed in a browser alert box.");</script>'),
    (12, "フレームワークのベンチマーク"),
]

ENV_PROVENANCE_KEYS = (
    "SHIKI_DATA_THREADS",
    "SHIKI_CRANELIFT_OPT_LEVEL",
    "SHIKI_OPT_DISABLE",
    "SHIKI_NATIVE_OPT_ENABLE",
    "SHIKI_NATIVE_OPT_DISABLE",
    "RAYON_NUM_THREADS",
)


# --- Privacy sanitization & provenance ------------------------------------------------------------

def _sensitive_tokens() -> list[tuple[str, str]]:
    """Collect local home directory, username, and hostname tokens to redact."""
    tokens: list[tuple[str, str]] = []
    home = os.path.expanduser("~")
    if home and home not in ("/", "~", "\\"):
        tokens.append((home, "<HOME>"))
        tokens.append((home.replace("\\", "/"), "<HOME>"))
    for raw_host in (platform.node(), socket.gethostname()):
        if raw_host and len(raw_host) >= 3 and raw_host.lower() not in ("localhost", "linux"):
            tokens.append((raw_host, "<HOST>"))
            short_host = raw_host.split(".")[0]
            if short_host and len(short_host) >= 3 and short_host != raw_host:
                tokens.append((short_host, "<HOST>"))
    try:
        user = getpass.getuser()
    except Exception:
        user = os.environ.get("USER") or os.environ.get("USERNAME") or ""
    if user and len(user) >= 3 and user.lower() not in ("root", "user", "admin", "runner"):
        for root in ("/home", "/Users"):
            tokens.append((f"{root}/{user}", "<HOME>"))
        tokens.append((user, "<USER>"))
    # Sort longest first so full paths replace before embedded usernames.
    seen: set[str] = set()
    ordered: list[tuple[str, str]] = []
    for needle, repl in sorted(tokens, key=lambda pair: len(pair[0]), reverse=True):
        if needle not in seen:
            seen.add(needle)
            ordered.append((needle, repl))
    return ordered


def sanitize_text(text: str | None) -> str | None:
    if text is None:
        return None
    out = text
    for needle, repl in _sensitive_tokens():
        if needle in out:
            out = out.replace(needle, repl)
    return out


def sanitize_obj(obj):
    if isinstance(obj, str):
        return sanitize_text(obj)
    if isinstance(obj, list):
        return [sanitize_obj(v) for v in obj]
    if isinstance(obj, dict):
        return {k: sanitize_obj(v) for k, v in obj.items()}
    return obj


def _cmd_first_line(args: list[str]) -> str | None:
    try:
        out = subprocess.check_output(args, stderr=subprocess.STDOUT, text=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        return None
    lines = [line.strip() for line in out.splitlines() if line.strip()]
    return sanitize_text(lines[0]) if lines else None


def parse_glibc_version(ldd_first_line: str | None = None) -> tuple[str | None, str | None]:
    """Return (version, banner) for glibc on Linux, or platform.libc_ver() fallback."""
    banner = ldd_first_line if ldd_first_line is not None else _cmd_first_line(["ldd", "--version"])
    if banner:
        m = GLIBC_VER_RE.search(banner)
        if m:
            return m.group(1), sanitize_text(banner)
    lib, ver = platform.libc_ver()
    if ver:
        return ver, f"{lib} {ver}".strip()
    return None, sanitize_text(banner)


def detect_cpu_model() -> str:
    if sys.platform == "linux" and Path("/proc/cpuinfo").is_file():
        for line in Path("/proc/cpuinfo").read_text(errors="replace").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    return cpu_name()


def git_head_sha(folder: Path) -> str | None:
    try:
        return subprocess.check_output(
            ["git", "-C", str(folder), "rev-parse", "HEAD"],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=10,
        ).strip()
    except (OSError, subprocess.SubprocessError):
        return None


def git_is_dirty(folder: Path) -> bool | None:
    """Return True if tracked files have uncommitted changes, False if clean, None if not git."""
    try:
        out = subprocess.check_output(
            ["git", "-C", str(folder), "status", "--porcelain", "--untracked-files=no"],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=10,
        ).strip()
        return bool(out)
    except (OSError, subprocess.SubprocessError):
        return None


def verify_pinned_checkout(folder: Path, expected_prefix: str, allow_unpinned: bool = False) -> str:
    head = git_head_sha(folder)
    if not head:
        raise SystemExit(f"{folder}: not a git checkout")
    if not allow_unpinned and not head.startswith(expected_prefix):
        raise SystemExit(f"{folder}: expected commit {expected_prefix}, found {head}")
    if not allow_unpinned:
        dirty = subprocess.check_output(
            ["git", "-C", str(folder), "status", "--porcelain", "--untracked-files=no"],
            text=True,
        ).strip()
        if dirty:
            raise SystemExit(f"{folder}: tracked files are locally modified")
    return head


def collect_provenance(
    cli: Path | None = None,
    stage2: Path | None = None,
    langarena_dir: Path | None = None,
    external_dir: Path | None = None,
) -> dict:
    """Collect fixed machine and toolchain provenance without hostnames or home paths."""
    sha = git_head_sha(ROOT)
    dirty = git_is_dirty(ROOT)
    glibc_ver, glibc_banner = parse_glibc_version()
    os_name = platform.system()
    kernel = platform.release()
    arch = platform.machine()
    # Build OS/kernel summary explicitly without platform.node() or uname -n.
    os_summary = f"{os_name} {kernel} ({arch})"
    if glibc_ver:
        os_summary += f" glibc {glibc_ver}"

    stage2_sha = None
    bridge_sha = None
    if stage2 and stage2.is_file():
        stage2_sha = file_digest(stage2)
        bridge_name = {
            "darwin": "libshiki_compiler.dylib",
            "win32": "shiki_compiler.dll",
        }.get(sys.platform, "libshiki_compiler.so")
        bridge = stage2.resolve().with_name(bridge_name)
        if bridge.is_file():
            bridge_sha = file_digest(bridge)

    provenance = {
        "gitSha": sha,
        "gitShortSha": sha[:8] if sha else None,
        "gitDirty": dirty,
        "harnessSha256": file_digest(Path(__file__).resolve()),
        "rustcVersion": _cmd_first_line(["rustc", "--version"]),
        "goVersion": _cmd_first_line(["go", "version"]),
        "ccVersion": _cmd_first_line([os.environ.get("CC", "cc"), "--version"]),
        "glibcVersion": glibc_ver,
        "glibcBanner": glibc_banner,
        "os": os_name,
        "kernelRelease": kernel,
        "arch": arch,
        "osSummary": os_summary,
        "cpu": detect_cpu_model(),
        "cores": os.cpu_count(),
        "cliSha256": file_digest(cli) if cli and cli.is_file() else None,
        "stage2Sha256": stage2_sha,
        "bridgeSha256": bridge_sha,
        "langarenaSha": git_head_sha(langarena_dir) if langarena_dir else None,
        "externalSha": git_head_sha(external_dir) if external_dir else None,
        "env": {k: os.environ.get(k) for k in ENV_PROVENANCE_KEYS},
    }
    return sanitize_obj(provenance)


# --- Math, parsing & bottleneck attribution -------------------------------------------------------

def geometric_mean(values: list[float]) -> float | None:
    valid = [v for v in values if v is not None and math.isfinite(v) and v > 0.0]
    if not valid:
        return None
    return math.exp(sum(math.log(v) for v in valid) / len(valid))


def parse_langarena_output(text: str, expected_names: list[str]) -> tuple[bool, dict[str, float], float | None]:
    """Validate that all LangArena tasks ran in order with OK checksums."""
    found = TASK_RE.findall(text)
    summary_m = SUMMARY_RE.search(text)
    ok = (
        [name for name, _, _ in found] == expected_names
        and all(status == "OK" for _, status, _ in found)
        and summary_m is not None
        and summary_m.groups()[1:] == (str(len(expected_names)), str(len(expected_names)), "0")
    )
    tasks = {name: float(secs) for name, _, secs in found}
    total = float(summary_m.group(1)) if summary_m else None
    return ok, tasks, total


def parse_image_peak_bytes(stderr_text: str, wait_rss: int | None) -> int | None:
    """Prefer in-image VmHWM from `SHIKI_NATIVE_TIMINGS=1`; avoid Linux wait4 parent floor."""
    m = IMAGE_PEAK_RE.search(stderr_text)
    if m:
        val = int(m.group(1))
        if val > 0:
            return val
    if sys.platform != "linux" and wait_rss:
        return wait_rss
    return None


# Frame chunk minimum allocation size in crates/shiki-rt/c/collections.c:
# `sizeof(Chunk) + max(bytes, 256 * 1024)` where sizeof(Chunk) == 40 on 64-bit.
FRAME_CHUNK_MIN_BYTES = 256 * 1024 + 40


def parse_native_counts(stderr_text: str) -> dict | None:
    """Parse `SHIKI_NATIVE_COUNTS=full` or `SHIKI_NATIVE_COUNTS=1` stderr output.

    Counter relationships follow `crates/shiki-rt/c/memory.c` & `collections.c`:
      - `cow_bytes` is a subset of `copy_bytes` (never summed with `copy_bytes`).
      - `zero_init_bytes` tracks successful `calloc` bytes (heap zero-init),
        distinct from `frame_init_bytes` (`memset` of frame slots).
      - Frame chunks (`chunk_count`) are allocated via `rt_malloc`, so estimated
        frame-chunk bytes are separated from non-frame heap `malloc_bytes`.
    """
    counts: dict[str, int] = {}
    full_lines = [
        line for line in stderr_text.splitlines() if line.startswith("native_counts ")
    ]
    if full_lines:
        raw = full_lines[-1].removeprefix("native_counts ").strip()
        for token in raw.split():
            if "=" not in token:
                continue
            key, val = token.split("=", 1)
            try:
                counts[key] = int(val)
            except ValueError:
                return None
    else:
        for line in stderr_text.splitlines():
            if any(
                tag in line
                for tag in ("alloc_count=", "free_count=", "retain_count=", "release_count=")
            ):
                for key, val in SIMPLE_COUNT_RE.findall(line):
                    counts[key] = int(val)
    if not counts:
        return None
    if min(counts.values()) < 0:
        return None

    alloc = counts.get("alloc_count", 0)
    free = counts.get("free_count", 0)
    retain = counts.get("retain_count", 0)
    release = counts.get("release_count", 0)
    frames = counts.get("frame_count", 0)
    workers = counts.get("worker_count", 0)
    frameless = counts.get("frameless_count", 0)
    total_calls = max(frames - workers, 0) + frameless

    malloc_bytes = counts.get("malloc_bytes", 0)
    calloc_bytes = counts.get("calloc_bytes", 0)
    realloc_bytes = counts.get("realloc_bytes", 0)
    chunk_count = counts.get("chunk_count", 0)
    frame_chunk_bytes_est = min(malloc_bytes, chunk_count * FRAME_CHUNK_MIN_BYTES)
    non_frame_malloc_bytes_est = max(malloc_bytes - frame_chunk_bytes_est, 0)

    copy_bytes = counts.get("copy_bytes", 0)
    cow_bytes = counts.get("cow_bytes", 0)
    non_cow_copy_bytes = max(copy_bytes - cow_bytes, 0)
    frame_init_bytes = counts.get("frame_init_bytes", 0)
    heap_zero_init_bytes = counts.get("zero_init_bytes", 0)

    derived = {
        "leaked_allocs": alloc - free,
        "rc_ops": retain + release,
        "total_calls": total_calls,
        "frameless_rate": (frameless / total_calls) if total_calls > 0 else None,
        "total_allocator_bytes": malloc_bytes + calloc_bytes + realloc_bytes,
        "frame_chunk_bytes_est": frame_chunk_bytes_est,
        "non_frame_malloc_bytes_est": non_frame_malloc_bytes_est,
        "heap_alloc_bytes": non_frame_malloc_bytes_est + calloc_bytes + realloc_bytes,
        "frame_init_bytes": frame_init_bytes,
        "heap_zero_init_bytes": heap_zero_init_bytes,
        "copy_bytes": copy_bytes,
        "cow_bytes": cow_bytes,
        "non_cow_copy_bytes": non_cow_copy_bytes,
    }
    return {"raw": counts, "derived": derived}


def classify_bottlenecks(parsed_counts: dict | None, elapsed_ms: float | None = None,
                         *, rate_elapsed_ms: float | None = None) -> dict:
    """Estimate wall-time shares using heuristic ns weights, never sampled CPU time."""
    if not parsed_counts:
        return {"source": "counter_estimate", "status": "unmeasured", "primary": ["unmeasured"], "shares": {},
                "ratesPerMs": {}, "reuseHitRate": None}
    raw = parsed_counts["raw"]
    derived = parsed_counts["derived"]

    frame_init_bytes = derived["frame_init_bytes"]
    heap_zero_bytes = derived["heap_zero_init_bytes"]
    copy_bytes = derived["copy_bytes"]
    cow_bytes = derived["cow_bytes"]
    rc_ops = derived["rc_ops"]
    alloc_count = raw.get("alloc_count", 0)
    heap_alloc_bytes = derived["heap_alloc_bytes"]
    opcode_count = raw.get("opcode_count", 0)
    sync_reload = raw.get("sync_count", 0) + raw.get("reload_count", 0)
    frame_count = raw.get("frame_count", 0)
    cow_count = raw.get("cow_count", 0)

    # Heuristic cost-weighted attribution scores (disjoint, non-double-counted categories):
    # - frame_init: frame creation + frame slot memset (`frame_init_bytes` only)
    # - cow_copy:   `copy_bytes` total (already includes `cow_bytes` subset) + CoW overhead per event
    # - rc_traffic: retain + release ops
    # - heap_alloc: non-frame heap allocations + `calloc` zero-init (`zero_init_bytes` only here)
    # - opcode_sync: runtime opcodes + slot sync/reload traffic
    scores = {
        "frame_init": frame_count * 12.0 + (frame_init_bytes / 64.0) * 4.0,
        "cow_copy": cow_count * 50.0 + (copy_bytes / 64.0) * 4.0,
        "rc_traffic": rc_ops * 6.0,
        "heap_alloc": (
            alloc_count * 40.0
            + (heap_alloc_bytes / 256.0) * 2.0
            + (heap_zero_bytes / 64.0) * 1.0
        ),
        "opcode_sync": opcode_count * 2.0 + sync_reload * 3.0,
    }
    # The counters cover only part of execution. Scale them down proportionally
    # on overshoot (e.g. parallel work), but never inflate them to fill idle time.
    estimated_ns = sum(scores.values())
    wall_ns = None
    if elapsed_ms and elapsed_ms > 0:
        ns = elapsed_ms * 1e6
        if math.isfinite(ns):
            wall_ns = max(1, round(ns))
    shares = {}
    primary = ["unmeasured"]
    if wall_ns:
        denominator = max(wall_ns, estimated_ns)
        shares = {key: value / denominator for key, value in scores.items()}
        shares["unexplained_compute"] = max(0.0, 1.0 - estimated_ns / denominator)
        ranked = sorted(shares, key=shares.get, reverse=True)
        primary = [key for key in ranked if shares[key] >= 0.15][:3]
    elif estimated_ns:
        # Retain counter-only rankings (e.g. HTTP) without claiming wall shares.
        ranked = sorted(scores, key=scores.get, reverse=True)
        primary = [key for key in ranked if scores[key] >= 0.15 * estimated_ns][:3]
    if derived["leaked_allocs"] != 0:
        primary.append("memory_leak")

    rates: dict[str, float] = {}
    # Legacy LangArena throughput rates refer to the internal timed loop.
    if rate_elapsed_ms is not None or not wall_ns:
        elapsed_ms = rate_elapsed_ms
    if elapsed_ms and math.isfinite(elapsed_ms) and elapsed_ms > 0:
        rates = {
            "allocsPerMs": round(alloc_count / elapsed_ms, 2),
            "rcOpsPerMs": round(rc_ops / elapsed_ms, 2),
            "framesPerMs": round(frame_count / elapsed_ms, 2),
            "frameInitKiBPerMs": round((frame_init_bytes / 1024.0) / elapsed_ms, 3),
            "heapZeroInitKiBPerMs": round((heap_zero_bytes / 1024.0) / elapsed_ms, 3),
            "copyKiBPerMs": round((copy_bytes / 1024.0) / elapsed_ms, 3),
            "cowKiBPerMs": round((cow_bytes / 1024.0) / elapsed_ms, 3),
            "opcodesPerMs": round(opcode_count / elapsed_ms, 2),
        }

    reuse_candidates = raw.get("reuse_candidate_count", 0)
    reuse_hit_rate = (
        round(raw.get("reuse_hit_count", 0) / reuse_candidates, 4)
        if reuse_candidates > 0
        else None
    )
    return {
        "source": "counter_estimate",
        "status": "estimated" if wall_ns else "unmeasured",
        "wallNs": wall_ns,
        "estimatedOverheadNs": estimated_ns,
        "capped": estimated_ns > wall_ns if wall_ns else None,
        "primary": primary,
        "shares": shares,
        "ratesPerMs": rates,
        "reuseHitRate": reuse_hit_rate,
    }


def parse_perf_stat(stderr_text: str) -> dict:
    """Parse `perf stat -x,` CSV output gracefully, handling unsupported counters."""
    metrics: dict[str, float | str] = {}
    for line in stderr_text.splitlines():
        parts = line.split(",")
        if len(parts) < 3:
            continue
        raw_val = parts[0].strip()
        event = parts[2].strip()
        if not event or event.startswith("#"):
            continue
        if raw_val.startswith("<"):
            metrics[event] = raw_val
            continue
        try:
            metrics[event] = float(raw_val)
        except ValueError:
            continue
    cycles = next((v for k, v in metrics.items() if "cycles" in k and isinstance(v, float)), None)
    insns = next(
        (v for k, v in metrics.items() if "instructions" in k and isinstance(v, float)), None
    )
    if cycles and insns and cycles > 0:
        metrics["ipc"] = round(insns / cycles, 4)
    return metrics


def run_with_perf_stat(cmd: list[str], env: dict[str, str], cwd: Path | None, timeout: int) -> dict | None:
    perf = shutil.which("perf")
    if not perf:
        return {"available": False, "reason": "perf not found"}
    events = "task-clock,cycles,instructions,branches,branch-misses"
    full_cmd = [perf, "stat", "-x,", "-e", events, "--", *cmd]
    result, _, wall_ns, _ = observed(full_cmd, env=env, cwd=cwd, timeout=timeout)
    stderr_text = result.stderr.decode(errors="replace")
    parsed = parse_perf_stat(stderr_text)
    return {
        "available": True,
        "exitCode": result.returncode,
        "wallNs": wall_ns,
        "metrics": parsed,
    }


# --- Build helpers --------------------------------------------------------------------------------

def _build_shiki_core(
    cli: Path,
    source: Path,
    folder: Path,
    *,
    instrumented: bool = False,
    timeout: int = 600,
    extra_env: dict[str, str] | None = None,
) -> tuple[dict, Path]:
    purpose = "counts" if instrumented else "reachability"
    row, exe = native_build(
        cli,
        source,
        b"",
        folder,
        "core",
        "cold",
        purpose,
        native_measure.metadata(cli.parent.name),
        timeout=timeout,
        extra_env=extra_env,
    )
    if row["frontend"] != "stage2" or row["actualRoute"] != "core" or not exe.is_file():
        diag = sanitize_text(row.get("diagnostic") or row.get("reason") or "build failed")
        raise RuntimeError(f"shiki build failed for {source.name}: {diag}")
    build_meta = {
        "frontend": row["frontend"],
        "actualRoute": row["actualRoute"],
        "buildMedianNs": row["build"]["medianNs"],
        "binaryBytes": row["binaryBytes"],
        "binarySha256": file_digest(exe),
        "inputSha256": row["inputSha256"],
        "instrumented": instrumented,
    }
    return build_meta, exe


def _build_go(package: str, cwd: Path, out: Path) -> Path:
    out.parent.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        ["go", "build", "-buildvcs=false", *GO_FLAGS, "-o", str(out), package],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"go build {package} failed:\n{sanitize_text(proc.stdout[-2000:])}")
    return out


def _exec_env(stage2_unset: bool = True, extra: dict[str, str] | None = None) -> dict[str, str]:
    env = clean_env()
    if stage2_unset:
        env.pop("SHIKI_STAGE2_BIN", None)
    if extra:
        env.update(extra)
    return env


# --- Suite 1: LangArena 50 items ------------------------------------------------------------------

def validate_checkpoint_row(row: dict, *, timeout: int, require_go: bool) -> bool:
    """Validate a checkpointed `run.js` row; reject derived or missing-RSS rows."""
    if not isinstance(row, dict):
        return False
    timed_out = row.get("timedOut")
    if not isinstance(timed_out, bool):
        return False
    if timed_out:
        if row.get("status") != "timeout" or row.get("timeoutSeconds") != timeout:
            return False
        if row.get("shikiSeconds") is not None:
            return False
    else:
        if row.get("status") != "ok":
            return False
        shiki_s = row.get("shikiSeconds")
        wall_ns = row.get("shikiWallMedianNs")
        rss = row.get("shikiPeakRssBytes")
        if not isinstance(shiki_s, (int, float)) or shiki_s < 0:
            return False
        if not isinstance(wall_ns, int) or wall_ns <= 0:
            return False
        # Wall clock (monotonic_ns) must be >= measured internal time (allow 2 ms rounding slack
        # because LangArena formats seconds to 3 decimal places).
        if wall_ns < int(shiki_s * 1e9) - 2_000_000:
            return False
        if sys.platform == "linux" and (not isinstance(rss, int) or rss <= 0):
            return False
    if require_go:
        go_s = row.get("goSeconds")
        go_wall = row.get("goWallMedianNs")
        if not isinstance(go_s, (int, float)) or go_s < 0:
            return False
        if not isinstance(go_wall, int) or go_wall <= 0:
            return False
    return True


def build_checkpoint_key(
    provenance: dict,
    *,
    shiki_exe_sha: str | None,
    go_exe_sha: str | None,
    run_iterations: int,
    timeout: int,
) -> dict:
    """Build a strict provenance key so stale or cross-machine checkpoints cannot be reused."""
    return {
        "schemaVersion": SCHEMA_VERSION,
        "gitSha": provenance.get("gitSha"),
        "gitDirty": provenance.get("gitDirty"),
        "harnessSha256": provenance.get("harnessSha256"),
        "cliSha256": provenance.get("cliSha256"),
        "stage2Sha256": provenance.get("stage2Sha256"),
        "bridgeSha256": provenance.get("bridgeSha256"),
        "shikiExeSha256": shiki_exe_sha,
        "goExeSha256": go_exe_sha,
        "langarenaSha": provenance.get("langarenaSha"),
        "rustcVersion": provenance.get("rustcVersion"),
        "goVersion": provenance.get("goVersion"),
        "ccVersion": provenance.get("ccVersion"),
        "glibcVersion": provenance.get("glibcVersion"),
        "cpu": provenance.get("cpu"),
        "env": provenance.get("env"),
        "runIterations": run_iterations,
        "timeout": timeout,
    }


def measure_langarena(
    cli: Path,
    work: Path,
    *,
    langarena_dir: Path | None,
    input_mode: str,
    task_filter: str,
    warmup: int,
    iterations: int,
    run_iterations: int,
    attribute: bool,
    attribute_top: int,
    attribute_input: str | None,
    perf_stat: bool,
    timeout: int,
    continue_on_timeout: bool,
    checkpoint_path: Path | None,
    provenance: dict | None,
    allow_unpinned: bool,
    extra_env: dict[str, str] | None,
) -> dict:
    suite_dir = work / "langarena"
    suite_dir.mkdir(parents=True, exist_ok=True)
    shiki_build, shiki_exe = _build_shiki_core(
        cli, ARENA_DIR / "main.shiki", suite_dir / "shiki-core", timeout=timeout, extra_env=extra_env
    )

    go_exe: Path | None = None
    go_sha: str | None = None
    go_exe_sha: str | None = None
    if langarena_dir:
        go_sha = verify_pinned_checkout(langarena_dir, LANGARENA_PINNED_SHA, allow_unpinned)
        if shutil.which("go"):
            go_exe = _build_go(".", langarena_dir / "golang", suite_dir / "go-arena")
            go_exe_sha = file_digest(go_exe)

    checkpoint_key = (
        build_checkpoint_key(
            provenance or {},
            shiki_exe_sha=shiki_build.get("binarySha256"),
            go_exe_sha=go_exe_sha,
            run_iterations=run_iterations,
            timeout=timeout,
        )
        if checkpoint_path
        else None
    )

    input_files = ["test.js", "run.js"] if input_mode == "both" else [input_mode]
    inputs_report: dict[str, dict] = {}

    for input_name in input_files:
        configs = json.loads((ARENA_DIR / input_name).read_text(encoding="utf-8"))
        if task_filter:
            needle = task_filter.lower()
            configs = [c for c in configs if needle in c["name"].lower()]
        expected_names = [c["name"] for c in configs]
        if not expected_names:
            raise SystemExit(f"LangArena filter {task_filter!r} matched 0 tasks in {input_name}")

        # Write a filtered config into a clean temp dir alongside policy.json when filtered,
        # otherwise run directly against ARENA_DIR / input_name.
        if task_filter:
            cfg_dir = suite_dir / f"cfg-{input_name.replace('.', '_')}"
            cfg_dir.mkdir(parents=True, exist_ok=True)
            shutil.copy(ARENA_DIR / "policy.json", cfg_dir / "policy.json")
            cfg_path = cfg_dir / input_name
            cfg_path.write_text(json.dumps(configs, indent=2) + "\n", encoding="utf-8")
            shiki_cwd = cfg_dir
            shiki_args = ["--policy", "policy.json", "--", input_name]
            go_input_path = cfg_path
        else:
            shiki_cwd = ARENA_DIR
            shiki_args = ["--policy", "policy.json", "--", input_name]
            go_input_path = (langarena_dir / input_name) if langarena_dir else (ARENA_DIR / input_name)

        rounds = run_iterations if input_name == "run.js" else iterations
        warm = 0 if input_name == "run.js" else warmup

        per_task: dict[str, dict] = {}
        ratios_vs_go: list[float] = []
        lower_bound_ratios_vs_go: list[float] = []
        timed_out_tasks: list[str] = []
        resumed_count = 0
        require_go = go_exe is not None and langarena_dir is not None

        if input_name == "run.js":
            # Execute `run.js` task-by-task so every task gets its own timeout,
            # its own exact VmHWM peak RSS, optional checkpoint/resume, and live progress.
            # Each LangArena task runs its own built-in warmup before timing.
            ckpt_tasks: dict[str, dict] = {}
            if checkpoint_path and checkpoint_path.is_file():
                try:
                    loaded = json.loads(checkpoint_path.read_text(encoding="utf-8"))
                    if loaded.get("key") == checkpoint_key and isinstance(loaded.get("tasks"), dict):
                        valid_rows = {
                            k: v
                            for k, v in loaded["tasks"].items()
                            if validate_checkpoint_row(v, timeout=timeout, require_go=require_go)
                        }
                        rejected = len(loaded["tasks"]) - len(valid_rows)
                        ckpt_tasks = valid_rows
                        print(
                            f"[bench_v012] Resuming run.js checkpoint ({len(ckpt_tasks)} valid, {rejected} rejected)",
                            file=sys.stderr,
                            flush=True,
                        )
                    else:
                        print(
                            "[bench_v012] Ignoring run.js checkpoint (provenance key mismatch)",
                            file=sys.stderr,
                            flush=True,
                        )
                except (OSError, ValueError):
                    ckpt_tasks = {}

            def _save_ckpt() -> None:
                if not checkpoint_path:
                    return
                checkpoint_path.parent.mkdir(parents=True, exist_ok=True)
                tmp_ckpt = checkpoint_path.with_suffix(".tmp")
                tmp_ckpt.write_text(
                    json.dumps({"key": checkpoint_key, "tasks": ckpt_tasks}, indent=2) + "\n",
                    encoding="utf-8",
                )
                tmp_ckpt.replace(checkpoint_path)

            shiki_wall_total_ns = 0
            go_wall_total_ns = 0
            go_matched_wall_total_ns = 0
            shiki_peak_rss = 0
            go_peak_rss = 0
            for idx, cfg in enumerate(configs, 1):
                task_name = cfg["name"]
                if task_name in ckpt_tasks:
                    cached = dict(ckpt_tasks[task_name], resumed=True)
                    per_task[task_name] = cached
                    resumed_count += 1
                    go_wall_total_ns += int(cached.get("goWallMedianNs") or 0)
                    if cached.get("timedOut"):
                        timed_out_tasks.append(task_name)
                        go_s = cached.get("goSeconds")
                        if go_s and go_s > 0:
                            lower_bound_ratios_vs_go.append(float(cached["timeoutSeconds"]) / float(go_s))
                    else:
                        shiki_wall_total_ns += int(cached.get("shikiWallMedianNs") or 0)
                        go_matched_wall_total_ns += int(cached.get("goWallMedianNs") or 0)
                        if cached.get("shikiPeakRssBytes"):
                            shiki_peak_rss = max(shiki_peak_rss, cached["shikiPeakRssBytes"])
                        if cached.get("ratioVsGo") is not None:
                            ratios_vs_go.append(float(cached["ratioVsGo"]))
                            lower_bound_ratios_vs_go.append(float(cached["ratioVsGo"]))
                    print(
                        f"[bench_v012] run.js [{idx}/{len(configs)}] {task_name}: (resumed)",
                        file=sys.stderr,
                        flush=True,
                    )
                    continue

                tdir = suite_dir / "run-tasks" / re.sub(r"[^A-Za-z0-9_.-]+", "_", task_name)
                tdir.mkdir(parents=True, exist_ok=True)
                shutil.copy(ARENA_DIR / "policy.json", tdir / "policy.json")
                task_cfg = tdir / "task.json"
                task_cfg.write_text(json.dumps([cfg], indent=2) + "\n", encoding="utf-8")

                t_impls: list[tuple[str, list[str], Path]] = [
                    ("shiki", [str(shiki_exe), "--policy", "policy.json", "--", "task.json"], tdir),
                ]
                if require_go:
                    t_impls.append(("go", [str(go_exe), str(task_cfg)], langarena_dir / "golang"))

                t_samples: dict[str, list[dict]] = {name: [] for name, _, _ in t_impls}
                shiki_timed_out = False
                for is_timed, count in ((False, warm), (True, rounds)):
                    for r_idx in range(count):
                        order = list(reversed(t_impls)) if r_idx % 2 else list(t_impls)
                        for label, cmd, cwd in order:
                            if label == "shiki" and shiki_timed_out:
                                continue
                            env = _exec_env(extra={"SHIKI_NATIVE_TIMINGS": "1"} if label == "shiki" else None)
                            result, _, wall_ns, rss = observed(cmd, env=env, cwd=cwd, timeout=timeout)
                            text = result.stdout.decode(errors="replace")
                            stderr_text = result.stderr.decode(errors="replace")
                            if getattr(result, "timed_out", False) and label == "shiki" and continue_on_timeout:
                                shiki_timed_out = True
                                continue
                            ok, task_secs, _ = (
                                parse_langarena_output(text, [task_name])
                                if result.returncode == 0
                                else (False, {}, None)
                            )
                            if not ok:
                                err = sanitize_text(stderr_text[-1000:] or text[-1000:])
                                raise RuntimeError(
                                    f"LangArena run.js {task_name} ({label}) failed (exit {result.returncode}): {err}"
                                )
                            peak = (
                                parse_image_peak_bytes(stderr_text, rss)
                                if label == "shiki"
                                else (rss if sys.platform != "linux" else None)
                            )
                            if is_timed:
                                t_samples[label].append(
                                    {
                                        "wallNs": wall_ns,
                                        "peakRssBytes": peak,
                                        "seconds": task_secs[task_name],
                                    }
                                )

                if shiki_timed_out:
                    timed_out_tasks.append(task_name)
                    entry = {
                        "status": "timeout",
                        "timedOut": True,
                        "resumed": False,
                        "timeoutSeconds": timeout,
                        "shikiSeconds": None,
                        "shikiSamplesSeconds": [],
                        "shikiPeakRssBytes": None,
                        "shikiWallMedianNs": None,
                    }
                    ratio_str = f"TIMEOUT (>{timeout}s)"
                    if "go" in t_samples and t_samples["go"]:
                        go_vals = [s["seconds"] for s in t_samples["go"]]
                        go_med = statistics.median(go_vals)
                        go_wall_med = int(statistics.median(s["wallNs"] for s in t_samples["go"]))
                        go_wall_total_ns += go_wall_med
                        entry["goSeconds"] = round(go_med, 6)
                        entry["goSamplesSeconds"] = go_vals
                        entry["goWallMedianNs"] = go_wall_med
                        entry["ratioVsGo"] = None
                        if go_med > 0.0:
                            floor_ratio = timeout / go_med
                            entry["lowerBoundRatioVsGo"] = round(floor_ratio, 4)
                            lower_bound_ratios_vs_go.append(floor_ratio)
                        ratio_str += f" vs Go {go_med:.3f}s"
                    per_task[task_name] = entry
                    ckpt_tasks[task_name] = entry
                    _save_ckpt()
                    print(
                        f"[bench_v012] run.js [{idx}/{len(configs)}] {task_name}: {ratio_str}",
                        file=sys.stderr,
                        flush=True,
                    )
                    continue

                shiki_vals = [s["seconds"] for s in t_samples["shiki"]]
                shiki_med = statistics.median(shiki_vals)
                shiki_wall_med = int(statistics.median(s["wallNs"] for s in t_samples["shiki"]))
                shiki_wall_total_ns += shiki_wall_med
                task_rss = max((s["peakRssBytes"] or 0) for s in t_samples["shiki"]) or None
                if task_rss:
                    shiki_peak_rss = max(shiki_peak_rss, task_rss)
                entry = {
                    "status": "ok",
                    "timedOut": False,
                    "resumed": False,
                    "shikiSeconds": round(shiki_med, 6),
                    "shikiSamplesSeconds": shiki_vals,
                    "shikiPeakRssBytes": task_rss,
                    "shikiWallMedianNs": shiki_wall_med,
                }
                ratio_str = ""
                if "go" in t_samples and t_samples["go"]:
                    go_vals = [s["seconds"] for s in t_samples["go"]]
                    go_med = statistics.median(go_vals)
                    go_wall_med = int(statistics.median(s["wallNs"] for s in t_samples["go"]))
                    go_wall_total_ns += go_wall_med
                    go_matched_wall_total_ns += go_wall_med
                    g_rss = max((s["peakRssBytes"] or 0) for s in t_samples["go"]) or None
                    if g_rss:
                        go_peak_rss = max(go_peak_rss, g_rss)
                    entry["goSeconds"] = round(go_med, 6)
                    entry["goSamplesSeconds"] = go_vals
                    entry["goWallMedianNs"] = go_wall_med
                    if go_med > 0.0 and shiki_med > 0.0:
                        ratio = shiki_med / go_med
                        entry["ratioVsGo"] = round(ratio, 4)
                        ratios_vs_go.append(ratio)
                        lower_bound_ratios_vs_go.append(ratio)
                        ratio_str = f" vs Go {go_med:.3f}s ({ratio:.2f}x)"
                    else:
                        entry["ratioVsGo"] = None
                per_task[task_name] = entry
                ckpt_tasks[task_name] = entry
                _save_ckpt()
                print(
                    f"[bench_v012] run.js [{idx}/{len(configs)}] {task_name}: {shiki_med:.3f}s{ratio_str}",
                    file=sys.stderr,
                    flush=True,
                )

            shiki_total_med = sum(
                v["shikiSeconds"] for v in per_task.values()
                if not v.get("timedOut") and v.get("shikiSeconds") is not None
            )
            go_matched_total_med = (
                sum(
                    v["goSeconds"] for v in per_task.values()
                    if not v.get("timedOut") and v.get("goSeconds") is not None
                )
                if require_go
                else None
            )
            go_all_total_med = (
                sum(v["goSeconds"] for v in per_task.values() if v.get("goSeconds") is not None)
                if require_go
                else None
            )
            shiki_wall_summary = stats_summary([shiki_wall_total_ns])
            go_wall_summary = stats_summary([go_matched_wall_total_ns]) if require_go else None
            shiki_rss_out = shiki_peak_rss or None
            go_rss_out = go_peak_rss or None
        else:
            impls: list[tuple[str, list[str], Path]] = [
                ("shiki", [str(shiki_exe), *shiki_args], shiki_cwd),
            ]
            if require_go:
                impls.append(("go", [str(go_exe), str(go_input_path)], langarena_dir / "golang"))

            samples: dict[str, list[dict]] = {name: [] for name, _, _ in impls}
            for is_timed, count in ((False, warm), (True, rounds)):
                for r_idx in range(count):
                    order = list(reversed(impls)) if r_idx % 2 else list(impls)
                    for label, cmd, cwd in order:
                        env = _exec_env(extra={"SHIKI_NATIVE_TIMINGS": "1"} if label == "shiki" else None)
                        result, _, wall_ns, rss = observed(cmd, env=env, cwd=cwd, timeout=timeout)
                        text = result.stdout.decode(errors="replace")
                        stderr_text = result.stderr.decode(errors="replace")
                        ok, task_secs, internal_total = (
                            parse_langarena_output(text, expected_names)
                            if result.returncode == 0
                            else (False, {}, None)
                        )
                        if not ok:
                            err = sanitize_text(stderr_text[-1000:] or text[-1000:])
                            raise RuntimeError(
                                f"LangArena {input_name} ({label}) failed (exit {result.returncode}): {err}"
                            )
                        peak = (
                            parse_image_peak_bytes(stderr_text, rss)
                            if label == "shiki"
                            else (rss if sys.platform != "linux" else None)
                        )
                        if is_timed:
                            samples[label].append(
                                {
                                    "wallNs": wall_ns,
                                    "peakRssBytes": peak,
                                    "internalSeconds": internal_total,
                                    "tasks": task_secs,
                                }
                            )

            for task_name in expected_names:
                shiki_vals = [s["tasks"][task_name] for s in samples["shiki"]]
                shiki_med = statistics.median(shiki_vals)
                entry = {
                    "status": "ok",
                    "timedOut": False,
                    "resumed": False,
                    "shikiSeconds": round(shiki_med, 6),
                    "shikiSamplesSeconds": shiki_vals,
                }
                if "go" in samples and samples["go"]:
                    go_vals = [s["tasks"][task_name] for s in samples["go"]]
                    go_med = statistics.median(go_vals)
                    entry["goSeconds"] = round(go_med, 6)
                    entry["goSamplesSeconds"] = go_vals
                    if go_med > 0.0 and shiki_med > 0.0:
                        ratio = shiki_med / go_med
                        entry["ratioVsGo"] = round(ratio, 4)
                        ratios_vs_go.append(ratio)
                        lower_bound_ratios_vs_go.append(ratio)
                    else:
                        entry["ratioVsGo"] = None
                per_task[task_name] = entry

            shiki_total_med = statistics.median(s["internalSeconds"] for s in samples["shiki"])
            go_matched_total_med = (
                statistics.median(s["internalSeconds"] for s in samples["go"])
                if "go" in samples and samples["go"]
                else None
            )
            go_all_total_med = go_matched_total_med
            shiki_wall_summary = stats_summary([s["wallNs"] for s in samples["shiki"]])
            go_wall_summary = (
                stats_summary([s["wallNs"] for s in samples["go"]]) if "go" in samples else None
            )
            shiki_rss_out = max((s["peakRssBytes"] or 0) for s in samples["shiki"]) or None
            go_rss_out = (
                max((s["peakRssBytes"] or 0) for s in samples["go"]) or None
                if "go" in samples
                else None
            )

        total_ratio = (
            round(shiki_total_med / go_matched_total_med, 4)
            if go_matched_total_med and go_matched_total_med > 0
            else None
        )
        geomean_vs_go = geometric_mean(ratios_vs_go)
        geomean_lb_vs_go = (
            geometric_mean(lower_bound_ratios_vs_go) if timed_out_tasks else geomean_vs_go
        )
        within_3x = [
            name for name, row in per_task.items()
            if row.get("ratioVsGo") is not None and row["ratioVsGo"] <= 3.0
        ]

        inputs_report[input_name] = {
            "taskCount": len(expected_names),
            "completedTaskCount": len(expected_names) - len(timed_out_tasks),
            "timedOutTasks": timed_out_tasks,
            "resumedTaskCount": resumed_count,
            "warmup": warm,
            "iterations": rounds,
            "shikiInternalSeconds": round(shiki_total_med, 6),
            "shikiWall": shiki_wall_summary,
            "shikiPeakRssBytes": shiki_rss_out,
            "goInternalSeconds": round(go_matched_total_med, 6) if go_matched_total_med is not None else None,
            "goAllTasksSeconds": round(go_all_total_med, 6) if go_all_total_med is not None else None,
            "goWall": go_wall_summary,
            "goPeakRssBytes": go_rss_out,
            "totalRatioVsGo": total_ratio,
            "geomeanRatioVsGo": round(geomean_vs_go, 4) if geomean_vs_go is not None else None,
            "geomeanLowerBoundRatioVsGo": (
                round(geomean_lb_vs_go, 4) if geomean_lb_vs_go is not None else None
            ),
            "geomeanTaskCount": len(ratios_vs_go),
            "geomeanLowerBoundTaskCount": len(lower_bound_ratios_vs_go),
            "within3xGoCount": len(within_3x),
            "within3xGoTasks": within_3x,
            "tasks": per_task,
        }

    attribution: dict[str, dict] = {}
    if attribute:
        rank_input = "run.js" if "run.js" in inputs_report else input_files[0]
        chosen_input = attribute_input or rank_input
        if chosen_input not in ("test.js", "run.js"):
            chosen_input = rank_input
        all_configs = {
            c["name"]: c for c in json.loads((ARENA_DIR / chosen_input).read_text(encoding="utf-8"))
        }
        task_rows = inputs_report[rank_input]["tasks"]
        chosen_rows = inputs_report.get(chosen_input, {}).get("tasks", {})

        def _sort_key(item: tuple[str, dict]) -> tuple[int, float]:
            _, row = item
            if row.get("timedOut"):
                return (2, float(row.get("timeoutSeconds") or 0.0))
            if row.get("ratioVsGo") is not None:
                return (1, float(row["ratioVsGo"]))
            return (0, float(row.get("shikiSeconds") or 0.0))

        ranked = sorted(task_rows.items(), key=_sort_key, reverse=True)
        selected_names = [name for name, _ in (ranked if attribute_top <= 0 else ranked[:attribute_top])]

        _, inst_exe = _build_shiki_core(
            cli,
            ARENA_DIR / "main.shiki",
            suite_dir / "shiki-instrumented",
            instrumented=True,
            timeout=timeout,
            extra_env=extra_env,
        )
        for idx, task_name in enumerate(selected_names, 1):
            cfg = all_configs.get(task_name)
            if not cfg:
                continue
            print(
                f"[bench_v012] attribute ({chosen_input}) [{idx}/{len(selected_names)}] {task_name}...",
                file=sys.stderr,
                flush=True,
            )
            tdir = suite_dir / "attr" / re.sub(r"[^A-Za-z0-9_.-]+", "_", task_name)
            tdir.mkdir(parents=True, exist_ok=True)
            shutil.copy(ARENA_DIR / "policy.json", tdir / "policy.json")
            (tdir / "task.json").write_text(json.dumps([cfg], indent=2) + "\n", encoding="utf-8")
            cmd = [str(inst_exe), "--policy", "policy.json", "--", "task.json"]
            env = _exec_env(extra={"SHIKI_NATIVE_COUNTS": "full"})
            result, _, wall_ns, _ = observed(cmd, env=env, cwd=tdir, timeout=timeout)
            text = result.stdout.decode(errors="replace")
            ok, task_secs, _ = (
                parse_langarena_output(text, [task_name]) if result.returncode == 0 else (False, {}, None)
            )
            counts = parse_native_counts(result.stderr.decode(errors="replace"))
            # P1-1: Compute ratesPerMs strictly against the SAME input (`chosen_input`) that
            # produced `counts` — never divide `test.js` counts by `run.js` wall time.
            attr_uninst_s = (
                chosen_rows.get(task_name, {}).get("shikiSeconds")
                if chosen_input in inputs_report
                else None
            )
            inst_s = task_secs.get(task_name)
            if attr_uninst_s is not None and attr_uninst_s > 0:
                rate_elapsed_ms: float | None = attr_uninst_s * 1000.0
                rate_basis = f"{chosen_input}:uninstrumented"
            elif inst_s is not None and inst_s > 0:
                rate_elapsed_ms = inst_s * 1000.0
                rate_basis = f"{chosen_input}:instrumented"
            else:
                rate_elapsed_ms = wall_ns / 1e6 if wall_ns > 0 else None
                rate_basis = f"{chosen_input}:instrumented_wall"

            # Process-wide counters include setup and warmup outside the
            # internal timer. Only a matching per-task wall sample is valid.
            uninst_wall = chosen_rows.get(task_name, {}).get("shikiWallMedianNs")
            attr_entry = {
                "input": chosen_input,
                "rankedByInput": rank_input,
                "verified": ok,
                "attrInputShikiSeconds": attr_uninst_s,
                "instrumentedSeconds": inst_s,
                "instrumentedWallNs": wall_ns,
                "rateElapsedMs": round(rate_elapsed_ms, 3) if rate_elapsed_ms is not None else None,
                "rateBasis": rate_basis,
                "rankedShikiSeconds": task_rows[task_name].get("shikiSeconds"),
                "rankedGoSeconds": task_rows[task_name].get("goSeconds"),
                "rankedRatioVsGo": task_rows[task_name].get("ratioVsGo"),
                "timedOut": bool(task_rows[task_name].get("timedOut")),
                "counts": counts,
                "attribution": classify_bottlenecks(
                    counts if ok else None, uninst_wall / 1e6 if uninst_wall else None,
                    rate_elapsed_ms=rate_elapsed_ms,
                ),
            }
            if perf_stat:
                attr_entry["perfStat"] = run_with_perf_stat(
                    [str(shiki_exe), "--policy", "policy.json", "--", "task.json"],
                    env=_exec_env(),
                    cwd=tdir,
                    timeout=timeout,
                )
            attribution[task_name] = attr_entry

    return {
        "build": shiki_build,
        "goReferenceSha": go_sha,
        "inputs": inputs_report,
        "attribution": attribution,
    }


# --- Suite 2: ADR 0368 External Programs (benchmarks-shiki) ---------------------------------------

def _load_external_module(external_dir: Path):
    spec = importlib.util.spec_from_file_location(
        "compare_langs", external_dir / "tools" / "compare_langs.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module


SCIMARK_KERNELS = {
    "FFT (1024)": "FFT", "SOR (100x100)": "SOR", "MonteCarlo": "MonteCarlo",
    "Sparse matmult (1000)": "SparseMatMult", "LU (100x100)": "LU",
}


def parse_scimark_kernels(stdout: str) -> dict[str, float]:
    scores = {}
    for label, name in SCIMARK_KERNELS.items():
        matches = re.findall(rf"^{re.escape(label)}:\s+([0-9.]+) MFLOPS$", stdout, re.M)
        if len(matches) != 1 or float(matches[0]) <= 0:
            raise ValueError(f"missing, ambiguous or invalid SciMark score for {name}")
        scores[name] = float(matches[0])
    return scores


def measure_external(
    cli: Path,
    work: Path,
    *,
    external_dir: Path,
    program_filter: str,
    warmup: int,
    iterations: int,
    attribute: bool,
    perf_stat: bool,
    timeout: int,
    allow_unpinned: bool,
    extra_env: dict[str, str] | None,
    onebrc_rows: int | None = None,
) -> dict:
    ext_sha = verify_pinned_checkout(external_dir, EXTERNAL_PINNED_SHA, allow_unpinned)
    module = _load_external_module(external_dir)
    suite_dir = work / "external"
    suite_dir.mkdir(parents=True, exist_ok=True)
    has_go = shutil.which("go") is not None

    programs_out: dict[str, dict] = {}
    ratios_vs_go: list[float] = []

    for bench in module.BENCHMARKS:
        if program_filter and program_filter.lower() not in bench.name.lower():
            continue
        expected = (module.EXPECTED_DIR / f"{bench.slug}.txt").read_text(encoding="utf-8")
        if bench.suite == "1brc":
            rows = onebrc_rows or module.ONEBRC_ROWS
            module.ensure_onebrc_data({"PYTHON": sys.executable}, rows)
            bench.args = [module.onebrc_data(rows), "--full"]
            if rows != module.ONEBRC_ROWS:
                expected = None
        prog_dir = suite_dir / bench.slug
        prog_dir.mkdir(parents=True, exist_ok=True)

        source = external_dir / bench.suite / bench.shiki
        cwd = external_dir / bench.suite
        shiki_args = (["--policy", bench.policy, "--"] if bench.policy else []) + list(bench.args)

        shiki_build, shiki_exe = _build_shiki_core(
            cli, source, prog_dir / "shiki-core", timeout=timeout, extra_env=extra_env
        )
        impls: list[tuple[str, list[str]]] = [("shiki", [str(shiki_exe), *shiki_args])]
        if has_go:
            go_exe = _build_go(bench.go, external_dir, prog_dir / "go-bin")
            impls.append(("go", [str(go_exe), *bench.args]))

        if expected is None:
            if not has_go:
                raise RuntimeError("non-default 1BRC input requires Go for output verification")
            reference = subprocess.check_output([go_exe, *bench.args], cwd=cwd, text=True, timeout=timeout)
            if f"1BRC: {rows} rows " not in reference:
                raise RuntimeError("wrong 1BRC input size")
            expected = module.normalise(reference)

        samples: dict[str, list[dict]] = {label: [] for label, _ in impls}
        for is_timed, count in ((False, warmup), (True, iterations)):
            for r_idx in range(count):
                order = list(reversed(impls)) if r_idx % 2 else list(impls)
                for label, cmd in order:
                    env = _exec_env(extra={"SHIKI_NATIVE_TIMINGS": "1"} if label == "shiki" else None)
                    result, _, wall_ns, rss = observed(cmd, env=env, cwd=cwd, timeout=timeout)
                    stdout = result.stdout.decode(errors="replace")
                    stderr_text = result.stderr.decode(errors="replace")
                    if result.returncode != 0 or module.normalise(stdout) != expected:
                        err = sanitize_text(stderr_text[-1000:] or stdout[-1000:])
                        raise RuntimeError(
                            f"external {bench.name} ({label}) failed (exit {result.returncode}): {err}"
                        )
                    peak = (
                        parse_image_peak_bytes(stderr_text, rss)
                        if label == "shiki"
                        else (rss if sys.platform != "linux" else None)
                    )
                    sample = {"wallNs": wall_ns, "peakRssBytes": peak}
                    if bench.metric == "scimark_mflops":
                        m = module.SCIMARK_RE.search(stdout)
                        if m:
                            sample["mflops"] = float(m.group(1))
                            sample["kernels"] = parse_scimark_kernels(stdout)
                    if is_timed:
                        samples[label].append(sample)

        shiki_wall = stats_summary([s["wallNs"] for s in samples["shiki"]])
        shiki_med_ms = shiki_wall["medianNs"] / 1e6
        go_wall = stats_summary([s["wallNs"] for s in samples["go"]]) if "go" in samples else None
        go_med_ms = (go_wall["medianNs"] / 1e6) if go_wall and go_wall["medianNs"] else None

        ratio_vs_go: float | None = None
        shiki_mflops = None
        go_mflops = None
        if bench.metric == "scimark_mflops":
            shiki_mflops = statistics.median(s["mflops"] for s in samples["shiki"] if "mflops" in s)
            if "go" in samples:
                go_mflops = statistics.median(s["mflops"] for s in samples["go"] if "mflops" in s)
                if shiki_mflops > 0 and go_mflops > 0:
                    # Higher MFLOPS is better, so ratio > 1 means Shiki is slower than Go.
                    ratio_vs_go = round(go_mflops / shiki_mflops, 4)
        elif go_med_ms and go_med_ms > 0:
            ratio_vs_go = round(shiki_med_ms / go_med_ms, 4)

        if ratio_vs_go is not None:
            ratios_vs_go.append(ratio_vs_go)

        prog_entry: dict = {
            "metric": bench.metric,
            "build": shiki_build,
            "shikiWallMs": round(shiki_med_ms, 3),
            "shikiWall": shiki_wall,
            "shikiPeakRssBytes": max((s["peakRssBytes"] or 0) for s in samples["shiki"]) or None,
            "goWallMs": round(go_med_ms, 3) if go_med_ms is not None else None,
            "goWall": go_wall,
            "goPeakRssBytes": (
                max((s["peakRssBytes"] or 0) for s in samples["go"]) or None
                if "go" in samples
                else None
            ),
            "shikiMflops": round(shiki_mflops, 2) if shiki_mflops is not None else None,
            "goMflops": round(go_mflops, 2) if go_mflops is not None else None,
            "ratioVsGo": ratio_vs_go,
        }

        if bench.suite == "1brc":
            prog_entry["rows"] = rows
            prog_entry["dataSha256"] = file_digest(cwd / bench.args[0])
        if bench.metric == "scimark_mflops":
            kernels = {}
            for key in SCIMARK_KERNELS.values():
                shiki = statistics.median(s["kernels"][key] for s in samples["shiki"])
                go = statistics.median(s["kernels"][key] for s in samples["go"]) if has_go else None
                kernels[key] = dict(shikiMflops=shiki, goMflops=go,
                                    ratioVsGo=round(go / shiki, 4) if go else None)
            prog_entry["kernels"] = kernels

        if attribute:
            _, inst_exe = _build_shiki_core(
                cli,
                source,
                prog_dir / "shiki-instrumented",
                instrumented=True,
                timeout=timeout,
                extra_env=extra_env,
            )
            env = _exec_env(extra={"SHIKI_NATIVE_COUNTS": "full"})
            res, _, inst_wall_ns, _ = observed([str(inst_exe), *shiki_args], env=env, cwd=cwd, timeout=timeout)
            ok = res.returncode == 0 and module.normalise(res.stdout.decode(errors="replace")) == expected
            counts = parse_native_counts(res.stderr.decode(errors="replace"))
            prog_entry["counts"] = counts
            prog_entry["countsVerified"] = ok
            prog_entry["instrumentedWallNs"] = inst_wall_ns
            prog_entry["attribution"] = classify_bottlenecks(counts if ok else None, shiki_med_ms)
            if perf_stat:
                prog_entry["perfStat"] = run_with_perf_stat(
                    [str(shiki_exe), *shiki_args], env=_exec_env(), cwd=cwd, timeout=timeout
                )

        programs_out[bench.name] = prog_entry

    geomean = geometric_mean(ratios_vs_go)
    return {
        "externalSha": ext_sha,
        "warmup": warmup,
        "iterations": iterations,
        "programCount": len(programs_out),
        "geomeanRatioVsGo": round(geomean, 4) if geomean is not None else None,
        "programs": programs_out,
    }


# --- Suite 3: In-repo Collections (scaling + counts) ----------------------------------------------

def _scaled_collection_source(source: str, factor: int) -> str:
    lines = [line for line in source.splitlines() if line.strip().startswith("let n = ")]
    if len(lines) != 1:
        raise ValueError("expected a single `let n = ...` declaration")
    n_val = int(lines[0].split("=", 1)[1].strip())
    return source.replace(lines[0], lines[0].replace(str(n_val), str(n_val // factor)), 1)


def measure_collections(
    cli: Path,
    work: Path,
    *,
    warmup: int,
    iterations: int,
    attribute: bool,
    timeout: int,
    extra_env: dict[str, str] | None,
) -> dict:
    suite_dir = work / "collections"
    suite_dir.mkdir(parents=True, exist_ok=True)
    cases_out: dict[str, dict] = {}

    for name, expected in COLLECTIONS_CASES.items():
        source_path = COLLECTIONS_DIR / f"{name}.shiki"
        source_text = source_path.read_text(encoding="utf-8")
        quarter_path = suite_dir / f"{name}_quarter.shiki"
        quarter_path.write_text(_scaled_collection_source(source_text, 4), encoding="utf-8")

        full_build, full_exe = _build_shiki_core(
            cli, source_path, suite_dir / f"{name}_full", timeout=timeout, extra_env=extra_env
        )
        _, quarter_exe = _build_shiki_core(
            cli, quarter_path, suite_dir / f"{name}_quarter", timeout=timeout, extra_env=extra_env
        )

        def _time_exe(exe: Path, want: str | None) -> tuple[dict, int | None]:
            wall_samples: list[int] = []
            peak_rss = 0
            for idx in range(warmup + iterations):
                res, _, wall_ns, rss = observed(
                    [str(exe)], env=_exec_env(extra={"SHIKI_NATIVE_TIMINGS": "1"}), timeout=timeout
                )
                out = res.stdout.decode(errors="replace").replace("\r\n", "\n")
                if res.returncode != 0 or (want is not None and out != want):
                    raise RuntimeError(f"collections/{name} failed: exit={res.returncode} out={out!r}")
                if idx >= warmup:
                    wall_samples.append(wall_ns)
                    peak = parse_image_peak_bytes(res.stderr.decode(errors="replace"), rss)
                    if peak:
                        peak_rss = max(peak_rss, peak)
            return stats_summary(wall_samples), (peak_rss or None)

        full_wall, full_rss = _time_exe(full_exe, expected)
        quarter_wall, _ = _time_exe(quarter_exe, None)
        scaling = round(full_wall["medianNs"] / max(quarter_wall["medianNs"], 1), 3)

        entry: dict = {
            "build": full_build,
            "fullMedianMs": round(full_wall["medianNs"] / 1e6, 3),
            "quarterMedianMs": round(quarter_wall["medianNs"] / 1e6, 3),
            "scalingRatio": scaling,
            "linearExpected": "~4.0x (linear) vs ~16.0x (quadratic)",
            "fullWall": full_wall,
            "quarterWall": quarter_wall,
            "peakRssBytes": full_rss,
        }

        if attribute:
            _, inst_exe = _build_shiki_core(
                cli,
                source_path,
                suite_dir / f"{name}_inst",
                instrumented=True,
                timeout=timeout,
                extra_env=extra_env,
            )
            res, _, _, _ = observed(
                [str(inst_exe)],
                env=_exec_env(extra={"SHIKI_NATIVE_COUNTS": "full"}),
                timeout=timeout,
            )
            out = res.stdout.decode(errors="replace").replace("\r\n", "\n")
            counts = parse_native_counts(res.stderr.decode(errors="replace"))
            entry["counts"] = counts
            entry["countsVerified"] = res.returncode == 0 and out == expected
            entry["attribution"] = classify_bottlenecks(
                counts if entry["countsVerified"] else None, full_wall["medianNs"] / 1e6
            )

        cases_out[name] = entry

    return {"warmup": warmup, "iterations": iterations, "cases": cases_out}


# --- Suite 4: In-repo Native Baseline & Practical Fixtures ----------------------------------------

def measure_native_suite(
    cli: Path,
    work: Path,
    *,
    warmup: int,
    iterations: int,
    attribute: bool,
    timeout: int,
    extra_env: dict[str, str] | None,
) -> dict:
    suite_dir = work / "native"
    suite_dir.mkdir(parents=True, exist_ok=True)
    host = native_measure.metadata(cli.parent.name)
    cases_out: dict[str, dict] = {}

    for label, rel_path, expected in NATIVE_CASES:
        source = ROOT / rel_path
        expected_bytes = expected.encode("utf-8")
        cdir = suite_dir / label.replace("/", "_")
        row, exe = native_build(
            cli, source, expected_bytes, cdir / "timing", "core", "cold", "timing",
            host, timeout=timeout, extra_env=extra_env,
        )
        if row["frontend"] != "stage2" or row["actualRoute"] != "core" or not exe.is_file():
            raise RuntimeError(f"native/{label} build failed: {sanitize_text(row.get('reason'))}")
        for _ in range(warmup):
            if not native_execute(row, exe, expected_bytes, warmup=True, timeout=timeout):
                raise RuntimeError(f"native/{label} warmup failed: {sanitize_text(row.get('reason'))}")
        for _ in range(iterations):
            if not native_execute(row, exe, expected_bytes, warmup=False, timeout=timeout):
                raise RuntimeError(f"native/{label} run failed: {sanitize_text(row.get('reason'))}")

        exec_med_ms = round(row["execution"]["medianNs"] / 1e6, 3)
        proc_med_ms = round(row["process"]["medianNs"] / 1e6, 3)
        entry: dict = {
            "source": rel_path,
            "binaryBytes": row["binaryBytes"],
            "executionMedianMs": exec_med_ms,
            "processMedianMs": proc_med_ms,
            "execution": row["execution"],
            "process": row["process"],
            "peakRssBytes": row["peakRssBytes"],
            "rssSource": row["rssSource"],
        }

        if attribute:
            crow, cexe = native_build(
                cli, source, expected_bytes, cdir / "counts", "core", "cold", "counts",
                host, timeout=timeout, extra_env=extra_env,
            )
            if crow["frontend"] != "stage2" or crow["actualRoute"] != "core" or not cexe.is_file():
                raise RuntimeError(f"native/{label} instrumented build failed")
            res, _, _, _ = observed(
                [str(cexe)],
                env=_exec_env(extra={"SHIKI_NATIVE_COUNTS": "full"}),
                timeout=timeout,
            )
            out = res.stdout.decode(errors="replace").replace("\r\n", "\n")
            counts = parse_native_counts(res.stderr.decode(errors="replace"))
            entry["counts"] = counts
            entry["countsVerified"] = res.returncode == 0 and out == expected
            entry["attribution"] = classify_bottlenecks(
                counts if entry["countsVerified"] else None, row["process"]["medianNs"] / 1e6
            )

        cases_out[label] = entry

    return {"warmup": warmup, "iterations": iterations, "cases": cases_out}


# --- Suite 5: HTTP Comparative (`serve_async` vs `serve_concurrent` vs Go) ------------------------

def seed_techempower_db(db_path: Path) -> None:
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()
    cur.execute("DROP TABLE IF EXISTS world")
    cur.execute("DROP TABLE IF EXISTS fortune")
    cur.execute("CREATE TABLE world (id INTEGER PRIMARY KEY, randomnumber INTEGER NOT NULL)")
    cur.execute("CREATE TABLE fortune (id INTEGER PRIMARY KEY, message TEXT NOT NULL)")
    rng = random.Random(42)
    cur.executemany(
        "INSERT INTO world (id, randomnumber) VALUES (?, ?)",
        [(i, rng.randint(1, 10000)) for i in range(1, 10001)],
    )
    cur.executemany("INSERT INTO fortune (id, message) VALUES (?, ?)", FORTUNES_SEED)
    conn.commit()
    conn.close()


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def expected_fortunes_html() -> str:
    """Return canonical sorted & HTML-escaped /fortunes response body shared by Shiki and Go."""
    rows = list(FORTUNES_SEED) + [(0, "Additional fortune added at request time.")]
    rows.sort(key=lambda item: item[1])

    def _esc(text: str) -> str:
        return (
            text.replace("&", "&amp;")
            .replace("<", "&lt;")
            .replace(">", "&gt;")
            .replace('"', "&quot;")
            .replace("'", "&#39;")
        )

    trs = "".join(f"<tr><td>{fid}</td><td>{_esc(msg)}</td></tr>" for fid, msg in rows)
    return (
        "<!DOCTYPE html><html><head><title>Fortunes</title></head>"
        f"<body><table><tr><th>id</th><th>message</th></tr>{trs}</table></body></html>"
    )


def _verify_http_endpoints(
    port: int, endpoints: list[str], *, expected_server: str | None = None
) -> str | None:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    canonical_fortunes = expected_fortunes_html() if "/fortunes" in endpoints else None
    try:
        for path in endpoints:
            spec = HTTP_ENDPOINTS[path]
            for _ in range(2):
                conn.request("GET", path)
                resp = conn.getresponse()
                body = resp.read().decode("utf-8", errors="replace")
                ct = (resp.getheader("content-type") or "").split(";")[0].strip().lower()
                srv_hdr = (resp.getheader("server") or "").strip().lower()
                if expected_server and srv_hdr != expected_server.lower():
                    return f"{path}: unexpected Server header {srv_hdr!r}, expected {expected_server!r}"
                if resp.status != 200 or ct != spec["content_type"]:
                    return f"{path}: status={resp.status} ct={ct!r}"
                if spec["exact_body"] is not None and body != spec["exact_body"]:
                    return f"{path}: body mismatch {body!r}"
                if spec["contains"] is not None and spec["contains"] not in body:
                    return f"{path}: missing {spec['contains']!r}"
                if path == "/db":
                    obj = json.loads(body)
                    if not (1 <= obj.get("id", 0) <= 10000 and 1 <= obj.get("randomnumber", 0) <= 10000):
                        return f"/db: invalid row {obj!r}"
                if path == "/fortunes" and body != canonical_fortunes:
                    return f"/fortunes: HTML body mismatch (len={len(body)} vs expected {len(canonical_fortunes)})"
        conn.request("GET", "/missing")
        resp = conn.getresponse()
        resp.read()
        if resp.status != 404:
            return f"/missing: expected 404, got {resp.status}"
    except Exception as exc:
        return f"{type(exc).__name__}: {exc}"
    finally:
        conn.close()
    return None


def _python_load_http(
    port: int, path: str, connections: int, warmup_s: float, duration_s: float
) -> dict:
    spec = HTTP_ENDPOINTS[path]
    want_ct = spec["content_type"]
    want_body = spec["exact_body"]
    want_sub = spec["contains"]

    def _run(secs: float) -> tuple[list[float], int, float]:
        latencies: list[float] = []
        errors = [0]
        lock = threading.Lock()
        t_start = time.perf_counter()
        deadline = t_start + secs

        def worker():
            mine: list[float] = []
            bad = 0
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            while (now := time.perf_counter()) < deadline:
                try:
                    conn.request("GET", path)
                    resp = conn.getresponse()
                    body = resp.read().decode("utf-8", errors="replace")
                    ct = (resp.getheader("content-type") or "").split(";")[0].strip().lower()
                    ok = (
                        resp.status == 200
                        and ct == want_ct
                        and (want_body is None or body == want_body)
                        and (want_sub is None or want_sub in body)
                    )
                except Exception:
                    ok = False
                    conn.close()
                if ok:
                    mine.append((time.perf_counter() - now) * 1000.0)
                else:
                    bad += 1
            conn.close()
            with lock:
                latencies.extend(mine)
                errors[0] += bad

        threads = [threading.Thread(target=worker) for _ in range(connections)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        return latencies, errors[0], time.perf_counter() - t_start

    if warmup_s > 0:
        _, warm_errs, _ = _run(warmup_s)
        if warm_errs > 0:
            raise RuntimeError(f"{path}: {warm_errs} errors during Python warmup")
    lats, errs, elapsed = _run(duration_s)
    lats.sort()

    def _pct(q: int) -> float:
        if not lats:
            return 0.0
        idx = max(0, (len(lats) * q + 99) // 100 - 1)
        return lats[min(idx, len(lats) - 1)]

    total = len(lats) + errs
    return {
        "generator": "python-threads",
        "requests": len(lats),
        "errors": errs,
        "errorRate": (errs / total) if total else 1.0,
        "rps": (len(lats) / elapsed) if elapsed > 0 else 0.0,
        "p50Ms": _pct(50),
        "p99Ms": _pct(99),
    }


def _go_load_http(
    loadgen: Path, port: int, path: str, connections: int, warmup_s: float, duration_s: float
) -> dict:
    spec = HTTP_ENDPOINTS[path]
    cmd = [
        str(loadgen),
        "-url", f"http://127.0.0.1:{port}{path}",
        "-c", str(connections),
        "-warmup", f"{int(warmup_s * 1000)}ms",
        "-duration", f"{int(duration_s * 1000)}ms",
        "-expect-status", "200",
        "-expect-ct", spec["content_type"],
    ]
    if spec["exact_body"] is not None:
        cmd += ["-expect-body", spec["exact_body"]]
    if spec["contains"] is not None:
        cmd += ["-expect-contains", spec["contains"]]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=max(30, int((warmup_s + duration_s) * 4)))
    if proc.returncode != 0:
        raise RuntimeError(f"loadgen {path} failed: {sanitize_text(proc.stderr or proc.stdout)}")
    return json.loads(proc.stdout)


def _with_http_server(
    cmd: list[str], cwd: Path, port: int, visit, env: dict[str, str] | None = None
):
    """Start server, wait until TCP connects while child is alive, then run `visit(port)`."""
    with tempfile.TemporaryFile() as err_f:
        proc = subprocess.Popen(
            cmd,
            cwd=cwd,
            env=env or _exec_env(),
            stdout=subprocess.DEVNULL,
            stderr=err_f,
        )
        try:
            deadline = time.monotonic() + 30.0
            while True:
                if proc.poll() is not None:
                    err_f.seek(0)
                    msg = sanitize_text(err_f.read().decode(errors="replace")[-1000:])
                    raise RuntimeError(f"HTTP server exited early ({proc.returncode}): {msg}")
                try:
                    socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                    break
                except OSError:
                    if time.monotonic() > deadline:
                        err_f.seek(0)
                        msg = sanitize_text(err_f.read().decode(errors="replace")[-1000:])
                        raise RuntimeError(f"HTTP server failed to start within 30s: {msg}")
                    time.sleep(0.05)
            # Keep `visit(port)` outside the readiness try/except so measurement OSErrors
            # propagate immediately rather than being silently retried as startup races.
            if proc.poll() is not None:
                err_f.seek(0)
                msg = sanitize_text(err_f.read().decode(errors="replace")[-1000:])
                raise RuntimeError(f"HTTP server died before measurement ({proc.returncode}): {msg}")
            return visit(port)
        finally:
            kill_proc(proc)
            proc.wait()


def measure_http(
    cli: Path,
    work: Path,
    *,
    external_dir: Path | None,
    endpoints: list[str],
    connections: int,
    concurrent_limit: int,
    warmup_s: float,
    duration_s: float,
    rounds: int,
    attribute: bool,
    allow_go_fallback: bool,
    timeout: int,
    extra_env: dict[str, str] | None,
) -> dict:
    suite_dir = work / "http"
    suite_dir.mkdir(parents=True, exist_ok=True)
    db_path = suite_dir / "techempower.sqlite3"
    seed_techempower_db(db_path)

    async_src = V012_HTTP_DIR / "techempower_serve_async.shiki"
    conc_src = V012_HTTP_DIR / "techempower_serve_concurrent.shiki"
    async_build, async_exe = _build_shiki_core(
        cli, async_src, suite_dir / "shiki-async", timeout=timeout, extra_env=extra_env
    )
    conc_build, conc_exe = _build_shiki_core(
        cli, conc_src, suite_dir / "shiki-concurrent", timeout=timeout, extra_env=extra_env
    )

    has_go = shutil.which("go") is not None
    loadgen_exe: Path | None = None
    if has_go:
        loadgen_exe = _build_go(str(V012_HTTP_DIR / "loadgen.go"), V012_HTTP_DIR, suite_dir / "loadgen")

    go_server_exe: Path | None = None
    go_server_mode: str | None = None
    go_reference_fallback = False
    go_endpoints: list[str] = []
    if has_go:
        if external_dir and (external_dir / "techempower" / "go" / "go.mod").is_file():
            try:
                go_server_exe = _build_go(
                    "./server", external_dir / "techempower" / "go", suite_dir / "go-techempower"
                )
                go_server_mode = "benchmarks-shiki/techempower/go"
                go_endpoints = list(endpoints)
            except RuntimeError as exc:
                if not allow_go_fallback:
                    raise RuntimeError(
                        f"failed to build external Go TechEmpower server (pass --allow-http-go-fallback to use go_server.go): {exc}"
                    ) from exc
                go_server_exe = None
                go_reference_fallback = True
        if go_server_exe is None:
            go_server_exe = _build_go(
                str(V012_HTTP_DIR / "go_server.go"), V012_HTTP_DIR, suite_dir / "go-stdlib"
            )
            go_server_mode = "benchmarks/v012/http/go_server.go"
            go_endpoints = [ep for ep in endpoints if not HTTP_ENDPOINTS[ep]["needs_db"]]

    servers: list[tuple[str, list[str]]] = [
        ("shiki_serve_async", list(endpoints)),
        ("shiki_serve_concurrent", list(endpoints)),
    ]
    if go_server_exe is not None:
        servers.append(("go", go_endpoints))

    raw_samples: dict[str, dict[str, list[dict]]] = {
        name: {ep: [] for ep in eps} for name, eps in servers
    }

    def _make_shiki_policy(addr: str) -> Path:
        policy_path = suite_dir / f"policy-{addr.replace(':', '_')}.json"
        policy_doc = {
            "listen": [addr],
            "clock": True,
            "http_max_connections": max(64, connections * 2),
            "http_max_handlers": max(32, concurrent_limit),
            "database": {
                "path": db_path.name,
                "transactions": {
                    "single_query": ["SELECT id, randomnumber FROM world WHERE id = ?1"],
                    "fortunes": ["SELECT id, message FROM fortune"],
                },
            },
        }
        policy_path.write_text(json.dumps(policy_doc, indent=2) + "\n", encoding="utf-8")
        return policy_path

    def _run_server(name: str, server_endpoints: list[str]) -> dict[str, dict]:
        port = _free_port()
        addr = f"127.0.0.1:{port}"
        if name == "shiki_serve_async":
            policy_path = _make_shiki_policy(addr)
            cmd = [str(async_exe), "--policy", str(policy_path), "--", "0", addr]
        elif name == "shiki_serve_concurrent":
            policy_path = _make_shiki_policy(addr)
            cmd = [
                str(conc_exe),
                "--policy",
                str(policy_path),
                "--",
                "0",
                addr,
                str(concurrent_limit),
                str(max(64, connections * 2)),
            ]
        elif go_server_mode == "benchmarks-shiki/techempower/go":
            cmd = [str(go_server_exe), "--db", str(db_path), "--port", str(port)]
        else:
            cmd = [str(go_server_exe), "-addr", addr]

        expected_srv = "Go" if name == "go" else "Shiki"

        def _visit(bound_port: int) -> dict[str, dict]:
            err = _verify_http_endpoints(bound_port, server_endpoints, expected_server=expected_srv)
            if err:
                raise RuntimeError(f"HTTP verify failed for {name}: {err}")
            per_ep: dict[str, dict] = {}
            for ep in server_endpoints:
                if loadgen_exe is not None:
                    res = _go_load_http(loadgen_exe, bound_port, ep, connections, warmup_s, duration_s)
                else:
                    res = _python_load_http(bound_port, ep, min(connections, 8), warmup_s, duration_s)
                if res["errorRate"] > 0.0:
                    raise RuntimeError(
                        f"HTTP {name} {ep}: non-zero error rate {res['errorRate']:.4%} ({res['errors']} errors)"
                    )
                per_ep[ep] = res
            return per_ep

        return _with_http_server(cmd, suite_dir, port, _visit)

    for r_idx in range(rounds):
        order = list(reversed(servers)) if r_idx % 2 else list(servers)
        for name, eps in order:
            found = _run_server(name, eps)
            for ep, metrics in found.items():
                raw_samples[name][ep].append(metrics)

    summary_out: dict[str, dict] = {}
    for ep in endpoints:
        ep_row: dict[str, dict] = {}
        for name, eps in servers:
            if ep not in eps or not raw_samples[name][ep]:
                continue
            rows = raw_samples[name][ep]
            rps_vals = [r["rps"] for r in rows]
            ep_row[name] = {
                "rpsMedian": round(statistics.median(rps_vals), 1),
                "rpsMin": round(min(rps_vals), 1),
                "rpsMax": round(max(rps_vals), 1),
                "p50MedianMs": round(statistics.median(r["p50Ms"] for r in rows), 3),
                "p99MedianMs": round(statistics.median(r["p99Ms"] for r in rows), 3),
                "maxErrorRate": max(r["errorRate"] for r in rows),
                "samples": rows,
            }
        # Comparative ratios
        ratios: dict[str, float | None] = {}
        if "shiki_serve_async" in ep_row and "shiki_serve_concurrent" in ep_row:
            a_rps = ep_row["shiki_serve_async"]["rpsMedian"]
            c_rps = ep_row["shiki_serve_concurrent"]["rpsMedian"]
            ratios["concurrentVsAsync"] = round(c_rps / a_rps, 4) if a_rps > 0 else None
        if "go" in ep_row:
            g_rps = ep_row["go"]["rpsMedian"]
            for sname in ("shiki_serve_async", "shiki_serve_concurrent"):
                if sname in ep_row and ep_row[sname]["rpsMedian"] > 0:
                    ratios[f"goVs_{sname}"] = round(g_rps / ep_row[sname]["rpsMedian"], 4)
        summary_out[ep] = {"servers": ep_row, "ratios": ratios}

    http_attribution: dict[str, dict] = {}
    if attribute:
        # Bounded 200-request instrumented run on /plaintext and /json so the server exits
        # cleanly and flushes `SHIKI_NATIVE_COUNTS=full` for both serve_async & serve_concurrent.
        for label, src, extra_cli in (
            ("shiki_serve_async", async_src, []),
            ("shiki_serve_concurrent", conc_src, [str(concurrent_limit), str(max(64, connections * 2))]),
        ):
            _, inst_exe = _build_shiki_core(
                cli, src, suite_dir / f"{label}-inst", instrumented=True, timeout=timeout, extra_env=extra_env
            )
            port = _free_port()
            addr = f"127.0.0.1:{port}"
            policy_path = _make_shiki_policy(addr)
            req_count = 200
            cmd = [str(inst_exe), "--policy", str(policy_path), "--", str(req_count), addr, *extra_cli]
            env = _exec_env(extra={"SHIKI_NATIVE_COUNTS": "full"})
            with tempfile.TemporaryFile() as err_f:
                proc = subprocess.Popen(
                    cmd, cwd=suite_dir, env=env, stdout=subprocess.DEVNULL, stderr=err_f
                )
                try:
                    deadline = time.monotonic() + 30.0
                    while True:
                        try:
                            socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                            break
                        except OSError:
                            if proc.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError(f"HTTP attribution server {label} did not start")
                            time.sleep(0.05)
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
                    for i in range(req_count):
                        ep = "/plaintext" if i % 2 == 0 else "/json"
                        conn.request("GET", ep)
                        resp = conn.getresponse()
                        resp.read()
                        if resp.status != 200:
                            raise RuntimeError(f"HTTP attribution {label} {ep}: status {resp.status}")
                    conn.close()
                    proc.wait(timeout=30)
                finally:
                    if proc.poll() is None:
                        kill_proc(proc)
                        proc.wait()
                err_f.seek(0)
                stderr_text = err_f.read().decode(errors="replace")
            counts = parse_native_counts(stderr_text)
            per_req = {}
            if counts:
                raw = counts["raw"]
                der = counts["derived"]
                per_req = {
                    "allocsPerReq": round(raw.get("alloc_count", 0) / req_count, 2),
                    "rcOpsPerReq": round(der["rc_ops"] / req_count, 2),
                    "framesPerReq": round(raw.get("frame_count", 0) / req_count, 2),
                    "frameInitBytesPerReq": round(der["frame_init_bytes"] / req_count, 1),
                    "heapZeroInitBytesPerReq": round(der["heap_zero_init_bytes"] / req_count, 1),
                    "copyBytesPerReq": round(der["copy_bytes"] / req_count, 1),
                    "cowBytesPerReq": round(der["cow_bytes"] / req_count, 1),
                }
            http_attribution[label] = {
                "requests": req_count,
                "counts": counts,
                "perRequest": per_req,
                "attribution": classify_bottlenecks(counts),
            }

    return {
        "generator": "go-net-http" if loadgen_exe is not None else "python-threads",
        "connections": connections,
        "concurrentLimit": concurrent_limit,
        "warmupSeconds": warmup_s,
        "durationSeconds": duration_s,
        "rounds": rounds,
        "goReference": go_server_mode,
        "goReferenceFallback": go_reference_fallback,
        "builds": {
            "shiki_serve_async": async_build,
            "shiki_serve_concurrent": conc_build,
        },
        "endpoints": summary_out,
        "attribution": http_attribution,
    }


# --- Ranking, comparability, comparison & Markdown rendering --------------------------------------

def rank_slowest_vs_go(report: dict, top_n: int = 10) -> list[dict]:
    """Return Top-N slowest workloads vs Go across LangArena (preferring run.js) and external."""
    rows: list[dict] = []
    suites = report.get("suites", {})

    la = suites.get("langarena")
    if la and la.get("inputs"):
        preferred = "run.js" if "run.js" in la["inputs"] else next(iter(la["inputs"]))
        attr_map = la.get("attribution", {})
        for task_name, info in la["inputs"][preferred].get("tasks", {}).items():
            ratio = info.get("ratioVsGo")
            attr = attr_map.get(task_name)
            shiki_s = info.get("shikiSeconds")
            rows.append(
                {
                    "suite": f"langarena/{preferred}",
                    "workload": task_name,
                    "timedOut": bool(info.get("timedOut")),
                    "timeoutSeconds": info.get("timeoutSeconds"),
                    "shikiMs": round(shiki_s * 1000.0, 3) if shiki_s is not None else None,
                    "goMs": round(info["goSeconds"] * 1000.0, 3) if info.get("goSeconds") is not None else None,
                    "ratioVsGo": ratio,
                    "attributionInput": attr.get("input") if attr else None,
                    "attributionElapsedMs": attr.get("rateElapsedMs") if attr else None,
                    "counts": attr.get("counts") if attr else None,
                    "attribution": attr.get("attribution") if attr else None,
                }
            )

    ext = suites.get("external")
    if ext and ext.get("programs"):
        for prog_name, info in ext["programs"].items():
            rows.append(
                {
                    "suite": "external",
                    "workload": prog_name,
                    "timedOut": False,
                    "shikiMs": info.get("shikiWallMs"),
                    "goMs": info.get("goWallMs"),
                    "ratioVsGo": info.get("ratioVsGo"),
                    "attributionInput": "external",
                    "attributionElapsedMs": info.get("shikiWallMs"),
                    "counts": info.get("counts"),
                    "attribution": info.get("attribution"),
                }
            )

    def _key(r: dict) -> tuple[int, float]:
        if r.get("timedOut"):
            return (2, float(r.get("timeoutSeconds") or 0.0))
        if r.get("ratioVsGo") is not None:
            return (1, float(r["ratioVsGo"]))
        return (0, float(r.get("shikiMs") or 0.0))

    rows.sort(key=_key, reverse=True)
    return rows[:top_n] if top_n > 0 else rows


def check_comparability(baseline: dict, current: dict) -> list[str]:
    """Return comparability mismatches between two reports (machine, toolchain, settings, refs)."""
    issues: list[str] = []
    bp = baseline.get("provenance") or {}
    cp = current.get("provenance") or {}

    for field in ("cpu", "os", "arch", "glibcVersion", "goVersion", "langarenaSha", "externalSha"):
        bv_val, cv_val = bp.get(field), cp.get(field)
        if bv_val is not None and cv_val is not None and bv_val != cv_val:
            issues.append(f"provenance.{field}: baseline={bv_val!r} vs current={cv_val!r}")

    b_env = bp.get("env") or {}
    c_env = cp.get("env") or {}
    for key in ENV_PROVENANCE_KEYS:
        if b_env.get(key) != c_env.get(key):
            issues.append(f"provenance.env.{key}: baseline={b_env.get(key)!r} vs current={c_env.get(key)!r}")

    bs = baseline.get("settings") or {}
    cs = current.get("settings") or {}
    for field in (
        "warmup",
        "iterations",
        "langarenaRunIterations",
        "httpConnections",
        "httpLimit",
        "httpWarmupSeconds",
        "httpDurationSeconds",
        "httpRounds",
        "httpEndpoints",
    ):
        bv_val, cv_val = bs.get(field), cs.get(field)
        if bv_val is not None and cv_val is not None and bv_val != cv_val:
            issues.append(f"settings.{field}: baseline={bv_val!r} vs current={cv_val!r}")

    b_http = (baseline.get("suites") or {}).get("http") or {}
    c_http = (current.get("suites") or {}).get("http") or {}
    if b_http and c_http:
        if b_http.get("goReference") != c_http.get("goReference"):
            issues.append(
                f"http.goReference: baseline={b_http.get('goReference')!r} vs current={c_http.get('goReference')!r}"
            )
        if b_http.get("generator") != c_http.get("generator"):
            issues.append(
                f"http.generator: baseline={b_http.get('generator')!r} vs current={c_http.get('generator')!r}"
            )

    return issues


def compare_reports(baseline: dict, current: dict, *, comparability_issues: list[str] | None = None) -> dict:
    """Compute structured diffs over common completed workloads + explicit timeout transitions."""
    diff: dict = {
        "baselineLabel": baseline.get("label"),
        "baselineGitSha": (baseline.get("provenance") or {}).get("gitShortSha"),
        "currentLabel": current.get("label"),
        "currentGitSha": (current.get("provenance") or {}).get("gitShortSha"),
        "comparabilityIssues": list(comparability_issues or []),
        "langarena": {},
        "external": {},
        "collections": {},
        "native": {},
        "http": {},
    }

    b_suites = baseline.get("suites", {})
    c_suites = current.get("suites", {})

    # LangArena — compare strictly over the intersection of common completed tasks,
    # and report timeout transitions explicitly.
    if "langarena" in b_suites and "langarena" in c_suites:
        b_inputs = b_suites["langarena"].get("inputs", {})
        c_inputs = c_suites["langarena"].get("inputs", {})
        for inp in sorted(set(b_inputs) & set(c_inputs)):
            b_in, c_in = b_inputs[inp], c_inputs[inp]
            b_tasks, c_tasks = b_in.get("tasks", {}), c_in.get("tasks", {})
            task_deltas = {}
            common_b_ratios: list[float] = []
            common_c_ratios: list[float] = []
            common_b_shiki = 0.0
            common_c_shiki = 0.0
            common_completed = 0
            resolved_timeouts: list[str] = []
            new_timeouts: list[str] = []
            still_timed_out: list[str] = []

            for name in sorted(set(b_tasks) & set(c_tasks)):
                brow, crow = b_tasks[name], c_tasks[name]
                b_to = bool(brow.get("timedOut"))
                c_to = bool(crow.get("timedOut"))
                if b_to and not c_to:
                    resolved_timeouts.append(name)
                elif not b_to and c_to:
                    new_timeouts.append(name)
                elif b_to and c_to:
                    still_timed_out.append(name)
                else:
                    common_completed += 1
                    bt = brow.get("shikiSeconds")
                    ct = crow.get("shikiSeconds")
                    if bt is not None and ct is not None:
                        common_b_shiki += float(bt)
                        common_c_shiki += float(ct)
                    br = brow.get("ratioVsGo")
                    cr = crow.get("ratioVsGo")
                    if br and cr:
                        common_b_ratios.append(float(br))
                        common_c_ratios.append(float(cr))

                bt = brow.get("shikiSeconds")
                ct = crow.get("shikiSeconds")
                speedup = round(bt / ct, 4) if (not b_to and not c_to and bt and ct and ct > 0) else None
                task_deltas[name] = {
                    "baselineTimedOut": b_to,
                    "currentTimedOut": c_to,
                    "baselineShikiSeconds": bt,
                    "currentShikiSeconds": ct,
                    "speedup": speedup,
                    "baselineRatioVsGo": brow.get("ratioVsGo"),
                    "currentRatioVsGo": crow.get("ratioVsGo"),
                }

            common_b_gm = geometric_mean(common_b_ratios)
            common_c_gm = geometric_mean(common_c_ratios)
            diff["langarena"][inp] = {
                "commonCompletedTaskCount": common_completed,
                "commonRatioTaskCount": len(common_b_ratios),
                "baselineGeomeanVsGo": round(common_b_gm, 4) if common_b_gm is not None else None,
                "currentGeomeanVsGo": round(common_c_gm, 4) if common_c_gm is not None else None,
                "geomeanSpeedup": (
                    round(common_b_gm / common_c_gm, 4)
                    if common_b_gm and common_c_gm and common_c_gm > 0
                    else None
                ),
                "commonBaselineTotalSeconds": round(common_b_shiki, 6),
                "commonCurrentTotalSeconds": round(common_c_shiki, 6),
                "timeoutTransitions": {
                    "resolvedTimeouts": resolved_timeouts,
                    "newTimeouts": new_timeouts,
                    "stillTimedOut": still_timed_out,
                },
                "tasks": task_deltas,
            }

    # External
    if "external" in b_suites and "external" in c_suites:
        b_ext, c_ext = b_suites["external"], c_suites["external"]
        progs = {}
        for name in sorted(set(b_ext.get("programs", {})) & set(c_ext.get("programs", {}))):
            bp, cp = b_ext["programs"][name], c_ext["programs"][name]
            if bp.get("metric") == "scimark_mflops" and bp.get("shikiMflops") and cp.get("shikiMflops"):
                speedup = round(cp["shikiMflops"] / bp["shikiMflops"], 4)
            else:
                bm, cm = bp.get("shikiWallMs"), cp.get("shikiWallMs")
                speedup = round(bm / cm, 4) if bm and cm and cm > 0 else None
            progs[name] = {
                "baselineMs": bp.get("shikiWallMs"),
                "currentMs": cp.get("shikiWallMs"),
                "speedup": speedup,
                "baselineRatioVsGo": bp.get("ratioVsGo"),
                "currentRatioVsGo": cp.get("ratioVsGo"),
            }
        b_gm, c_gm = b_ext.get("geomeanRatioVsGo"), c_ext.get("geomeanRatioVsGo")
        diff["external"] = {
            "baselineGeomeanVsGo": b_gm,
            "currentGeomeanVsGo": c_gm,
            "geomeanSpeedup": round(b_gm / c_gm, 4) if b_gm and c_gm and c_gm > 0 else None,
            "programs": progs,
        }

    # Collections
    if "collections" in b_suites and "collections" in c_suites:
        bc, cc = b_suites["collections"].get("cases", {}), c_suites["collections"].get("cases", {})
        for name in sorted(set(bc) & set(cc)):
            bm, cm = bc[name]["fullMedianMs"], cc[name]["fullMedianMs"]
            diff["collections"][name] = {
                "baselineMs": bm,
                "currentMs": cm,
                "speedup": round(bm / cm, 4) if cm > 0 else None,
                "baselineScaling": bc[name]["scalingRatio"],
                "currentScaling": cc[name]["scalingRatio"],
            }

    # Native
    if "native" in b_suites and "native" in c_suites:
        bn, cn = b_suites["native"].get("cases", {}), c_suites["native"].get("cases", {})
        for name in sorted(set(bn) & set(cn)):
            bm, cm = bn[name]["executionMedianMs"], cn[name]["executionMedianMs"]
            diff["native"][name] = {
                "baselineMs": bm,
                "currentMs": cm,
                "speedup": round(bm / cm, 4) if cm > 0 else None,
            }

    # HTTP
    if "http" in b_suites and "http" in c_suites:
        be, ce = b_suites["http"].get("endpoints", {}), c_suites["http"].get("endpoints", {})
        for ep in sorted(set(be) & set(ce)):
            ep_diff = {}
            for sname in sorted(set(be[ep].get("servers", {})) & set(ce[ep].get("servers", {}))):
                br = be[ep]["servers"][sname]["rpsMedian"]
                cr = ce[ep]["servers"][sname]["rpsMedian"]
                ep_diff[sname] = {
                    "baselineRps": br,
                    "currentRps": cr,
                    "speedup": round(cr / br, 4) if br > 0 else None,
                }
            diff["http"][ep] = ep_diff

    return diff


def _fmt_num(val: float | int | None, digits: int = 2, suffix: str = "") -> str:
    if val is None:
        return "—"
    if isinstance(val, int):
        return f"{val:,}{suffix}"
    return f"{val:,.{digits}f}{suffix}"


def _fmt_bytes(val: int | None) -> str:
    if val is None:
        return "—"
    if val >= 1024 * 1024 * 1024:
        return f"{val / (1024 ** 3):.2f} GiB"
    if val >= 1024 * 1024:
        return f"{val / (1024 ** 2):.1f} MiB"
    if val >= 1024:
        return f"{val / 1024:.1f} KiB"
    return f"{val} B"


def render_markdown(report: dict) -> str:
    """Render a clean, sanitized GitHub-Flavored Markdown report."""
    # The original ABI v4 report predates schemaKind and also used version 2.
    if report.get("schemaKind") == "v013-abiv4-baseline" or "beforeAbiV4" in (
        report.get("suites", {}).get("langarena") or {}
    ):
        raise ValueError("Incompatible ABI v4 baseline layout. Use bench_v013.render(report).")
    report = sanitize_obj(report)
    prov = report.get("provenance", {})
    settings = report.get("settings", {})
    suites = report.get("suites", {})
    label = report.get("label", "baseline")

    dirty_str = (
        "dirty (tracked edits)"
        if prov.get("gitDirty") is True
        else ("clean" if prov.get("gitDirty") is False else "unknown")
    )

    lines: list[str] = [
        f"# v0.12.0 Performance Report — {label}",
        "",
        f"Generated by `scripts/bench_v012.py` (schema v{report.get('schemaVersion', SCHEMA_VERSION)}) for Issue #765.",
        "",
        "## Machine & Toolchain Provenance",
        "",
        "| Item | Value |",
        "| --- | --- |",
        f"| Commit | `{prov.get('gitSha') or 'unknown'}` (`{prov.get('gitShortSha') or '—'}`, working tree: {dirty_str}) |",
        f"| OS / Kernel | {prov.get('osSummary') or '—'} |",
        f"| CPU | {prov.get('cpu') or '—'} ({prov.get('cores') or '—'} logical cores, unpinned) |",
        f"| glibc | `{prov.get('glibcBanner') or prov.get('glibcVersion') or '—'}` |",
        f"| Rust | `{prov.get('rustcVersion') or '—'}` |",
        f"| Go | `{prov.get('goVersion') or '—'}` |",
        f"| C Compiler | `{prov.get('ccVersion') or '—'}` |",
        f"| CLI SHA-256 | `{(prov.get('cliSha256') or '—')[:16]}` |",
        f"| Stage 2 SHA-256 | `{(prov.get('stage2Sha256') or '—')[:16]}` |",
        f"| Bridge SHA-256 | `{(prov.get('bridgeSha256') or '—')[:16]}` |",
        f"| Harness SHA-256 | `{(prov.get('harnessSha256') or '—')[:16]}` |",
    ]
    if prov.get("langarenaSha"):
        lines.append(f"| LangArena Ref | `{prov['langarenaSha'][:12]}` |")
    if prov.get("externalSha"):
        lines.append(f"| benchmarks-shiki Ref | `{prov['externalSha'][:12]}` |")
    env_pairs = [f"{k}={v}" for k, v in (prov.get("env") or {}).items() if v is not None]
    lines.append(f"| Runtime Env | `{', '.join(env_pairs) if env_pairs else 'default'}` |")
    lines.append("")

    # Executive Summary
    lines += ["## Executive Summary", ""]
    if "langarena" in suites:
        for inp, data in suites["langarena"].get("inputs", {}).items():
            gm = _fmt_num(data.get("geomeanRatioVsGo"), 2, "x")
            gm_lb = _fmt_num(data.get("geomeanLowerBoundRatioVsGo"), 2, "x")
            tot_r = _fmt_num(data.get("totalRatioVsGo"), 2, "x")
            t_out = data.get("timedOutTasks") or []
            resumed_n = data.get("resumedTaskCount", 0)
            resumed_note = f", {resumed_n} resumed from checkpoint" if resumed_n else ""
            if inp == "test.js":
                lines.append(
                    f"- **LangArena (`test.js`, {data.get('completedTaskCount', data['taskCount'])}/{data['taskCount']} completed)**: "
                    f"Shiki total `{data['shikiInternalSeconds']:.3f}s`"
                    + (
                        f" vs Go `{data['goInternalSeconds']:.3f}s` (total `{tot_r}`; "
                        f"1 ms output quantization limits Go non-zero tasks to {data['geomeanTaskCount']}/{data['taskCount']} — "
                        f"use `run.js` for authoritative Shiki/Go ratios)"
                        if data.get("goInternalSeconds") is not None
                        else ""
                    )
                )
            else:
                t_note = (
                    f"; **timed out ({len(t_out)}): {', '.join(t_out)}** "
                    f"(all-{data['taskCount']} lower-bound geomean using timeout floor: **`>={gm_lb}`**)"
                    if t_out
                    else ""
                )
                lines.append(
                    f"- **LangArena (`{inp}`, {data.get('completedTaskCount', data['taskCount'])}/{data['taskCount']} completed{resumed_note})**: "
                    f"matched completed total Shiki `{data['shikiInternalSeconds']:.3f}s`"
                    + (
                        f" vs Go `{data['goInternalSeconds']:.3f}s` (matched total `{tot_r}`, "
                        f"**completed geomean vs Go: `{gm}`** across {data['geomeanTaskCount']} completed tasks; "
                        f"{data['within3xGoCount']}/{data['geomeanTaskCount']} within 3x Go)"
                        if data.get("goInternalSeconds") is not None
                        else ""
                    )
                    + t_note
                )
    if "external" in suites:
        ext = suites["external"]
        lines.append(
            f"- **ADR 0368 External Programs ({ext['programCount']} programs, 1BRC=100,000 rows)**: "
            f"**geomean vs Go: `{_fmt_num(ext.get('geomeanRatioVsGo'), 2, 'x')}`**"
        )
    if "http" in suites:
        http_s = suites["http"]
        pt = http_s.get("endpoints", {}).get("/plaintext", {}).get("servers", {})
        a_rps = pt.get("shiki_serve_async", {}).get("rpsMedian")
        c_rps = pt.get("shiki_serve_concurrent", {}).get("rpsMedian")
        g_rps = pt.get("go", {}).get("rpsMedian")
        lines.append(
            f"- **HTTP `/plaintext` ({http_s['generator']}, {http_s['connections']} conns)**: "
            f"`serve_async` `{_fmt_num(a_rps, 0)} req/s`, "
            f"`serve_concurrent` `{_fmt_num(c_rps, 0)} req/s`"
            + (f", Go `{_fmt_num(g_rps, 0)} req/s`" if g_rps is not None else "")
        )
    lines.append("")

    # LangArena tables
    if "langarena" in suites:
        lines += [
            "## LangArena 50 Items (Shiki Native AOT vs Go)",
            "",
            "> Note: On Linux, Shiki Peak RSS is measured in-image via `/proc/self/status` (`VmHWM`). "
            "Go Peak RSS is left blank (`—`) on Linux because `wait4` inherits the parent Python process RSS floor.",
            "",
        ]
        for inp, data in suites["langarena"].get("inputs", {}).items():
            t_out = data.get("timedOutTasks") or []
            lines += [
                f"### LangArena `{inp}`",
                "",
                f"Warmup: {data['warmup']}, Iterations: {data['iterations']}, "
                f"Completed: {data.get('completedTaskCount', data['taskCount'])}/{data['taskCount']} "
                f"(Resumed: {data.get('resumedTaskCount', 0)}). "
                f"Shiki Peak RSS: {_fmt_bytes(data.get('shikiPeakRssBytes'))}, "
                f"Go Peak RSS: {_fmt_bytes(data.get('goPeakRssBytes'))}.",
                "",
            ]
            if inp == "test.js":
                lines += [
                    "Note: `test.js` runs sub-millisecond in Go on most tasks (1 ms output resolution); "
                    "treat per-item ratios here as coarse smoke checks and use `run.js` for Shiki/Go comparisons.",
                    "",
                ]
            lines += [
                "| Task | Shiki (s) | Go (s) | Shiki / Go | Shiki RSS |",
                "| --- | ---: | ---: | ---: | ---: |",
            ]
            for name, row in data.get("tasks", {}).items():
                if row.get("timedOut"):
                    shiki_cell = f"TIMEOUT (>{row.get('timeoutSeconds', '?')}s)"
                    lb_r = row.get("lowerBoundRatioVsGo")
                    ratio_cell = f"TIMEOUT (>={lb_r:.1f}x)" if lb_r is not None else "TIMEOUT"
                else:
                    shiki_cell = f"{row['shikiSeconds']:.3f}"
                    ratio_cell = _fmt_num(row.get("ratioVsGo"), 2, "x")
                lines.append(
                    f"| {name} | {shiki_cell} | "
                    f"{_fmt_num(row.get('goSeconds'), 3)} | "
                    f"{ratio_cell} | {_fmt_bytes(row.get('shikiPeakRssBytes'))} |"
                )
            gm_cell = f"**geomean {_fmt_num(data.get('geomeanRatioVsGo'), 2, 'x')}**"
            if t_out and data.get("geomeanLowerBoundRatioVsGo") is not None:
                gm_cell += f" (all-{data['taskCount']} >= {data['geomeanLowerBoundRatioVsGo']:.2f}x)"
            lines.append(
                f"| **Matched Completed Total / Geomean ({data.get('completedTaskCount', data['taskCount'])}/{data['taskCount']})** | "
                f"**{data['shikiInternalSeconds']:.3f}** | "
                f"**{_fmt_num(data.get('goInternalSeconds'), 3)}** | "
                f"{gm_cell} | **{_fmt_bytes(data.get('shikiPeakRssBytes'))}** |"
            )
            if t_out and data.get("goAllTasksSeconds") is not None:
                lines.append(
                    f"| *Go All-Tasks Total (incl. {len(t_out)} timed-out Shiki task(s))* | — | "
                    f"*{data['goAllTasksSeconds']:.3f}* | *timed out: {', '.join(t_out)}* | — |"
                )
            lines.append("")

    # External ADR 0368 programs
    if "external" in suites:
        ext = suites["external"]
        lines += [
            "## ADR 0368 External Programs (`benchmarks-shiki`)",
            "",
            "Notes: `1brc/onebrc` runs on the pinned `benchmarks-shiki` `5c9e6c6` dataset (100,000 rows). "
            "Go RSS is omitted (`—`) on Linux because `wait4` reflects the parent Python process floor.",
            "",
            "| Program | Shiki (ms) | Go (ms) | Shiki / Go | Extra | Shiki RSS | Go RSS |",
            "| --- | ---: | ---: | ---: | --- | ---: | ---: |",
        ]
        for name, row in ext.get("programs", {}).items():
            extra = ""
            if row.get("metric") == "scimark_mflops":
                extra = f"MFLOPS: {_fmt_num(row.get('shikiMflops'), 1)} vs {_fmt_num(row.get('goMflops'), 1)}"
            lines.append(
                f"| {name} | {_fmt_num(row.get('shikiWallMs'), 1)} | "
                f"{_fmt_num(row.get('goWallMs'), 1)} | "
                f"{_fmt_num(row.get('ratioVsGo'), 2, 'x')} | "
                f"{extra or '—'} | {_fmt_bytes(row.get('shikiPeakRssBytes'))} | "
                f"{_fmt_bytes(row.get('goPeakRssBytes'))} |"
            )
        lines.append(
            f"| **Geometric Mean vs Go** | — | — | **{_fmt_num(ext.get('geomeanRatioVsGo'), 2, 'x')}** | — | — | — |"
        )
        lines.append("")

    # Collections
    if "collections" in suites:
        lines += [
            "## In-Repo Collections (`benchmarks/collections/`)",
            "",
            "| Case | Full `n` (ms) | Quarter `n/4` (ms) | `n / (n/4)` Scaling | Peak RSS |",
            "| --- | ---: | ---: | ---: | ---: |",
        ]
        for name, row in suites["collections"].get("cases", {}).items():
            lines.append(
                f"| {name} | {row['fullMedianMs']:.2f} | {row['quarterMedianMs']:.2f} | "
                f"{row['scalingRatio']:.2f}x | {_fmt_bytes(row.get('peakRssBytes'))} |"
            )
        lines.append("")

    # Native baseline + practical
    if "native" in suites:
        lines += [
            "## In-Repo Native Baseline & Practical Suite",
            "",
            "| Case | `shiki_main` (ms) | Process (ms) | Peak RSS | Binary |",
            "| --- | ---: | ---: | ---: | ---: |",
        ]
        for name, row in suites["native"].get("cases", {}).items():
            lines.append(
                f"| {name} | {row['executionMedianMs']:.2f} | {row['processMedianMs']:.2f} | "
                f"{_fmt_bytes(row.get('peakRssBytes'))} | {_fmt_bytes(row.get('binaryBytes'))} |"
            )
        lines.append("")

    # HTTP
    if "http" in suites:
        http_s = suites["http"]
        lines += [
            "## HTTP Comparative Suite (`serve_async` vs `serve_concurrent` vs Go)",
            "",
            f"Load generator: `{http_s['generator']}`, {http_s['connections']} connections, "
            f"`serve_concurrent` limit={http_s['concurrentLimit']}, "
            f"{http_s['warmupSeconds']}s warmup + {http_s['durationSeconds']}s load x {http_s['rounds']} rounds. "
            f"Go reference: `{http_s.get('goReference') or 'none'}`. "
            "Note: all servers run on unpinned logical cores on loopback; on `/db` and `/fortunes`, "
            "the Go reference uses `database/sql` prepared statements over a connection pool (`modernc.org/sqlite`), "
            "whereas Shiki executes policy-backed `Sql.transaction` calls.",
            "",
            "| Endpoint | Server | req/s median (min-max) | p50 (ms) | p99 (ms) | Ratios |",
            "| --- | --- | ---: | ---: | ---: | --- |",
        ]
        for ep, ep_data in http_s.get("endpoints", {}).items():
            ratios = ep_data.get("ratios", {})
            ratio_notes = []
            if ratios.get("concurrentVsAsync") is not None:
                ratio_notes.append(f"conc/async={ratios['concurrentVsAsync']:.2f}x")
            if ratios.get("goVs_shiki_serve_async") is not None:
                ratio_notes.append(f"go/async={ratios['goVs_shiki_serve_async']:.2f}x")
            if ratios.get("goVs_shiki_serve_concurrent") is not None:
                ratio_notes.append(f"go/conc={ratios['goVs_shiki_serve_concurrent']:.2f}x")
            note_str = ", ".join(ratio_notes) or "—"
            first = True
            for sname, srow in ep_data.get("servers", {}).items():
                lines.append(
                    f"| {ep} | `{sname}` | "
                    f"{srow['rpsMedian']:,.0f} ({srow['rpsMin']:,.0f}-{srow['rpsMax']:,.0f}) | "
                    f"{srow['p50MedianMs']:.3f} | {srow['p99MedianMs']:.3f} | "
                    f"{note_str if first else '—'} |"
                )
                first = False
        lines.append("")
        if http_s.get("attribution"):
            lines += [
                "### HTTP Per-Request Runtime Attribution (200 mixed `/plaintext` + `/json` requests)",
                "",
                "| Server | Allocs/req | RC ops/req | Frames/req | Frame-init B/req | Heap zero-init B/req | Copy (CoW) B/req | Primary |",
                "| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
            ]
            for sname, arow in http_s["attribution"].items():
                pr = arow.get("perRequest", {})
                prim = ", ".join((arow.get("attribution") or {}).get("primary", []))
                copy_cow = (
                    f"{_fmt_num(pr.get('copyBytesPerReq'), 1)} ({_fmt_num(pr.get('cowBytesPerReq'), 1)} CoW)"
                    if pr
                    else "—"
                )
                lines.append(
                    f"| `{sname}` | {_fmt_num(pr.get('allocsPerReq'), 1)} | "
                    f"{_fmt_num(pr.get('rcOpsPerReq'), 1)} | {_fmt_num(pr.get('framesPerReq'), 1)} | "
                    f"{_fmt_num(pr.get('frameInitBytesPerReq'), 1)} | "
                    f"{_fmt_num(pr.get('heapZeroInitBytesPerReq'), 1)} | {copy_cow} | "
                    f"`{prim or '—'}` |"
                )
            lines.append("")

    # Top-10 Slowest vs Go & Attribution
    top10 = report.get("topSlowestVsGo") or rank_slowest_vs_go(report, top_n=10)
    if top10:
        attr_inputs = sorted({item["attributionInput"] for item in top10 if item.get("attributionInput")})
        lines += [
            "## Top-10 Slowest Workloads vs Go & Bottleneck Attribution",
            "",
            "Primary categories are **counter estimates**. `unexplained_compute` is the remaining wall time "
            "(including uncounted work). Without a matching wall sample, only estimated costs are ranked. "
            "Hardware measurements are separate (`perfStat`).",
            "",
            "Counter semantics match `crates/shiki-rt/c/memory.c`: `Frame init` (`frame_init_bytes`) is frame slot `memset`, "
            "`Heap zero-init` (`zero_init_bytes`) is successful `calloc` zeroing, and `Copy (CoW)` shows total `copy_bytes` "
            "with its `cow_bytes` subset in parentheses (never summed).",
            "",
        ]
        if attr_inputs:
            lines += [
                f"Ranking is ordered by full-scale Shiki/Go ratio (`run.js` / `external`). "
                f"Per-task `SHIKI_NATIVE_COUNTS=full` counters and `Attr Time` below come from: `{', '.join(attr_inputs)}` "
                "(pass `--attribute-input run.js` for full-scale Baseline B attribution).",
                "",
            ]
        lines += [
            "| # | Suite | Workload | Ranked Shiki (ms) | Go (ms) | Shiki / Go | Attr Input (ms) | Allocs | RC ops | Frames (Frameless %) | Frame init | Heap zero-init | Copy (CoW subset) | Unexplained | Primary Bottlenecks |",
            "| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ]
        for idx, item in enumerate(top10, 1):
            counts = item.get("counts") or {}
            raw = counts.get("raw") or {}
            der = counts.get("derived") or {}
            fr_rate = der.get("frameless_rate")
            frames_str = (
                f"{raw['frame_count']:,} ({fr_rate * 100:.0f}%)"
                if "frame_count" in raw and fr_rate is not None
                else (_fmt_num(raw.get("frame_count"), 0))
            )
            prim = ", ".join((item.get("attribution") or {}).get("primary", [])) or "—"
            residual = (item.get("attribution") or {}).get("shares", {}).get("unexplained_compute")
            residual_cell = f"{residual:.2%}" if residual is not None else "—"
            if item.get("timedOut"):
                shiki_cell = f"TIMEOUT (>{item.get('timeoutSeconds', '?')}s)"
                ratio_cell = "TIMEOUT"
            else:
                shiki_cell = _fmt_num(item.get("shikiMs"), 1)
                ratio_cell = _fmt_num(item.get("ratioVsGo"), 2, "x")
            attr_in = item.get("attributionInput")
            attr_ms = item.get("attributionElapsedMs")
            attr_cell = (
                f"`{attr_in}` ({_fmt_num(attr_ms, 1)})"
                if attr_in and attr_ms is not None
                else (f"`{attr_in}`" if attr_in else "—")
            )
            copy_cell = (
                f"{_fmt_bytes(der.get('copy_bytes'))} ({_fmt_bytes(der.get('cow_bytes'))})"
                if "copy_bytes" in der
                else "—"
            )
            lines.append(
                f"| {idx} | `{item['suite']}` | {item['workload']} | "
                f"{shiki_cell} | {_fmt_num(item.get('goMs'), 1)} | "
                f"{ratio_cell} | {attr_cell} | "
                f"{_fmt_num(raw.get('alloc_count'), 0)} | {_fmt_num(der.get('rc_ops'), 0)} | "
                f"{frames_str} | {_fmt_bytes(der.get('frame_init_bytes'))} | "
                f"{_fmt_bytes(der.get('heap_zero_init_bytes'))} | {copy_cell} | {residual_cell} | `{prim}` |"
            )
        lines.append("")

    # Comparison delta if present
    comp = report.get("comparison")
    if comp:
        lines += [
            f"## Comparison vs `{comp.get('baselineLabel')}` (`{comp.get('baselineGitSha') or '—'}`)",
            "",
        ]
        if comp.get("comparabilityIssues"):
            lines.append("> **Warning**: `--allow-incomparable` was used despite mismatches:")
            for issue in comp["comparabilityIssues"]:
                lines.append(f"> - {issue}")
            lines.append("")
        for inp, ldiff in comp.get("langarena", {}).items():
            tr = ldiff.get("timeoutTransitions") or {}
            t_bits = []
            if tr.get("resolvedTimeouts"):
                t_bits.append(f"resolved timeouts: {', '.join(tr['resolvedTimeouts'])}")
            if tr.get("newTimeouts"):
                t_bits.append(f"NEW timeouts: {', '.join(tr['newTimeouts'])}")
            if tr.get("stillTimedOut"):
                t_bits.append(f"still timed out: {', '.join(tr['stillTimedOut'])}")
            t_suffix = f" ({'; '.join(t_bits)})" if t_bits else ""
            lines.append(
                f"- **LangArena `{inp}` common-completed geomean vs Go ({ldiff.get('commonCompletedTaskCount', 0)} common tasks)**: "
                f"`{_fmt_num(ldiff.get('baselineGeomeanVsGo'), 2, 'x')}` -> "
                f"`{_fmt_num(ldiff.get('currentGeomeanVsGo'), 2, 'x')}` "
                f"(speedup `{_fmt_num(ldiff.get('geomeanSpeedup'), 2, 'x')}`){t_suffix}"
            )
        ext_d = comp.get("external") or {}
        if ext_d.get("programs"):
            lines.append(
                f"- **External ADR 0368 geomean vs Go**: "
                f"`{_fmt_num(ext_d.get('baselineGeomeanVsGo'), 2, 'x')}` -> "
                f"`{_fmt_num(ext_d.get('currentGeomeanVsGo'), 2, 'x')}` "
                f"(speedup `{_fmt_num(ext_d.get('geomeanSpeedup'), 2, 'x')}`)"
            )
        lines.append("")

    # Reproduce & Baseline B instructions
    suites_str = ",".join(settings.get("suites") or ["langarena", "external", "collections", "native", "http"])
    timeout_val = settings.get("timeout", 300)
    cot_flag = " --continue-on-timeout" if settings.get("continueOnTimeout", True) else ""
    attr_in_flag = (
        f" --attribute-input {settings['attributeInput']}"
        if settings.get("attributeInput")
        else ""
    )
    env_exports = [
        f"export {k}={v}"
        for k, v in (prov.get("env") or {}).items()
        if v is not None
    ]
    if not any(e.startswith("export SHIKI_DATA_THREADS=") for e in env_exports):
        env_exports.append("export SHIKI_DATA_THREADS=2")

    lines += [
        f"## Reproducing `{label}`",
        "",
        "```sh",
        "export SHIKI_STAGE2_BIN=/path/to/standalone/stage2",
        "export LD_LIBRARY_PATH=/path/to/standalone",
        *env_exports,
        "python3 -B scripts/bench_v012.py \\",
        f"  --label {label} \\",
        "  --cli target/release/shiki \\",
        "  --stage2 \"$SHIKI_STAGE2_BIN\" \\",
        "  --langarena /path/to/LangArena \\",
        f"  --langarena-input {settings.get('langarenaInput', 'both')} \\",
        "  --external /path/to/benchmarks-shiki \\",
        f"  --suites {suites_str} \\",
        f"  --warmup {settings.get('warmup', 1)} --iterations {settings.get('iterations', 3)} --langarena-run-iterations {settings.get('langarenaRunIterations', 1)} \\",
        f"  --http-connections {settings.get('httpConnections', 32)} --http-limit {settings.get('httpLimit', 16)} --http-warmup {settings.get('httpWarmupSeconds', 1.0)} --http-duration {settings.get('httpDurationSeconds', 2.0)} --http-rounds {settings.get('httpRounds', 3)} \\",
        f"  --attribute --attribute-top {settings.get('attributeTop', 10)}{attr_in_flag} \\",
        f"  --timeout {timeout_val}{cot_flag} \\",
        f"  --json benchmarks/v012/{label}.json \\",
        f"  --markdown benchmarks/v012/{label}.md",
        "```",
        "",
        "## Running Baseline B (After `#787`, `#789`, `#767`)",
        "",
        "After landing Track 0 PRs (`#787`, `#789`, `#767`), re-run under identical machine/glibc/Go/env conditions and diff against Baseline A (pass `--attribute-input run.js` for full-scale Top-10 deep attribution):",
        "",
        "```sh",
        "export SHIKI_STAGE2_BIN=/path/to/standalone/stage2",
        "export LD_LIBRARY_PATH=/path/to/standalone",
        *env_exports,
        "python3 -B scripts/bench_v012.py \\",
        "  --label baseline-b \\",
        "  --cli target/release/shiki \\",
        "  --stage2 \"$SHIKI_STAGE2_BIN\" \\",
        "  --langarena /path/to/LangArena \\",
        "  --langarena-input both \\",
        "  --external /path/to/benchmarks-shiki \\",
        "  --suites langarena,external,collections,native,http \\",
        f"  --warmup {settings.get('warmup', 1)} --iterations {settings.get('iterations', 3)} --langarena-run-iterations {settings.get('langarenaRunIterations', 1)} \\",
        f"  --http-connections {settings.get('httpConnections', 32)} --http-limit {settings.get('httpLimit', 16)} --http-warmup {settings.get('httpWarmupSeconds', 1.0)} --http-duration {settings.get('httpDurationSeconds', 2.0)} --http-rounds {settings.get('httpRounds', 3)} \\",
        "  --attribute --attribute-top 10 --attribute-input run.js \\",
        f"  --timeout {timeout_val} --continue-on-timeout \\",
        "  --compare benchmarks/v012/baseline-a.json \\",
        "  --json benchmarks/v012/baseline-b.json \\",
        "  --markdown benchmarks/v012/baseline-b.md",
        "```",
        "",
    ]
    return "\n".join(lines)


# --- CLI entrypoint -------------------------------------------------------------------------------

def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--label", default="baseline-a", help="report label (e.g. baseline-a, baseline-b)")
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--stage2", type=Path, help="standalone stage2 binary (sets SHIKI_STAGE2_BIN)")
    parser.add_argument(
        "--suites",
        default=None,
        help="comma-separated subset of: langarena,external,collections,native,http "
        "(default: langarena,collections,native,http plus external when --external is set)",
    )
    parser.add_argument("--langarena", type=Path, help="pinned kostya/LangArena checkout (d16f6f6)")
    parser.add_argument(
        "--langarena-input",
        choices=["test.js", "run.js", "both"],
        default="test.js",
        help="LangArena input file(s) to measure",
    )
    parser.add_argument("--langarena-filter", default="", help="substring filter for LangArena tasks")
    parser.add_argument("--external", type=Path, help="pinned ks250206/benchmarks-shiki checkout (5c9e6c6)")
    parser.add_argument("--external-filter", default="", help="substring filter for external programs")
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--iterations", type=int, default=3)
    parser.add_argument("--langarena-run-iterations", type=int, default=1)
    parser.add_argument("--http-connections", type=int, default=32)
    parser.add_argument("--http-limit", type=int, default=16, help="serve_concurrent handler limit")
    parser.add_argument("--http-warmup", type=float, default=1.0)
    parser.add_argument("--http-duration", type=float, default=2.0)
    parser.add_argument("--http-rounds", type=int, default=3)
    parser.add_argument(
        "--http-endpoints",
        default="/plaintext,/json,/db,/fortunes",
        help="comma-separated HTTP endpoints to test",
    )
    parser.add_argument(
        "--attribute",
        "--counts",
        dest="attribute",
        action="store_true",
        help="run instrumented SHIKI_NATIVE_COUNTS=full bottleneck attribution",
    )
    parser.add_argument(
        "--attribute-top",
        type=int,
        default=10,
        help="number of slowest LangArena tasks to attribute individually (0 = all)",
    )
    parser.add_argument(
        "--attribute-input",
        choices=["test.js", "run.js"],
        default=None,
        help="which LangArena input to use for per-task attribution",
    )
    parser.add_argument(
        "--perf-stat",
        action="store_true",
        help="attach `perf stat` counters to attributed workloads when available",
    )
    parser.add_argument("--allow-unpinned", action="store_true", help="skip pinned SHA checks on external repos")
    parser.add_argument(
        "--allow-incomparable",
        action="store_true",
        help="allow --compare even when machine, toolchain, env, or suite settings differ",
    )
    parser.add_argument(
        "--allow-http-go-fallback",
        action="store_true",
        help="allow falling back to benchmarks/v012/http/go_server.go if external Go TechEmpower build fails",
    )
    parser.add_argument(
        "--continue-on-timeout",
        action="store_true",
        help="record timed-out LangArena run.js tasks as TIMEOUT and continue remaining tasks",
    )
    parser.add_argument(
        "--checkpoint",
        type=Path,
        help="checkpoint JSON file for incremental save/resume of LangArena run.js tasks",
    )
    parser.add_argument("--compare", type=Path, help="previous bench_v012 JSON report to compare against")
    parser.add_argument("--json", type=Path, help="write JSON report to PATH")
    parser.add_argument("--markdown", type=Path, help="write Markdown summary to PATH")
    parser.add_argument("--timeout", type=int, default=600)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    cli = args.cli.resolve()
    if not cli.is_file():
        raise SystemExit(f"CLI not found: {cli}")

    stage2_env = args.stage2.resolve() if args.stage2 else (
        Path(os.environ["SHIKI_STAGE2_BIN"]).resolve()
        if os.environ.get("SHIKI_STAGE2_BIN")
        else None
    )
    extra_env: dict[str, str] = {}
    if stage2_env is not None:
        extra_env["SHIKI_STAGE2_BIN"] = str(stage2_env)
        os.environ["SHIKI_STAGE2_BIN"] = str(stage2_env)

    if args.suites is None:
        selected = ["langarena", "collections", "native", "http"]
        if args.external:
            selected.insert(1, "external")
    else:
        selected = [s.strip() for s in args.suites.split(",") if s.strip()]
    valid_suites = {"langarena", "external", "collections", "native", "http"}
    unknown = set(selected) - valid_suites
    if unknown:
        raise SystemExit(f"unknown suites: {', '.join(sorted(unknown))}")

    endpoints = [ep.strip() for ep in args.http_endpoints.split(",") if ep.strip()]
    for ep in endpoints:
        if ep not in HTTP_ENDPOINTS:
            raise SystemExit(f"unknown HTTP endpoint: {ep}")

    langarena_dir = args.langarena.resolve() if args.langarena else None
    external_dir = args.external.resolve() if args.external else None

    provenance = collect_provenance(
        cli=cli,
        stage2=stage2_env,
        langarena_dir=langarena_dir,
        external_dir=external_dir,
    )

    suites_report: dict[str, dict] = {}
    with tempfile.TemporaryDirectory(prefix="shiki-v012-") as tmp:
        work = Path(tmp)
        if "langarena" in selected:
            print("[bench_v012] Running LangArena...", file=sys.stderr, flush=True)
            suites_report["langarena"] = measure_langarena(
                cli,
                work,
                langarena_dir=langarena_dir,
                input_mode=args.langarena_input,
                task_filter=args.langarena_filter,
                warmup=args.warmup,
                iterations=args.iterations,
                run_iterations=args.langarena_run_iterations,
                attribute=args.attribute,
                attribute_top=args.attribute_top,
                attribute_input=args.attribute_input,
                perf_stat=args.perf_stat,
                timeout=args.timeout,
                continue_on_timeout=args.continue_on_timeout,
                checkpoint_path=args.checkpoint.resolve() if args.checkpoint else None,
                provenance=provenance,
                allow_unpinned=args.allow_unpinned,
                extra_env=extra_env or None,
            )
        if "external" in selected:
            if external_dir is None:
                raise SystemExit("--external DIR is required when running the external suite")
            print("[bench_v012] Running ADR 0368 external programs...", file=sys.stderr, flush=True)
            suites_report["external"] = measure_external(
                cli,
                work,
                external_dir=external_dir,
                program_filter=args.external_filter,
                warmup=args.warmup,
                iterations=args.iterations,
                attribute=args.attribute,
                perf_stat=args.perf_stat,
                timeout=args.timeout,
                allow_unpinned=args.allow_unpinned,
                extra_env=extra_env or None,
            )
        if "collections" in selected:
            print("[bench_v012] Running in-repo collections suite...", file=sys.stderr, flush=True)
            suites_report["collections"] = measure_collections(
                cli,
                work,
                warmup=args.warmup,
                iterations=args.iterations,
                attribute=args.attribute,
                timeout=args.timeout,
                extra_env=extra_env or None,
            )
        if "native" in selected:
            print("[bench_v012] Running in-repo native baseline suite...", file=sys.stderr, flush=True)
            suites_report["native"] = measure_native_suite(
                cli,
                work,
                warmup=args.warmup,
                iterations=args.iterations,
                attribute=args.attribute,
                timeout=args.timeout,
                extra_env=extra_env or None,
            )
        if "http" in selected:
            print("[bench_v012] Running HTTP comparative suite (serve_async vs serve_concurrent)...", file=sys.stderr, flush=True)
            suites_report["http"] = measure_http(
                cli,
                work,
                external_dir=external_dir,
                endpoints=endpoints,
                connections=args.http_connections,
                concurrent_limit=args.http_limit,
                warmup_s=args.http_warmup,
                duration_s=args.http_duration,
                rounds=args.http_rounds,
                attribute=args.attribute,
                allow_go_fallback=args.allow_http_go_fallback,
                timeout=args.timeout,
                extra_env=extra_env or None,
            )

    report: dict = {
        "schemaVersion": SCHEMA_VERSION,
        "label": args.label,
        "provenance": provenance,
        "settings": {
            "suites": selected,
            "langarenaInput": args.langarena_input,
            "warmup": args.warmup,
            "iterations": args.iterations,
            "langarenaRunIterations": args.langarena_run_iterations,
            "attribute": args.attribute,
            "attributeTop": args.attribute_top,
            "attributeInput": args.attribute_input,
            "perfStat": args.perf_stat,
            "timeout": args.timeout,
            "continueOnTimeout": args.continue_on_timeout,
            "checkpointUsed": args.checkpoint is not None,
            "allowIncomparable": args.allow_incomparable,
            "allowHttpGoFallback": args.allow_http_go_fallback,
            "httpConnections": args.http_connections,
            "httpLimit": args.http_limit,
            "httpWarmupSeconds": args.http_warmup,
            "httpDurationSeconds": args.http_duration,
            "httpRounds": args.http_rounds,
            "httpEndpoints": endpoints,
            "env": provenance.get("env"),
        },
        "suites": suites_report,
    }
    report["topSlowestVsGo"] = rank_slowest_vs_go(report, top_n=10)

    if args.compare:
        baseline = json.loads(args.compare.read_text(encoding="utf-8"))
        issues = check_comparability(baseline, report)
        if issues and not args.allow_incomparable:
            raise SystemExit(
                "incomparable baseline report (pass --allow-incomparable to override):\n  - "
                + "\n  - ".join(issues)
            )
        report["comparison"] = compare_reports(baseline, report, comparability_issues=issues)

    report = sanitize_obj(report)
    md_text = render_markdown(report)

    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.markdown:
        args.markdown.parent.mkdir(parents=True, exist_ok=True)
        args.markdown.write_text(md_text, encoding="utf-8")
    if not args.json and not args.markdown:
        print(md_text, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
