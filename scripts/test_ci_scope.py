import unittest

from ci_scope import ALL_JOBS, classify, docs_only, format_outputs


def _enabled(flags):
    return {k for k in ALL_JOBS if flags[k]}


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

    def test_compiler_only_runs_selfhost_and_gpu_only(self):
        flags = classify(
            "pull_request",
            [b"compiler/native_clif.shiki", b"compiler/cli.shiki"],
        )
        self.assertFalse(flags["docs_only"])
        self.assertEqual(_enabled(flags), {"rust", "selfhost", "gpu"})

    def test_shiki_rt_runs_selfhost_cross_os_gpu_and_interop(self):
        flags = classify(
            "pull_request",
            [b"crates/shiki-rt/c/maps.c", b"crates/shiki-rt/tests/hotpaths.c"],
        )
        self.assertFalse(flags["docs_only"])
        self.assertEqual(
            _enabled(flags), {"rust", "selfhost", "gpu_check", "gpu", "interop"}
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
            {"rust", "selfhost", "gpu_check", "gpu", "interop", "guide"},
        )

    def test_fail_open_paths_enable_everything(self):
        for path in [
            b"Cargo.toml",
            b"Cargo.lock",
            b".github/workflows/ci.yml",
            b"scripts/ci_scope.py",
            b"specification/stage0-seed.json",
            b"specification/edition-2026.json",
            b"specification/reviews/1.44.0-dev.json",
            b"crates/shiki-cli/src/main.rs",
            b"crates/shiki-interpreter/src/eval.rs",
            b"crates/shiki-syntax/std/serde.shiki",
            b"crates/shiki-jose/src/lib.rs",
            b"crates/shiki-providers/Cargo.toml",
            b"tests/conformance/serde-parse-json.shiki",
            b"examples/verified.shiki",
            b"benchmarks/langarena/main.shiki",
            b"unknown-dir/file.txt",
            b"compiler/../Cargo.toml",
            b"docs/src/content/docs/a.md\nCargo.toml",
        ]:
            flags = classify("pull_request", [b"README.md", path])
            self.assertFalse(flags["docs_only"], path)
            self.assertEqual(_enabled(flags), set(ALL_JOBS), path)

    def test_format_outputs_contains_all_keys(self):
        text = format_outputs(classify("push", [b"README.md"]))
        lines = dict(line.split("=", 1) for line in text.strip().splitlines())
        self.assertEqual(lines["docs_only"], "false")
        for job in ALL_JOBS:
            self.assertEqual(lines[job], "true")


if __name__ == "__main__":
    unittest.main()
