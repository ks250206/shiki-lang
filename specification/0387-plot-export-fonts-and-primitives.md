# ADR 0387: Fonts and drawing primitives for `std.plot.export`

Accepted for the font section (issue #710). Epic #709. Issues #711, #712 and
#713 will add their sections here. Extends [ADR 0346](0346-std-plot-scene-ir-and-export.md).

## Text measurement, font families and fallback (#710)

### Context

Layout code outside the standard library could not find out how wide a label
is. It estimated the width from the number of characters, which is too
inexact for automatic margins or label collision checks. The binary writers
also took exactly two faces, regular and bold. Italic text was always a slanted
upright face, one figure could not combine serif and sans text, and a character
missing from the font stopped the export.

### Measuring

| Function | Result |
| --- | --- |
| `measure_text(spans, fonts)` | `TextMetrics` of spans set in sans |
| `measure_text_default(spans)` | the same with bundled Plate Sans |
| `measure_label(text, fonts)` | `TextMetrics` of a label with its font families |
| `label_bounds(text, fonts)` | box of the drawn outlines on the page, or `None` |

`TextMetrics` has `width`, `ascent` and `descent` in points and a `height()`
method. `width` is the sum of the glyph advances. `ascent` and `descent` are
distances from the baseline, taken from the `hhea` table of the faces that were
used and shifted by the rise of each span. They do not depend on which letters
appear, so lines of text align. The result ignores the transform and anchor.

`label_bounds` applies the transform and anchor. It returns the box of the
outline points, so it also works for rotated labels.

All of these call `fonts.layout`, which also places the text for PDF, EPS and
bitmap output. There is no second implementation of the advance widths, the
choice of face or the anchor.

`Fonts` is a checked, reusable set of fonts from `default_fonts()` or
`load_fonts(set)`. Unpacking Plate Sans or checking a font is much slower than
measuring a label, so callers load the fonts once.

### Families and styles

A `FontSet` has optional `sans`, `serif` and `mono` families and an array of
`fallback` families. A `FontFamily` has a `regular` program and optional
`bold`, `italic` and `bold_italic` programs. `encode_with` and
`rasterize_with` take the loaded fonts. Without `sans` the set uses Plate Sans.
A missing `serif` or `mono` family is set in sans.

The family comes from the CSS `font-family` list that a label already has. The
first name in the list containing a known word decides, for example `Times`,
`STIX`, `Courier`, `Arial`, `serif` or `monospace`. A list with no known name
is sans.

A style without its own face uses the next face in this list. An italic
span set in an upright face is slanted by 0.2, as before.

| Requested | Faces in order |
| --- | --- |
| regular | regular |
| bold | bold, regular |
| italic | italic, slanted regular |
| bold italic | bold italic, slanted bold, italic, slanted regular |

### Fallback

The face is chosen per character. The writers try the styles of the requested
family, then each fallback family in order, then sans. A span that needs
several faces is split into runs that share one baseline. If no face has the
character, the export fails and names it. The error reads `glyph not in Plate
Sans: …` for the bundled font and `glyph not in the supplied fonts: …`
otherwise, including when supplied fonts are copies of Plate Sans. Characters
above U+FFFF work when the font has a format 12 cmap.

PDF embeds only the faces a page uses, each program whole because a font may
forbid subsetting. Plate Sans is still subset. The font descriptor records
fixed pitch, serif and italic flags and the italic angle.

SVG output names the families and leaves the fonts to the viewer, so
`encode_with` ignores the font set for SVG.

### Scene

`Mark` has a new case, `Styled(StyledText)`. A `StyledText` is a `Text` whose
spans each carry a `font`, where an empty string means the font of the label.
`Text.styled()` converts a plain label. The SVG writer puts the family on the
`tspan`, and the importer reads it back. A label in one family is still
imported as `Label`. The importer now also accepts numeric weights from 600,
`bolder` and `oblique`. Nested `tspan` elements inherit family, weight, style,
size, paint, opacity and baseline shift.

The SVG writer places every label with `matrix(…)`. The importer now reads
`matrix` and `scale` besides `translate` and `rotate`, so unclipped exported
pages can be imported again. The full transform applies to text, fills and
points. A scene pen is round and has one width, so a stroke needs a transform
with a uniform scale, which also scales the width and dashes. Other strokes
and transforms without an inverse return `Err`. Images need a positive scale
along the axes.

Adding a `font` field to `Span` would have been shorter. A struct literal must
list every field unless it ends in `..`, even when the field has a default
([ADR 0111](0111-struct-default-field-values.md)), so every existing
`Span { … }` would have stopped compiling. A new case only affects a `match`
over all marks without a wildcard.

### Plate Sans coverage

Plate Sans gained U+2126, the ohm sign, and
`ħ ℓ ⁿ ∆ ∏ ∙ ∩ ≡ ↑ ↓ ⇔ ‖ • … † ‡ ‰ § ½` from Liberation Sans
2.1.5. Six more characters are missing there and are derived by
`scripts/build_plate_sans.py`:

* `⁺ ⁻ ₊ ₋` are `+` and `−` at 0.62 of their size, level with the raised and
  lowered digits.
* `∇` is `∆` upside down.
* U+212B, the angstrom sign, uses the glyph of `Å`.

`∥ ⟨ ⟩` and CJK characters are still missing and need a fallback font.

### Compatibility

`encode`, `rasterize`, `pdf`, `eps`, the bitmap functions and `with_fonts` keep
their signatures and results. `with_fonts` still takes two faces, slants italic
text and embeds both faces. The visible differences are:

* A character that only the bold face lacks is now set in the regular face.
* A missing character in supplied fonts no longer blames Plate Sans.
* Damaged fonts that used to pass are rejected, as described under Limits.
* PDF files that embed Plate Sans have new glyph numbers because the font has
  more glyphs, and exact `hhea` ascent and descent values in the descriptor.
* PDF files no longer select a font for spans without text.

### Limits

Fonts are static TrueType programs of at most 16 MiB. Collections, CFF outlines
and variable fonts are rejected. Loading checks `indexToLocFormat`, the lengths
of `loca` and `hmtx` against the glyph count, and the end of the last outline.
The outline of a character, including its composite parts, is decoded when the
character is first used. Measuring and all writers do this, so they return the
same error. Glyphs that no text uses are not checked. There is no kerning,
ligature substitution or mark positioning. A face sets at most 2048 different characters per page.

### Verification

`tests/plot-scene/fonts.shiki` builds fonts with distinct advances and names
from Plate Sans. It checks measured widths, the face chosen for every style and
family, fallback, slant, embedded faces and descriptor flags, SVG import and
output, and that the two-face entry points produce the same bytes as before.
Empty spans must not change any output. Fonts with damaged `head`, `loca`,
`hhea`, `hmtx` and `glyf` data must fail in loading or in every use. An exported
page must survive import and a second export unchanged.
For a mixed label, upright and rotated, it compares `label_bounds` with the
EPS outlines and with the painted pixels at 144 dpi. The CLI suite requires the
same PDF, EPS and PNG bytes from the interpreter and the native target. With a
Stage 2 compiler the native target is Native Core. `scripts/check_plot_scene.py`
runs the same comparison there.
