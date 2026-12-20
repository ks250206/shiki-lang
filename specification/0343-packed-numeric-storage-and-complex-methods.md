# ADR 0343 — Packed numeric arrays, shared tensor views and Complex methods

Accepted for v0.9.0.

[Issue #560](https://github.com/ks250206/shiki-lang/issues/560) covers phase 11.1 of #558.
This decision extends [ADR 0329](0329-packed-nullable-arrays-and-columnar-std-data.md)
and preserves the Edition 2026 signatures.

## Storage and ownership

A scalar complex value carries unit and differentiation metadata. Allocating a
separate reference-counted object for each entry of an FFT input is wasteful
when every entry consists of just two numbers.

The interpreter adds a dense alternative alongside the existing single-word
packed buffer. Its lanes are a contiguous `Vec<f32>` for `Array[F32]` and a
`Vec<[f64; 2]>` in real, imaginary order for `Array[Complex[F64]]`. A nullable
array uses the same lanes and a validity bitmap. Leading `None` values defer
the choice of representation until the first `Some`. Unit-bearing and tracked
complex numbers retain their metadata in the general representation.

All source indices, lengths and view offsets count logical elements.
Following [ADR 0252](0252-local-borrows-and-zero-copy-views.md), `as_slice()`,
`as_view()` and `view(lo, hi)` retain a shared snapshot. A writer detaches
from a shared allocation. The existing `slice(lo, hi)` still returns
`Option[Array[T]]`. Reading an individual value or requesting the generic
value sequence can materialize scalars. The CPU FFT reads packed input
directly into its workspace and returns a packed output.

## Lowering and backends

Core reserves the internal record name `@Complex` for the built-in pair.
Projections, structural equality and positional display use its two fields.
Native slots can refer to a pair by owner and offset. The native and JS
runtimes choose four-byte real lanes when binary32 preserves the values.
A later F64 write can widen the allocation without changing previous values.
JS uses typed arrays and reads their lanes directly in the Fourier kernel.
Both JS emitters reuse the private accumulator in array filling and the
Matrix methods that construct a result by appending. The Core VM constructs
a packed buffer directly for the prelude's real-valued array fill.
Copying the entire prefix on each push would make those loops quadratic in
the number of output elements. A general user push still preserves aliases.

Both compilers retain the logical `F32` type in Core, including binary
type tag 17 and the JSON type name. Scalar arithmetic still uses F64
registers. The VM and the native runtime distinguish an F32 value from
a widened F64 with identical bits. This distinction also applies to array
elements and nested fields. The default printer uses the shortest decimal
that round-trips at the logical precision, including in interpolation.
WasmGC and WASI emit mutable `f32` arrays, demote on store and promote on
load. The WasmGC host and WASI guest receive the precision from the
generated type-specific printer. Complex arrays use interleaved
`f64` lanes. The Wasm emitters convert logical offsets to lane offsets and
materialize records only when a scalar is needed. FFT input and output use
`array.copy` across the two array types. Butterflies operate on flat lanes.
Only private FFT kernels that create their own scratch buffers may update
those buffers in place. The radix kernel first copies its input, and the
two chirp convolution workspaces must always be distinct.

## Matrix, NDArray and Tensor

Matrix and NDArray store row-major data separately from shape information.
An untracked host F64 tensor can share the array allocation. Its `data()`
and `as_slice()` preserve that owner. Reading a device-only tensor can
require a transfer. The Edition 2026 F32 tensor API exposes rounded values
in `Array[F64]`, so its view is a `Slice[F64]`. Converting to F32 may
require a new allocation for rounding.

Importing a view conversion leaves Core Tensor types and operations intact.
The seed uses the Shiki monomorphizer for packages that need const-generic
Matrix and NDArray conversions. The VM, native code, JIT and synchronous JS
extract row-major values with `tensor.data` and reconstruct checked tensors
with `tensor.from_array`. The native tensor slot keeps a shape label beside
its array owner. WasmGC and WASI use a flat array for the tensor views and
generate a printer from the static dtype and dimensions. On every target
the tensor printer retains the shape and uses debug formatting for elements.

| Operation | Contract |
| --- | --- |
| `Matrix.from_ndarray(a)`, `m.to_ndarray()` | Check positive rank-two dimensions and reuse row-major data. |
| `Matrix.from_tensor(t)`, `NDArray.from_tensor(t)` | Read the two axes of `Tensor[F64, R, C]`. |
| `m.to_tensor(t)`, `a.to_tensor(t)` | Infer static R and C from the template and check both axes. |
| `from_tensor_f32`, `to_tensor_f32` | Apply the same checks for `Tensor[F32, R, C]`. |
| `m.as_slice()`, `a.as_slice()`, `t.as_slice()` | Share contiguous windows. Materialize a strided NDArray once in logical order. |

A template supplies dimensions that the compiler cannot infer from a
dynamic shape. Its data is never read. Equal element counts alone do not
establish shape compatibility. A mismatch returns `Err`. A contiguous
NDArray subrange retains its offset in a slice. Converting a partial
window to an owned flat array can require a copy.

```shiki
let t = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
let m = Matrix.from_tensor(t)?
let a = m.to_ndarray()?
let restored = a.to_tensor(t)?
```

[ADR 0144](0144-std-module-limits-time-url-yaml.md) sets the Matrix limit
at 1,048,576 elements. Check positivity and compare rows with the limit
divided by columns before multiplying dimensions. Dense LU, Cholesky,
QR, Jacobi, general eigensystems and SVD retain a 65,536-element guard
for their time and workspace costs. Construction, elementwise operations,
transpose, matrix-vector multiplication and views use the larger limit.

## Complex operations

Following [ADR 0067](0067-stdlib-api.md), constructors belong to the
`Complex` namespace. They are `zero`, `one`, `i`, `from_real`, `from_imag`
and `from_polar`. User types, modules and lexical bindings take precedence.
Receiver methods are selected after type inference for `Complex[F64]`.
They include `exp`, `ln`, `sqrt`, `pow`, `pow_real`, `sin`, `cos`, `tan`,
`sinh`, `cosh`, `tanh`, `asin`, `acos`, `atan`, `to_polar`, `norm_sq`, `inv`,
`scale` and `approx_eq`. Both compilers use the same Shiki definitions.

The reference is `science/src/complex.shiki` at `shiki-ext` revision
`b959f79`. A zero exponent gives one. For zero base, a positive real
part of the exponent gives zero, a strictly negative real exponent gives
positive infinity with zero imaginary part, and other nonzero exponents
give two NaNs. A zero trigonometric factor preserves a zero component
even for an infinite magnitude. The principal square root scales by the
largest component before combining magnitudes. The reciprocal normalizes
its denominator. Approximate equality checks both components independently.

Both Wasm emitters select the numeric operand for a single NaN in F64
minimum and maximum, then use the Wasm instructions for numeric operands.
This preserves signed zeros and an infinite magnitude with a NaN component.
Prelude selection inspects nested types such as the result of a real FFT.
A lowering retry loads the complex definitions together with the prelude.

## Regression tests

The interpreter array tests inspect the representation, validity bits,
snapshot behavior, FFT output and shared ownership of tensor data.
`cargo test --release --locked -p shiki-cli --test suite packed_numeric_targets`
runs the fixtures in `tests/packed-numeric` on the interpreter, native,
JIT, JS, WasmGC and WASI. The mixed tensor arithmetic fixture runs on the
first four targets. The display fixture also checks the legacy pipelines.
The fixtures assert values before comparing printed
output. They include a five-point FFT round trip, standalone F32 operations,
branch cuts, extreme magnitudes, user-defined `Complex`, shape mismatches,
a 300 × 300 transpose and matrix-vector products up to the 1,048,576-element
boundary. Set `SHIKI_PACKED_STAGE2` to the verified Stage 2 executable
when running the test to compare both compilers against the same outputs
with the compilation cache disabled.
