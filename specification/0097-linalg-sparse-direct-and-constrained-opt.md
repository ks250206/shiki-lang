# ADR 0097: General Non-Symmetric Eigenvalues, SVD Matrix Analysis, Sparse Direct Solvers, and Constrained Optimization

## Context

Issue #162 identifies four high-priority numerical computing gaps in Shiki's scientific standard library:

1. **General (non-symmetric) eigenvalue problem**: `std.linalg` previously only supported real symmetric matrices via cyclic Jacobi (`jacobi_eigen`). Many physical, dynamical, control, and Markov-chain systems produce non-symmetric real matrices with complex conjugate eigenvalues and eigenvectors.
2. **SVD-based matrix analysis**: `Tensor.svd()` existed for static shapes, while dynamic `std.linalg.Matrix` lacked thin SVD, Moore–Penrose pseudoinverse (`pinv`), numerical rank (`rank`), and 2-norm condition number (`cond`) with explicit tolerance control.
3. **Sparse direct solvers**: `std.sparse` and `std.pde` provided iterative Krylov solvers (`cg`, `bicgstab`, `mean_zero_cg`) and banded/tridiagonal solvers, but lacked general sparse direct factorizations (sparse Cholesky and sparse LU with partial pivoting) and fill-reducing orderings for 2D/3D elliptic PDEs and general sparse linear systems.
4. **Constrained optimization & bounded curve fitting**: `std.optimize` offered unconstrained `bfgs`, `nelder_mead`, `differential_evolution`, and LP `simplex`, but lacked box-constrained quasi-Newton (`L-BFGS-B`) and general equality/inequality constrained nonlinear optimization integrated with Shiki's reverse-mode automatic differentiation (`grad` / `value_and_grad`). `std.numeric` already supported `curve_fit` and `curve_fit_with`, and benefits from a concise bounded entry point (`curve_fit_bounded`, `fit_options_bounded`) and uncertainty/correlation helpers on `CurveFit` without changing Edition 2026 signatures.

All additions must preserve 100% Edition 2026 compatibility (`shiki compat --against specification/edition-2026.json`) and introduce zero new Cargo or npm dependencies.

## Decision

### 1. General Non-Symmetric Eigenvalue Problem (`std.linalg`)

- Add `Linear.eig(n, data, compute_vectors)` in `shiki-interpreter` (`linear.rs` + `standard/discrete.rs`), using:
  1. Scaling by `max_abs` (exact zero-matrix fast path) and Parlett–Reinsch / Osborne diagonal similarity balancing by powers of 2 (zero rounding error).
  2. Householder upper Hessenberg reduction `H_bal = Q H Q^T`.
  3. Francis implicit double-shift QR iteration with LAPACK-style `dlanv2` 2×2 real Schur canonicalization and EISPACK/LAPACK exceptional shifts every 10 iterations without deflation (ensuring convergence on cyclic/permutation/companion matrices).
  4. Real Schur backsubstitution for right eigenvectors (1×1 real and 2×2 complex conjugate blocks) with overflow rescaling, reverse balancing, unit 2-norm normalization, phase canonicalization (`v_{k+1} = conj(v_k)` for conjugate pairs), and deterministic ordering by `(-|lambda|, -re, -im)`.
- Expose in `std.linalg` using Shiki's built-in `Complex[F64]`:
  - `pub struct ComplexEigen { pub values: Array[Complex[F64]], pub vectors: Array[Array[Complex[F64]]] }` with methods `len()`, `value(i)`, `vector(i)`. `vectors[k]` is the length-`n` unit-norm right eigenvector satisfying `A * vectors[k] = values[k] * vectors[k]`.
  - `pub fn eigvals(a: Matrix) -> Result[Array[Complex[F64]], String]`
  - `pub fn eig(a: Matrix) -> Result[ComplexEigen, String]`

### 2. SVD and SVD-Based Matrix Analysis (`std.linalg`)

- Expose `Linear.svd(m, n, data)` backed by the existing one-sided Jacobi thin SVD in `linear.rs`.
- Add ADR 0067-compliant types and functions in `std.linalg`:
  - `pub struct SvdFactor { pub u: Matrix, pub s: Array[F64], pub vt: Matrix }`
  - `pub struct SvdTolerance { pub rcond: F64, pub atol: F64 }` with validated constructors `rcond(value)` and `atol(value)`. Singular values `<= max(atol, rcond * s_max)` are treated as zero.
  - `pub fn svd(a: Matrix) -> Result[SvdFactor, String]`
  - `pub fn pinv(a: Matrix) -> Result[Matrix, String]` and `pub fn pinv_with(a: Matrix, tol: SvdTolerance) -> Result[Matrix, String]` (default cutoff `max(m, n) * eps * s_max`, matching NumPy).
  - `pub fn rank(a: Matrix) -> Result[Int, String]` and `pub fn rank_with(a: Matrix, tol: SvdTolerance) -> Result[Int, String]` (returns `0` for zero matrices).
  - `pub fn cond(a: Matrix) -> Result[F64, String]` and `pub fn cond_with(a: Matrix, tol: SvdTolerance) -> Result[F64, String]` (returns `+inf` for singular or zero matrices).

### 3. Sparse Direct Solvers with Fill-Reducing Ordering (`std.sparse` & `std.pde`)

- Implement in `crates/shiki-interpreter/src/standard/sparse.rs` and wire via `Linear.sparse_*` / `Linear.mean_zero_direct`:
  - **Fill-reducing orderings (`Ordering`)**:
    - `Natural`: identity permutation.
    - `Rcm`: Reverse Cuthill–McKee with George–Liu pseudo-peripheral starting nodes per connected component.
    - `MinDegree`: symmetric minimum-degree ordering on `A + A^T` with heap-based degree updates and work-bounded fallback.
  - **Sparse Cholesky (`P A P^T = L L^T`)**: elimination-tree computation (path compression) + up-looking sparse Cholesky producing a canonical sorted CSR lower-triangular factor `L` in `O(flops + nnz(L))` with fill-in and work caps.
  - **Sparse LU (`P_r A P_c = L U`)**: symmetric pre-ordering followed by Gilbert–Peierls left-looking sparse LU with iterative DFS reach (`O(flops)`) and partial pivoting, producing canonical sorted CSR `L` (unit lower triangular) and `U` (upper triangular) factors.
  - **Mean-zero direct Poisson solve**: checks zero-mean compatibility, pins cell 0 to 0, solves the `(n-1)×(n-1)` SPD principal submatrix via sparse Cholesky, and projects out the constant mode.
- Expose in `std.sparse`:
  - `Ordering` (`Natural`, `Rcm`, `MinDegree`), `ordering_code`, `ordering_permutation`
  - `CholeskyFactor { l, perm, nnz_a, nnz_l }` (with `solve`, `fill_ratio`), `cholesky`, `cholesky_with`, `cholesky_solve`, `solve_spd`
  - `LuFactor { l, u, row_perm, col_perm, nnz_a, nnz_lu }` (with `solve`, `fill_ratio`), `lu`, `lu_with`, `lu_solve`, `solve`
- Expose in `std.pde`:
  - `poisson_direct(op, f)` and `poisson_direct_with(op, f, ordering)`
  - `Operator.solve_poisson_direct(f)` and `Operator.factor_cholesky()`

### 4. Constrained Optimization & Bounded Curve Fitting (`std.optimize` & `std.numeric`)

- Add to `std.optimize` (pure Shiki, seamlessly using reverse-mode autodiff `value_and_grad` by default, with explicit-gradient companions):
  - **L-BFGS-B**: `LbfgsbOptions` (`tol`, `max_iter`, `history`), `default_lbfgsb_options()`, `lbfgsb(f, x0, lower, upper, opts)`, `lbfgsb_with_grad(f, grad_f, x0, lower, upper, opts)`. Implements Bertsekas active-set projection, free-subspace two-loop L-BFGS recursion with curvature gating, projected Armijo backtracking line search with history reset fallback, and exact projected-gradient KKT convergence (`max_i |proj(x_i - g_i) - x_i| <= tol`). Supports both finite and `±inf` bounds.
  - **Equality & inequality constrained NLP**: `ConstrainedOptions`, `default_constrained_options()`, `ConstrainedResult` (including primal solution, objective, `eq_multipliers`, `ineq_multipliers`, `max_violation`, `iterations`), `minimize_constrained(f, eq, ineq, x0, lower, upper, opts)`, `minimize_constrained_with_grad(...)`. Uses the Powell–Hestenes–Rockafellar (PHR) Augmented Lagrangian solved over L-BFGS-B subproblems with adaptive inner tolerances and penalty updates, computing exact Lagrangian gradients from individual objective/constraint gradients.
- Add to `std.numeric` (preserving all Edition 2026 `FitOptions`, `CurveFit`, `curve_fit`, `curve_fit_with` signatures unchanged):
  - `fit_options_bounded(lower, upper) -> Result[FitOptions, String]`
  - `curve_fit_bounded(model, x, y, initial, lower, upper) -> Result[CurveFit, String]`
  - `impl CurveFit`: `standard_errors()` and `correlation()`.

## Consequences

- Zero new Cargo or npm dependencies.
- 100% Edition 2026 backwards compatibility verified by `shiki compat --against specification/edition-2026.json`.
- Dense (`eig`, `svd`) and sparse direct (`sparse_cholesky`, `sparse_lu`, `mean_zero_direct`) kernels run natively in `shiki-interpreter` and automatically lower to native and WASI builds via `backend.rs`; optimization and curve-fitting modules remain pure Shiki with full autodiff integration.
