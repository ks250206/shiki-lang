"""Combine sharded 3-target Wasm matrix reports and enforce the CI gate (#653, ADR 0373).

    python3 -B scripts/wasm_matrix_gate.py shard-*.json \\
        --out target/wasm-matrix-combined.json \\
        --baseline tests/wasm-matrix/baseline/report.json \\
        --no-fallback --no-regressions

Only the standard library is used. Exits with 1 on any manifest, denominator,
fallback, regression, or (with --strict) unmet-entry violation.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import wasm_matrix as matrix  # noqa: E402
import wasm_matrix_run as runner  # noqa: E402


def normalize_platform(platform):
    """Normalize `uname -srm` (`<sysname> <release> <machine>`) to `<sysname> <machine>`.

    GitHub-hosted runners within the same matrix job can land on Azure VMs with
    different Linux kernel patch releases while running identical OS, architecture,
    and toolchains. Preserve any non-3-token value verbatim so OS/arch differences
    are still caught.
    """
    if not isinstance(platform, str):
        return platform
    parts = platform.split()
    if len(parts) == 3:
        return f"{parts[0]} {parts[2]}"
    return platform


def normalize_shard_environment(env):
    """Return a comparison view of a shard's `environment` with only volatile VM kernel patch stripped."""
    if not isinstance(env, dict):
        return env
    normalized = dict(env)
    if "platform" in normalized:
        normalized["platform"] = normalize_platform(normalized["platform"])
    return normalized


def diff_shard_environments(base_env, env):
    """Return the sorted list of environment keys that differ between two shards."""
    norm_base = normalize_shard_environment(base_env)
    norm_env = normalize_shard_environment(env)
    if norm_base == norm_env:
        return []
    if not isinstance(norm_base, dict) or not isinstance(norm_env, dict):
        return ["environment"]
    keys = sorted(set(norm_base) | set(norm_env))
    return [k for k in keys if norm_base.get(k) != norm_env.get(k)]


def combine_shards(manifest, shard_reports, root=matrix.ROOT):
    """Combine shards while ignoring volatile VM kernel release differences in `platform`."""
    if not shard_reports:
        return matrix.combine_shards(manifest, shard_reports, root)

    env_problems = []
    base_env = None
    base_idx = 1
    normalized_reports = []
    for part in shard_reports:
        shard = part.get("shard")
        valid_shard = (
            isinstance(shard, dict)
            and type(shard.get("index")) is int
            and type(shard.get("total")) is int
            and 1 <= shard["index"] <= shard["total"]
        )
        if not valid_shard:
            normalized_reports.append(part)
            continue
        idx, total = shard["index"], shard["total"]
        env = part.get("environment")
        if base_env is None:
            base_env = env
            base_idx = idx
            normalized_reports.append(part)
            continue
        diff_keys = diff_shard_environments(base_env, env)
        if not diff_keys:
            if env != base_env and isinstance(env, dict) and isinstance(base_env, dict):
                aligned_env = dict(env)
                if "platform" in base_env:
                    aligned_env["platform"] = base_env["platform"]
                part = {**part, "environment": aligned_env}
            normalized_reports.append(part)
        else:
            env_problems.append(
                f"combine: shard {idx}/{total} environment differs from shard {base_idx} in {diff_keys}"
            )
            # Align environment when delegating so matrix.combine_shards does not emit a duplicate generic line.
            normalized_reports.append({**part, "environment": base_env})

    combined, problems = matrix.combine_shards(manifest, normalized_reports, root)
    return combined, env_problems + problems


def check_regressions(report, baseline):
    """Fail if any entry that passed in `baseline` regressed out of `pass`."""
    problems = []
    baseline_pass = {
        row["id"] for row in baseline.get("results") or [] if row.get("status") == "pass"
    }
    current = {row["id"]: row for row in report.get("results") or []}
    for eid in sorted(baseline_pass):
        row = current.get(eid)
        if row is None:
            problems.append(f"regression: baseline passing entry missing: {eid}")
        elif row.get("status") != "pass":
            problems.append(
                f"regression: {eid} was 'pass' in baseline, now {row.get('status')!r} "
                f"({row.get('reason')})"
            )
    return problems


def evaluate_shards(manifest, shard_reports, *, baseline=None, no_fallback=True,
                    no_regressions=False, strict=False, root=matrix.ROOT):
    """Validate manifest, combine shards, and evaluate all requested gate predicates."""
    problems = matrix.check_manifest(manifest, root)
    problems += matrix.check_denominators(manifest, root=root)
    if problems:
        return None, problems
    combined, combine_problems = combine_shards(manifest, shard_reports, root)
    problems += combine_problems
    if combined is None:
        return None, problems
    if no_fallback or strict:
        problems += matrix.check_no_fallback(combined)
    if no_regressions and baseline is not None:
        problems += check_regressions(combined, baseline)
    if strict:
        problems += [
            f"{r['id']}: {r['status']}"
            for r in combined["results"]
            if r["status"] != "pass"
        ]
    return combined, problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("shards", nargs="+", type=Path, help="shard JSON files from `wasm_matrix.py run --shard`")
    parser.add_argument("--out", type=Path, help="optional path to write the merged report JSON")
    parser.add_argument("--baseline", type=Path, default=matrix.ROOT / matrix.REPORT,
                        help="baseline report JSON used by --no-regressions")
    parser.add_argument("--no-fallback", action="store_true",
                        help="fail if any entry attempted automatic wasip1 interpreter fallback (ADR 0373)")
    parser.add_argument("--no-regressions", action="store_true",
                        help="fail if any entry that passed in --baseline regressed")
    parser.add_argument("--required-pass", type=Path, help="JSON list of entries that must pass")
    parser.add_argument("--strict", action="store_true",
                        help="also fail while any entry in the matrix is unmet")
    args = parser.parse_args(argv)

    manifest = matrix.load(matrix.ROOT / matrix.MANIFEST)
    shard_reports = [matrix.load(p) for p in args.shards]
    baseline = matrix.load(args.baseline) if args.no_regressions else None
    combined, problems = evaluate_shards(
        manifest,
        shard_reports,
        baseline=baseline,
        no_fallback=args.no_fallback,
        no_regressions=args.no_regressions,
        strict=args.strict,
        root=matrix.ROOT,
    )
    if args.required_pass and combined is not None and not problems:
        problems += matrix.check_required_pass(combined, matrix.load(args.required_pass))
    if args.out and combined is not None:
        runner.write_report(combined, args.out)
    for problem in problems:
        print(problem, file=sys.stderr)
    summary = {"problems": len(problems), "fallbacks": len(matrix.fallbacks(combined)) if combined else None}
    if combined is not None:
        table = matrix.tally(combined)
        summary["required_ok"] = {
            t: {"pass": table.get(t, {}).get("required_ok", {}).get("pass", 0),
                "total": table.get(t, {}).get("required_ok", {}).get("total", 0)}
            for t in matrix.TARGETS
        }
    print(json.dumps(summary))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
