"""Units, comparability and regression rules of the integrated benchmarks (ADR 0369).

Nothing here starts a process or reads a clock, so every rule can be tested with made-up samples.
"""
import statistics
from math import comb

# metric -> (unit, True if more is better). A value in another unit is refused, never converted.
METRICS = {
    "main": ("ns", False),
    "process": ("ns", False),
    "build": ("ns", False),
    "check": ("ns", False),
    "self_build": ("ns", False),
    "peak_rss": ("bytes", False),
    "throughput": ("req/s", True),
    "p50": ("ms", False),
    "p99": ("ms", False),
    "error_rate": ("ratio", False),
}
# What a timing covers. Each kind has its own table, so that a column never mixes two of them.
KINDS = {
    "aot-run": "Native AOT, `main` only: no compilation and no process start",
    "aot-process": "Native AOT, whole process: no compilation",
    "build-cold": "`shiki build --pipeline core` with an empty cache",
    "build-warm": "the same build again with its cache",
    "cli-check": "`shiki check compiler/main.shiki`",
    "self-build": "Stage 2 compiles Stage 3, verified byte for byte",
    "web": "HTTP server in a native executable, load generator on the same machine",
}
# Two series are comparable only if all of these are equal.
IDENTITY = ("case", "metric", "unit", "kind", "scale", "target", "frontend", "route", "threads", "cache",
            "inputSha256", "expectedSha256", "settings")
# Metrics that depend on the emitted code and the input, not on the clock. Less is always better.
# `requests` and `requested_bytes` add up malloc, calloc and realloc, so that they show an allocation
# that was merged into another one (#606). Counters where more is better, such as `frameless_count`
# and `reuse_hit_count`, are left out: their loss appears in `frame_count` and `alloc_count`.
STRUCTURE = {
    **dict.fromkeys(("alloc_count", "requests", "retain_count", "release_count", "cow_count", "frame_count",
                     "opcode_count", "sync_count", "reload_count", "core_functions"), "count"),
    **dict.fromkeys(("requested_bytes", "payload_bytes", "copy_bytes", "cow_bytes", "frame_init_bytes",
                     "binary_bytes"), "bytes"),
}
# What remains exact when a program computes on several threads (ADR 0327).
SCHEDULED = {"cow_count", "cow_bytes", "sync_count", "reload_count", "core_functions", "binary_bytes"}

DEFAULTS = {
    "minEffect": 0.05,       # A smaller change of a median is never a regression.
    "minAbsolute": {"ns": 200_000, "bytes": 1 << 20, "ms": 0.05, "req/s": 0, "ratio": 0},
    "noiseFactor": 2.0,      # The threshold is at least this many times the A/A bound.
    "maxNoise": 0.15,        # Above it the run says nothing about this case.
    "minPairs": 6,           # Fewer pairs have no 95% interval of the median.
}


class PolicyError(ValueError):
    """A report or budget that must not be interpreted at all."""


def finite(x):
    """A number from 0 up. `True`, NaN and the infinities are none."""
    return isinstance(x, (int, float)) and not isinstance(x, bool) and 0 <= x < float("inf")


def series(*, case, metric, unit, kind, arm, samples, scale, target, frontend, route, threads, cache,
           inputSha256, expectedSha256, settings=None, **extra):
    """One arm of one measurement. All fields of IDENTITY have to be given."""
    if metric not in METRICS or kind not in KINDS:
        raise PolicyError(f"{case}: unknown metric or kind: {metric}, {kind}")
    if unit != METRICS[metric][0]:
        raise PolicyError(f"{case} {metric}: unit mismatch: got {unit}, expected {METRICS[metric][0]}")
    if scale not in ("full", "reduced"):
        raise PolicyError(f"{case}: scale must be full or reduced: {scale}")
    # Only an error rate can be zero. A time or size of zero was not measured.
    if any(not finite(x) or not x and metric != "error_rate" for x in samples):
        raise PolicyError(f"{case} {metric}: invalid sample")
    return dict(case=case, metric=metric, unit=unit, kind=kind, arm=arm, scale=scale, target=target,
                frontend=frontend, route=route, threads=threads, cache=cache, inputSha256=inputSha256,
                expectedSha256=expectedSha256, settings=settings, n=len(samples),
                median=statistics.median(samples) if samples else None,
                min=min(samples, default=None), max=max(samples, default=None), samples=samples, **extra)


def differences(a, b):
    return [k for k in IDENTITY if a.get(k) != b.get(k)]


def interval(values):
    """Median and a distribution-free interval that covers it with at least 95%, or None.

    The bounds are order statistics (sign test), so one slow sample cannot move them far."""
    xs, n = sorted(values), len(values)
    k, tail = 0, 0
    while k < n // 2:
        tail += comb(n, k)
        if 2 * tail > 0.05 * 2 ** n:
            break
        k += 1
    middle = statistics.median(xs) if xs else None
    return middle, (xs[k - 1], xs[n - k]) if k else None


def slowdowns(new, old):
    """Ratio of each interleaved pair. Above 1 is worse, for every metric."""
    if differences(new, old):
        raise PolicyError(f"{new['case']} {new['metric']}: not comparable: {', '.join(differences(new, old))}")
    if new["n"] != old["n"]:
        raise PolicyError(f"{new['case']} {new['metric']}: samples are missing: {new['n']} and {old['n']}")
    if METRICS[new["metric"]][1]:
        new, old = old, new
    pairs = list(zip(new["samples"], old["samples"]))
    ratios = [a / b for a, b in pairs if finite(a) and finite(b) and b]
    if len(ratios) != len(pairs) or not all(finite(r) and r for r in ratios):
        raise PolicyError(f"{new['case']} {new['metric']}: a sample is not a positive number")
    return ratios


def judge(new, old, control, policy=None):
    """Compare two interleaved arms. `control` is a second arm of the same compiler as `new`."""
    p = {**DEFAULTS, **(policy or {})}
    ratios, same = slowdowns(new, old), slowdowns(new, control)
    result = dict(case=new["case"], metric=new["metric"], kind=new["kind"], pairs=len(ratios))
    if len(ratios) < p["minPairs"]:
        return dict(result, verdict="unjudged", reason=f"needs {p['minPairs']} pairs")
    middle, (low, high) = interval(ratios)
    _, (a, b) = interval(same)
    noise = max(abs(a - 1), abs(b - 1))
    threshold = max(p["minEffect"], p["noiseFactor"] * noise)
    result.update(ratio=middle, low=low, high=high, noise=noise, threshold=threshold)
    small = abs(new["median"] - old["median"]) < p["minAbsolute"][new["unit"]]
    # First of all: such a run cannot prove "unchanged" either.
    if noise > p["maxNoise"]:
        verdict, reason = "inconclusive", "the control arms differ too much"
    elif small:
        verdict, reason = "unchanged", "below the smallest absolute difference"
    elif low > 1 and middle >= 1 + threshold:
        verdict, reason = "regression", None
    elif high < 1 and middle <= 1 / (1 + threshold):
        verdict, reason = "improvement", None
    elif high < 1 + threshold and low > 1 / (1 + threshold):
        verdict, reason = "unchanged", None
    else:
        verdict, reason = "inconclusive", "the interval reaches the threshold"
    return dict(result, verdict=verdict, reason=reason)


def confirm(first, second):
    """A regression counts only if a second, separately built run shows it as well."""
    if first["verdict"] == second["verdict"]:
        return dict(second, confirmed=True)
    # A flagged change that does not come back is not proven either way.
    settled = {first["verdict"], second["verdict"]} == {"inconclusive", "unchanged"}
    verdict = "unchanged" if settled and second["verdict"] == "unchanged" else "inconclusive"
    return dict(second, verdict=verdict, confirmed=False,
                reason=f"first run: {first['verdict']}, second run: {second['verdict']}")


def check_budgets(data):
    """Return budgets only if every part is well-formed. A damaged file must never mean "no limit"."""
    def shape(value, where, *keys):
        if not isinstance(value, dict) or keys and value.keys() != set(keys):
            raise PolicyError(f"budgets: {where} must be an object" + (f" with {', '.join(keys)}" if keys else ""))
        return value

    def require(ok, where, what):
        if not ok:
            raise PolicyError(f"budgets: {where} must be {what}")

    shape(data, "the file", "schemaVersion", "units", "platforms", "tolerance")
    require(type(data["schemaVersion"]) is int and data["schemaVersion"] == 1, "schemaVersion", "1")
    for name, unit in shape(data["units"], "units").items():
        # Checked for the whole file, so that a platform without an entry cannot hide it.
        require(name in STRUCTURE and unit == STRUCTURE[name], f"the unit of {name}", STRUCTURE.get(name, "absent"))
    for unit, tolerance in shape(data["tolerance"], "tolerance", "count", "bytes").items():
        for key, value in shape(tolerance, f"tolerance of {unit}", "percent", "absolute").items():
            require(finite(value) and (key != "percent" or value <= 100), f"{key} of {unit}", "a valid tolerance")
    for key, entry in shape(data["platforms"], "platforms").items():
        shape(entry, key, "revision", "cc", "rustc", "cases")
        for name in ("revision", "cc", "rustc"):
            require(entry[name] is None or isinstance(entry[name], str), f"{key} {name}", "text")
        for case, budget in shape(entry["cases"], f"{key} cases").items():
            shape(budget, f"{key} {case}", "inputSha256", "metrics")
            sha = budget["inputSha256"]
            require(isinstance(sha, str) and len(sha) == 64 and not set(sha) - set("0123456789abcdef"),
                    f"{key} {case} inputSha256", "a SHA-256")
            for name, value in shape(budget["metrics"], f"{key} {case} metrics").items():
                require(name in data["units"] and finite(value), f"{key} {case} {name}", "a count with a unit")
    return data


def limit(value, unit, tolerance):
    t = tolerance[unit]
    return value + max(t["absolute"], value * t["percent"] // 100)


def check_structure(case, measured, budget, tolerance, units):
    """Failures and notes of one case against its fixed budget."""
    failures, notes = [], []
    for name, want in budget.items():
        if units.get(name) != STRUCTURE.get(name) or name not in STRUCTURE:
            failures.append(dict(case=case, kind="unit_mismatch",
                                 detail=f"{name}: budget in {units.get(name)}, measured in {STRUCTURE.get(name)}"))
            continue
        got = measured.get(name)
        if got is None:
            failures.append(dict(case=case, kind="missing_metric", detail=name))
        elif got > limit(want, units[name], tolerance):
            failures.append(dict(case=case, kind="structure_regression", detail=(
                f"{name}: {got:,} {units[name]}, budget {want:,} "
                f"(limit {limit(want, units[name], tolerance):,})")))
        elif want > limit(got, units[name], tolerance):
            notes.append(f"{case} {name}: {want:,} -> {got:,}. Lower the budget to keep the gain.")
    for name in measured.keys() - budget.keys():
        failures.append(dict(case=case, kind="no_budget", detail=name))
    return failures, notes
