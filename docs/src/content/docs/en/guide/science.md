---
title: Scientific Computing, Physical Units & Autodiff
description: Static dimensional analysis with Quantity, reverse-mode automatic differentiation, dense/sparse linear algebra, statistics, spectroscopy, crystallography, and publication plots.
---

## Static Physical Units (`Quantity`)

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

## Scientific Standard Library Highlights

- **Linear Algebra & Numerics**: [`std.linalg`](../../reference/std/linalg/), [`std.sparse`](../../reference/std/sparse/), [`std.numeric`](../../reference/std/numeric/), [`std.optimize`](../../reference/std/optimize/), [`std.interp`](../../reference/std/interp/), [`std.pde`](../../reference/std/pde/), [`std.stats`](../../reference/std/stats/), [`std.uncertain`](../../reference/std/uncertain/)
- **Materials, Spectroscopy & Signal**: [`std.crystal`](../../reference/std/crystal/), [`std.eis`](../../reference/std/eis/), [`std.xps`](../../reference/std/xps/), [`std.spectroscopy`](../../reference/std/spectroscopy/), [`std.dsp`](../../reference/std/dsp/), [`std.signal`](../../reference/std/signal/), [`std.battery`](../../reference/std/battery/)
- **Data Formats & Visualization**: [`std.data`](../../reference/std/data/), [`std.parquet`](../../reference/std/parquet/), [`std.netcdf`](../../reference/std/netcdf/), [`std.zarr`](../../reference/std/zarr/), [`std.tiff`](../../reference/std/tiff/), [`std.plot`](../../reference/std/plot/)
