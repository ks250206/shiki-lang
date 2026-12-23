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

    def check(self, source_text, directory=None):
        directory = directory or self.root
        source = directory / "source.md"
        source.write_text(source_text, encoding="utf-8")
        return check_spec_links.find_broken_links(directory)

    def run_main(self, argv):
        out = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = check_spec_links.main(argv)
        return code, out.getvalue(), err.getvalue()

    def test_valid_links_pass(self):
        self.assertEqual(self.check("See [target](target.md).\n"), [])
        code, out, _ = self.run_main([str(self.root)])
        self.assertEqual(code, 0)
        self.assertEqual(out, "")

    def test_broken_link_reports_path_line_and_target(self):
        source_text = "Intro\n\nSee [missing](missing.md).\n"
        broken = self.check(source_text)
        self.assertEqual(len(broken), 1)
        md_file, lineno, target = broken[0]
        self.assertEqual(md_file.name, "source.md")
        self.assertEqual(lineno, 3)
        self.assertEqual(target, "missing.md")
        code, out, _ = self.run_main([str(self.root)])
        self.assertEqual(code, 1)
        self.assertIn(f"{self.root / 'source.md'}:3: missing.md", out)

    def test_broken_link_with_fragment_fails(self):
        broken = self.check("See [missing](missing.md#section).\n")
        self.assertEqual([(b[1], b[2]) for b in broken], [(1, "missing.md#section")])

    def test_japanese_prefixed_links_are_checked(self):
        broken = self.check("詳細は[方針](missing.md)を参照。\n")
        self.assertEqual([(b[1], b[2]) for b in broken], [(1, "missing.md")])
        self.assertEqual(self.check("詳細は[方針](target.md)を参照。\n"), [])

    def test_fenced_and_inline_code_links_ignored(self):
        text = (
            "Intro\n"
            "```md\n[fenced](broken-fence.md)\n```\n"
            "~~~\n[fenced2](broken-tilde.md)\n~~~\n"
            "Inline `[code](broken-inline.md)` and ``[double](broken-double.md)``.\n"
            "Valid [target](target.md).\n"
        )
        self.assertEqual(self.check(text), [])
        broken = self.check(text + "[broken](missing.md)\n")
        self.assertEqual([(b[1], b[2]) for b in broken], [(10, "missing.md")])

    def test_code_span_edge_cases_do_not_hide_links(self):
        text = (
            "`stray\n"
            "\n"
            "[broken](missing.md)\n"
            "`end`\n"
        )
        broken = self.check(text)
        self.assertEqual([(b[1], b[2]) for b in broken], [(3, "missing.md")])
        self.assertEqual(self.check("Unequal `runs ``here`` and `there` [t](target.md)\n"), [])

    def test_fence_variants(self):
        text = (
            "````md\n"
            "[short](short.md)\n"
            "```\n"
            "[still](still.md)\n"
            "````\n"
            "```\n"
            "[wrong](wrong.md)\n"
            "~~~~\n"
            "[still2](still2.md)\n"
            "```\n"
            "```not`fence\n"
            "[broken](missing.md)\n"
        )
        broken = self.check(text)
        self.assertEqual([(b[1], b[2]) for b in broken], [(12, "missing.md")])

    def test_external_and_fragment_links_pass(self):
        text = (
            "[web](https://example.com/missing.md)\n"
            "[anchor](#section)\n"
            "[frag](target.md#section)\n"
            "[query](target.md?v=1#section)\n"
            "[mail](mailto:test@example.com)\n"
        )
        self.assertEqual(self.check(text), [])

    def test_titles_and_angle_targets(self):
        (self.root / "target file.md").write_text("# spaced\n", encoding="utf-8")
        text = (
            '[ok](target.md "title")\n'
            "[angle](<target.md>)\n"
            "[spaced](<target file.md>)\n"
        )
        self.assertEqual(self.check(text), [])
        broken = self.check(text + '[bad](missing.md "title")\n')
        self.assertEqual([(b[1], b[2]) for b in broken], [(4, "missing.md")])

    def test_wrapped_and_nested_bracket_links(self):
        wrapped = self.check("The [numeric\nmatrix](missing.md) checks both.\n")
        self.assertEqual([(b[1], b[2]) for b in wrapped], [(1, "missing.md")])
        self.assertEqual(self.check("The [numeric\nmatrix](target.md) checks both.\n"), [])
        nested = self.check("See [foo [bar]](missing.md).\n")
        self.assertEqual([(b[1], b[2]) for b in nested], [(1, "missing.md")])
        image = self.check("[![alt](target.md)](missing.md)\n")
        self.assertEqual([(b[1], b[2]) for b in image], [(1, "missing.md")])
        inner = self.check("[![alt](missing-inner.md)](target.md)\n")
        self.assertEqual([(b[1], b[2]) for b in inner], [(1, "missing-inner.md")])
        no_cross = self.check("[foo\n\nbar](missing.md)\n")
        self.assertEqual(no_cross, [])

    def test_missing_or_empty_directory_is_error(self):
        missing = self.root / "does-not-exist"
        with self.assertRaises(SystemExit) as caught:
            self.run_main([str(missing)])
        self.assertEqual(caught.exception.code, 2)

        empty = self.root / "empty"
        empty.mkdir()
        with self.assertRaises(SystemExit) as caught:
            self.run_main([str(empty)])
        self.assertEqual(caught.exception.code, 2)

        file_path = self.root / "target.md"
        with self.assertRaises(SystemExit) as caught:
            self.run_main([str(file_path)])
        self.assertEqual(caught.exception.code, 2)

    def test_real_specification_directory_passes(self):
        self.assertEqual(
            check_spec_links.find_broken_links(check_spec_links.DEFAULT_SPEC_DIR), []
        )
        self.assertEqual(check_spec_links.main([]), 0)


if __name__ == "__main__":
    unittest.main()
