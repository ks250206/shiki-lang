import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import stdlib_fast as fast
from ci_scope import ROOT, STD_PATHS, STD_TESTS, module_path, programs


def passed(*names):
    return {"tests": [{"name": name, "status": "passed"} for name in names]}


class StdlibFast(unittest.TestCase):
    semver = os.fsencode(module_path("std.semver"))

    def test_real_dependents_including_outside_importers(self):
        for dependency, dependents in (
            ("mime", ["email"]), ("units", ["netcdf", "zarr"]), ("dsp", ["fft"]),
            ("special", ["fft"]), ("color", ["plot"]), ("spectroscopy", ["crystal", "xps"]),
            ("plot.export.regular", ["plot.export.fonts", "plot.export.bitmap", "plot.export"]),
        ):
            paths = fast.affected(ROOT, [os.fsencode(module_path("std." + dependency))])
            for name in dependents:
                self.assertIn(module_path("std." + name), paths)

    def test_import_forms_and_literal_preservation(self):
        source = r'''module std.semver
import std.semver as versions
pub import std.semver.{Version}
from std.semver import parse
pub use std.semver
import std . plot . export . fonts
import std.math
import std.semver_extra
import std.semver.submodule
import local.module
// std.semver
/* std.semver /* import std.fs */ */
let text = "std.semver"
let raw = r#"std.semver"#
let multi = """std.semver"""
let quote = '"'
let formatted = f"std.semver {std.semver.parse(text)}"
let value = std /* note */ . semver.parse(text)
'''
        self.assertEqual(fast.imports(source), {
            "std.semver", "std.plot.export.fonts", "std.math", "std.semver_extra", "std.semver.submodule",
        })
        rewritten = fast.rewrite(source, {"std.semver", "std.plot.export.fonts"})
        self.assertEqual(rewritten.count("cistd"), 8)
        for expected in ('module cistd.semver', 'from cistd.semver', 'pub use cistd.semver',
                         'import cistd . plot', 'cistd /* note */ . semver', 'import std.math',
                         'import std.semver_extra', 'import std.semver.submodule',
                         'f"std.semver {cistd.semver.parse(text)}"'):
            self.assertIn(expected, rewritten)
        self.assertEqual(rewritten.replace("cistd", "std"), source)

    def test_transitive_staging(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            staged = fast.stage(ROOT, work, {"std.crystal"})
            self.assertEqual(staged, {"std.crystal", "std.spectroscopy", "std.math"})
            for name in ("crystal", "spectroscopy"):
                source = (work / "cistd" / (name + ".shiki")).read_text()
                self.assertIn("module cistd." + name, source)
                self.assertIn("import cistd.math", source)
            self.assertFalse((work / "std").exists())

    def test_real_program_coverage(self):
        found = dict(programs(ROOT, set(STD_PATHS.values())))
        for name in STD_PATHS.values():
            self.assertIn(name, found[STD_TESTS / (name.split(".")[-1] + ".shiki")])
        for path in ("tests/native-std/semver.shiki", "tests/conformance/std-api-additions.shiki",
                     "examples/battery.shiki", "examples/units.shiki", "tests/wasm-matrix/std/crystal.shiki"):
            self.assertIn(Path(path), found)

    def test_ignore_empty_main_and_host_fixtures(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixtures = root / "crates/demo/tests/fixtures"
            fixtures.mkdir(parents=True)
            for name, body in (("empty", ""), ("host", 'Fs.read_text("input")\nsemver.parse("1")'),
                               ("real", 'assert(semver.parse("1").is_err())')):
                (fixtures / (name + ".shiki")).write_text("import std.semver\nfn main() {" + body + "}")
            (fixtures / "dead.shiki").write_text(
                'import std.semver\nfn unused() { semver.parse("1.0.0") }\nfn main() {}')
            self.assertEqual(list(programs(root, {"std.semver"})),
                             [(Path("crates/demo/tests/fixtures/real.shiki"), {"std.semver"})])

    def test_probe_and_replay_in_all_lanes(self):
        runs = []
        tests = []

        def cli(work, *args, capture=False):
            if args[0] == "test":
                source = (work / args[1]).read_text()
                module = (work / "cistd/semver.shiki").read_text()
                self.assertIn("import cistd.semver", source)
                self.assertIn("fn compare(", module)
                self.assertNotIn("ci_probe", module)
                probe = "local_source" in source
                self.assertEqual("return 1200" in module, probe)
                tests.append(probe)
                return json.dumps(passed("local_source" if probe else "major_order"))
            if args[0] == "run":
                runs.append((args[-1], (work / args[1]).read_text()))

        with patch.object(fast, "shiki", side_effect=cli):
            fast.verify(ROOT, [self.semver])
        self.assertEqual(tests, [True, False])
        for target in fast.TARGETS:
            sources = [source for t, source in runs if t == target]
            self.assertEqual(len(sources), 4)
            self.assertIn("== 1200", sources[0])
            self.assertIn("match major_order()", sources[1])
            self.assertTrue(all("import cistd.semver" in s for s in sources))

    def test_replay_return_types(self):
        source = """@test
fn alpha() { assert(true) }
@test fn beta() -> Unit {}
@test fn gamma() -> Result[Unit, String] { Err("boom") }
@test fn delta() -> Option[Unit] { None }
"""
        program = fast.test_program(source, passed("alpha", "beta", "gamma", "delta"))
        self.assertIn("fn main() {\n  alpha()\n  beta()\n", program)
        self.assertIn('match gamma() { Ok(_) => (), Err(_) => panic(', program)
        self.assertIn('match delta() { Some(_) => (), None => panic(', program)
        self.assertIn('Err("boom")', program)
        self.assertNotIn("@test", program)

    def test_incomplete_or_unsupported_replay_fails(self):
        for summary in (passed(), passed("other"), {"tests": [{"name": "alpha", "status": "skipped"}]}):
            with self.assertRaises(ValueError):
                fast.test_program("@test fn alpha() {}", summary)
        for source in ('@test(snapshot) fn alpha() {}', '@test fn alpha() -> String { "" }',
                       '@test fn alpha(n: Int) {}', '@before_each fn setup() {}\n@test fn alpha() {}'):
            with self.assertRaises(ValueError):
                fast.test_program(source, passed("alpha"))

    def test_incompatible_shadow_fails_before_testing_subjects(self):
        with patch.object(fast, "shiki", side_effect=subprocess.CalledProcessError(1, "shiki")):
            with self.assertRaises(subprocess.CalledProcessError):
                fast.verify(ROOT, [self.semver])

    def test_empty_or_unsafe_diff_never_succeeds(self):
        for paths in ([], [b"Cargo.toml"], [b"crates/shiki-syntax/tests/std/../../x.shiki"]):
            with self.assertRaises(ValueError):
                fast.verify(ROOT, paths)

    def test_no_executed_coverage_never_succeeds(self):
        with (patch.object(fast, "affected", return_value=set()),
              patch.object(fast, "verify_shadow"), patch.object(fast, "shiki")):
            with self.assertRaisesRegex(ValueError, "no behavioural tests"):
                fast.verify(ROOT, [self.semver])


if __name__ == "__main__":
    unittest.main()
