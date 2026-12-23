# ADR 0365: Symmetric and Hermitian eigensolvers in `std.linalg`

Accepted. Issue #695, Epic #682.

## Context

`std.linalg.jacobi_eigen` was the only symmetric eigensolver. It removes one
off-diagonal entry per rotation and always computes eigenvectors. Hermitian
matrices had no solver, so an n × n problem had to be solved as a 2n × 2n real
one. A phonon density of states needs hundreds of such matrices.

## Decision

Add four functions.

| Function | Input | Result |
| --- | --- | --- |
| `eigh(a: Matrix)` | real symmetric | `Result[Eigen, String]` |
| `eigvalsh(a: Matrix)` | real symmetric | `Result[Array[F64], String]` |
| `eigh_complex(a: ComplexMatrix)` | Hermitian | `Result[HermitianEigen, String]` |
| `eigvalsh_complex(a: ComplexMatrix)` | Hermitian | `Result[Array[F64], String]` |

`HermitianEigen` has real `values`, a `ComplexMatrix` of `vectors` and
`iterations`. In both results, column k of `vectors` belongs to `values[k]`.

### Eigenvalue order

All four functions return eigenvalues in **ascending** order. `Tensor.eigh`,
LAPACK and NumPy do the same. `jacobi_eigen` keeps its descending order, which
Edition 2026 programs rely on. Reverse one of the two when comparing them.

### Algorithm

1. Householder reflections reduce the matrix to tridiagonal form. The Hermitian
   version works on complex entries directly, and a diagonal unitary matrix
   then makes the off-diagonal entries real.
2. Implicit QL with Wilkinson shifts finds the eigenvalues. Both versions share
   this step. It allows 60 iterations per eigenvalue and returns `Err` after
   that.
3. When eigenvectors are requested, the reflections are accumulated and each QL
   rotation is applied to two contiguous rows. The eigenvalue-only functions
   skip this work.

The cost is O(n³) with eigenvectors. For eigenvalues only, the reduction is
O(n³) and QL is O(n²).

### Input checks

* A non-square matrix, a non-finite entry, or more than 65536 elements is an
  `Err`, with the messages the module already uses. Empty matrices cannot be
  constructed.
* Opposite entries, conjugated for Hermitian input, may differ by at most
  10⁻¹⁰ of the largest entry. Their mean is used. `jacobi_eigen` compares each
  pair relative to its own size, so it rejects rounding noise such as 10⁻¹⁷
  opposite an exact zero.
* A matrix whose largest entry is outside 10⁻⁶⁰ to 10⁶⁰ is scaled first.
  Eigenvalues beyond the `F64` range return `Err("eigenvalue overflow")`.

### One implementation for every target

The solvers are written in Shiki. They need no new intrinsic and no compiler
change, so the interpreter, Native Core and the other targets run the same
code. They use only `+ - * /` and `sqrt`, which IEEE 754 rounds exactly.

## Measurements

Median of 7 calls on a random symmetric matrix, Windows 11 x86-64, release
build. `benchmarks/linalg/eigh.shiki` is the interpreter program. Native Core
times are the difference between 20 calls and none, divided by 20.

| Matrix | Route | `jacobi_eigen` | `eigh` | `eigvalsh` |
| --- | --- | --- | --- | --- |
| 24 × 24 | interpreter | 3.4 ms | 1.8 ms | 1.2 ms |
| 48 × 48 | interpreter | 30.2 ms | 9.2 ms | 4.6 ms |
| 96 × 96 | interpreter | 223.5 ms | 56.0 ms | 21.0 ms |
| 96 × 96 | Native Core | 116.1 ms | 23.0 ms | 5.1 ms |

A 48 × 48 Hermitian matrix on the interpreter takes 213.9 ms with
`jacobi_eigen` on its 96 × 96 real form, 19.4 ms with `eigh_complex` and 7.8 ms
with `eigvalsh_complex`.

## Verification

`tests/science-core/eigen.shiki` covers known spectra, repeated eigenvalues,
diagonal and nearly diagonal matrices, 1 × 1 and 2 × 2 input, negative and zero
eigenvalues, extreme scales and invalid input. It compares real results with
`jacobi_eigen`, and Hermitian results with the 2n × 2n real form solved by both
`eigh` and `jacobi_eigen`. Each decomposition is checked for ‖Av − λv‖ and
‖VᴴV − I‖. The CLI suite runs the fixture on the interpreter and Native Core and
requires identical bits from both.
