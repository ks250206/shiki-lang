# ADR 0347 — Materials deprecation and the shiki-ext boundary

Accepted for Phase 11.3, compiler 0.9.0 ([#564](https://github.com/ks250206/shiki-lang/issues/564), [#558](https://github.com/ks250206/shiki-lang/issues/558)).

> **Renamed (2026-12-30).** shiki-ext/matlib became a standalone package and
> is now [zairyo](https://github.com/ks250206/zairyo). In new code, replace
> `matlib` below with `zairyo` and add the package as a Git dependency. The
> rest of this record keeps the names used when it was accepted.

## Decision

Keep reusable algorithms and representations in Shiki. Maintain materials
models, measurement conventions and instrument-specific workflows in
[shiki-ext/matlib](https://github.com/ks250206/shiki-ext/tree/b959f7922c4f3786043ba252582ed330c4837576/matlib).
A new analysis should be usable from an ordinary package with the installed
CLI. It should require neither a compiler rebuild nor a new intrinsic.

* The language owns immutable `Bytes`, `ByteBuf`, packed numeric arrays,
  `Complex[F64]` operations and shared Matrix, NDArray and Tensor views
  ([0342](0342-dense-bytes-unified-image-and-rgba.md),
  [0343](0343-packed-numeric-storage-and-complex-methods.md)).
* The standard library owns reusable mathematics, fitting, statistics,
  signal and image processing, geometry, units and data interchange
  ([0344](0344-science-core-std-unification.md)). This includes
  `std.special`, `std.fft`, `std.integrate` and `std.autodiff`
  ([0345](0345-std-special-fft-integrate-autodiff.md)). For example, a
  Voigt profile and a bounded least-squares solver are generally useful.
  XPS orbital tables, peak constraints and fitting conventions live in matlib.
* `std.plot.Scene` describes the page in physical coordinates using
  `std.color.Rgba`, `std.image.Image`, paths, labels and clips.
  `std.plot.export` encodes that page into bytes. Its eight child modules
  are implementation details ([0346](0346-std-plot-scene-ir-and-export.md)).
  Material-specific annotations and the choice of panels belong to the
  application. Use `parse_svg` only for the supported subset of existing
  figures. A new figure can pass a Scene straight to `encode`.

## Compatibility and removal

Compiler 0.9.0 deprecates the five modules below through documentation.
Their imports and existing signatures remain available throughout Edition
2026. Existing applications can continue to build without shiki-ext.
New domain features go to matlib. The pre-1.0 cleanup will inventory the
remaining domain-only intrinsics, including `Eis.*`, and prepare removal
with the five wrappers in the next major edition. Removing an Edition 2026
entry point early would violate [ADR 0013](0013-compatibility.md). Keep
the old runtime paths until callers and the edition boundary permit their
removal. The compatibility baseline retains all existing signatures.

## Migration

For a local checkout beside the application, keep the sibling science and
plot directories that matlib's manifest references. Add the dependency to
the application's existing `[dependencies]` table.

```toml
[dependencies]
matlib = { path = "../shiki-ext/matlib" }
```

Change one analysis at a time. For example, replace `import std.crystal`
with `import matlib.crystal` and keep `crystal.from_cif(text)?` in the
caller. Move constructors and types together. Structs declared in the two
packages have different identities even when the fields match.

| Retained import | Replacement | First comparison on the same input |
| --- | --- | --- |
| `std.crystal` | `matlib.crystal` | Read the same CIF with `from_cif`, then compare `expand(s, expand_options())` site counts and fractional coordinates. |
| `std.xps` | `matlib.xps` | Use `from_csv` or `from_vamas`, preserve binding-energy order, then compare `shirley(s, shirley_options())` before fitting peaks. |
| `std.eis` | `matlib.eis` | Start with `analyze(text, false)`. Preserve frequency in Hz and signed imaginary impedance in ohms. Apply the Nyquist sign convention only when plotting. Compare `fit` with the same circuit and weighting. |
| `std.battery` | `matlib.battery` | Rebuild `Sample` values in seconds, amperes and volts. Pass them in time order to `integrate`. Positive current discharges the cell. Compare Ah and Wh separately. |
| `std.spectroscopy` | `matlib.spectroscopy` | Compare `gaussian(x, amplitude, center, fwhm)` at the center and half-height points, or `d_spacing(lat, h, k, l)` in the original lattice units. |

Refresh the local dependency lock with `shiki lock`. Run `shiki check` and
`shiki test` with representative measurements before dropping the old import.
The structural compatibility check cannot establish numerical agreement.

## Integration evidence

The input was [shiki-ext at b959f79](https://github.com/ks250206/shiki-ext/tree/b959f7922c4f3786043ba252582ed330c4837576)
in a disposable checkout. This is a migration test. That upstream commit
still contains the original implementations.

* Science re-exported standard declarations or adapted the old signatures.
  The adapters reordered sampled integrals to `(x, y)`, translated fitting
  limits into `LmOptions`, projected ML models into the old result records,
  and called the built-in Complex methods. Package-specific operations such
  as spherical harmonics, tensor conveniences and random samplers remained
  in the extension.
* Plot kept its existing journal SVG templates to preserve the published
  layout. It delegated ticks and escaping to `std.plot` and replaced its
  parser, fonts, rasterizer and writers with the standard Scene exporters.
  The compatibility layer converted Bytes at the legacy array boundary.
  Tests used the new constructor names and counted spans within text marks.
  The five published SVG files were unchanged.
* The integration exposed the need for a single bundled module identity
  across dependencies, access to fitted scaler centers and divisors,
  indexed 2D hulls, connected components and reflected image filters.
  The SVG importer lays out the inverse-unit exponents in cm⁻¹ and m⁻²
  with raised minus and digit glyphs for Plate Sans.

### Verification procedure

Run the installed 0.9.0 CLI in the migrated checkout with
`RUSTC=/nonexistent/rustc` and `CARGO=/nonexistent/cargo`. Run
`shiki fmt --check`, `shiki check`, `shiki lint` and `shiki test` on
each package. Compare output with the **original** published SVG files.
The extension's API reference pages are regenerated for the changed
signatures. The font and bitmap unit tests also exercise internal codec
modules. The paper and render programs use the public export API.

| Package | Format, check and lint | Passing tests | Additional exercise |
| --- | --- | ---: | --- |
| science | Pass | 56 | Standard algorithms behind the extension's adapters |
| plot | Pass | 15 | Publication templates, fonts, images and export |
| matlib | Pass | 83 | Original materials tests, with no legacy materials imports |
| examples | Pass | 3 | Williamson–Hall plot |
| paper | Pass | 0 | No `@test` functions. Run the Raman figure program. |
| manual | Pass | 0 | No `@test` functions. Run all three figure selections. |
| render | Pass | 1 | Convert the Raman SVG with a file creation policy |
| compat | Pass | 2 | Pure Shiki compatibility tests |
| **Total** | **8 packages** | **160** | |

| Command | Reference in `docs/public/` | Matching bytes |
| --- | --- | ---: |
| `shiki run examples` | `wh.svg` | 5,744 |
| `shiki run paper` | `raman.svg` | 39,743 |
| `shiki run manual -- rietveld_xps` | `rietveld_xps.svg` | 144,682 |
| `shiki run manual -- crystal_tem_pdf` | `crystal_tem_pdf.svg` | 93,055 |
| `shiki run manual -- characterization_suite` | `characterization_suite.svg` | 439,929 |

All 22 distinct guide programs passed, including the published ellipsoid,
reciprocal-space map and surface examples. The extension check script ran
end to end with the Stage 0 frontend. The package checks, guide programs,
five figure comparisons and render conversions were also exercised with
embedded Stage 2, in parallel across packages. A separate run with the
standalone Stage 2 compiler also passed all 83 matlib tests.

The SVG source is the output of `paper` (177.800 × 86.000 mm). With that
file in `render/work`, run
`shiki run render --policy render/files.json -- raman.svg raman.pdf --dpi 144`
and repeat with each other destination extension. The CLI retains the
original SVG. The PDF had one page at 504 × 243.78 pt and the EPS bounding
box was 0 0 504 244. PNG, TIFF, JPEG and BMP decoded to 1,008 × 488 RGB
pixels at nominal 144 dpi. PNG, TIFF and BMP had identical decoded pixels.
JPEG was checked for successful decoding and dimensions only.

### Comparing the two implementations

A separate program changed only its five imports from `std` to `matlib`.
The four runs (two import sets × Stage 0 and Stage 2) produced identical
output on the following inputs.

* The rock-salt CIF in `matlib/src/materials_test.shiki` expanded to 8 sites.
* A three-point XPS CSV at 286, 285 and 284 eV preserved counts [2, 10, 2].
* At 100 Hz, an impedance of 3 − 4i Ω gave a magnitude of 5 Ω.
* A constant 1 A discharge at 3 V over 3,600 s gave 3 Wh.
* A Gaussian of amplitude 10, center 0 and FWHM 2 returned 5 at x = 1.

These are checks on small synthetic inputs. They do not establish
equivalence for all measurement formats or fits.

### Compiler checks

The four-stage bootstrap passed 16 of 16 conformance cases at each stage.
Stage 2 and Stage 3 matched byte for byte for textual Core, JSON Core, the
program object, the runtime object and the compiler executable. The frozen
Stage 0 inventory matched all 33 files. The 0.9.0 CLI reported
`compatible: true` for the original 1,004 methods. The updated snapshot
in `specification/edition-2026.json` adds 25 Complex methods for a total
of 1,029, with no changes to existing signatures.
