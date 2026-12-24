---
title: Plot measured data
description: Draw lines, scatter plots and histograms with units, handle missing and out-of-range points, and write fractions and accents in labels.
---

`std.plot` draws the same series for the screen and for print. The last function you call picks the output.

| Function | Returns | Use it to |
| --- | --- | --- |
| `plot.show(title, panels)` | JSON for the interactive viewer | Explore data in the Playground or a Notebook |
| `plot.svg(title, panels)` | An SVG string for the screen | Save the same figure to a file or a web page |
| `plot.publication(title, style, tiles)` | JSON with a fixed size and font | Export with `shiki plot` to SVG, PDF, EPS, PNG or TIFF |
| `plot.scene(title, style, tiles)` | A `Scene` of paths and text | Export inside a program with `std.plot.export` |

Limits are the same everywhere: 12 panels per figure, 128 series per panel, 262,144 points per series, 2,097,152 points per panel in total, and 1 to 1,024 histogram bins. Beyond them, you get an `Err` that names the series.

## Missing and out-of-range points

By default, one NaN or one point outside the axis limits makes the figure an `Err`. Two options change that.

- **gaps** treats NaN as missing. A line breaks there, and a scatter plot skips the point.
- **clip** cuts data at the frame. A line runs up to the frame, and points outside it are not drawn. Bars and histograms stop at the frame.

```shiki
import std.plot as plot

fn panel() -> Result[plot.Panel, String] {
  let nan = 0.0 / 0.0
  let x = plot.Axis { label: "k", low: 0.0, high: 4.0, intervals: 4 }
  let y = plot.Axis { label: "E", low: 0.0, high: 2.0, intervals: 4 }
  let band = plot.line("band 1", ("", [0.0, 1.0, 2.0, 3.0, 5.0]), ("eV", [0.5, 1.0, nan, 1.0, 3.0]))
  plot.panel_with(x, y, [band], plot.PanelOptions { gaps: true, clip: true, .. })
}

fn main() effects { Console } {
  let p = panel().unwrap()
  println((p.x_label(), p.xlim()))
  println((p.y_label(), p.ylim()))
  for s in p.series_list() {
    println((s.label(), s.plot_kind(), s.len()))
    println(s.x_values())
  }
}
```

```text title="Output"
("k", (0, 4))
("E (eV)", (0, 2))
("band 1", "line", 5)
[0, 1, 2, 3, 5]
```

`plot.PanelOptions` also has `log_x` and `log_y`. To choose per series, call `series.with_gaps()` or `series.with_clip()`. The results of `plot.trace` and `plot.axes` have the same methods. Infinity is always an `Err`, also next to a NaN. With `clip` on a log axis, values of 0 or less count as missing. `plot.publication` accepts error bars and bands, but not together with gaps or clipping. For that combination, use `plot.scene`.

## Read a figure back

Methods return what a figure holds, so you do not need to decode the JSON of `plot.show`. `x_data()` and `y_data()` return the unit with the values, ready for `plot.line`. The values are the ones you passed in, including missing and out-of-range points.

| Type | Methods |
| --- | --- |
| `Series` | `label`, `plot_kind`, `x_values`, `y_values`, `x_data`, `y_data`, `bin_edges`, `len`, `has_gaps`, `has_clip` |
| `Panel` | `x_axis`, `y_axis`, `x_label`, `y_label`, `xlim`, `ylim`, `is_log_x`, `is_log_y`, `series_list` |
| `Axes` | `x_label`, `y_label`, `xlim`, `ylim`, `series_list` |
| `Trace` | `series`, `label`, `bounds_kind`, `lower_bounds`, `upper_bounds`, `is_secondary`, `stroke_options` |

## Math in labels

Axis labels, series names and titles accept fractions, lines above, accents and nested scripts. In a Shiki string, write `\` as `\\`.

```shiki
import std.plot as plot

fn figure() -> Result[String, String] {
  let x = plot.Axis { label: "k along [\\bar{1}10]", low: 0.0, high: 1.0, intervals: 2 }
  let y = plot.Axis { label: "\\frac{\\Delta E}{k_{B}T}", low: 0.0, high: 1.0, intervals: 2 }
  let band = plot.line("\\varepsilon_{n_{1}}", ("", [0.0, 1.0]), ("", [0.2, 0.8]))
  let page = plot.scene("", plot.nature_single(), [plot.tile(plot.axes(x, y, [plot.trace(band)]))])?
  page.to_svg()
}

fn main() effects { Console } {
  println(figure().unwrap().contains("ε"))
}
```

```text title="Output"
true
```

| Input | Result |
| --- | --- |
| `_{…}`, `^{…}`, `*{…}` | Subscript, superscript, italic. They can nest |
| `A_{i}^{j}` | Both scripts. They stack if the label has a macro or a nested script |
| `\frac{a}{b}` | Fraction |
| `\bar{1}`, `\overline{hkl}` | Line above, for Miller indices |
| `\hat`, `\dot`, `\ddot`, `\vec`, `\tilde` | Accent over the braces that follow |
| `\alpha`, `\Delta`, `\varepsilon` and others | Greek letters |
| `\times`, `\pm`, `\le`, `\approx`, `\to`, `\AA`, `\deg` and others | Symbols and units |

A label is read as math only if it contains a known macro or a nested script. Labels such as `Li^{+}` look the same as before. `plot.scene` and `plot.svg` draw stacked fractions and accents. `plot.show` writes one line, such as `a/b`, and `plot.publication` keeps one level of scripts.

For a `Scene` you build yourself, `plot.math_marks` returns the marks of a label and `plot.mathtext` returns an array of `Span`. A mistake in the label returns an `Err` that names the cause. [ADR 0388](https://github.com/ks250206/shiki-lang/blob/main/specification/0388-plot-accessors-limits-mathtext-preview.md) lists every macro.
