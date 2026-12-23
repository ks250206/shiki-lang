# ADR 0380: Symmetric and Hermitian eigensolvers in `std.linalg`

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

1. Rows and columns linked by nonzero entries are gathered into blocks. Blocks
   that are not linked are solved independently.
2. Householder reflections reduce the matrix to tridiagonal form. The Hermitian
   version works on complex entries directly, and a diagonal unitary matrix
   then makes the off-diagonal entries real.
3. Implicit QL with Wilkinson shifts finds the eigenvalues. Both versions share
   this step. The tridiagonal matrix is first split where
   |eᵢ| ≤ ε(|dᵢ| + |dᵢ₊₁|), and the same test ends each iteration. During
   iteration, |eᵢ| ≤ 10⁻³⁰⁰ also counts as zero. QL allows 60 iterations per
   eigenvalue and returns `Err` after that.
4. When eigenvectors are requested, the reflections are accumulated and each QL
   rotation is applied to two contiguous rows. The eigenvalue-only functions
   skip this work.

The cost is O(n³) with eigenvectors. For eigenvalues only, the reduction is
O(n³) and QL is O(n²).

### Scale

No threshold or scale factor depends on the whole matrix. A global one erases
small blocks: `diag(1e200, 1e-200)` would lose its smaller eigenvalue, and
`[[1e40, 0, 0], [0, 0, 1], [0, 1, 0]]` would return 0, 0, 10⁴⁰ in place of
−1, 1, 10⁴⁰.

* A block of one entry is returned exactly.
* A larger block is multiplied by 2⁶⁰⁰ when its largest entry is below 2⁻⁴⁰⁰,
  and by 2⁻¹⁶ when it is above 2¹⁰⁰⁰. An unreduced tridiagonal block below
  2⁻⁴⁰⁰ is multiplied by 2⁶⁰⁰ again. The factors are powers of two, and each
  block's eigenvalues are scaled back.
* Each Householder column is divided by its own largest entry before it is
  squared. A QL rotation does the same when its squares leave the range
  10⁻²⁸⁰ to 10²⁸⁰.

The error of an eigenvalue is a small multiple of ε times the size of its own
block. Within one block, an eigenvalue far smaller than the block's largest
entry keeps this absolute accuracy, not relative accuracy.

### Input checks

* A non-square matrix, a non-finite entry, or more than 65536 elements is an
  `Err`, with the messages the module already uses. Empty matrices cannot be
  constructed.
* Opposite entries, conjugated for Hermitian input, may differ by at most
  10⁻¹⁰ of the largest entry in their two rows and columns. Their mean is used.
  The imaginary part of a Hermitian diagonal entry has the same limit and is
  dropped. `jacobi_eigen` compares each pair relative to its own size, so it
  rejects rounding noise such as 10⁻¹⁷ opposite an exact zero.
* Eigenvalues beyond the `F64` range return `Err("eigenvalue overflow")`.

### One implementation for every target

The solvers are written in Shiki. They need no new intrinsic and no compiler
change, so the interpreter, Native Core and the other targets run the same
code. They use only `+ - * /` and `sqrt`, which IEEE 754 rounds exactly.

## Measurements

Median of 7 calls on a random matrix, Windows 11 x86-64, release build, from
`benchmarks/linalg/eigh.shiki`. Native Core is the self-hosted compiler.

| Matrix | Route | `jacobi_eigen` | `eigh` | `eigvalsh` |
| --- | --- | --- | --- | --- |
| 24 × 24 | interpreter | 3.4 ms | 2.2 ms | 1.4 ms |
| 48 × 48 | interpreter | 27.1 ms | 10.0 ms | 5.5 ms |
| 96 × 96 | interpreter | 222.3 ms | 58.2 ms | 24.1 ms |
| 24 × 24 | Native Core | 1.8 ms | 0.5 ms | 0.2 ms |
| 48 × 48 | Native Core | 14.3 ms | 3.4 ms | 1.0 ms |
| 96 × 96 | Native Core | 116.1 ms | 24.1 ms | 5.9 ms |

For a 48 × 48 Hermitian matrix, `jacobi_eigen` runs on its 96 × 96 real form.

| Route | `jacobi_eigen` | `eigh_complex` | `eigvalsh_complex` |
| --- | --- | --- | --- |
| interpreter | 212.9 ms | 20.3 ms | 8.6 ms |
| Native Core | 111.2 ms | 6.3 ms | 1.8 ms |

## Verification

`tests/science-core/eigen.shiki` covers known spectra, repeated eigenvalues,
diagonal and nearly diagonal matrices, 1 × 1 and 2 × 2 input, negative and zero
eigenvalues, extreme scales and invalid input. Independent blocks of very
different size, adjacent and interleaved, are checked against the scale of each
row in all four functions. It compares real results with
`jacobi_eigen`, and Hermitian results with the 2n × 2n real form solved by both
`eigh` and `jacobi_eigen`. Each decomposition is checked for ‖Av − λv‖ and
‖VᴴV − I‖. The CLI suite runs the fixture on the interpreter and Native Core and
requires identical bits from both.
