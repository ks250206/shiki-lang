# ADR 0346 A shared drawing scene for journal figures and print export

Accepted for v0.9.0.

Phase 11.3, issue #563. Builds on the byte, image and color values in ADR 0342.

## Decision

Layout runs once in `std.plot`. It returns a value of type `plot.Scene`.
The SVG writer and the optional `std.plot.export` writers consume this value
in drawing order. A figure can therefore be saved in several formats without
recomputing extrema, tick placement, text spans, contours or clipping.

```shiki
import std.plot
import std.plot.export as ex
import std.bytes

fn figure() -> Result[(String, bytes.Bytes), String] {
  let x = plot.Axis { label: "Time", low: 0.0, high: 2.0, intervals: 4 }
  let y = plot.Axis { label: "I_{0}", low: 0.0, high: 4.0, intervals: 4 }
  let series = plot.line("Fit", ("s", [0.0, 1.0, 2.0]), ("A", [1.0, 3.0, 2.0]))
  let axes = plot.axes(x, y, [plot.trace(series)])
  let page = plot.scene("Li^{+}", plot.nature_single(), [plot.tile(axes)])?
  Ok((page.to_svg()?, ex.pdf(page)?))
}
```

The Edition 2026 JSON entry points, including `show`, `publication`,
`to_svg(String)`, and the existing CLI viewer remain available. A caller
with a checked `Panel` can use `panel_axes` to enter the new layout path.
No JSON, XML, font lookup, file access or subprocess is required to build
a scene. `export.parse_svg` is a separate importer for a restricted external
SVG dialect. It accepts physical mm sizes, a zero-origin point viewBox,
basic shapes, paths, text, translation and rotation. It rejects unsupported
effects, external image references and unsupported containers. It is not a
general SVG round-trip reader. The importer accepts at most 8 MiB of input,
65,536 marks and 1,048,576 path points across the document. These limits
include sampled arcs, gradient rings and separate fill and stroke marks.
[ADR 0388](0388-plot-accessors-limits-mathtext-preview.md) raises them.

## Coordinates and marks

A scene stores page dimensions in millimetres, a title and an ordered
array of marks. All coordinates inside the page use points at 72 per inch.
The origin is the top left, and y increases down the page. The conversion
factor is 72 / 25.4. A matrix maps a point to
`(a*x + c*y + tx, b*x + d*y + ty)`, with translation fields `x` and `y`.

* `Draw` holds polylines with an sRGB `color.Rgba` ink. A positive width
  strokes contours with round joins and caps and an optional dash sequence.
  Width zero fills them using nonzero winding.
* `Label` holds an affine baseline, font family, anchor and spans. Each span
  carries its size, weight, slant, rise and ink. The text builder recognizes
  `_{...}`, `^{...}` and `*{...}` for subscript, superscript and italic
  runs. SVG keeps editable text and escapes XML text and attributes,
  including the title, anchor and family. Invalid XML controls become U+FFFD.
* `Bitmap` holds a physical rectangle and a top-down RGB8 `image.Image`.
  `image_tile` also accepts Gray8, little-endian Gray16 and RGBA8. It takes
  the high byte of Gray16 and composites straight alpha on white paper.
  Floating-point fields require an explicit color scale.
* `Clip` and `EndClip` enclose a rectangular clip. Nested or unbalanced
  clips, incomplete images, nonfinite geometry and invalid dashes fail
  validation before output. Scenes have value semantics, including the
  immutable byte payload of each image.

## Journal layout

| Style constructor | Width × height in mm | Base text in pt |
| --- | --- | --- |
| `nature_single()` | 89 × 72 | 6.8 |
| `nature_double()` | 183 × 88 | 7.5 |
| `acs_single()` | 84.7 × 68 | 6.6 |
| `acs_double()` | 177.8 × 86 | 7.4 |
| `presentation()` | 160 × 105 | 9 |

These constructors return ordinary `Style` values. The earlier `nature()`
and `nature_wide()` retain their original dimensions. `mm`, `inch` and
`with_layout` customize the same style. `Tile` controls labels, insets and
panel order. A grid contains up to twelve panels. `residual_scene` requires
matching x limits and scale and a linear residual axis.

The layout uses steps from the 1, 2, 2.5, 5, 10 sequence, shared powers of
ten for large or small labels, and logarithmic ticks for log scales.
`auto_panel` expands constant ranges, including all-zero residuals.
The original axis endpoints determine direction even when tick enumeration
uses sorted limits. Bars and histograms require linear axes and a visible
zero baseline. Bounds for errors and confidence bands bracket each sample.
A `Field` uses row-major cells from the lower left. Both the heatmap and
contours follow reversed axes. `colormap(color.viridis, n)` samples a
continuous `std.color` map for the field and colorbar. A constant field uses
the central color.

## Encoders

`export.encode(page, kind, dpi)` returns `Result[bytes.Bytes, String]`.
`format(path)` recognizes SVG, PDF, EPS, PNG, TIF/TIFF, JPG/JPEG and BMP.
The vector writers ignore DPI. To share one rendering between bitmap
formats, call `rasterize` once and pass its result to `encode_image`.

* SVG uses a physical viewBox, editable spans, clip paths and PNG data URIs.
  A stored Deflate stream keeps the SVG writer independent of host codecs.
* PDF 1.4 uses a point MediaBox, byte-counted streams and xref offsets,
  RGB FlateDecode image XObjects and graphics states for alpha. Each weight
  has an Identity-H CIDFontType2 font, a deduplicated width table and its own
  ToUnicode map. The bundled subsets preserve GIDs, retain composite children,
  rebuild cmap, glyf, loca and name data and recompute sfnt checksums.
* EPS 3.0 emits integer and high-resolution bounding boxes and Level 2
  PostScript. Glyph outlines share the bitmap renderer's geometry. Images
  use hexadecimal RGB rows and `colorimage`. Lines are limited to 255 bytes.
  Translucent ink is matted against white because Level 2 lacks alpha.
* The software renderer rounds each physical dimension to the nearest pixel.
  It accepts 72 through 2400 dpi, up to 32768 pixels per edge and 24 million
  pixels total. It draws round strokes by distance coverage, fills outlines
  with four vertical samples and fractional horizontal coverage, and uses
  nearest-neighbor image samples with fractional tile edges. Scratch storage
  is limited to horizontal strips. The resulting RGB8 image carries both DPI
  values.
* PNG records pixels per metre in pHYs. BMP uses padded bottom-up BGR rows
  and both resolution fields. JPEG records JFIF density and pads partial
  MCUs by repeating edge samples. Restart intervals span row boundaries
  when needed to stay within the underlying encoder's width limit. TIFF
  calls `std.tiff.encode_image`. A dense little-endian RGB8 Deflate path
  writes independent strips with integer DPI rationals and inch units.
  The scientific reader's existing sample limits still apply.

## Fonts, linking and portability

The Plate Sans Regular and Bold data and flattened outlines come from
`shiki-ext/plot` at b959f79. The SIL OFL 1.1 notices are in
`crates/shiki-syntax/std/plot/FONT-LICENSE.txt`. Only export modules import
the font tables. SVG uses the scene's font family. The binary writers use
Plate Sans by default and return an error for missing glyphs.

`scripts/build_plate_sans.py` rebuilds both tables from Liberation Sans 2.1.5,
checked by SHA-256. It reproduces the original b959f79 data byte for byte from
the original character list. Issue #698 extended the list with the missing 21
uppercase Greek letters, so all 24 are present. U+2225, U+27E8 and U+27E9 have
no glyph in Liberation Sans and stay unsupported. ADR 0387 adds more symbols,
including a derived U+207B.

[ADR 0387](0387-plot-export-fonts-and-primitives.md) adds text measurement, font
families with true italics and fallback fonts.

`with_fonts` accepts two trusted, embeddable static TrueType fonts. The
loader checks Unicode platform and encoding pairs for cmap formats 4 and
12 and bounds table reads. Composite expansion
allows six levels, 64 children per node and 256 visits per root. The PDF
writer embeds supplied programs whole to respect no-subsetting flags.

The interpreter's extra standard module registry extends the frozen Stage 0
table. The CLI source resolver, embedded compiler host, notebook, assistant
and documentation paths consult it. Core specializes reachable helpers,
so a standalone Scene/SVG program omits exporter code and both fonts.
The general native compatibility runner is a copy of the CLI and includes
its standard-library resources. This packaging distinction matters when
inspecting binaries. WasmGC supports scene construction, SVG, imports and
format selection. Binary encoders that depend on host compression or
image builtins require a target providing those operations.

## Verification

Run `uv run scripts/check_plot_scene.py /path/to/release/shiki` against a
CLI built with the embedded compiler and providers. The script disables
Cargo and rustc for child invocations, compares Stage 0 and Stage 2 output
on native, JS, WasmGC and WASI, checks documentation and scans standalone
native and WasmGC files for the font payloads. The print fixture uses the
native target with a temporary file policy. Pillow and pypdf independently
decode the results. The script compares SVG, PDF and EPS tile bytes,
checks EPS structure and line lengths, and verifies PDF fonts and sfnt
checksums. It compares PNG and TIFF pixels at 4323 × 2079 and checks JPEG
edge handling at that size and at 17 × 13. Python packages are verification
dependencies only.

The CLI plot suite also exercises malformed fonts, recursion and visit
limits, inverted axes, constant data, log bars, invalid page dimensions,
DPI and XML escaping.
