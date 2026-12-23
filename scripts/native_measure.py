"""Shared units and eligibility rules for Stage 2 native reports (ADR 0333)."""
import hashlib
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RSS_SOURCE = ("wait4" if hasattr(os, "wait4") else
              "PeakWorkingSetSize" if sys.platform == "win32" else None)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_digest(path):
    # Avoid retaining compiler-sized buffers in the parent before wait4.
    h = hashlib.sha256()
    with path.open("rb") as stream:
        while block := stream.read(1024 * 1024):
            h.update(block)
    return h.hexdigest()


def cpu_name():
    if sys.platform == "win32":
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                                r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
                return winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
        except OSError:
            pass
    return platform.processor() or platform.machine()


def metadata(profile):
    cpu = cpu_name()
    if sys.platform == "linux" and Path("/proc/cpuinfo").is_file():
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    try:
        sha = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, stderr=subprocess.DEVNULL, text=True
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        sha = None  # Source archive
    flags = ("SHIKI_OPT_DISABLE", "SHIKI_NATIVE_OPT_ENABLE", "SHIKI_NATIVE_OPT_DISABLE",
             "SHIKI_CRANELIFT_OPT_LEVEL", "CC", "CFLAGS", "RUSTFLAGS",
             "CARGO_PROFILE_RELEASE_CODEGEN_UNITS")
    return dict(gitSha=sha, platform=platform.platform(), cpu=cpu, cores=os.cpu_count(),
                profile=profile, flags={k: os.environ.get(k) for k in flags},
                rssSource=RSS_SOURCE)


def summary(samples):
    return dict(samplesNs=samples, iterations=len(samples),
                medianNs=statistics.median(samples) if samples else None,
                minNs=min(samples, default=None), maxNs=max(samples, default=None))


def peak_working_set(child):
    """Peak RSS of a finished Windows process. Its open handle keeps the counters."""
    import ctypes
    from ctypes import wintypes

    class Counters(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                    *((name, ctypes.c_size_t) for name in (
                        "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
                        "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
                        "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage"))]

    counters = Counters(cb=ctypes.sizeof(Counters))
    query = ctypes.WinDLL("kernel32").K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    if not query(int(child._handle), ctypes.byref(counters), counters.cb):
        return None
    return counters.PeakWorkingSetSize or None


def kill(child):
    """End the child. Windows does not end the processes that it started."""
    if sys.platform == "win32":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(child.pid)], check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    child.kill()


def observed(args, env=None, timeout=None, capture=True, cwd=None):
    """Wait for this child, never subtract cumulative RUSAGE_CHILDREN maxima.

    The result of a child that was ended by `timeout` has `timed_out` set."""
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic_ns()
        with subprocess.Popen(args, env=env, cwd=cwd, stdout=out if capture else None,
                              stderr=err if capture else None) as child:
            rss = None
            expired = threading.Event()

            def expire():
                expired.set()
                kill(child)

            if hasattr(os, "wait4"):
                timer = threading.Timer(timeout, expire) if timeout else None
                if timer:
                    timer.start()
                try:
                    _, status, usage = os.wait4(child.pid, 0)
                    child.returncode = os.waitstatus_to_exitcode(status)
                    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
                finally:
                    if timer:
                        timer.cancel()
            else:
                try:
                    child.wait(timeout=timeout)
                except subprocess.TimeoutExpired:
                    expire()
                    child.wait()
            elapsed = time.monotonic_ns() - start
            if sys.platform == "win32":
                rss = peak_working_set(child)
        out.seek(0)
        err.seek(0)
        result = subprocess.CompletedProcess(args, child.returncode, out.read(), err.read())
        result.timed_out = expired.is_set()
        return result, start, elapsed, rss


def route(trace, requested, result):
    """Require exactly one final publication for this build, even on refusal."""
    try:
        event = json.loads(trace.read_text())
        if (not isinstance(event, dict) or event.get("command") != "build"
                or event.get("target") != "native"
                or event.get("requestedRoute", event.get("requestedPipeline")) != requested
                or event.get("requestedPipeline", requested) != requested
                or not event.get("frontend") or not event.get("actualRoute")):
            event = {}
    except (OSError, ValueError):
        event = {}
    actual = event.get("actualRoute")
    if not actual:
        status = "unrecorded"
    elif actual == "unsupported":
        refused = event.get("code") == "SHK-B001" or b"SHK-B001" in result.stderr
        status = "rejected" if requested == "core" and refused else "unsupported"
    elif result.returncode:
        status = "build_failed"
    elif actual in ("legacy_fallback", "legacy"):
        status = actual
    elif actual != "core":
        status = "unsupported"
    else:
        status = "unverified"
    reason = event.get("feature") or event.get("reason")
    if status == "unrecorded":
        reason = "missing, ambiguous or inconsistent native trace"
    return dict(requestedRoute=requested, actualRoute=actual, frontend=event.get("frontend"),
                status=status, reason=reason,
                trace=event, outputVerified=None, executionStatus="not_run")


def clean_env():
    return {k: v for k, v in os.environ.items() if k not in {
        "SHIKI_NATIVE_COUNTS", "SHIKI_NATIVE_INSTRUMENT", "SHIKI_NATIVE_TIMINGS",
        "SHIKI_PIPELINE_TRACE", "SHIKI_NO_CACHE", "SHIKI_PIPELINE",
    }}


def build(cli, source, expected, folder, requested, cache, purpose, host, *,
          timeout=None, extra_env=None):
    folder.mkdir(parents=True, exist_ok=True)
    exe = folder / ("app.exe" if os.name == "nt" else "app")
    trace = folder / "trace.jsonl"
    trace.unlink(missing_ok=True)
    exe.unlink(missing_ok=True)
    env = dict(clean_env(), SHIKI_PIPELINE_TRACE=str(trace), SHIKI_CACHE_TRACE="1",
               SHIKI_CACHE_DIR=str(folder / "cache"), SHIKI_BUILD_CACHE=str(folder / "cache"))
    if purpose == "counts":
        env["SHIKI_NATIVE_INSTRUMENT"] = "1"
    env = {k: v for k, v in {**env, **(extra_env or {})}.items() if v is not None}
    result, _, elapsed, rss = observed(
        [cli, "build", source, "--target", "native", "--pipeline", requested, "-o", exe], env, timeout
    )
    row = route(trace, requested, result)
    row["cacheEvents"] = [line for line in result.stderr.decode(errors="replace").splitlines()
                          if line.startswith("shiki cache ")]
    if result.returncode or not exe.is_file():
        row["diagnostic"] = result.stderr.decode(errors="replace")[-1000:]
        row["reason"] = row["reason"] or row["diagnostic"] or "no executable"
        if row["status"] in ("unverified", "legacy_fallback", "legacy"):
            row["status"] = "build_failed"
    if getattr(result, "timed_out", False):
        row.update(status="timeout", reason=f"build exceeded {timeout} s")
    row.update(host, target="native", purpose=purpose, cache=cache,
               input=os.path.relpath(source, ROOT), inputSha256=file_digest(source),
               expectedSha256=digest(expected), outputSha256=None,
               binaryBytes=exe.stat().st_size if exe.is_file() else None,
               build={**summary([elapsed]), "peakRssBytes": rss, "rssSource": host["rssSource"]},
               instrumented=purpose == "counts",
               warmup=0, samples=[], peakRssBytes=None, execution=summary([]),
               process=summary([]), startup=summary([]))
    # The build's wait4 value belongs to the build only. For the executable
    # we require an in-image measurement on Linux (wait4 can include Python).
    row["rssSource"] = None
    row["cacheHits"] = sum(line.startswith("shiki cache hit ") for line in row["cacheEvents"])
    if row["actualRoute"] == "core":
        row["buildConfig"] = dict(craneliftOptLevel=env.get("SHIKI_CRANELIFT_OPT_LEVEL", "speed"),
                                  runtimeFlags=["-std=c99", "-O3", "-DNDEBUG"],
                                  instrumentation=env.get("SHIKI_NATIVE_INSTRUMENT"))
    return row, exe


def execute(row, exe, expected, *, warmup=False, timeout=None, args=(), cwd=None, normalize=None):
    env = clean_env()
    purpose = row["purpose"]
    if purpose == "counts":
        env["SHIKI_NATIVE_COUNTS"] = "full"
    elif purpose == "timing":
        env["SHIKI_NATIVE_TIMINGS"] = "1"
    where = {"cwd": cwd} if cwd else {}
    result, start, wall, wait_rss = observed([exe, *args], env, timeout, **where)
    rss = None
    output = result.stdout.replace(b"\r\n", b"\n")
    if normalize:
        output = normalize(output)
    row["outputSha256"] = digest(output)
    if getattr(result, "timed_out", False):
        row.update(status="timeout", reason=f"run exceeded {timeout} s",
                   executionStatus="timeout", outputVerified=False)
        return False
    if result.returncode or output != expected:
        row["status"] = "execution_failed" if result.returncode else "checksum_mismatch"
        row["reason"] = result.stderr.decode(errors="replace")[-1000:] or repr(output[:200])
        row["executionStatus"] = row["status"]
        row["outputVerified"] = False
        return False
    row["executionStatus"] = "verified"
    row["outputVerified"] = True
    if row["status"] == "unverified":
        row["status"] = "verified"
    if warmup:
        row["warmup"] += 1
        return True
    if purpose in ("timing", "counts"):
        prefix = "native_counts " if purpose == "counts" else "shiki_main_start_ns="
        lines = [line for line in result.stderr.decode(errors="replace").splitlines()
                 if line.startswith(prefix)]
        try:
            line, = lines
            values = {k: int(v) for k, v in (s.split("=", 1)
                      for s in line.removeprefix("native_counts ").split())}
            if purpose == "counts":
                calls = values["frame_count"] - values["worker_count"] + values["frameless_count"]
                if min(values.values()) < 0:
                    raise ValueError("negative counter")
                if row["frontend"] == "stage2" and "folded_checks" not in values:
                    raise ValueError("missing instrumented build marker")
                row["framelessRate"] = values["frameless_count"] / calls if calls else None
                row["counts"] = values
            else:
                if values.get("image_peak_bytes", 0) > 0:
                    rss = values["image_peak_bytes"]
                    row["rssSource"] = "VmHWM"
                elif sys.platform != "linux" and wait_rss is not None:
                    rss = wait_rss
                    row["rssSource"] = RSS_SOURCE
                elapsed = values["shiki_main_ns"]
                startup = values["shiki_main_start_ns"] - start
                if elapsed < 0 or elapsed > wall:
                    raise ValueError("invalid execution duration")
        except (ValueError, KeyError):
            row.update(status="unrecorded", reason="missing or invalid " + prefix)
            return False
    if rss is not None:
        row["peakRssBytes"] = max(row["peakRssBytes"] or 0, rss)
    if purpose in ("timing", "array_process"):
        sample = dict(processNs=wall, peakRssBytes=rss)
        if purpose == "timing":
            sample.update(executionNs=elapsed,
                          startupNs=startup if 0 <= startup <= wall - elapsed else None)
        row["samples"].append(sample)
        for key in ("process", "execution", "startup"):
            row[key] = summary([s[key + "Ns"] for s in row["samples"]
                                if s.get(key + "Ns") is not None])
    return True


def eligible(rows):
    """Fail closed. Process, bootstrap, instrumented and JIT times never qualify."""
    return {row["input"]: row for row in rows
            if row.get("target") == "native" and row.get("purpose") == "timing"
            and row.get("frontend") == "stage2" and row.get("requestedRoute") == "core"
            and row.get("actualRoute") == "core" and row.get("status") == "verified"
            and row.get("outputVerified") is True and row.get("expectedSha256")
            and row.get("outputSha256") == row["expectedSha256"]
            and row.get("instrumented") is False and row["warmup"] > 0
            and row["execution"]["iterations"] == len(row["execution"]["samplesNs"]) >= 5}


def direct_aot(rows):
    return {name: row["execution"] for name, row in eligible(rows).items()}


def compare(rows, previous):
    """Absolute changes from a previous report, only for comparable series."""
    old = eligible(previous)
    changes = {}
    for name, row in eligible(rows).items():
        base = old.get(name)
        if not base:
            changes[name] = {"status": "no_verified_baseline"}
            continue
        keys = ("inputSha256", "expectedSha256", "cpu", "cores", "profile", "flags",
                "buildConfig", "cache", "warmup", "rssSource")
        differences = [k for k in keys if base[k] != row[k]]
        if differences:
            changes[name] = dict(status="incompatible", differences=differences)
            continue
        changes[name] = dict(
            status="compared", baselineSha=base["gitSha"],
            medianDeltaNs=row["execution"]["medianNs"] - base["execution"]["medianNs"],
            binaryDeltaBytes=row["binaryBytes"] - base["binaryBytes"],
            peakRssDeltaBytes=(row["peakRssBytes"] - base["peakRssBytes"]
                               if row["peakRssBytes"] and base["peakRssBytes"] else None))
    return changes
