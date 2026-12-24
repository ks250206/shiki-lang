# ADR 0388 Plot accessors, limits, gaps, clipping, MathText and preview

- **Status** Accepted. The local preview is an accepted design, not implemented.
- **Issues** [#714](https://github.com/ks250206/shiki-lang/issues/714), [#715](https://github.com/ks250206/shiki-lang/issues/715) (parent #709)
- **Builds on** [ADR 0029](0029-plot.md), [ADR 0346](0346-std-plot-scene-ir-and-export.md)

## Context

`shiki-ext/plot` decoded `Json.decode(std.plot.show(...))` only to read data
back from a `Panel`. The fixed limits (32 bins, 12 series, 65,536 points)
were too small for band structures, phonon dispersions and EBSD scatter
plots. A single NaN or a zoomed axis rejected the whole figure. Labels knew
one level of `_{}`, `^{}` and `*{}`, which cannot express `\bar{1}`, a
fraction or an accent. There was no local window for exploring a figure.

```shiki
import std.plot as p

fn figure() -> Result[String, String] {
  let x = p.Axis { label: "k along [\\bar{1}10]", low: 0.0, high: 2.0, intervals: 4 }
  let y = p.Axis { label: "\\frac{\\Delta E}{k_{B}T}", low: 0.0, high: 1.0, intervals: 4 }
  let band = p.line("\\varepsilon_{n_{1}}", ("", [0.0, 1.0, 0.0 / 0.0, 1.5, 3.0]), ("", [0.2, 1.4, 0.5, 0.5, 0.9]))
  let page = p.scene("", p.nature_single(), [p.tile(p.axes(x, y, [p.trace(band)]).with_gaps().with_clip())])?
  page.to_svg()
}
```

## Read accessors

Fields that carry a checked invariant stay private. Methods read them.

| Type | Methods |
| --- | --- |
| `Series` | `label`, `plot_kind`, `x_values`, `y_values`, `x_data`, `y_data`, `bin_edges`, `len`, `has_gaps`, `has_clip` |
| `Panel` | `x_axis`, `y_axis`, `x_label`, `y_label`, `xlim`, `ylim`, `is_log_x`, `is_log_y`, `series_list` |
| `Axes` | public fields, plus `x_label`, `y_label`, `xlim`, `ylim`, `series_list` |
| `Trace` | `series`, `label`, `bounds_kind`, `lower_bounds`, `upper_bounds`, `is_secondary`, `stroke_options` |

`x_data` and `y_data` return the `(unit, values)` pair that `line`, `scatter`
and `bar` accept. Limits are returned in drawing order, so `low > high` marks
a reversed axis. A `Panel` label already includes its unit. The title belongs
to the figure call, not to a `Panel`, so there is no title accessor there;
`Scene.title` is public. Accessors return the samples as given, including NaN
and points outside the limits.

A method cannot share a field's name in Shiki (`SHK-T007`). The alternatives
were public fields, which would let callers change a checked panel, and
renaming the private fields behind serialization attributes. Distinct method
names need neither.

## Limits

| Quantity | Before | Now |
| --- | --- | --- |
| Histogram bins | 32 | 1,024 |
| Histogram samples, points per series | 65,536 | 262,144 |
| Series per panel | 12 | 128 |
| Points per panel, all series together | 786,432 (12 × 65,536) | 2,097,152 |
| Panels per figure | 12 | 12 |
| `parse_svg` input | 8 MiB | 32 MiB |
| `parse_svg` marks | 65,536 | 262,144 |
| `parse_svg` path points | 1,048,576 | 4,194,304 |

These are hard upper bounds. Beyond them every entry point returns `Err`.
Samples are counted as given, before gaps and clipping drop any, and an inset
counts toward the panel it lies in. `Plot.paper` sees only what is left after
that step, so it repeats the bounds on the data it receives.
They are not options, because an option could only lower a bound that costs
nothing until it is reached. The total per panel is new. Without it, 128 full
series would hold 33 million points. A `Scene` draws a circle marker with 24
sides, and with 8 sides in a series above 65,536 points, where the difference
is not visible and the page would otherwise need 6.5 million vertices.

`plot.svg` cycles its twelve colors after the twelfth series and adds a
legend row for every three series. The browser viewer and `Plot.paper` apply
the same series, bin and point limits. The 2 MiB text limit of the viewer and
the 32 MiB limit of `publication` JSON stay, and large figures reach those
first. `scene` has no JSON step.

The 32 MiB of `parse_svg` are for the document. It reads each tag, and each
`<text>` element with its content, through `std.xml`, which accepts 256 KiB at
a time. A single path with longer data still returns `Err`, so an exporter has
to split it.

Bars of grouped series share a slot of 16 units. The space between them is one
unit, or half of a bar's share when that is smaller, so the width stays
positive up to 128 series. Figures with up to eight bar series do not change.

## Gaps and clipping

Both rules are off by default, so a strict call still reports the first bad
point. They belong to a series and therefore work the same way in `panel`,
`auto_panel`, `axes`, `svg`, `show`, `scene` and `publication`.

* `with_gaps()` on a `Series`, `Trace` or `Axes`, or `gaps: true` in
  `PanelOptions`, treats a point with NaN in x or y as missing.
* `with_clip()`, or `clip: true`, cuts data at the axis limits.
* `panel_with(x, y, data, PanelOptions { gaps: true, clip: true, .. })` sets
  the rule for every series together with the log flags.

| Drawing | Missing point | Point outside the limits |
| --- | --- | --- |
| Line | Splits the line. A run of one point draws no segment | Each segment is cut at the frame |
| Scatter, line marker | Not drawn | Not drawn |
| Bar | Not drawn | Omitted if x is outside. Its height stops at the limit |
| Histogram | Cannot occur | Bins are cut at the x and y limits |
| Error bar | Not drawn | The visible part is drawn. A cut end has no cap |
| Band | Splits the polygon | The polygon is cut at the frame, on a log axis in log space |

Infinity is an error in both modes, because it usually points to a division
bug rather than to missing data. That includes a point whose other coordinate
is NaN. Without `with_gaps`, NaN is an error even when clipping. With clipping,
a value `<= 0` on a log axis is missing, because it has no position. A band
edge `<= 0` splits the band for the same reason. An error bar with such a lower
end is drawn down to the frame. A point is missing as a whole, so its other
coordinate does not affect automatic limits. They return `Err` when no point
remains. A panel with explicit limits may show nothing at all.

Segments use Liang–Barsky in the unit square of the axes after the log
transform, so a cut is exact on the drawn straight line and works for reversed
axes. A new crossing is mapped back to a data value and snapped to the limit.
Bands use Sutherland–Hodgman against the same square. One function, `resolve`,
applies the rules and returns finite data inside the limits. The renderers
then keep their strict checks.

When a clipped axis excludes zero, a bar starts at the nearest limit. Bars on
log axes stay an error. `with_gaps` alone does not relax any rule about the
frame. Bars still need an axis with zero, and histogram bins must lie inside
the limits.

`show` JSON of such a series adds `paths`, the visible polylines as
`[x values, y values]`, `values`, the original heights of bars, which the
viewer shows in its readout, and `clip`, since `paths` also occurs with gaps
alone. JSON of a strict figure does not change.
`publication` supports lines, scatter, bars and histograms with these rules.
It returns `Err` for error bars and bands, which `scene` draws.

## MathText

`mathtext(value, size, bold, ink)` returns `Result[Array[Span], String]`.
`math_marks` takes the arguments of `text` and returns marks for a `Scene`.
Axis labels, series names, panel labels and titles use MathText by themselves.

| Input | Meaning |
| --- | --- |
| `_{…}`, `^{…}`, `*{…}` | Subscript, superscript, italic. They nest |
| `A_{i}^{j}` | Both scripts start at the same x |
| `\frac{a}{b}` | Fraction |
| `\bar{1}`, `\overline{hkl}` | Line above, for Miller indices |
| `\hat`, `\dot`, `\ddot`, `\vec`, `\tilde` | Accents over `{…}` |
| `\mathrm{…}`, `\mathbf{…}`, `\mathit{…}` | Upright, bold, italic |
| `\alpha` … `\omega`, `\Gamma` … `\Omega`, `\varepsilon`, `\vartheta`, `\varphi`, … | Greek letters |
| `\pm \mp \times \div \cdot \infty \partial \nabla \sum \int` | Operators |
| `\approx \sim \equiv \propto \le \ge \ne \ll \gg \to \leftarrow` | Relations, arrows |
| `\AA`, `\deg`, `\circ`, `\hbar`, `\ell`, `\prime` | Units and constants |
| `\sin \cos \tan \ln \log \exp` | Upright names |
| `\,` and `\{ \} \_ \^ \* \\ \$ \% \# \&` | Thin space and literal characters |

Differences from TeX follow from labels being text with some mathematics.
Letters are upright. Spaces are kept, so `2\theta (\deg)` reads as written and
`\Delta{}E` closes the gap. Arguments and scripts always need braces, so `a_b`
stays literal. `{…}` groups without being shown.

Unknown macros, missing arguments, unbalanced braces, a trailing backslash,
more than 16 nested groups and more than 1,024 characters return `Err` with
the position where one applies.

### Compatibility

A label is MathText only if it contains a known macro, or a script inside a
script that parses. Every other label takes the old path and gives the same
bytes as before, including `SO_{4}^{2-}` with its scripts side by side. Any
macro switches a label over, so `\mathrm{SO}_{4}^{2-}` stacks them.

### Layout

A script is 0.72 of its parent, raised by 0.36 or lowered by 0.22 of the
parent size, and never smaller than half the label size. The first level
equals the old markup. A label without a fraction, accent or stacked script
stays one `Label`, and the renderer advances the text itself.

The other constructs need widths. The layout holds the ASCII advances shared
by Arial, Helvetica, Liberation Sans and Plate Sans, and class widths for
other characters. It emits several `Label` marks and draws bars, fraction
rules and accents as `Draw` paths. No encoder changes, accents do not depend
on the font, and a WasmGC or SVG-only program does not link the font tables.
A figure set in a font with other metrics can show small offsets at these
constructs.

`mathtext` cannot place anything, since a `Span` has only a size and a rise.
It writes a fraction as raised numerator, `/`, lowered denominator, and
accents as combining characters. A line marks each base character and an accent
the middle one. Combining characters are never marked themselves, so nested
accents grow by one character per level. The result is limited to 4,096
characters, checked before the text is built. Adding an offset field to `Span` was
rejected, because it would break every struct literal of `Span` outside
`std.plot`.

`\nabla`, `\vartheta` and some capitals are missing from Plate Sans. SVG shows
them with the viewer's font. The binary encoders return their existing
`glyph not in Plate Sans` error until the font covers them (#710) or
`with_fonts` supplies one.

`show` receives a plain Unicode form of MathText. `publication` receives one
level of `_{}` and `^{}`, which is what `Plot.paper` can draw.

## Local interactive preview

This section decides the design. Nothing here is implemented yet.

### Command

```text
shiki plot preview FILE.shiki|FIGURE.json|- [--policy FILE] [--port N] [--no-open] [--watch]
```

The command runs the program as `shiki plot` does, reads one figure from its
output, serves it on the loopback interface, prints the URL as its first
output line and opens the default browser. It ends on Ctrl+C, or 30 s after
the last page has closed. `std.plot.show` stays a pure function that returns
JSON. A program cannot open a window, which would need a new effect and would
block tests and batch jobs.

What the page can do depends on what the figure still contains.

| Input | Contains | Preview |
| --- | --- | --- |
| `show` JSON | Samples, limits and scales | Interactive: zoom, pan, readout, legend, export of the current view |
| `publication` JSON | Finished paths and text, no samples | Static: the page at print size, magnified as an image, and export of the same page |
| `Scene` | Finished marks, no samples | Static, after the work below |

Everything under *Viewer* that needs data values applies to `show` JSON only.
For the other two, the page disables the readout, the legend and changes of
the limits, and says why. A series with clipping also carries only its visible
part in `show` JSON, so its view cannot move beyond the limits of the program.

A `Scene` has no JSON form, and its SVG cannot be read back today.
`Scene.to_svg` writes text with `matrix(...)` transforms and clips the data
with `<clipPath>`, and `parse_svg` rejects both. Preview of a scene therefore
waits for one of two extensions:

* the importer accepts `matrix(...)` (#710) and `clipPath` with `clip-path`
  (#711). The server then validates the SVG with `parse_svg` and rebuilds it.
* `Scene` gets a serialized form that the server decodes and checks with
  `validate_scene`.

In both cases the server never serves markup it did not write.

### Options considered

| Option | Cost | Result |
| --- | --- | --- |
| Loopback server and default browser | No new crate. Reuses the HTTP, token and CSP code of `notebook serve` and the `plot.mjs` renderer | **Chosen** |
| Static HTML in a temporary file | No server | Rejected. A `file:` page cannot reload or call the exporter, and files remain on disk. `shiki notebook --html` covers the case |
| WebView window (`wry`, `tao`) | GTK/WebKit packages on Linux, a WebView2 runtime on Windows, an event loop on the main thread | Rejected for the CLI. A separate tool can show the same URL |
| Native window (`winit` and `wgpu`, or `egui`) | About 100 or more crates, a second text and plot renderer, no use over SSH | Rejected |
| Terminal graphics (Sixel, Kitty) | Few terminals, no pointer readout | Rejected |

A browser also works over an SSH port forward and has accessibility and text
selection. The price is a tab instead of a window and the need for a browser.
With `--no-open`, or when no browser starts, the printed URL is enough.

### Viewer

This list is for `show` JSON.

* **Zoom** by wheel around the cursor and by dragging a rectangle. Shift-drag,
  arrow keys and `+`/`-` do the same without a wheel. `Home` resets. Limits
  change per axis, unlike the shared scale in today's `plot.mjs`.
* **Pan** by dragging with Space held, clamped to twice the data range.
* **Ticks** are recomputed for the visible limits with the 1, 2, 2.5, 5, 10
  rule of `compute_nice_ticks`.
* **Readout** shows the cursor in data units on every axis, inverting the log
  scale, and the nearest sample within 12 px with its series and index. Values
  come from the samples, not from pixels. A two-cursor mode shows Δx and Δy.
* **Legend** toggles series, as today.
* Above 20,000 visible points the viewer draws on a canvas and reduces lines
  to the minimum and maximum per pixel column. The readout and the export use
  all samples. This needs the JSON limit of 2 MiB in `readPlot` raised to
  32 MiB for this command only.

The view state is kept in the page. Zooming applies the clip rules of this
ADR, so the page and `with_clip()` show the same figure at the same limits.

### Export

The page posts the format (`svg`, `pdf`, `png`) to `POST /api/export`, and for
`show` JSON also the limits and the hidden series. The server applies them to
the figure it already holds and returns the bytes from `std.plot.export`, so a
saved file equals `shiki run` output for those limits. A `publication` figure
goes through the exporter of `shiki plot` unchanged. The browser saves the file
through its normal download. The server has no output path and never writes
one. A **Copy limits** button copies `low`/`high` as Shiki source for the
program.

### Security

The rules are those of `notebook serve` ([ADR 0101](0101-interactive-notebook.md)).

* It binds `127.0.0.1` only. There is no option for another address.
* The URL carries a 256-bit random token, compared in constant time. API calls
  send it in the `X-Shiki-Token` header. The page removes it from the address
  bar, and `Referrer-Policy: no-referrer` applies.
* `Host` must be `127.0.0.1` or `localhost` with the bound port, and `Origin`
  must match on `POST`. This stops DNS rebinding and cross-site requests.
* `Content-Security-Policy: default-src 'none'` with one script nonce,
  `connect-src 'self'` and `img-src data: blob:`. No remote resource loads.
* The figure is parsed with `readPlot`, which accepts numbers and text only.
  Labels are inserted as text nodes.
* The figure program runs under `--policy`, and with the deny-all default
  without it. The preview itself adds no permission to the program, and the
  page cannot run code or read files.
* Request bodies are limited to 64 KiB, headers to 16 KiB, connections to 32
  and one request to 10 s.

### Watching

`--watch` checks the entry file and its local modules every 300 ms by content
hash and runs the program again after a change. The page polls a revision
number and keeps its limits if the axis labels are unchanged. If a run fails,
the last good figure stays and the diagnostic appears above it. Without a file
system watcher crate this costs a few file reads per second.

### Order of work

1. Move token, header and response code out of `notebook/serve.rs` into a
   shared module, without a behavior change.
2. `shiki plot preview` with the current viewer, export through
   `std.plot.export`, and `--no-open`.
3. Per-axis zoom, cursor readout and the canvas path in `plot.mjs`, which the
   Playground and Notebook then also get.
4. `--watch`.
5. Preview of a `Scene`, once #710 and #711 or a serialized form allow it.

Each step is useful alone. The tests are the request checks of
`notebook serve`, a browser test that compares the readout with known samples,
and a comparison of an exported file with `shiki run` output.

## Verification

`cargo test -p shiki-cli --test selfhost_plot_core` runs
[`plot_series.shiki`](../crates/shiki-cli/tests/fixtures/plot_series.shiki) and
[`plot_mathtext.shiki`](../crates/shiki-cli/tests/fixtures/plot_mathtext.shiki)
in the interpreter and with `--target native --pipeline core`, and requires
equal output, including the SVG text and every error. `--test plot` reads an
SVG of 67,200 marks and 1,680,000 points. Native Core has no lowering
for `Json.encode` and `Plot.paper`, so `show` and `publication` already needed
the older native path, and the test checks them in the interpreter.

The Core pipeline of the interpreter does run `show`, but its `Json.encode`
takes plain records only. `Option` fields fail there and `@serde` rules do not
apply. `std.plot` therefore keeps what gaps and clipping leave in an internal
type and encodes separate plain records. The viewer test runs `show` with
`--pipeline core` and draws its output with `plot.mjs`. A third
program, [`plot_portable.shiki`](../crates/shiki-cli/tests/fixtures/plot_portable.shiki),
must also agree on JavaScript and WasmGC. WasmGC has no struct update
(`..base`), so `std.plot` spells copies out.
