---
title: Scientific Computing, Physical Units & Autodiff
description: Static dimensional analysis with Quantity, reverse-mode automatic differentiation, dense/sparse linear algebra, statistics, spectroscopy, crystallography, and publication plots.
---

## Static Physical Units (`Quantity`)

<!-- shiki-guide science: Check physical dimensions at compile time with Quantity -->

Units are verified at compile time with zero runtime overhead on the native direct path:

```shiki
import std.constants

fn thermal_energy(temp: Quantity[F64, Kelvin]) -> Quantity[F64, Joule] {
  constants.k_B() * temp
}

fn main() effects { Console } {
  let v = Quantity[F64, Volt](5.0)
  let i = Quantity[F64, Ampere](2.0)
  let p: Quantity[F64, Watt] = v * i
  let e = thermal_energy(Quantity[F64, Kelvin](300.0))
  println(p)
  println(e.value() > 4.0e-21)
}
```

```text title="Output"
10 Watt
true
```

### Declaring a unit in Stage 2

A unit declaration gives a name to a linear conversion. For example, put the following in `measures.shiki`.

```text
module measures
pub unit km = 1000 * Meter
pub unit ms = Milli[Second]
pub unit kWh = Kilo[Watt] * Hour
```

Import a module under a short name or select individual units. The declaration name supplies the symbol for `format_unit`.

```text
import measures as u
import measures.{ms}
unit route = u.km

fn main() effects { Console } {
  let d = Quantity[F64, route](2.5)
  println(d)
  println(d.format_unit(u.km, 3))
  println(d / Quantity[F64, ms](500.0))
}
```

The three lines are `2500 Meter`, `2.50 km` and `5000 MeterPerSecond`. Construction multiplies by the scale once. An annotation checks the dimension. Use `d.value()` for the SI magnitude and `d.to(u.km)` for the number of kilometres. Both return an `F64`.

Use a finite, positive literal for the optional multiplier. Built-ins such as `eV`, `Angstrom` and `bar` are already available. Duplicate names, cycles, custom offsets and aliases of Celsius or Fahrenheit are errors. Use `DeltaKelvin` for temperature differences. Unknown dimensions fail at compile time (`SHK-T010`), even before raising them to power zero. Use `One` for a dimensionless quantity. A Stage 0-only CLI reports `SHK-B002` for declarations, including imported ones.

### User-defined base dimensions (sparse dimension table)

In Stage 2, dimensions are stored as a canonical sorted sparse table of `(qualified dimension ID, non-zero i16 exponent)` terms alongside the temperature scale attribute. You can declare domain-specific base dimensions such as currency, pixels, or angles, define units over them, and compose them freely with SI dimensions:

```text
module finance
pub dimension Currency
pub unit USD: Currency
pub unit Cent: Currency = 0.01 * USD
```

```text
import finance as fin
import finance.{USD}
dimension Pixel
unit px: Pixel
unit rem: Pixel = 16 * px
unit rate = USD / Hour

fn main() effects { Console } {
  let a: Quantity[F64, fin.Currency] = Quantity[F64, USD](12.0)
  let b = Quantity[F64, fin.USD](3.0)
  let total = a + b
  println(total)
  println(total.format_unit(fin.Cent, 4))
  println(Quantity[F64, rem](2.0).to(px))
  println((Quantity[F64, rate](3600.0) * Quantity[F64, Hour](1.0)).to(USD))
}
```

User-defined base dimensions are strictly nominal by declaring module: two different modules that each declare `pub dimension Token` have distinct fully-qualified dimension IDs (`a::Token` vs `b::Token`) and never unify, preventing accidental mixing of domain values. Importing the same dimension under different aliases (`fin.USD` and `USD`) unifies cleanly. Visibility follows normal `pub`, `pub(pkg)`, and private rules, and interface hashing invalidates incremental caches whenever an exported dimension or unit scale changes.

### Single-precision quantities (`Quantity[F32, U]`)

`Quantity[T, U]` accepts the closed scalar set `{F32, F64}` (other scalar types such as `Int` or `String`, as well as mixing `Quantity[F32, U]` with `Quantity[F64, U]`, are rejected at compile time).

```text
fn main() effects { Console } {
  let d = Quantity[F32, Meter](1250.0f32)
  let t = Quantity[F32, Second](25.0f32)
  let v = d / t
  println(v)
  println(d.to(Kilo[Meter]))
  println(d.format_unit(Kilo[Meter], 3))
}
```

To guarantee bit-exact and formatting-exact parity across Core VM, Native Core, WasmGC, and JS Core, `Quantity[F32, U]` defines explicit IEEE 754 binary32 (`round_f32`) rounding points:

- **Construction** `Quantity[F32, U](x)` (`x: F32`): stores `x` directly when `scale == 1.0` and `offset == 0.0`; otherwise widens `x` to `F64`, computes `x_f64 * scale_f64 + offset_f64`, and applies `round_f32` once.
- **Arithmetic** (`+`, `-`, `*`, `/`, scalar scaling, `abs`, `sqrt`, `min`, `max`, `pow`/`powi`): evaluates in `F64` from the exact widened `F32` operand(s) and applies `round_f32` once; unary `-` flips the sign bit without rounding; comparisons (`==`, `<`, etc.) compare the stored `F32` values directly.
- **Extraction & conversion**: `.value()` returns the stored `F32` directly; `.to(U)` and `.in_<prefix>()` widen to `F64`, compute `(x_f64 - offset_f64) / scale_f64`, and apply `round_f32` once to return `F32`; `.format_unit(U, digits)` formats that rounded `F32` value.
- **Display & JSON/CSV**: uses the shortest binary32 decimal representation (with scientific notation below `1e-6` or at/above `1e9` for `Display`), and static JSON/CSV codecs (available on `native`, `wasi`, and `wasm-gc`) apply `round_f32` with finiteness checking on decode (and use canonical display labels for user-defined dimensions). Existing `Quantity[F64, U]` behavior in Edition 2026 is unchanged.

In the Native Core experiment, 100,000 loop iterations used 400,000 temporary boxes with escape analysis disabled and zero with it enabled. Both runs printed `1250087500`. The compiler keeps the existing representation when a quantity escapes, for example through `Option`, a closure or `dyn Display`.

## Reverse-Mode Automatic Differentiation

Compute exact gradients, value-and-gradient pairs, second derivatives, and Hessian-vector products on `F64`, `Array[F64]`, and `Tensor`:

```shiki
fn loss(x: F64) -> F64 {
  let d = x - 3.0
  d * d + 1.0
}

fn main() -> Result[Unit, String] effects { Console } {
  let (val, g) = 5.0.value_and_grad(loss)?
  println((val, g))
  Ok(())
}
```

```text title="Output"
(5, 4)
```

## Compute in SIMD lanes

`Simd[T, N]` is a value that computes `N` elements (lanes) at once. `T` is one of `F32`, `F64`, `I8` to `I64`, `U8` to `U64`, `Int` or `Bool`, and `N` is a power of two from 1 to 64. `N` can be an integer literal or a `const`. Anything else is `SHK-T002`.

```shiki
fn dot(xs: Array[F64], ys: Array[F64]) -> F64 {
  let mut acc: Simd[F64, 4] = Simd.splat(0.0)
  let mut i = 0
  while i + 4 <= xs.len() {
    let a: Simd[F64, 4] = Simd.load(xs, i)
    let b: Simd[F64, 4] = Simd.load(ys, i)
    acc = a.fma(b, acc)
    i += 4
  }
  let mut total = acc.reduce_add()
  while i < xs.len() {
    total = total + xs[i] * ys[i]
    i += 1
  }
  total
}

fn main() effects { Console } {
  let xs = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
  println(dot(xs, xs))
  let v: Simd[F32, 8] = Simd.splat(1.5f32)
  let w = Simd.splat[F32, 8](0.25f32)
  println(v * w + v)
  let m = v.lanes_gt(w)
  println(m.all())
  println(Simd.select(m, w, v).reduce_add())
  let k: Simd[Int, 4] = Simd.load([1, 2, 3, 4, 5], 1)
  println(k * k)
  println(Simd.store([0, 0, 0, 0, 0, 0], 2, k))
  let r: Result[Simd[I32, 4], String] = Simd.from_array([1, 2, 3])
  println(r)
}
```

```text title="Output"
285
[1.875, 1.875, 1.875, 1.875, 1.875, 1.875, 1.875, 1.875]
true
2
[4, 9, 16, 25]
[0, 0, 2, 3, 4, 5]
Err("Simd.from_array expected 4 lanes, got 3")
```

- Create: `Simd.splat(x)`, `Simd.load(xs, offset)` and `Simd.from_array(xs)` (`Err` when the length differs). Give the type with an annotation or as `Simd.splat[F32, 8](x)`.
- Write back: `v.store(xs, offset)` and `Simd.store(xs, offset, v)` return the updated array. An array that nothing else shares is updated in place. `load` and `store` out of bounds are `SHK-R007`.
- Arithmetic: `+ - * /`, unary `-`, `fma`, `min`, `max`, `abs` and `sqrt` work lane by lane. Integer lanes stop on overflow and division by zero with `SHK-R001` and `SHK-R002`, as scalars do.
- Comparison: `lanes_eq`, `lanes_ne`, `lanes_lt`, `lanes_le`, `lanes_gt` and `lanes_ge` return a `Simd[Bool, N]` mask. Masks have `and`, `or`, `xor`, `not`, `any`, `all` and `Simd.select(mask, a, b)`. `==` tells whether every lane is equal.
- Read: `v[i]`, `len()`, `to_array()` and `replace(i, x)`. `reduce_add`, `reduce_mul`, `reduce_min` and `reduce_max` fold from lane 0 upward.

`fma(b, c)` computes `a * b + c` with two roundings, one for the product and one for the sum. Fused multiply-add (one rounding) is not available on every CPU, so it is not used. Results therefore match bit for bit on every target. `F32` lanes compute in `F64` and round once, as scalar `F32` operations do.

With 2, 4, 8 or 16 lanes, each operation expands to one scalar operation per lane. Native executables then allocate no array for an `F64`, `Int` or `Bool` vector that stays inside a function. Any `F64`, `Int`, `I64` and `Bool` operations that remain run as batch loops in the C runtime, which the C compiler turns into hardware SIMD instructions. `Simd` works on [every target](../../reference/targets/#explicit-simd-simdt-n). Lanes do not mix with scalars (`v * 2.0`). Write `Simd.splat(2.0)`.

## Work with missing values

In [`std.data`](../../reference/std/data/), `Series[T].values` is an `Array[Option[T]]`. Use `None` for a missing value. The interpreter, native and WASI runtimes can store values separately from a validity bitmap and omit the bitmap when all values are present. Missing keys never form groups or match in joins. JavaScript follows the same rules ([ADR 0329](https://github.com/ks250206/shiki-lang/blob/main/specification/0329-packed-nullable-arrays-and-columnar-std-data.md)).

## Minimize an expensive objective

`lbfgsb` in [`std.optimize`](../../reference/std/optimize/) takes pure functions only. When the objective runs a program, calls a service or takes a measurement, use `lbfgsb_with_value_and_grad`. Its callback returns the value and the gradient together and may have any effect. No point is evaluated twice just to get both.

```shiki
import std.optimize as opt

fn energy(x: Array[F64]) -> Result[(F64, Array[F64]), String] effects { Console } {
  println(format("x = {:.4f}", x[0]))
  let d = x[0] - 2.0
  Ok((d * d * d * d + d * d, [4.0 * d * d * d + 2.0 * d]))
}

fn main() -> Result[Unit, String] effects { Console } {
  let opts = opt.LbfgsbOptions.try_from(1e-6, 3, 10)?
  let r = opt.lbfgsb_with_value_and_grad(energy, [0.5], [0.0], [5.0], opts)?
  println((r.converged(), r.stop_reason))
  println(format("x = {:.4f}, value = {:.4f}, {} evaluations", r.x[0], r.value, r.evaluations))
  Ok(())
}
```

```text title="Output"
x = 0.5000
x = 5.0000
x = 4.6250
x = 2.5625
x = 2.3559
x = 2.1608
(false, Some("max_iter reached"))
x = 2.1608, value = 0.0265, 6 evaluations
```

Reaching `max_iter` is not an `Err`. You get the last accepted point, so always check `converged()` and `stop_reason`. Its value is the lowest of all accepted points. A point that was turned down for too small a decrease may have had a lower value. The same holds when the callback returns `Err` or a gradient of the wrong length partway. A failure of the first evaluation is an `Err`. For a point that cannot be computed, return NaN as the value: the solver shortens the step and goes on.

### Evaluate one point at a time and save the run

To `await` an evaluation or to save the run, do the evaluations yourself. Create a state with `lbfgsb_start`, then give the value and gradient at `state.point()` to `lbfgsb_advance`. This example turns the state into JSON and back before every evaluation.

```shiki
import std.optimize as opt

async fn measure(x: Array[F64]) -> Result[(F64, Array[F64]), String] effects { Async, Clock } {
  await Task.sleep(1)
  let a = 1.0 - x[0]
  let b = x[1] - x[0] * x[0]
  Ok((a * a + 100.0 * b * b, [-2.0 * a - 400.0 * x[0] * b, 200.0 * b]))
}

async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let mut state = opt.lbfgsb_start([-1.2, 1.0], [-2.0, -2.0], [2.0, 2.0], opt.default_lbfgsb_options())?
  while true {
    let (value, grad) = await measure(state.point())?
    match opt.lbfgsb_advance(state, value, grad)? {
      opt.LbfgsbStep.Evaluate(_, next) => {
        let saved = Json.encode(next.save())?
        let snap: opt.LbfgsbSnapshot = Json.decode(saved)?
        state = opt.lbfgsb_restore(snap)?
      },
      opt.LbfgsbStep.Converged(r) => {
        println(format("converged at ({:.5f}, {:.5f})", r.x[0], r.x[1]))
        return Ok(())
      },
      opt.LbfgsbStep.Stopped(r, reason) => {
        println((reason, r.x, r.value))
        return Ok(())
      },
    }
  }
  Ok(())
}
```

```text title="Output"
converged at (1.00000, 1.00000)
```

A resumed run gives the same result, bit for bit, as one that never stopped. Write the `Json.encode` text to a file to resume another day. If an evaluation fails, evaluate again with the same `state`. To give up, `state.stop(reason)` returns the last accepted point.

| Function | Most variables | When it does not converge |
| --- | ---: | --- |
| `bfgs` | 128 | `Err` |
| `lbfgsb`, `lbfgsb_with_grad` | 65,536 | `Err` |
| `lbfgsb_with_value_and_grad`, `lbfgsb_advance` | 65,536 | The last point and the reason |
| `minimize_constrained` | 4,096 | `Err` |

The interpreter and native executables evaluate the same points in the same order. [ADR 0374](https://github.com/ks250206/shiki-lang/blob/main/specification/0374-optimize-stateful-step.md) has the rules for evaluation counts and the reasons for the limits.

## Read HDF5 files

[`std.hdf5`](../../reference/std/hdf5/) reads groups, datasets and attributes without Python or libhdf5. `hdf5.inspect_file` lists what a file contains, and `hdf5.read_dataset` reads one dataset by its path. `hdf5.inspect` and `hdf5.decode` take bytes and need no permission.

```shiki
import std.hdf5

async fn read_run(path: String) -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let file = await hdf5.inspect_file(path)?
  for d in file.datasets {
    println(d.path + " " + d.shape.to_string() + " " + d.unsupported)
  }
  let x = await hdf5.read_dataset(path, "/run/positions")?
  println(x.at([0, 0, 2])?)
  if let Some(units) = x.attribute("units") { println(units.text()) }
  Ok(())
}
```

`values` is a row-major `Array[F64]`. For integers, `integers` has the exact values, and text is in `texts`.

- **Read:** integers of 8 to 64 bits, floats of 16, 32 and 64 bits in both byte orders, and UTF-8 text of fixed or variable length. Contiguous, compact and chunked layouts, with the gzip, shuffle and fletcher32 filters. Files from the default settings of h5py and from `libver="latest"` both work.
- **Listed only:** compound types, references, variable-length numbers, compression with lzf, szip, Blosc or Zstandard, virtual datasets and external files. `unsupported` gives the reason, and reading returns it as `Err`. Soft and external links are in `links` and are not followed.
- **Limits:** a file of 16 MiB, and a dataset of 1,048,576 elements and 8 MiB.

Writing is not supported yet. [ADR 0379](https://github.com/ks250206/shiki-lang/blob/main/specification/0379-hdf5-pure-rust-reader.md) has the complete list.

### HDF5, NetCDF or Zarr

| Task | Format | Reason |
| --- | --- | --- |
| Read `.h5` files of instruments and simulation codes | HDF5 | Keeps the hierarchy and attributes. Shiki cannot write it |
| Exchange one file, with named dimensions and CF units | NetCDF classic | Reads and writes, and `units` converts to `Quantity`. No compression |
| Compress, or rewrite a part later | Zarr | One file per chunk, reads and writes |

A NetCDF-4 file is an HDF5 file. Read it with `std.hdf5` instead of `std.netcdf`. Its variables and dimensions are both datasets.

## Eigenvalues of symmetric and Hermitian matrices

| Function | Input | Result | Eigenvalue order |
| --- | --- | --- | --- |
| `linalg.eigh(a)` | real symmetric `Matrix` | `Eigen` with `values`, `vectors` and `iterations` | ascending |
| `linalg.eigvalsh(a)` | real symmetric `Matrix` | `Array[F64]` | ascending |
| `linalg.eigh_complex(a)` | Hermitian `ComplexMatrix` | `HermitianEigen` with `values`, `vectors` and `iterations` | ascending |
| `linalg.eigvalsh_complex(a)` | Hermitian `ComplexMatrix` | `Array[F64]` | ascending |
| `linalg.jacobi_eigen(a, max_iter, tol)` | real symmetric `Matrix` | `Eigen` | **descending** |

Column k of `vectors` is the eigenvector of `values[k]`, and the columns are orthonormal. Their signs and phases are unspecified, as is the basis chosen for a repeated eigenvalue. The order is reversed when you move from `jacobi_eigen`.

`eigvalsh` and `eigvalsh_complex` skip the eigenvectors. Matrices may have up to 65,536 elements (256 × 256). Non-square input, non-finite entries and matrices that are not symmetric or Hermitian return `Err`. Opposite entries may differ by 10⁻¹⁰ of the largest entry in their two rows and columns, in which case their mean is used. See [ADR 0380](https://github.com/ks250206/shiki-lang/blob/main/specification/0380-symmetric-and-hermitian-eigensolvers.md) for the algorithm.

## Measuring text in plots

`measure_text` in [`std.plot.export`](../../reference/std/plot.export/) returns the width of a text and the distances from its baseline to the top (ascent) and bottom (descent), all in points. It uses the same positions as PDF, EPS and raster output, so margins and legends can match the drawn text.

```shiki
import std.plot
import std.plot.export as ex

fn sizes(label: plot.Text) -> Result[Unit, String] effects { Console } {
  let fonts = ex.default_fonts()?
  let size = ex.measure_text(label.spans, fonts)?
  println((size.width, size.ascent, size.descent))
  match ex.label_bounds(label.styled(), fonts)? {
    Some(box) => println((box.x, box.y, box.w, box.h)),
    None => println("blank"),
  }
  Ok(())
}
```

- `width` is the sum of the glyph advances. `ascent` and `descent` come from the font and include raised and lowered spans. They do not depend on the letters. `size.height()` adds the two.
- `label_bounds` returns the area that is actually drawn, in page coordinates, after rotation and `anchor`. Use it to check whether labels overlap. It is `None` for blank text.
- Loading fonts takes much longer than measuring. Reuse the result of `default_fonts()`. `measure_text_default(spans)` is a shortcut for a single measurement.

## Choosing fonts for exported plots

`load_fonts` takes TrueType fonts for three families, sans, serif and mono, and for fallback. Each family can have regular, bold, italic and bold italic faces.

```shiki
import std.plot
import std.plot.export as ex
import std.bytes

fn journal(page: plot.Scene, times: Array[bytes.Bytes], cjk: bytes.Bytes) -> Result[bytes.Bytes, String] {
  let serif = ex.FontFamily { regular: times[0], bold: Some(times[1]), italic: Some(times[2]), bold_italic: Some(times[3]) }
  let fonts = ex.load_fonts(ex.FontSet { serif: Some(serif), fallback: [ex.FontFamily { regular: cjk, .. }], .. })?
  ex.encode_with(page, ex.Pdf, 600, fonts)
}
```

- The name in `font-family` selects the family. `Times` and `STIX` are serif, `Courier` and `monospace` are mono, and `Arial` and unknown names are sans. Without `sans`, Plate Sans is used. Without `serif` or `mono`, that text is set in sans.
- If there is no italic font, the upright face of the same weight is slanted.
- Characters missing from the requested family are looked up in the `fallback` fonts in order, then in sans. If none has the character, the export returns `glyph not in the supplied fonts: …`.
- To mix families in one label, use `plot.Styled(plot.StyledText { … })` and set `font` on each `StyledSpan`. `parse_svg` also reads `font-family`, `font-weight` and `font-style` from a `tspan`, also when nested.
- Fonts must be static `.ttf` files of at most 16 MiB. `.ttc`, CFF `.otf` and variable fonts are not supported. PDF embeds only the fonts a page uses. Supplied fonts are embedded whole, so a CJK font makes the file large. Only the bundled Plate Sans is reduced to the characters used.
- SVG only names the families and uses the viewer's fonts.

## Clipping, RGBA rasters and CMYK output in plots

[`std.plot`](../../reference/std/plot/) and [`std.plot.export`](../../reference/std/plot.export/) support nested and non-rectangular clips, transparent `Rgba8` tiles and CMYK print output.

- **Nested and path clips**: `plot.Clip(rect)` and `plot.ClipPath(contours)` can be nested up to 32 levels deep and close with `plot.EndClip`. All active clips intersect across SVG (`<defs><clipPath>`), PDF (`W n`), EPS (`clip`) and raster output. `parse_svg` imports `<clipPath>` (`rect`, `polygon`, `circle`, `ellipse`, `path` with transforms) and `clip-path="url(#…)"`, rejecting missing or cyclic references.
- **Transparent raster tiles**: `plot.Bitmap(plot.RasterTile { …, image })` and `plot.rgba_tile(box, im)` accept `image.Rgba8` with straight alpha. Bitmap output composites over existing shapes with Porter-Duff source-over, PDF writes a `/SMask` soft-mask XObject, SVG embeds an RGBA PNG data URI (preserved on `parse_svg` round-trip), and EPS mattes against white. `plot.image_tile` keeps matting to opaque `Rgb8` for compatibility.
- **CMYK PDF and EPS**: use `ex.pdf_cmyk(page)`, `ex.eps_cmyk(page)`, or `ex.encode_options(page, ex.Pdf, ex.ExportOptions { color_space: ex.Cmyk, .. })` to emit `/DeviceCMYK` (`k`/`K`) in PDF and `setcmykcolor` / 4-channel `colorimage` in EPS. PDF content, image and `/SMask` streams are compressed with zlib (`/Filter /FlateDecode`).

## Bezier curves, linear gradients and hatching patterns

`plot.DrawPath(plot.PathShape { … })` adds curved paths, stroke styles, linear gradients and repeating hatch/tile patterns across SVG, PDF, EPS and bitmap export while keeping existing `plot.Draw(plot.Shape { … })` output unchanged.

- **Bezier curves, caps, joins and fill rules**: `PathSeg` (`MoveTo`, `LineTo`, `QuadTo`, `CubicTo`, `Close`), `LineCap` (`Butt`, `Round`, `Square`), `LineJoin` (`Miter`, `Round`, `Bevel`, with `miter_limit`) and `FillRule` (`NonZero`, `EvenOdd`) emit native cubic Beziers (`c` / `curveto`), `J`/`j`/`M` and `setlinecap`/`setlinejoin`/`setmiterlimit`, and `f*`/`B*`/`eofill` in PDF and EPS, with bounded De Casteljau flattening and cap/join expansion in bitmap output.
- **Linear gradients**: `FillPaint.Linear(LinearGradient { … })` supports 2 to 256 `GradientStop`s (with alpha), `ObjectBoundingBox` or `UserSpaceOnUse` units, and optional `transform`. PDF emits Type 2 axial shading with Type 3 stitched functions (in `/DeviceRGB` or `/DeviceCMYK`), EPS clips smooth axial bands, bitmap interpolates per pixel, and SVG writes `<defs><linearGradient>`.
- **Hatching and tiled patterns**: `FillPaint.Pattern` offers `HatchPattern` (`Diagonal`, `BackDiagonal`, `Cross`, `Horizontal`, `Vertical`, `Dots` with spacing, stroke width and optional background) for B&W print and colorblind-safe figures, plus general `TilePattern` tiles. PDF emits `/PatternType 1` tiling patterns (RGB and CMYK), EPS tiles vector marks inside `clip`, bitmap rasterizes oversampled tiles, and SVG writes `<defs><pattern>`.
- **SVG import (`parse_svg`)**: parses `C`/`c`/`S`/`s`/`Q`/`q`/`T`/`t` and general elliptical `A`/`a` arcs, `stroke-linecap`/`stroke-linejoin`/`stroke-miterlimit`/`fill-rule`, forward-referenced `<linearGradient>` and `<pattern patternUnits='userSpaceOnUse'>` definitions (with `gradientTransform`, `patternTransform` and nested groups), and full `scale`/`matrix` transforms (uniform scaling remains required for strokes), rejecting invalid stops, cyclic or unknown `url(#…)` references and non-finite coordinates.

## Characters available in exported plots

[`std.plot.export`](../../reference/std/plot.export/) uses Plate Sans for PDF, EPS and raster output unless you supply fonts. It is a subset of Liberation Sans 2.1.5 with these characters in regular and bold.

| Group | Characters |
| --- | --- |
| ASCII | everything from U+0020 to U+007E |
| Uppercase Greek | `Α Β Γ Δ Ε Ζ Η Θ Ι Κ Λ Μ Ν Ξ Ο Π Ρ Σ Τ Υ Φ Χ Ψ Ω` |
| Lowercase Greek | `α β γ δ ε ζ η θ ι κ λ μ ν ξ ο π ρ σ τ υ φ χ ψ ω` |
| Latin | `Å Ï Ö Ü ß à á ä æ è é ö ø ü` |
| Superscripts and subscripts | `⁺ ⁻ ¹ ² ³ ⁴ ⁵ ⁶ ⁷ ⁸ ⁹ ⁿ º ₊ ₋ ₀ ₁ ₂ ₃ ₄ ₅ ₆ ₇ ₈ ₉ ₓ ᵧ` |
| Symbols | `° ± × ÷ · ∙ µ ħ ℓ Ω – — ’ ′ ″ • … † ‡ § ‰ ½ ← → ↑ ↓ ↔ ⇔ ∂ ∇ ∆ ∏ ∑ − √ ∞ ∩ ∫ ≈ ≠ ≡ ≤ ≥ ‖` |

Any other character returns the error `glyph not in Plate Sans: …`. `Å` works as U+00C5 and as U+212B. `Ω` works as the letter U+03A9 and as the ohm sign U+2126. Write negative exponents as `cm⁻¹` or `cm^{−1}`. `∥` (U+2225), `⟨` (U+27E8), `⟩` (U+27E9) and CJK characters are missing. Supply a TrueType font that has them as `fallback`. SVG uses the viewer's fonts and has no such limit.

## Array operators, indexing and helpers

`NDArray` of `std.numpy` and `Matrix` of `std.linalg` support `+`, `-`, `*`, `/` and unary `-`, element by element. The right side may be a number.

```shiki
import std.linalg as la
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let a = np.array([1.0, 2.0, 3.0, 6.0], [2, 2])?
  let y = (a - np.mean(a, Some(0))?) / np.std(a, Some(0))? * 2.0 + 1.0
  println(np.values(y))
  println(y[(1, 0)])
  let m = la.from_rows([[1.0, 2.0], [3.0, 4.0]])?
  println((m * m).to_rows())
  println(m.matmul(m)?.to_rows())
  Ok(())
}
```

```text title="Output"
[-1, -1, 3, 3]
3
[[1, 4], [9, 16]]
[[7, 10], [15, 22]]
```

- Two `NDArray` values broadcast. Two `Matrix` values must have the same shape.
- **An operator stops the program with `SHK-R012` when the shapes do not fit.** To get a `Result`, call `np.add`, `np.subtract`, `np.multiply` or `np.divide`, or the methods `a.add(b)`, `a.sub(b)`, `a.mul(b)` and `a.div(b)`. `Matrix` has methods with the same names.
- `*` multiplies elements. Use `matmul` for the matrix product.
- A number may stand on the left only in `2.0 * a` and `1.0 + a`. Write `1.0 - a` as `-a + 1.0`.
- Read an element of a two-dimensional array with `a[(i, j)]`. The parentheses are required, and `a[i, j]` is a compile error. An index out of bounds, or an `NDArray` of another rank, stops the program. `a.at([i, j])` returns `Err` and `m.get(i, j)` returns `None` instead.
- A `Tensor` cannot be indexed. Convert it first, as in `np.NDArray.from_tensor(t)?[(i, j)]`.

| Function | Result |
| --- | --- |
| `linspace(start, stop, num)` | `num` evenly spaced values with both ends. Zero gives an empty array, one gives `start` |
| `arange(start, stop, step)` | Values from `start` in steps of `step`, never including `stop`. Empty if `step` points the other way, `Err` if it is zero |
| `where_else(condition, x, y)` | `x` where `condition` is not zero, `y` elsewhere. `where` is a keyword, hence the name |
| `concat(arrays, axis)` | Joins along an existing axis. The other dimensions must agree |
| `stack(arrays, axis)` | Joins arrays of one shape along a new axis |
| `cumsum(a, axis)` | Running sums. `None` gives one dimension in row-major order |
| `log(a)` | Natural logarithm: negative infinity for zero, NaN for a negative element |
| `var(a, axis)`, `std(a, axis)` | Variance and standard deviation, divided by the number of elements as NumPy does by default |
| `var_with(a, axis, ddof)`, `std_with(a, axis, ddof)` | Divided by that number minus `ddof`. Use 1 for the sample variance |
| `argmax(a, axis)`, `argmin(a, axis)` | Positions as an `NDArray` of `F64` |
| `argmax_index(a)`, `argmax_indices(a, axis)` | Positions as `Int` and `Array[Int]`. `argmin` has the same forms |

Convert a `Tensor` with `from_tensor` and `to_tensor` for rank 2, and with `from_tensor1`, `to_tensor1`, `from_tensor3` and `to_tensor3` for ranks 1 and 3. `Matrix.from_ndarray(a)?` and `m.to_ndarray()?` convert between the two array types. For a sparse `CSR`, use `sparse.from_dense(rows, cols, m.to_flat())?` and `la.from_flat(rows, cols, s.to_dense()?)?`.

`lu`, `solve`, `det`, `inv` and `cholesky` of `std.linalg` accept up to 1,048,576 elements (1,024 × 1,024). `qr`, the eigenvalue functions and `svd` accept up to 65,536.

## NaN and infinities in `std.numpy`

Operations of `std.numpy` propagate NaN and infinities, as NumPy does. They never return `Err` because of a value. `Err` reports a wrong shape, axis or size.

- Dividing a nonzero element by zero gives an infinity. `0 / 0` and the square root of a negative element give NaN. A result of `exp`, `sum` or `matmul` beyond the range of `F64` is an infinity.
- `sum`, `mean`, `max`, `min`, `var` and `std` give NaN if the run has a NaN. `var` and `std` also give NaN for an infinity. `argmax` and `argmin` give the position of the first NaN.
- Check a result with `np.all_finite(a)` or `a.all_finite()`. It is `true` if every element is finite, also for an empty array.
- `solve` and `least_squares` are the exception. They return `Err` for a NaN or an infinity in the input or in the solution.

## Scientific Standard Library Highlights

- **Linear Algebra & Numerics**: [`std.linalg`](../../reference/std/linalg/), [`std.sparse`](../../reference/std/sparse/), [`std.numeric`](../../reference/std/numeric/), [`std.optimize`](../../reference/std/optimize/), [`std.interp`](../../reference/std/interp/), [`std.pde`](../../reference/std/pde/), [`std.stats`](../../reference/std/stats/), [`std.uncertain`](../../reference/std/uncertain/)
- **Materials, Spectroscopy & Signal**: [`std.crystal`](../../reference/std/crystal/), [`std.eis`](../../reference/std/eis/), [`std.xps`](../../reference/std/xps/), [`std.spectroscopy`](../../reference/std/spectroscopy/), [`std.dsp`](../../reference/std/dsp/), [`std.signal`](../../reference/std/signal/), [`std.battery`](../../reference/std/battery/)
- **Data Formats & Visualization**: [`std.data`](../../reference/std/data/), [`std.parquet`](../../reference/std/parquet/), [`std.netcdf`](../../reference/std/netcdf/), [`std.hdf5`](../../reference/std/hdf5/), [`std.zarr`](../../reference/std/zarr/), [`std.tiff`](../../reference/std/tiff/) (single pages and regions), [`std.image`](../../reference/std/image/) (Gray16 PNG, tiling, WebP and GIF), [`std.numpy`](../../reference/std/numpy/) and [`std.fft`](../../reference/std/fft/) (2D and 3D FFTs of array views), [`std.plot`](../../reference/std/plot/) ([guide](../plot/))
