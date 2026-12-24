# ADR 0387: Fonts and drawing primitives for `std.plot.export`

Accepted for fonts (#710), clipping (#711), Bezier paths, gradients and patterns (#712), and RGBA tiles, CMYK vector export and PDF compression (#713). Epic #709. Extends [ADR 0346](0346-std-plot-scene-ir-and-export.md).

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

## Nested clips, non-rectangular clip paths and SVG `clipPath` (#711)

### Context

`validate_scene` rejected nested `Clip(Rect)` marks, limiting every scene to a
single active clip rectangle, and could not express non-rectangular clip shapes
such as circular polar plots or polygonal masks. `std.plot.export.svg` rejected
the `clip-path` attribute, so clipped scenes could not survive SVG import or
round-trip through `to_svg` and `parse_svg`.

### Scene IR and validation

`Mark` gains `ClipPath(Array[Array[Point]])`, paired with `EndClip` in the same
flat display list as `Clip(Rect)`.

* `Clip(Rect)` and `ClipPath(contours)` nest freely up to depth 32 (`Err("clip
  nesting too deep")` above that). Nested clips intersect all active regions on
  the clip stack.
* `ClipPath` requires at least one contour, at least three finite points per
  contour (coordinates within `±1e7`), and balanced `EndClip` marks. Contours
  are implicitly closed and use the non-zero winding rule across every backend.
* `Clip(Rect)` keeps its existing signature and behavior for single-level clips.

### Export backends

* **SVG (`to_svg` / `scene_svg`)**: collects all clip definitions into a
  top-level `<defs><clipPath id='clip…'>…</clipPath></defs>` block (`<rect>`
  for `Clip`, `<path d='…Z'/>` for `ClipPath`) and emits `<g
  clip-path='url(#clip…)'>` … `</g>`. Unclipped SVG output remains
  byte-identical; clipped SVG output moves `<clipPath>` definitions into
  `<defs>`.
* **PDF (`vector.pdf`)**: emits `q x y w h re W n` for `Clip`, `q` + contour
  path (`m`/`l`/`h`) + `W n` for `ClipPath`, and `Q` for `EndClip`. Because PDF
  `W n` intersects with the current clipping path and `q`/`Q` saves and restores
  graphics state, arbitrary nesting intersects directly.
* **EPS (`vector.eps`)**: emits `gsave x y w h rectclip` for `Clip`, `gsave
  newpath` + contour path + `clip newpath` for `ClipPath`, and `grestore` for
  `EndClip`.
* **Bitmap (`bitmap.rasterize`)**: maintains a clip stack of intersected pixel
  bounding boxes plus an optional per-strip 8-bit coverage mask (`0..=255`).
  Rectangular clips only narrow the bounding box, keeping zero extra overhead
  for unmasked scenes. `ClipPath` rasterizes its contours with the same
  four-subpixel non-zero winding scanline as filled shapes and multiplies its
  coverage with any parent mask; strokes, fills and raster tiles attenuate by
  the active mask and leave pixels outside the intersection untouched.

### SVG importer (`std.plot.export.svg`)

* Parses `<clipPath id='…'>` inside `<defs>` (or at top level) containing
  `<rect>`, `<polygon>`, `<circle>`, `<ellipse>` and `<path>` elements, with
  transforms on `<clipPath>`, its child shapes, and the referencing element.
  `<polygon>` is also accepted as a regular SVG shape.
* Supports `clip-path='url(#…)'` (and `clip-path='none'`) on `<g>`, leaf shapes,
  `<image>`, `<text>`, and chained `<clipPath>` definitions, including nested
  groups and forward references (all `<clipPath>` definitions are collected in
  a first pass). A single axis-aligned positive-scale `<rect>` clip imports back
  as `Clip(Rect)`; rotated rectangles, paths, polygons, circles, ellipses and
  multi-shape `clipPath` definitions import as `ClipPath(contours)`. Multi-shape
  `<clipPath>` children are normalized to positive orientation so opposing
  windings form a union rather than cancelling (compound holes inside
  multi-shape `<clipPath>` return `Err`).
* Rejects missing `clipPath` targets (`Err("unknown clipPath: …")`), direct or
  indirect cycles (`Err("cyclic clipPath reference: …")`, validated via DAG
  memoization with recursion bounded to 32 frames even if unreferenced),
  unsupported `clipPathUnits` values other than `userSpaceOnUse`, `clip-rule`
  other than `nonzero` (including `evenodd`), empty `clipPath` definitions, and
  clip chains deeper than 32.
* Scenes containing nested `Clip` and `ClipPath` marks round-trip cleanly from
  `to_svg()` through `parse_svg()`.

## RGBA raster tiles, CMYK vector output and PDF compression (#713)

### Context

`RasterTile` accepted only opaque `image.Rgb8`, preventing transparent missing
cells (`NaN`) or semi-transparent heatmap overlays. Vector PDF and EPS writers
emitted RGB only, and PDF image/content stream compression needed explicit
verification and clarity around `flate.encode_raw`.

### RGBA transparent `RasterTile`

* `validate_scene` accepts both `image.Rgb8` and `image.Rgba8` (straight alpha)
  in `Bitmap(RasterTile)`. `plot.image_tile` keeps flattening alpha against
  white to `Rgb8` for backward compatibility; `plot.rgba_tile(box, im)` builds
  a validated `Rgba8` tile without flattening.
* **PDF**: splits `Rgba8` into a color stream (`/DeviceRGB` or `/DeviceCMYK`)
  and an 8-bit `/DeviceGray` soft-mask Image XObject referenced via `/SMask <id>
  0 R` on the parent Image XObject (omitting `/Matte` so straight-alpha samples
  composite over arbitrary page backdrops per PDF 1.4 §7.5.4).
* **EPS**: PostScript Level 2 has no native image soft-mask operator, so
  `Rgba8` tiles are composited over opaque white before encoding as 3-channel
  RGB or 4-channel CMYK `colorimage`, matching EPS matting of translucent vector
  paints.
* **Bitmap**: performs Porter-Duff source-over compositing (`out = a * src + (1
  - a) * dst`) for `Rgba8` tiles over whatever shapes or background already
  exist on the canvas, leaving fully transparent pixels (`alpha == 0`) untouched.
* **SVG**: `tile_uri` writes color-type 6 (RGBA8) PNG data URIs without host
  codecs. `std.plot.export.svg` extracts inline `<image href='data:image/png;base64,…'>`
  payloads before XML tag parsing (so tiles larger than `std.xml`'s 256 KiB tag
  cap round-trip up to the 8 MiB SVG limit), checks PNG signature, per-chunk
  CRC-32, unique initial `IHDR`, contiguous `IDAT` and `IEND`, and decodes
  8-bit RGB, RGB+`tRNS` (expanded to `Rgba8`) and RGBA PNGs (filters 0–4)
  directly via `std.compress.unzlib_bytes_limit`.

### CMYK color space for PDF and EPS

| Symbol | Purpose |
| --- | --- |
| `ColorSpace` | `Rgb` (default) or `Cmyk` |
| `ExportOptions` | `dpi: Int = 600`, `color_space: ColorSpace = Rgb`, `fonts: Option[Fonts] = None` |
| `encode_options(page, kind, opts)` | Export with color space and optional loaded fonts |
| `pdf_cmyk(page)` / `eps_cmyk(page)` | Shortcuts for CMYK PDF and EPS with bundled Plate Sans |

* Default `encode`, `encode_with`, `pdf` and `eps` remain RGB and byte-identical
  to prior releases (for SVG, unclipped output remains byte-identical while
  clipped SVG moves `<clipPath>` definitions into `<defs>`). Requesting
  `ColorSpace.Cmyk` for SVG or bitmap formats returns `Err`.
* RGB channels `(r, g, b)` convert to CMYK via `max = max(r, g, b)`, `K = 1 -
  max`, and for `max > 0`: `C = (max - r) / max`, `M = (max - g) / max`, `Y =
  (max - b) / max`; pure black `(0, 0, 0)` maps cleanly to `(0, 0, 0, 1)`.
* **PDF CMYK**: emits `k` / `K` fill and stroke operators (for shapes and text)
  and `/ColorSpace /DeviceCMYK` on Image XObjects (still paired with `/SMask`
  when the source tile is `Rgba8`).
* **EPS CMYK**: emits `setcmykcolor` for shapes and text outlines and 4-channel
  `false 4 colorimage` for raster tiles.

### PDF zlib compression

`std.plot.export.flate.encode_raw(data)` (wrapping `encode(data, 0)`, where `0`
is the PNG scanline stride, not compression level) compresses PDF page content
streams, RGB/CMYK Image XObject streams, and `/SMask` streams with
`std.compress.zlib_bytes` (DEFLATE default compression level 6) and emits
`/Filter /FlateDecode`. Streams larger than 512 KiB are compressed in 16 KiB
blocks joined with byte-aligned sync markers so high-DPI rasters remain
compressed without exceeding the Wasm byte limit.

### Verification (#711 & #713)

`tests/plot-scene/clip_rgba_cmyk.shiki` checks nested `Clip` + `ClipPath`
intersections across SVG, PDF, EPS and Bitmap (including pixel checks outside
and inside the intersection and SVG round-trip), missing and cyclic `clipPath`
rejections, `Rgba8` compositing over colored backdrops, PDF `/SMask`, EPS white
matting, CMYK PDF (`k`/`K`/`/DeviceCMYK`) and EPS (`setcmykcolor`/`4 colorimage`)
with unchanged RGB defaults, and zlib compression shrinkage plus round-trip
inflation for both normal and >512 KiB high-DPI raster PDFs. Both the
interpreter and the native target must emit identical output.

## Bezier curves, stroke styles, linear gradients and hatching patterns (#712)

### Context

`Shape` only represented straight polyline contours with round caps, round
joins, non-zero winding, and solid colors. Scientific figures frequently need
smooth spline and arc paths, crisp `butt`/`square` caps and `miter`/`bevel`
joins, `evenodd` cutout polygons, continuous `<linearGradient>` colorbars and
shading, and `<pattern>` hatching (diagonal, cross-hatch, horizontal/vertical
stripes, dots) for monochrome print and colorblind-safe differentiation.

### Scene IR and validation

All additions are additive and leave `Shape` and every existing `Mark` variant
untouched so existing unstyled SVG, PDF, EPS and raster output remains
byte-identical:

* `PathSeg`: `MoveTo(Point)`, `LineTo(Point)`, `QuadTo(Point, Point)`,
  `CubicTo(Point, Point, Point)` and `Close`.
* `LineCap`: `Butt`, `Round`, `Square`. `LineJoin`: `Miter`, `Round`, `Bevel`.
  `FillRule`: `NonZero`, `EvenOdd`.
* `GradientUnits` (`ObjectBoundingBox`, `UserSpaceOnUse`), `GradientStop {
  offset, color }` and `LinearGradient { x1, y1, x2, y2, units, stops,
  transform }`.
* `HatchKind` (`Diagonal`, `BackDiagonal`, `Cross`, `Horizontal`, `Vertical`,
  `Dots`), `HatchPattern { kind, spacing, stroke_width, ink, background }`,
  `PatternShape`, `TilePattern { width, height, shapes, transform, opacity }`
  and `PatternFill` (`Hatch`, `Tiled`). Because `PatternShape` allows only solid
  fills and strokes, pattern graphs are acyclic by construction.
* `FillPaint` (`Solid`, `Linear`, `Pattern`), `PathShape` (with optional fill,
  fill rule, optional stroke, width, dash, cap, join and miter limit) and
  `Mark.DrawPath(PathShape)`.
* Shared helpers in `std.plot`: `Matrix.mul`, `Matrix.invert`, `hatch_to_tile`,
  `flatten_segments` (bounded De Casteljau), `path_bounds` (numerically stable
  analytical quadratic and cubic extrema with relative degeneracy checks and
  Citardauq's formula), `eval_gradient` (SVG/CSS pad-extension: `stops[0]` for
  `t < 0`, `stops[last]` for `t > 1`, and last stop with `offset <= t` inside
  `[0, 1]`) and `gradient_matrix`.

`validate_scene` checks every `DrawPath`: non-empty path (at most 262,144
segments) starting with `MoveTo`, no `Close` without an active subpath, all
coordinates finite within `±1e7`, valid stroke width/dashes/`miter_limit >= 1`,
2 to 256 monotonic gradient stops in `[0, 1]` with finite coordinates and
non-singular transforms, and pattern tile dimensions in `[0.001, 1e7]` (so
serialized SVG/PDF/EPS dimensions and steps stay strictly positive) with
`opacity` in `[0, 1]` and 1 to 256 valid shapes.

### Export backends

* **SVG (`to_svg` / `scene_svg`)**: emits `<path d='…'>` with `C`/`Q`,
  `fill-rule='evenodd'`, `stroke-linecap`, `stroke-linejoin` and
  `stroke-miterlimit`, placing `<linearGradient>` and `<pattern
  patternUnits='userSpaceOnUse'>` definitions into top-level `<defs>` and
  referencing them via `fill='url(#…)'` (with `fill-opacity` when
  `TilePattern.opacity < 1`).
* **PDF (`vector.pdf` / `vector.pdf_cmyk`)**: emits native cubic Bezier `c`
  operators (elevating `QuadTo` to exact cubic), `0/1/2 J`, `0/1/2 j`, `M`,
  and `f`/`f*`/`B`/`B*`/`S` inside isolated `q … Q` states. `LinearGradient`
  emits PDF Type 2 Axial Shading (`/ShadingType 2`) with Type 2 or stitched
  Type 3 interpolation functions (normalized on 10⁻⁶ ticks matching 6-decimal
  `/Bounds` so bounds are strictly increasing, with explicit clipped half-planes
  and `/Extend` flags adjusted when duplicate `0` or `1` stops differ from the
  interior endpoint) in `/DeviceRGB` or `/DeviceCMYK`, clipped to the path
  (`W n` / `W* n`) with `/SMask` luminosity groups when stop opacity varies.
  `PatternFill` emits real PDF Tiling Patterns (`/Type /Pattern`,
  `/PatternType 1`, `/PaintType 1`, `/TilingType 1`) in RGB or CMYK, mapped to
  default page space via `/Matrix`, applying `TilePattern.opacity` once via
  `/ExtGState` on the fill. Page `/Resources` adds `/Shading` and `/Pattern`
  entries only when used.
* **EPS (`vector.eps` / `vector.eps_cmyk`)**: emits native `curveto`,
  `0/1/2 setlinecap`, `0/1/2 setlinejoin`, `setmiterlimit`, wrapped dash arrays
  (keeping lines ≤ 255 bytes), and `eofill` vs `fill`. `LinearGradient` clips
  to the path (`clip` / `eoclip`) and paints 128 aligned axial bands clipped to
  the visible page and active clip box in RGB or CMYK; `PatternFill` clips to
  the path and tiles the vector pattern cell across the visible page/clip
  intersection using a Level 2 PostScript `for` loop with per-tile `rectclip`.
* **Bitmap (`bitmap.rasterize`)**: flattens curves via bounded De Casteljau
  subdivision (up to depth 10), supports `EvenOdd` and `NonZero` 4-subpixel
  scanline fills, expands styled strokes (preserving closed joins across
  uninterrupted or seam-wrapping dashes and outward semicircles on 180°
  reversals) into positively oriented quads, `Butt`/`Round`/`Square` caps and
  `Miter` (with miter-limit bevel fallback), `Round` and `Bevel` joins,
  interpolates multi-stop `LinearGradient`s per pixel with alpha compositing
  and clip-mask attenuation, and caches deduplicated `PatternFill` tiles
  (bounded to 4M `Int` entries across the page, falling back to on-demand
  rasterization above the cap) into an oversampled RGBA tile buffer sampled with
  2×2 supersampling, modulo wrapping, and a single `TilePattern.opacity` pass.

### SVG importer (`std.plot.export.svg`)

* Parses full SVG path grammar (`M`/`m`, `L`/`l`, `H`/`h`, `V`/`v`, `C`/`c`,
  `S`/`s`, `Q`/`q`, `T`/`t`, `A`/`a` including packed flags and zero-radius
  line fallback, `Z`/`z`), converting general rotated elliptical `A`/`a` arcs
  to cubic Beziers via W3C SVG 1.1 Appendix F.6 endpoint-to-center
  parameterization and preserving open paths ending at their start point
  without synthesizing `Close`.
* Reads `stroke-linecap`, `stroke-linejoin`, `stroke-miterlimit` and
  `fill-rule`, keeping plain polyline shapes on `Draw(Shape)` for backward
  compatibility and emitting `DrawPath(PathShape)` when curves, `evenodd`,
  non-round stroke styles, open loops, linear gradients or patterns are used.
* Collects `<linearGradient>` (supporting forward references, `gradientUnits`,
  percentage/decimal offsets, `stop-opacity`, `gradientTransform`) and
  `<pattern>` (requiring explicit `patternUnits='userSpaceOnUse'`, rejecting
  `patternContentUnits` other than `userSpaceOnUse`, supporting forward
  references, `patternTransform`, nested `<g>` up to depth 16,
  lines/rects/circles/ellipses/polygons/paths, charging all pattern geometry
  against the document-wide `max_points` budget, and rejecting empty,
  sub-0.001, unknown or cyclic `url(#…)` references) in the first pass
  alongside `<clipPath>`.
* Applies `scale(...)` and `matrix(...)` transforms cleanly across curved
  paths, `gradientTransform`, `patternTransform` and nested groups (uniform
  scaling remains required for strokes).

### Verification (#712)

`tests/plot-scene/bezier_patterns_gradients.shiki` verifies validation errors,
cubic/quadratic curves, general elliptical arcs, caps, joins (including miter
limit fallback), `EvenOdd` vs `NonZero` winding, multi-stop RGB and CMYK
`LinearGradient`s (with varying stop alpha and forward SVG references), all six
`HatchKind`s plus custom `TilePattern`s across SVG, PDF, EPS and Bitmap, full
`scale`/`matrix` transform coverage, and exact SVG round-trips. Both the
interpreter and native target must produce identical output.
