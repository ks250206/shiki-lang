"""Stage 2 route checks and isolated AOT samples. See ADR 0333 for units."""
import argparse
import json
import os
import sys
import tempfile
from pathlib import Path

from native_measure import ROOT, build, compare, direct_aot, execute, file_digest, metadata

SMALL = {"slots": "499964\n", "arrays": "1413788180\n",
         "adt": "502500\n", "parallel": "1048576\n"}


def inputs(suite, manifest):
    if manifest:
        # Additional workloads (e.g. LangArena): source relative to manifest,
        # exact expected stdout including the final newline.
        return {manifest.parent / k: v for k, v in json.loads(manifest.read_text()).items()}
    if suite == "arrays":
        import bench_arrays as arrays
        return {arrays.ROOT / f"{k}.shiki": v[0] for k, v in arrays.CASES.items()}
    if suite == "collections":
        import bench_collections as collections
        return {collections.ROOT / f"{k}.shiki": v for k, v in collections.CASES.items()}
    return {ROOT / "benchmarks/native/baseline" / f"{k}.shiki": v for k, v in SMALL.items()}


def alternate(jobs, warmup, iterations):
    """Complete all warmups before beginning round zero. Drop failed jobs."""
    for phase, rounds in [(True, warmup), (False, iterations)]:
        for i in range(rounds):
            for job in (reversed(jobs) if i % 2 else jobs):
                row, exe, expected = job
                if row["status"] in ("unverified", "verified"):
                    execute(row, exe, expected, warmup=phase)


def measure(cli, cases, work, profile, warmup, iterations, check):
    rows, jobs, counted = [], [], []
    host = metadata(profile)
    host["cliSha256"] = file_digest(cli)
    if stage2 := os.environ.get("SHIKI_STAGE2_BIN"):
        host["stage2Sha256"] = file_digest(Path(stage2))
        name = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll"}.get(
            sys.platform, "libshiki_compiler.so")
        bridge = Path(stage2).resolve().with_name(name)
        host["bridgeSha256"] = file_digest(bridge) if bridge.is_file() else None
    for i, (source, stdout) in enumerate(cases.items()):
        expected = stdout.encode()
        directory = work / str(i)
        for request in ("auto", "core"):
            row, exe = build(cli, source, expected, directory / request,
                             request, "cold", "reachability" if request == "auto" else "build", host)
            rows.append(row)
            if row["status"] in ("unverified", "legacy_fallback", "legacy"):
                execute(row, exe, expected)
        if check or row["status"] != "verified" or row["frontend"] != "stage2":
            continue
        # Reuse only the cache directory. Require a new trace and binary.
        row, exe = build(cli, source, expected, directory / "core",
                         "core", "warm", "timing", host)
        rows.append(row)
        if row["status"] == "unverified" and row["frontend"] == "stage2":
            jobs.append((row, exe, expected))
            counted.append((source, expected, directory / "counts"))
    alternate(jobs, warmup, iterations)
    # A fresh instrumented compilation cannot warm, replace or time the
    # executable used above. No counter sample contributes a duration.
    for source, expected, folder in counted:
        row, exe = build(cli, source, expected, folder, "core", "cold", "counts", host)
        rows.append(row)
        if row["status"] == "unverified":
            execute(row, exe, expected)
    auto = [r for r in rows if r["purpose"] == "reachability"]
    return dict(schemaVersion=1, records=rows, directAot=direct_aot(rows),
                order="alternating", warmup=0 if check else warmup,
                iterations=0 if check else iterations,
                autoReachability=dict(total=len(auto), verifiedCore=sum(
                    r["frontend"] == "stage2" and r["actualRoute"] == "core"
                    and r["outputVerified"] is True for r in auto)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--profile", help="CLI build profile (defaults to parent directory)")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--suite", choices=["small", "arrays", "collections"], default="small")
    group.add_argument("--manifest", type=Path)
    parser.add_argument("--warmup", type=int, default=2)
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--check", action="store_true", help="only verify routes and stdout")
    parser.add_argument("--compare", type=Path, help="previous native JSON report")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if args.warmup < 1 or args.iterations < 5:
        parser.error("need at least one warmup and five timed rounds")
    cases = inputs(args.suite, args.manifest)
    if not cases:
        parser.error("empty suite")
    # Runtime cache entries must be private, including the directories
    # published from tempfile staging on systems with a group-writable umask.
    if os.name == "posix":
        os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        report = measure(args.cli.resolve(), cases, Path(tmp), args.profile or args.cli.parent.name,
                         args.warmup, args.iterations, args.check)
    if args.compare:
        report["comparison"] = compare(report["records"], json.loads(
            args.compare.read_text())["records"])
    data = json.dumps(report, indent=2) + "\n"
    if args.json:
        args.json.write_text(data)
    else:
        print(data, end="")
    strict = args.check or (args.suite == "small" and not args.manifest)
    for row in report["records"]:
        if (row["frontend"] != "stage2" or row["status"] not in
                ({"verified"} if strict else {"verified", "legacy_fallback", "rejected", "unsupported"})):
            raise SystemExit(f"{row['input']} {row['purpose']}: {row['status']} "
                             f"({row['frontend']}) {row['reason']}")


if __name__ == "__main__":
    main()
