import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_spec_links


class SpecLinksTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "target.md").write_text("# target\n", encoding="utf-8")

    def check(self, source_text):
        source = self.root / "source.md"
        source.write_text(source_text, encoding="utf-8")
        return check_spec_links.find_broken_links(self.root)

    def test_valid_links_pass(self):
        self.assertEqual(self.check("See [target](target.md).\n"), [])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = check_spec_links.main([str(self.root)])
        self.assertEqual(code, 0)
        self.assertEqual(out.getvalue(), "")

    def test_broken_link_reports_path_line_and_target(self):
        source_text = "Intro\n\nSee [missing](missing.md).\n"
        broken = self.check(source_text)
        self.assertEqual(len(broken), 1)
        md_file, lineno, target = broken[0]
        self.assertEqual(md_file.name, "source.md")
        self.assertEqual(lineno, 3)
        self.assertEqual(target, "missing.md")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = check_spec_links.main([str(self.root)])
        self.assertEqual(code, 1)
        self.assertIn(f"{self.root / 'source.md'}:3: missing.md", out.getvalue())

    def test_fenced_and_inline_code_links_ignored(self):
        text = (
            "```md\n[fenced](broken-fence.md)\n```\n"
            "~~~\n[fenced2](broken-tilde.md)\n~~~\n"
            "Inline `[code](broken-inline.md)` and ``[double](broken-double.md)``.\n"
            "Valid [target](target.md).\n"
        )
        self.assertEqual(self.check(text), [])

    def test_external_and_fragment_links_pass(self):
        text = (
            "[web](https://example.com/missing.md)\n"
            "[anchor](#section)\n"
            "[frag](target.md#section)\n"
            "[query](target.md?v=1#section)\n"
            "[mail](mailto:test@example.com)\n"
        )
        self.assertEqual(self.check(text), [])

    def test_real_specification_directory_passes(self):
        self.assertEqual(
            check_spec_links.find_broken_links(check_spec_links.DEFAULT_SPEC_DIR), []
        )
        self.assertEqual(check_spec_links.main([]), 0)


if __name__ == "__main__":
    unittest.main()
