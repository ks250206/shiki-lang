import unittest

from ci_scope import docs_only


class Scope(unittest.TestCase):
    def test_allowlist(self):
        guide = [b"README.md", b"README.ja.md", b"docs/src/content/docs/guide/eis.mdx"]
        self.assertTrue(docs_only("pull_request", guide))
        for event in ["push", "workflow_dispatch", None]:
            self.assertFalse(docs_only(event, guide))
        self.assertFalse(docs_only("pull_request", []))
        for other in [b"scripts/cleanroom_e2e.py", b"scripts/cleanroom/typed.shiki",
                      b"Cargo.lock", b"examples/a.shiki", b"docs/src/grammar.mjs",
                      b".github/workflows/ci.yml", b"docs/src/content/docs/run.js",
                      b"docs/package-lock.json", b"formal/foo.lean", b"foo\nREADME.md"]:
            self.assertFalse(docs_only("pull_request", guide + [other]), other)


if __name__ == "__main__":
    unittest.main()
