# ADR 0473 — Blocked dense kernels, extreme values and async receivers

2026-12-30 · #1125 · #1155 · #1158 · related: ADR 0105, ADR 0135, ADR 0200, ADR 0343, ADR 0471

## Context

Matrix products, QR, `eigh`, LU and the two-dimensional FFT were 5 to 120 times
slower than NumPy on native. Their loops ignored the cache and allocated an
array for every row. Some statistics lost all digits for very small, very large
or shifted data, and native `Complex.abs` rounded differently from the
evaluator. The evaluator also read a moved receiver when an argument of an
awaited async method used the same variable.

ADR 0135 asks for the same bits on every target. A faster kernel can break this
in two ways: by adding numbers in another order, and by rounding once where the
other targets round twice.

## Decision

### Every sum keeps its order, and FMA stays out

An element of a matrix product is `((0 + a0 b0) + a1 b1) + ...` on every
target. Blocking does not change this chain. A block continues from the stored
partial sum, and vector lanes hold sums of different elements. The same holds
for the dot products of QR, tridiagonal reduction, LU and substitution. Their
native kernels advance the sums of all columns together, where the Shiki body
finishes one sum at a time.

A fused multiply-add rounds once, so its result differs from a target without
it. JavaScript and Wasm have no such instruction, and emulating it there would
cost more than it saves here. Native therefore uses AVX2 without FMA. CPUID and
XGETBV select it at run time. Other x86-64 machines use SSE2, arm64 uses NEON,
and other compilers use C99, with the same bits.

### Kernels are bodies of private functions

`matrix_product` of `std.numpy` and `std.linalg`, and `householder_qr`,
`reduce_symmetric`, `rotate_rows`, `eliminate` and `substitute_rows` of
`std.linalg`, and `transform_axes`, `transform_real` and `real_parts` of
`std.fft` are ordinary Shiki functions. `native_codegen/sequence.rs` recognizes
them by name and type, and calls operations 0x111c to 0x1124 of the private
entry `shiki_rt_simd`. The kernel declines active derivatives and any result
with a NaN, and QR, the tridiagonal reduction and LU also decline non-finite
input. The Shiki body then runs. No public ABI and no file under `compiler/`
changes.

`eliminate` takes the row and column scales of ADR 0471 and compares each pivot
in the same order of operations. The native kernel therefore accepts and rejects
the same matrices as the Shiki body, whatever the units of the rows and columns.
A pivot is refused at or below max(r * c, 2^-1022) * (n * 1e-15), where r and c
are its scales. The product cannot overflow, since c is at most 1. The lower
bound is the smallest normal number: below it the spacing of F64 is constant,
so rounding error does not shrink with the scale. A pivot that small is refused
even when it is exact. `least_squares` uses the same bound, and solves a column
with entries above 1e300 in a unit 2^20 times larger, since a reflection
doubles entries.

The matrix product packs `b` into panels of 256 x 8 and `a` into strips of 6
rows. An F32 product accumulates in F64 and rounds once at the end, as before.

The Shiki bodies hold the running sum in a local variable. A store into an array
is far slower than a read on JavaScript.

### FFT of real input

`fft2_ndarray` and `fft3_ndarray` transform the last axis with the real FFT,
transform only the non-redundant half of the other axes, and mirror the result
with `X[-k] = conj(X[k])`. The spectrum of real input is now exactly Hermitian.
**The last digits of these two functions change on every target.** They still
agree between targets. The rows and columns share one table of twiddle factors,
and native transforms eight lines at a time.

### Extreme and shifted values

- `stats.normal_cdf` returns the tail itself below zero, not `1/2` minus the
  rest. Its relative error is below 2e-13 down to z = -37.
- `Matrix.frobenius_norm` and `stats.std` sum the squares as before. When the sum
  overflowed or is below 1e-280, they repeat it on data scaled by 2^600 or
  2^-600, which is exact.
- `stats.variance` and `stats.std` keep Welford's method, and its bits, while
  the mean is below 1,000 standard deviations. Beyond that they take the
  deviations again from the final mean and subtract the remaining error of that
  mean. `variance` still underflows to zero or fails when the variance itself
  is outside the range of F64.
- `stats.ttest_1samp` uses `stats.std`.
- `Complex[F64].abs` is `hypot` on every target. `complex.shiki` used a scaled
  square root, which differed by one unit in the last place at 7,336 of 20,000
  random points. The nodes of the Gaussian quadratures use `hypot` as well.

`OnlineStats` holds the sum of squares itself, so its `std` keeps the range of
that sum. Use `stats.std` for such data.

### Receivers of async methods

`late_receiver` of ADR 0105 decides whether a variable receiver is read after
the arguments. The evaluator applied it to synchronous methods only. Preparing
a task now does the same, for `await`, `Task.join`, `Task.zip` and
`Task.timeout`, and in the playground.

## Consequences

Milliseconds for one call with F64 on one x86-64 machine (AVX2), median:

| Operation | Before | After | Ratio |
| --- | ---: | ---: | ---: |
| `np.matmul`, 128 | 2.13 | 0.128 | 16.7 |
| `la.matmul`, 128 | 2.1 | 0.113 | 18.6 |
| `np.matmul`, 256 | 18 | 0.663 | 27.1 |
| `la.matmul`, 256 | 14.8 | 0.607 | 24.4 |
| `np.matmul`, 512 | 213 | 4.76 | 44.8 |
| `la.matmul`, 512 | 113 | 4.65 | 24.4 |
| `Tensor` F64 matmul, 128 | 0.237 | 0.095 | 2.5 |
| `Tensor` F64 matmul, 256 | 2.2 | 0.562 | 3.9 |
| `Tensor` F64 matmul, 512 | 29.6 | 4.28 | 6.9 |
| `Tensor` F64 matmul, 1024 | 346 | 33.5 | 10.3 |
| `Tensor` F32 matmul, 128 | 0.409 | 0.084 | 4.9 |
| `Tensor` F32 matmul, 256 | 3.24 | 0.584 | 5.5 |
| `la.qr`, 256 | 43.2 | 2.19 | 19.7 |
| `la.eigh`, 256 | 93.1 | 9.43 | 9.9 |
| `la.eigvalsh`, 256 | 17.9 | 4.2 | 4.3 |
| `la.solve`, 256 | 3.97 | 0.705 | 5.6 |
| `la.inv`, 256 | 19.9 | 1.97 | 10.1 |
| `fft2_ndarray`, 100 | 6.83 | 0.212 | 32.2 |
| `ifft2_ndarray`, 100 | 6.76 | 0.273 | 24.8 |
| `fft2_ndarray`, 128 | 7.85 | 0.066 | 118.9 |
| `ifft2_ndarray`, 128 | 7.84 | 0.106 | 74.0 |
| `fft2_ndarray`, 512 | 126 | 1.18 | 106.7 |
| `ifft2_ndarray`, 512 | 124 | 1.88 | 65.9 |

The matrix functions return the bits they returned before. The Tensor product on
Wasm-GC is generated by `compiler/wasmgc.shiki` and is unchanged. It is still
slower than `Matrix.matmul` there. The comment above `complex_length` in
`compiler/lower.shiki` describes the difference that this ADR removes. Both wait
for the next change under `compiler/`.
