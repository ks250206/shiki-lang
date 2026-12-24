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
    combined, combine_problems = matrix.combine_shards(manifest, shard_reports, root)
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
