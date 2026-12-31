import json
import re
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

import shard_tests as shards


def report(index, total, tests, ran, suite="s"):
    return {"suite": suite, "shard": index, "total": total, "listed": len(tests), "digest": shards.digest(tests),
            "tests": tests, "planned": ran, "seconds": dict.fromkeys(ran, 1.0)}


class Plan(unittest.TestCase):
    def test_every_test_is_in_exactly_one_shard(self):
        tests = [f"b::x t{i}" for i in range(57)]
        durations = {t: i * 3.0 for i, t in enumerate(tests) if i % 2}
        for total in (1, 2, 7, 8, 60):
            parts = shards.plan(tests, durations, total)
            self.assertEqual(len(parts), total)
            self.assertEqual(sorted(t for p in parts for t in p), sorted(tests))
            self.assertEqual(parts, shards.plan(list(reversed(tests)), durations, total))

    def test_long_tests_are_spread_and_come_first(self):
        durations = {"b a": 100, "b z": 90, "b m": 50, "b k": 40}
        parts = shards.plan([*durations, "b new"], durations, 2)
        self.assertEqual(parts, [["b a", "b k", "b new"], ["b z", "b m"]])

    def test_interop_keeps_components_apart_from_javascript_and_other_bindings(self):
        components = ["shiki-cli::interop flags::browser", "shiki-cli::interop imports::wasmtime"]
        bindings = ["shiki-cli::csharp test", "shiki-cli::javascript test", "shiki-cli::data_science test",
                    "shiki-cli::hdf5 test"]
        self.assertEqual(shards.interop_plan(sorted(components + bindings), 2), [components, sorted(bindings)])
        for names, total in ((components, 2), (bindings, 2), (components + bindings, 3)):
            with self.assertRaises(ValueError):
                shards.interop_plan(names, total)
        self.assertEqual(shards.durations_of("interop"), shards.DEV_DURATIONS)

    def test_listing_follows_the_filter(self):
        match = {"filter-match": {"status": "matches"}}
        skip = {"filter-match": {"status": "mismatch", "reason": "ignored"}}
        document = {"rust-suites": {"p::b": {"testcases": {"y": match, "x": skip}}, "p": {"testcases": {"m::a": match}}}}
        self.assertEqual(shards.listed(document), ["p m::a", "p::b y"])

    def test_configuration(self):
        names = ["p::b slow", "p::b m::mid", "p quick"]
        data = tomllib.loads(shards.config(names, {"p::b slow": 9, "p::b m::mid": 5}, "/tmp/a b.xml"))["profile"]["default"]
        self.assertEqual(data["default-filter"],
                         "(binary_id(=p::b) & (test(=slow) | test(=m::mid))) | (binary_id(=p) & (test(=quick)))")
        self.assertEqual(data["junit"]["path"], "/tmp/a b.xml")
        self.assertEqual([o["priority"] for o in data["overrides"]], [100, 99])
        many = [f"p t{i}" for i in range(500)]
        data = tomllib.loads(shards.config(many, dict.fromkeys(many, 9), "x"))["profile"]["default"]
        self.assertEqual(min(o["priority"] for o in data["overrides"]), -99)

    def test_shard_specs(self):
        self.assertEqual(shards.parse_shard("2/8"), (2, 8))
        for bad in ("0/2", "3/2", "a/2", "2", "", "-1/2"):
            with self.assertRaises(ValueError):
                shards.parse_shard(bad)

    def test_junit(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "j.xml"
            path.write_text('<testsuites><testsuite name="p::b"><testcase name="a" classname="p::b" time="1.5"/>'
                            '<testcase name="b" classname="p::b"><skipped/></testcase></testsuite></testsuites>')
            self.assertEqual(shards.executed(path), {"p::b a": 1.5})

    def test_duplicate_execution_in_one_shard(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "j.xml"
            case = '<testcase name="a" classname="p::b" time="1.5"/>'
            path.write_text(f"<testsuite>{case}{case}</testsuite>")
            with self.assertRaisesRegex(ValueError, "duplicate test execution: p::b a"):
                shards.executed(path)

    def test_new_times_are_blended_with_the_recorded_ones(self):
        reports = [{"seconds": {"b x": 30.0, "b new": 8.0}}, {"seconds": {"b x": 50.0}}]
        self.assertEqual(shards.blend(reports, {"b x": 20, "b gone": 9}), {"b x": 30.0, "b new": 8.0})

    def test_recorded_durations(self):
        for path in (shards.DURATIONS, shards.DEV_DURATIONS):
            data = json.loads(path.read_text("utf-8"))
            self.assertTrue(data)
            for name, seconds in data.items():
                self.assertRegex(name, r"^\S+ \S+$")
                self.assertGreater(seconds, shards.DEFAULT_SECONDS)

    def test_times_of_the_development_profile_are_recorded_apart(self):
        with tempfile.TemporaryDirectory() as tmp:
            optimized, dev = Path(tmp) / "optimized.json", Path(tmp) / "dev.json"
            optimized.write_text('{"b x": 10}')
            dev.write_text('{"b x": 30}')
            paths = []
            for suite, seconds in (("rust", 50.0), ("release", 20.0)):
                paths.append(Path(tmp) / f"{suite}-0.json")
                paths[-1].write_text(json.dumps({"suite": suite, "seconds": {"b x": seconds}}))
            with patch.object(shards, "DURATIONS", optimized), patch.object(shards, "DEV_DURATIONS", dev):
                self.assertEqual(shards.main(["durations", str(paths[0])]), 0)
                self.assertEqual([json.loads(p.read_text()) for p in (optimized, dev)], [{"b x": 10}, {"b x": 40}])
                self.assertEqual(shards.main(["durations", str(paths[1])]), 0)
                self.assertEqual([json.loads(p.read_text()) for p in (optimized, dev)], [{"b x": 15}, {"b x": 40}])


class Gate(unittest.TestCase):
    TESTS = ["b x", "b y", "b z"]

    def problems(self, *reports, expected=None):
        return shards.check(list(reports), expected or {"s": 2})

    def test_complete(self):
        self.assertEqual(self.problems(report(1, 2, self.TESTS, ["b x"]), report(2, 2, self.TESTS, ["b y", "b z"])), [])

    def test_a_test_that_did_not_run(self):
        found = self.problems(report(1, 2, self.TESTS, ["b x"]), report(2, 2, self.TESTS, ["b z"]))
        self.assertEqual(found, ["s: b y did not run"])

    def test_a_test_that_ran_twice_or_was_not_listed(self):
        found = self.problems(report(1, 2, self.TESTS, ["b x", "b y"]), report(2, 2, self.TESTS, ["b y", "b z", "b w"]))
        self.assertEqual(found, ["s: b y ran in more than one shard", "s: b w ran but was not listed"])

    def test_missing_repeated_and_unknown_shards(self):
        one, two = report(1, 2, self.TESTS, ["b x"]), report(2, 2, self.TESTS, ["b y", "b z"])
        for reports in ([one], [one, one], [one, two, two], [one, report(2, 3, self.TESTS, ["b y"])]):
            self.assertTrue(any(re.match("s: expected shards", p) for p in self.problems(*reports)))
        self.assertIn("other: not an expected suite", self.problems(one, two, report(1, 1, self.TESTS, [], "other")))
        self.assertTrue(self.problems(one, two, expected={"s": 2, "t": 1}))

    def test_shards_must_list_the_same_tests(self):
        other = report(2, 2, [*self.TESTS, "b new"], ["b y", "b z"])
        self.assertEqual(self.problems(report(1, 2, self.TESTS, ["b x"]), other), ["s: the shards listed different tests"])


if __name__ == "__main__":
    unittest.main()
