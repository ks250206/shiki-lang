"""Verify relative Markdown links in specification ADRs resolve to existing files."""
import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SPEC_DIR = ROOT / "specification"

# Characters inside bracketed link text, allowing single newlines but not blank
# lines and not crossing brackets.
_NB = r"(?:\n(?![ \t]*\n)|[^\[\]\n])"
_BRACKET_CONTENT = rf"(?:{_NB}|\[(?:{_NB})*\])*"
_TARGET = r"(?:[^)\n]|\n(?![ \t]*\n))+"

_FENCE_OPEN_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
_INLINE_CODE_RE = re.compile(
    r"(?<!`)(`+)(?!`)((?:(?!\n[ \t]*\n).)*?)(?<!`)\1(?!`)", re.S
)
_LINK_RE = re.compile(
    rf"(?<![A-Za-z0-9_!])(?=(!?\[{_BRACKET_CONTENT}\]\(({_TARGET})\)))", re.S
)
_IGNORED_PREFIXES = ("http://", "https://", "mailto:", "#")


def _strip_code(text):
    """Blank out fenced code blocks and inline code spans, preserving line count."""
    kept = []
    fence_char = None
    fence_len = 0
    for line in text.splitlines(keepends=True):
        newline = line[len(line.rstrip("\r\n")):]
        if fence_char is None:
            match = _FENCE_OPEN_RE.match(line.rstrip("\r\n"))
            if match:
                fence = match.group(1)
                info = match.group(2)
                if fence[0] == "`" and "`" in info:
                    kept.append(line)
                    continue
                fence_char = fence[0]
                fence_len = len(fence)
                kept.append(newline)
                continue
            kept.append(line)
        else:
            close = re.match(
                r"^ {0,3}" + re.escape(fence_char) + "{" + str(fence_len) + r",}\s*$",
                line.rstrip("\r\n"),
            )
            kept.append(newline)
            if close:
                fence_char = None
                fence_len = 0
    stripped = "".join(kept)
    return _INLINE_CODE_RE.sub(
        lambda m: "".join("\n" if c == "\n" else " " for c in m.group(0)),
        stripped,
    )


def _extract_target(raw):
    raw = raw.strip()
    if raw.startswith("<") and ">" in raw:
        return raw[1:raw.index(">")]
    parts = raw.split()
    return parts[0] if parts else ""


def find_broken_links(spec_dir):
    """Return (markdown_path, line_number, target) for each broken relative link."""
    broken = []
    for md_file in sorted(Path(spec_dir).glob("*.md")):
        text = md_file.read_text(encoding="utf-8")
        cleaned = _strip_code(text)
        for match in _LINK_RE.finditer(cleaned):
            target = _extract_target(match.group(2))
            if not target or target.lower().startswith(_IGNORED_PREFIXES):
                continue
            base = target.split("#", 1)[0].split("?", 1)[0]
            if not base:
                continue
            if not (md_file.parent / base).exists():
                lineno = cleaned.count("\n", 0, match.start()) + 1
                broken.append((md_file, lineno, target))
    return broken


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "directory",
        nargs="?",
        default=str(DEFAULT_SPEC_DIR),
        help="directory of Markdown files to check (default: specification/)",
    )
    args = parser.parse_args(argv)
    spec_dir = Path(args.directory)
    if not spec_dir.is_dir():
        parser.error(f"not a directory: {spec_dir}")
    if not any(spec_dir.glob("*.md")):
        parser.error(f"no Markdown files found in {spec_dir}")
    broken = find_broken_links(spec_dir)
    for md_file, lineno, target in broken:
        print(f"{md_file}:{lineno}: {target}")
    return 1 if broken else 0


if __name__ == "__main__":
    sys.exit(main())
