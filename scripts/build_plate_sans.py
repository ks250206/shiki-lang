# /// script
# requires-python = ">=3.10"
# dependencies = ["fonttools==4.60.1"]
# ///
"""Rebuild the Plate Sans tables of std.plot.export from Liberation Sans 2.1.5.

Plate Sans is a renamed subset of Liberation Sans (SIL OFL 1.1, see
crates/shiki-syntax/std/plot/FONT-LICENSE.txt). The two sources come from
https://github.com/liberationfonts/liberation-fonts/releases/tag/2.1.5
and must match the digests below.

  uv run scripts/build_plate_sans.py DIR          # rewrite regular.shiki and bold.shiki
  uv run scripts/build_plate_sans.py DIR --check  # compare them with a fresh build
"""

import argparse
import base64
import hashlib
import io
import re
import sys
import zlib
from pathlib import Path

from fontTools import subset
from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont

OUT = Path(__file__).resolve().parents[1] / "crates/shiki-syntax/std/plot/export"
SOURCES = {
    "Regular": "76d04c18ea243f426b7de1f3ad208e927008f961dc5945e5aad352d0dfde8ee8",
    "Bold": "788abee4c806d660e8aee46689dd8540cd4bb98da03dcc9d171ce3efd99a9173",
}
# Liberation Sans 2.1.5 has no glyph for U+207B, U+2225, U+27E8 or U+27E9.
CHARACTERS = "".join([
    "".join(map(chr, range(0x20, 0x7F))),
    "°±²³µ·¹º×÷",
    "ÅÏÖÜßàáäæèéöøü",
    "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ",
    "αβγδεζηθικλμνξοπρστυφχψω",
    "ᵧ–—’′″⁴⁵⁶⁷⁸⁹₀₁₂₃₄₅₆₇₈₉ₓ",
    "←→↔∂∑−√∞∫≈≠≤≥",
])


class Flatten(BasePen):
    """Polygons in font units. Quadratics split by their second difference."""

    def __init__(self, glyphs):
        super().__init__(glyphs)
        self.paths = []

    def _moveTo(self, p):
        self.paths.append([p])

    def _lineTo(self, p):
        self.paths[-1].append(p)

    def _qCurveToOne(self, a, v):
        u = self._getCurrentPoint()
        bend = max(abs(u[i] - 2 * a[i] + v[i]) for i in (0, 1))
        n = max(2, int((bend / 10) ** 0.5) + 1)
        for k in range(1, n + 1):
            t = k / n
            q = 1 - t
            self.paths[-1].append(tuple(q * q * u[i] + 2 * q * t * a[i] + t * t * v[i] for i in (0, 1)))


def build(source, weight):
    data = source.read_bytes()
    if hashlib.sha256(data).hexdigest() != SOURCES[weight]:
        raise SystemExit(f"{source} is not Liberation Sans {weight} 2.1.5")
    # Keep the original glyph records and font-wide bounds.
    font = TTFont(io.BytesIO(data), recalcBBoxes=False, recalcTimestamp=False)
    codes = sorted(set(map(ord, CHARACTERS)))
    missing = [f"U+{c:04X}" for c in codes if c not in font.getBestCmap()]
    if missing:
        raise SystemExit(f"not in Liberation Sans {weight}: {' '.join(missing)}")
    options = subset.Options(hinting=False, layout_features=[], notdef_outline=False,
                             drop_tables=[*subset.Options._drop_tables_default, "FFTM"])
    worker = subset.Subsetter(options)
    worker.populate(unicodes=codes)
    worker.subset(font)
    # "Liberation" is a Reserved Font Name.
    for record in font["name"].names:
        if record.nameID in (1, 3, 4, 6):
            record.string = f"PlateSans-{weight}"
    program = io.BytesIO()
    font.save(program)

    glyphs = font.getGlyphSet()
    rows = []
    for code in codes:
        name = font.getBestCmap()[code]
        pen = Flatten(glyphs)
        glyphs[name].draw(pen)
        contours = ";".join(" ".join(f"{round(x)} {round(y)}" for x, y in p) for p in pen.paths)
        rows.append(f"{code}|{font.getGlyphID(name)}|{font['hmtx'][name][0]}|{contours}")
    return program.getvalue(), "\n".join(rows).encode()


def unpack(text):
    return [zlib.decompress(base64.b64decode(s)) for s in re.findall(r'\{ "([A-Za-z0-9+/=]+)" \}', text)]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dir", type=Path, help="unpacked liberation-fonts-ttf-2.1.5 directory")
    parser.add_argument("--check", action="store_true", help="do not write, fail on a difference")
    args = parser.parse_args()
    for weight in SOURCES:
        parts = build(args.dir / f"LiberationSans-{weight}.ttf", weight)
        target = OUT / f"{weight.lower()}.shiki"
        if args.check:
            # zlib builds may compress differently, so compare the contents.
            if unpack(target.read_text(encoding="utf-8")) != list(parts):
                raise SystemExit(f"{target} differs from a fresh build")
        else:
            font, glyphs = (base64.b64encode(zlib.compress(p, 9)).decode() for p in parts)
            target.write_text(
                f"module std.plot.export.{weight.lower()}\n"
                f"// Plate Sans {weight}, OFL 1.1, see plot/FONT-LICENSE.txt. Units per em = 2048.\n"
                f'pub fn font() -> String {{ "{font}" }}\n'
                f'pub fn glyphs() -> String {{ "{glyphs}" }}\n',
                encoding="utf-8", newline="\n")
        print(f"{weight}: {len(parts[0])} byte font, {len(parts[1])} byte outlines, {len(set(CHARACTERS))} characters")


if __name__ == "__main__":
    sys.exit(main())
