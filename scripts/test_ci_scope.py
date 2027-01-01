import os
import re
import tempfile
import unittest
from pathlib import Path

from ci_scope import (
    ALL_JOBS, PURE_IMPORTS, STD_PATHS, STD_ROOT, STD_TESTS, classify, docs_only, examples_changed,
    format_outputs, host_calls, imports, module_path, std_graph, stdlib_only,
)


def _enabled(flags):
    return {k for k in ALL_JOBS if flags[k]}


ROOT = Path(__file__).resolve().parents[1]
COUPLING_ROOTS = (
    "compiler", "crates/shiki-syntax/src", "crates/shiki-interpreter/src",
    "crates/shiki-cli/src", "crates/shiki-providers/src",
    "crates/shiki-host-providers/src", "crates/shiki-rt",
)
REGISTRIES = {
    ROOT / "crates/shiki-syntax/src/link.rs",
    ROOT / "crates/shiki-interpreter/src/extra_std.rs",
}
# Include import names, linked symbols and include_str! paths, even in comments.
SEPARATOR = rb"\s*(?:\.|/|\\+|::)\s*"
REFERENCE = re.compile(rb"\bstd(?:" + SEPARATOR + rb"\w+)+")


def references(source):
    for match in REFERENCE.finditer(source):
        parts = re.split(SEPARATOR, match.group())
        for end in range(2, len(parts) + 1):
            yield b".".join(parts[:end]).decode()


class StdlibScope(unittest.TestCase):
    module = b"crates/shiki-syntax/std/semver.shiki"
    test_path = os.fsencode(STD_TESTS / "semver.shiki")
    page = b"docs/src/content/docs/guide/loops.md"

    def test_fast_route(self):
        for paths in ([self.module], [self.test_path], [self.module, self.test_path],
                      [b"crates/shiki-syntax/std/crystal.shiki"]):
            flags = classify("pull_request", paths)
            self.assertTrue(flags["stdlib_only"])
            self.assertFalse(flags["docs_only"])
            self.assertEqual(_enabled(flags), set())
            self.assertIn("stdlib_only=true\n", format_outputs(flags))
            mixed = classify("pull_request", paths + [self.page])
            self.assertFalse(mixed["stdlib_only"])
            self.assertEqual(_enabled(mixed), set(ALL_JOBS))
        self.assertFalse(classify("pull_request", [self.page])["stdlib_only"])

    def test_coupled_or_mixed_changes_run_full_ci(self):
        for other in [
            *[f"crates/shiki-syntax/std/{name}.shiki".encode() for name in (
                "nn", "numeric", "proof/int", "proof/array", "bytes", "collections",
                "math", "plot/export", "xml", "sys", "eventstore", "unknown",
                "mime", "units", "dsp", "special", "color", "plot/export/regular",
                "spectroscopy", "db", "cron", "test", "gp",
            )],
            b"crates/shiki-syntax/std/cli/parse.shiki.in",
            b"crates/shiki-interpreter/src/extra_std.rs", b"compiler/main.shiki",
            b"crates/shiki-rt/c/maps.c", b"Cargo.toml", b"Cargo.lock", b"build.rs",
            b".github/workflows/ci.yml", b"scripts/ci_scope.py", b"README.md",
            b"docs/src/content/docs/en/guide/start.md", b"crates/shiki-syntax/tests/std/foo.rs",
            b"crates/shiki-syntax/tests/std/../foo.shiki", b"crates/shiki-syntax/tests/std/foo\n.shiki",
            b"tests/other.shiki", b"tests/std/semver.shiki",
        ]:
            flags = classify("pull_request", [self.module, other])
            self.assertFalse(flags["stdlib_only"], other)
            self.assertEqual(_enabled(flags), set(ALL_JOBS), other)

    def test_examples_and_non_pr_events(self):
        for event, examples in (("pull_request", {self.page}), ("push", set()),
                                ("workflow_dispatch", set()), (None, set())):
            flags = classify(event, [self.module, self.page], examples)
            self.assertFalse(flags["stdlib_only"])
            self.assertEqual(_enabled(flags), set(ALL_JOBS))

    def test_reference_and_host_detection(self):
        for ref in (b"import std.color as c", b"std::color::Rgb", b"../std/color.shiki",
                    rb"std\color.shiki", b"import std . color"):
            self.assertIn("std.color", references(ref))
        self.assertIn("std.plot.export.svg", references(b"std/plot/export/svg.shiki"))
        self.assertNotIn("std.color", references(b"std.colorful"))
        for code in ('extern "C" fn f()', "Cnn.batch()", "Fs . read()", "Sql.query()",
                     "Bytes.utf8()", "@intrinsic", "__host_call()", "import std.wire",
                     'f"{Cnn.batch()}"'):
            self.assertTrue(list(host_calls(code)), code)

    def test_reverse_import_closure(self):
        graph = std_graph(ROOT)
        allowed = set(STD_PATHS.values())
        self.assertEqual(len(graph), len(list((ROOT / STD_ROOT).rglob("*.shiki"))))
        self.assertIn("std.mime", graph["std.email"])
        for name, deps in graph.items():
            if name not in allowed:
                self.assertFalse(deps & allowed, (name, deps & allowed))
        self.assertFalse(classify("pull_request", [os.fsencode(module_path("std.mime"))])["stdlib_only"])

    def test_literals_and_comments(self):
        source = r"""let quote = '"'
        let escaped = '\''
        let slash = '\\'
        let hex = '\x22'
        let uni = '\u{22}'
        // import std.fs
        /* " /* Clock.now_millis() */ import std.net */
        let a = "Clock.now_millis() \" import std.fs"
        let b = r##""Clock.now_millis()"#"##
        let c = f"{{Clock.now_millis()}}"
        'outer: loop { break 'outer }
        """ + '"""multi\nClock.now_millis()""" r"""import std.fs"""'
        self.assertEqual(list(host_calls(source)), [])
        self.assertEqual(imports(source), set())
        self.assertIn("Clock.now_millis", list(host_calls(source + "\nClock.now_millis()")))
        self.assertIn("Clock.now_millis", list(host_calls('f"{foo("hi", Clock.now_millis())}"')))

    def test_scope_rechecks_sources_and_coverage(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in PURE_IMPORTS:
                path = root / module_path(name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"module {name}\n")
            semver = root / module_path("std.semver")
            test = root / STD_TESTS / "new.shiki"
            test.parent.mkdir(parents=True)

            def eligible():
                return stdlib_only("pull_request", [self.module], root=root)

            self.assertFalse(eligible())
            test.write_text("import std.semver\n@test fn empty() {}")
            self.assertFalse(eligible())
            test.write_text('import std.semver as s\n@test fn valid() { assert(s.parse("1.0.0").is_ok()) }')
            self.assertTrue(eligible())
            self.assertFalse(stdlib_only("pull_request", list(STD_PATHS), root=root))
            outsider = root / module_path("std.outside")
            outsider.write_text("module std.outside\npub import std.semver.{Version}")
            self.assertFalse(eligible())
            outsider.unlink()
            for code in (
                """let q = '"'
                let t = Clock.now_millis()""",
                'import std.fs as fs\nfn x() { fs.read_text("input") }',
                "import std.process", "import std.ffi", "pub use std.http",
                "from std.net import connect", "std.env.get()", "import std.time",
                "import std.random", "import std.db", "import std.sqlite", "import std.unknown",
            ):
                semver.write_text("module std.semver\n" + code)
                self.assertFalse(eligible(), code)

    def test_allowlist_has_no_external_references(self):
        files = [ROOT / "crates/shiki-cli/tests/proof.rs"]
        for directory in COUPLING_ROOTS:
            root = ROOT / directory
            self.assertTrue(root.is_dir(), root)
            files.extend(f for f in root.rglob("*") if f.is_file() and f not in REGISTRIES)
        allowed = set(STD_PATHS.values())
        for path in files:
            hits = allowed.intersection(references(path.read_bytes()))
            self.assertFalse(hits, f"{path} references {hits}, remove from the fast route")

    def test_allowlist_has_no_host_operations(self):
        for name in PURE_IMPORTS:
            path = ROOT / module_path(name)
            self.assertFalse(path.is_symlink(), path)
            source = path.read_text(encoding="utf-8")
            self.assertRegex(source, rf"(?m)^module {re.escape(name)}\s*$", name)
            self.assertEqual(set(host_calls(source)), set(), name)


class Scope(unittest.TestCase):
    def test_allowlist(self):
        guide = [b"README.md", b"README.ja.md", b"docs/src/content/docs/guide/eis.mdx"]
        self.assertTrue(docs_only("pull_request", guide))
        for event in ["push", "workflow_dispatch", None]:
            self.assertFalse(docs_only(event, guide))
        self.assertFalse(docs_only("pull_request", []))
        for other in [
            b"scripts/cleanroom_e2e.py",
            b"scripts/cleanroom/typed.shiki",
            b"Cargo.lock",
            b"examples/a.shiki",
            b"docs/src/grammar.mjs",
            b".github/workflows/ci.yml",
            b"docs/src/content/docs/run.js",
            b"docs/package-lock.json",
            b"docs/src/content/docs/guide/rc.mdx",
            b"docs/src/content/docs/en/guide/rc.mdx",
            b"docs/src/content/docs/reference/compatibility.mdx",
            b"docs/src/content/docs/en/reference/compatibility.mdx",
            b"docs/src/content/docs/reference/status.mdx",
            b"docs/src/content/docs/en/reference/status.mdx",
            b"docs/src/content/docs/guide/start.md",
            b"docs/src/content/docs/en/guide/start.md",
            b"docs/src/content/docs/guide/text.md",
            b"docs/src/content/docs/en/guide/text.md",
            b"formal/foo.lean",
            b"foo\nREADME.md",
        ]:
            self.assertFalse(docs_only("pull_request", guide + [other]), other)

    def test_non_pr_and_empty_always_full(self):
        guide = [b"README.md"]
        for event in ["push", "workflow_dispatch", None]:
            flags = classify(event, guide)
            self.assertFalse(flags["docs_only"])
            self.assertEqual(_enabled(flags), set(ALL_JOBS))
        flags = classify("pull_request", [])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), set(ALL_JOBS))

    def test_docs_only_classification(self):
        flags = classify(
            "pull_request",
            [b"README.md", b"docs/src/content/docs/guide/build.md"],
        )
        self.assertTrue(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"guide"})

    def test_lone_adr_and_specification_md(self):
        adr = classify("pull_request", [b"specification/0349-host-provider-abi-v2.md"])
        self.assertTrue(adr["docs_only"])
        self.assertEqual(_enabled(adr), {"guide"})

        review = classify("pull_request", [b"specification/reviews/phase-13-2d-lowering.md"])
        self.assertTrue(review["docs_only"])
        self.assertEqual(_enabled(review), {"guide"})

        spec_index = classify("pull_request", [b"SPECIFICATION.md"])
        self.assertTrue(spec_index["docs_only"])
        self.assertEqual(_enabled(spec_index), {"guide"})

        changelog = classify("pull_request", [b"CHANGELOG.md"])
        self.assertTrue(changelog["docs_only"])
        self.assertEqual(_enabled(changelog), {"guide"})

    def test_providers_test_and_adr_and_docs_skips_selfhost(self):
        flags = classify(
            "pull_request",
            [
                b"specification/0349-host-provider-abi-v2.md",
                b"crates/shiki-providers/include/shiki_host_v2.h",
                b"crates/shiki-providers/tests/host_v2/mod.rs",
                b"docs/src/content/docs/guide/build.md",
            ],
        )
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"rust", "guide"})

    def test_benchmark_markdown_only_is_docs_only(self):
        flags = classify("pull_request", [b"benchmarks/data/native-columnar.md"])
        self.assertTrue(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"guide"})

    def test_compiler_only_covers_all_compiler_consumers(self):
        flags = classify(
            "pull_request",
            [b"compiler/native_clif.shiki", b"compiler/cli.shiki"],
        )
        self.assertFalse(flags["docs_only"])
        self.assertEqual(
            _enabled(flags),
            {"rust", "selfhost", "platform_native", "gpu", "interop", "guide"},
        )

    def test_shiki_rt_covers_all_runtime_consumers(self):
        flags = classify(
            "pull_request",
            [b"crates/shiki-rt/c/maps.c", b"crates/shiki-rt/tests/hotpaths.c"],
        )
        self.assertFalse(flags["docs_only"])
        self.assertEqual(
            _enabled(flags),
            {
                "rust",
                "selfhost",
                "platform_native",
                "gpu",
                "interop",
                "transports",
                "guide",
            },
        )

    def test_a_lone_runtime_header_or_c_file_runs_selfhost(self):
        for path in [
            b"crates/shiki-rt/include/shiki_host_v2.h",
            b"crates/shiki-rt/c/shiki_rt.h",
            b"crates/shiki-rt/c/host_ops.c",
        ]:
            self.assertTrue(classify("pull_request", [path])["selfhost"], path)

    def test_shiki_gpu_covers_selfhost_gpu_and_guide(self):
        flags = classify("pull_request", [b"crates/shiki-gpu/src/lib.rs"])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(
            _enabled(flags),
            {"rust", "selfhost", "platform_native", "gpu", "guide"},
        )

    def test_formal_only_runs_core_proof_and_rust(self):
        flags = classify("pull_request", [b"formal/Shiki/Core.lean"])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"rust", "core", "proof"})

    def test_editors_only_runs_rust_and_guide(self):
        flags = classify("pull_request", [b"editors/vscode/package.json"])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"rust", "guide"})

    def test_providers_src_runs_all_consumers(self):
        flags = classify("pull_request", [b"crates/shiki-providers/src/exact.rs"])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(
            _enabled(flags),
            {"rust", "selfhost", "platform_native", "gpu", "interop", "guide"},
        )

    def test_host_providers_run_native_consumers(self):
        expected = {"rust", "selfhost", "platform_native", "guide"}
        flags = classify("pull_request", [b"crates/shiki-host-providers/src/exec.rs"])
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), expected)
        for header in [b"shiki_host_net.h", b"shiki_host_tasks.h"]:
            flags = classify("pull_request", [b"crates/shiki-host-providers/include/" + header])
            self.assertEqual(_enabled(flags), expected, header)
        flags = classify("pull_request", [b"crates/shiki-host-providers/tests/executor.rs"])
        self.assertEqual(_enabled(flags), {"rust"})

    def test_fail_open_paths_enable_everything(self):
        for path in [
            b"Cargo.toml",
            b"Cargo.lock",
            b"crates/shiki-rt/Cargo.toml",
            b"crates/shiki-rt/build.rs",
            b"crates/shiki-gpu/Cargo.toml",
            b"crates/shiki-providers/Cargo.toml",
            b"crates/shiki-host-providers/Cargo.toml",
            b".github/workflows/ci.yml",
            b"scripts/ci_scope.py",
            b"specification/stage0-seed.json",
            b"specification/edition-2026.json",
            b"specification/reviews/1.44.0-dev.json",
            b"docs/src/Candidate.astro",
            b"docs/scripts/links.test.mjs",
            b"docs/package-lock.json",
            b"docs/src/content/docs/guide/rc.mdx",
            b"docs/src/content/docs/en/guide/rc.mdx",
            b"docs/src/content/docs/reference/compatibility.mdx",
            b"docs/src/content/docs/reference/status.mdx",
            b"docs/src/content/docs/guide/start.md",
            b"docs/src/content/docs/en/guide/start.md",
            b"docs/src/content/docs/guide/text.md",
            b"docs/src/content/docs/en/guide/text.md",
            b"crates/shiki-cli/src/main.rs",
            b"crates/shiki-interpreter/src/eval.rs",
            b"crates/shiki-syntax/std/serde.shiki",
            b"crates/shiki-jose/src/lib.rs",
            b"tests/conformance/serde-parse-json.shiki",
            b"examples/verified.shiki",
            b"benchmarks/langarena/main.shiki",
            b"benchmarks/simd/dot.shiki",
            b"benchmarks/gpu/attention.shiki",
            b"unknown-dir/file.txt",
            b"unknown-dir/README.md",
            b"compiler/../Cargo.toml",
            b"docs/src/content/docs/a.md\nCargo.toml",
        ]:
            flags = classify("pull_request", [b"README.md", path])
            self.assertFalse(flags["docs_only"], path)
            self.assertEqual(_enabled(flags), set(ALL_JOBS), path)

    def test_cli_guide_edits_require_rust_even_without_example_changes(self):
        example = "```shiki\nfn main() {}\n```\n"
        marker = "<!-- shiki-guide contracts: 契約 -->\n"
        for path, old, new in [
            (b"docs/src/content/docs/en/guide/tools.md", example, example.replace("{}", "{ () }")),
            (b"docs/src/content/docs/guide/contracts.md", marker + example, example + marker),
        ]:
            self.assertFalse(examples_changed(path, old, new), path)
            flags = classify("pull_request", [path])
            self.assertFalse(flags["docs_only"], path)
            self.assertTrue(flags["rust"] and flags["guide"], path)

    def test_all_marked_cli_guide_pages_require_rust(self):
        root = Path(__file__).resolve().parents[1]
        for page in (root / "docs/src/content/docs").rglob("*.md"):
            if b"<!-- shiki-guide " in page.read_bytes():
                path = page.relative_to(root).as_posix().encode()
                self.assertTrue(classify("pull_request", [path])["rust"], path)

    def test_changed_examples_need_stage2(self):
        page = b"docs/src/content/docs/guide/loops.md"
        old = "Text\n```shiki\nfn main() {}\n```\n"
        self.assertFalse(examples_changed(page, old, "Other text\n" + old))
        self.assertTrue(examples_changed(page, old, old.replace("{}", "{ () }")))
        self.assertTrue(examples_changed(page, "", old))
        self.assertTrue(examples_changed(page, old, "```shiki\nfn main() {}\n"))
        # A title names the module that later examples import.
        titled = 'Text\n```shiki title="geometry/src/lib.shiki"\npub fn area() -> Int { 2 }\n```\n' + old
        for changed in (titled.replace("geometry", "shapes"), titled.replace(' title="geometry/src/lib.shiki"', "")):
            self.assertTrue(examples_changed(page, titled, changed))
        self.assertFalse(examples_changed(page, titled, titled.replace("Text", "Words")))
        self.assertFalse(examples_changed(page, titled, titled.replace("```shiki title", "```shiki  showLineNumbers title")))
        # Only the Japanese pages are compared; the English ones repeat them.
        english = b"docs/src/content/docs/en/guide/loops.md"
        self.assertFalse(examples_changed(english, old, ""))
        flags = classify("pull_request", [page], {page})
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"rust", "selfhost", "guide"})
        self.assertEqual(_enabled(classify("pull_request", [page])), {"guide"})

    def test_format_outputs_contains_all_keys(self):
        text = format_outputs(classify("push", [b"README.md"]))
        lines = dict(line.split("=", 1) for line in text.strip().splitlines())
        self.assertEqual(lines["docs_only"], "false")
        for job in ALL_JOBS:
            self.assertEqual(lines[job], "true")


if __name__ == "__main__":
    unittest.main()
