#!/usr/bin/env python3
"""Split a nextest suite by measured time, run one shard and prove that no test was left out (ADR 0461).

    shard_tests.py run --name NAME --shard K/N --report OUT.json -- ARCHIVE_ARGS -E FILTER
    shard_tests.py gate --expect NAME=N ... REPORT.json ...
    shard_tests.py durations REPORT.json ...

Every shard lists the suite and computes the same plan: the longest test goes to the least loaded shard and
starts first. The gate compares what ran, from the JUnit report, with what every shard listed. Only the
standard library is used.
"""

import argparse
import hashlib
import json
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DURATIONS = ROOT / "scripts/ci_test_durations.json"
# `rust` runs many tests of `release` in the development profile, where their times have other proportions.
# `interop` runs the ignored binding tests in that profile. No other suite has them.
DEV_DURATIONS = ROOT / "scripts/ci_test_durations_dev.json"
# Tests that are absent from the file are new or took less than a second.
DEFAULT_SECONDS = 1.0
# nextest accepts priorities from -100 to 100.
HIGHEST, LEVELS = 100, 200


def durations_of(suite):
    return DEV_DURATIONS if suite in ("rust", "interop") else DURATIONS


def parse_shard(spec):
    index, _, total = str(spec).partition("/")
    if not (index.isdigit() and total.isdigit() and 1 <= int(index) <= int(total)):
        raise ValueError(f"invalid shard {spec!r}; expected K/N with 1 <= K <= N")
    return int(index), int(total)


def listed(document):
    """`binary-id test` for every test that `cargo nextest list --message-format json` would run."""
    return sorted(
        f"{binary} {name}"
        for binary, suite in document["rust-suites"].items()
        for name, case in suite.get("testcases", {}).items()
        if case["filter-match"]["status"] == "matches"
    )


def plan(tests, durations, total):
    """Longest processing time first. Ties are broken by name and index: every shard computes the same plan."""
    shards = [[] for _ in range(total)]
    load = [0.0] * total
    for name in sorted(tests, key=lambda t: (-durations.get(t, DEFAULT_SECONDS), t)):
        i = min(range(total), key=lambda i: (load[i], i))
        shards[i].append(name)
        load[i] += durations.get(name, DEFAULT_SECONDS)
    return shards


def check_interop(tests):
    """Both groups must be listed. The gate compares what ran with this list, so it cannot see that a whole group,
    the component tests or the tests of the other bindings, was never built or no longer matches the filter."""
    components = sum(name.startswith("shiki-cli::interop ") for name in tests)
    for kind, count in (("component", components), ("binding", len(tests) - components)):
        if not count:
            raise ValueError(f"interop: the list has no {kind} tests")


def exactly(names):
    """A filterset for these tests alone."""
    binaries = {}
    for name in names:
        binary, test = name.split(" ", 1)
        binaries.setdefault(binary, []).append(test)
    return " | ".join(
        f"(binary_id(={binary}) & ({' | '.join(f'test(={t})' for t in tests)}))" for binary, tests in binaries.items()
    )


def config(names, durations, junit):
    """The nextest configuration of a shard. `names` are in the order in which they should start."""
    quote = json.dumps  # A JSON string of ASCII names is also a TOML basic string.
    lines = ["[profile.default]", f"default-filter = {quote(exactly(names))}", "",
             "[profile.default.junit]", f"path = {quote(junit)}", ""]
    long = [n for n in names if durations.get(n, DEFAULT_SECONDS) > DEFAULT_SECONDS]
    for i, name in enumerate(long[:LEVELS]):
        lines += ["[[profile.default.overrides]]", f"filter = {quote(exactly([name]))}", f"priority = {HIGHEST - i}", ""]
    return "\n".join(lines)


def executed(junit):
    """Seconds of every test that ran, by name. A skipped test did not run."""
    seconds = {}
    for case in ET.parse(junit).getroot().iter("testcase"):
        if case.find("skipped") is not None:
            continue
        name = f"{case.get('classname')} {case.get('name')}"
        if name in seconds:
            raise ValueError(f"{junit}: duplicate test execution: {name}")
        seconds[name] = float(case.get("time") or 0)
    return seconds


def digest(names):
    return hashlib.sha256("\n".join(names).encode()).hexdigest()


def run(args):
    index, total = parse_shard(args.shard)
    command = ["cargo", "nextest"]
    # `list` and `run` get the same arguments. The filter is replaced by the shard's own afterwards.
    document = subprocess.run([*command, "list", *args.nextest, "--message-format", "json"],
                              stdout=subprocess.PIPE, check=True).stdout
    tests = listed(json.loads(document))
    if not tests:
        print(f"{args.name}: the filter selects no test", file=sys.stderr)
        return 1
    if args.name == "interop":
        try:
            check_interop(tests)
        except ValueError as e:
            print(e, file=sys.stderr)
            return 1
    durations = json.loads(durations_of(args.name).read_text("utf-8"))
    shards = plan(tests, durations, total)
    mine = shards[index - 1]
    for i, names in enumerate(shards, 1):
        print(f"{args.name} {i}/{total}: {len(names)} tests, "
              f"{sum(durations.get(n, DEFAULT_SECONDS) for n in names):.0f} s expected", flush=True)
    report = {"suite": args.name, "shard": index, "total": total, "listed": len(tests), "digest": digest(tests),
              "tests": tests, "planned": sorted(mine), "seconds": {}}
    status = 0
    if mine:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        junit = args.report.with_suffix(".xml").absolute()
        junit.unlink(missing_ok=True)
        settings = args.report.with_suffix(".toml").absolute()
        settings.write_text(config(mine, durations, str(junit)), encoding="utf-8")
        rest = list(args.nextest)
        at = rest.index("-E")
        del rest[at:at + 2]
        status = subprocess.run([*command, "run", *rest, "--config-file", str(settings), "--no-fail-fast"]).returncode
        if junit.is_file():
            report["seconds"] = executed(junit)
    args.report.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    if status == 0 and sorted(report["seconds"]) != report["planned"]:
        print(f"{args.name} {args.shard}: the tests that ran are not those of the plan", file=sys.stderr)
        return 1
    return status


def check(reports, expected):
    """Problems of a set of shard reports: every expected suite is complete, and each test ran exactly once."""
    problems, suites = [], {}
    for r in reports:
        suites.setdefault(r["suite"], []).append(r)
    for suite in sorted(suites.keys() - expected.keys()):
        problems.append(f"{suite}: not an expected suite")
    for suite, total in expected.items():
        parts = suites.get(suite, [])
        if sorted((r["shard"], r["total"]) for r in parts) != [(i, total) for i in range(1, total + 1)]:
            problems.append(f"{suite}: expected shards 1 to {total}, got "
                            f"{sorted(str(r['shard']) + '/' + str(r['total']) for r in parts)}")
            continue
        if len({r["digest"] for r in parts}) != 1 or any(digest(r["tests"]) != r["digest"] for r in parts):
            problems.append(f"{suite}: the shards listed different tests")
            continue
        ran = [name for r in parts for name in r["seconds"]]
        tests = set(parts[0]["tests"])
        problems += [f"{suite}: {name} did not run" for name in sorted(tests - set(ran))]
        problems += [f"{suite}: {name} ran in more than one shard" for name in sorted({n for n in ran if ran.count(n) > 1})]
        problems += [f"{suite}: {name} ran but was not listed" for name in sorted(set(ran) - tests)]
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    one = sub.add_parser("run", help="run one shard")
    one.add_argument("--name", required=True)
    one.add_argument("--shard", required=True)
    one.add_argument("--report", required=True, type=Path)
    one.add_argument("nextest", nargs="+", help="arguments of `cargo nextest`, with one -E FILTER")
    gate = sub.add_parser("gate", help="check that the shards ran every test once")
    gate.add_argument("--expect", action="append", required=True, metavar="SUITE=N")
    gate.add_argument("reports", nargs="+", type=Path)
    times = sub.add_parser("durations", help="update the recorded durations from the reports of all suites")
    times.add_argument("reports", nargs="+", type=Path)
    args = parser.parse_args(argv)
    if args.command == "run":
        if args.nextest.count("-E") != 1 or args.nextest[-1] == "-E":
            parser.error("give exactly one -E FILTER after --")
        return run(args)
    reports = [json.loads(p.read_text("utf-8")) for p in args.reports]
    if args.command == "gate":
        expected = {name: int(n) for name, n in (e.split("=") for e in args.expect)}
        problems = check(reports, expected)
        for p in problems[:50]:
            print(f"::error::{p}", file=sys.stderr)
        if not problems:
            for suite in expected:
                parts = [r for r in reports if r["suite"] == suite]
                print(f"{suite}: {parts[0]['listed']} tests ran once in {len(parts)} shards, "
                      f"{sum(sum(r['seconds'].values()) for r in parts) / 60:.0f} test minutes")
        return 1 if problems else 0
    for path in (DURATIONS, DEV_DURATIONS):
        # Without a report of its suites, a file stays as it is.
        if mine := [r for r in reports if durations_of(r["suite"]) == path]:
            write_durations(blend(mine, json.loads(path.read_text("utf-8"))), path)
    return 0


def blend(reports, recorded):
    """The mean of the new and the recorded time. The same test can take twice as long in another run, so one run
    alone is a poor estimate. A test that no report names is dropped."""
    ran = {}
    for r in reports:
        for name, s in r["seconds"].items():
            ran.setdefault(name, []).append(s)
    new = {name: sum(times) / len(times) for name, times in ran.items()}
    return {name: (s + recorded[name]) / 2 if name in recorded else s for name, s in new.items()}


def write_durations(seconds, path):
    kept = {n: round(s) for n, s in sorted(seconds.items()) if s > DEFAULT_SECONDS + 0.5}
    path.write_text(json.dumps(kept, indent=0) + "\n", encoding="utf-8")


if __name__ == "__main__":
    sys.exit(main())
