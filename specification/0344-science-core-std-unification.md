# ADR 0344 — Science Core in the standard library

Accepted for v0.9.0.

[Issue #561](https://github.com/ks250206/shiki-lang/issues/561) covers phase 11.2
of [#558](https://github.com/ks250206/shiki-lang/issues/558). The reference is
[Science Core at b959f79](https://github.com/ks250206/shiki-ext/tree/b959f7922c4f3786043ba252582ed330c4837576/science/src).
The algorithms and regression examples move into the existing standard
modules. Shiki has no new runtime dependency on that repository.

## Calling conventions and compatibility

Following [ADR 0067](0067-stdlib-api.md), a module function constructs a value
or solves a problem. Methods operate on a stored model or matrix. Paired
samples use `(x, y)`, observations occupy rows, and indices start at zero.
The data precedes the options in a transform. Existing model-first APIs
retain their argument order. Fallible operations return `Result`.

* `math.linspace(a, b, n)` still includes the last point for `n >= 2`.
  `linspace_with(a, b, n, false)` omits it. Both use the overflow-safe
  interpolation rule. `logspace_base(a, b, n, base)` accepts any finite
  positive base. `logspace` retains its decimal exponent limits.
  `all_close(a, b, options)` uses the scalar `is_close` tolerance rule.
* `math.compensated_sum` and `math.compensated_dot` share Neumaier
  accumulation. `vector.dot` preserves its dimension and error checks.
  `math.rms` divides by the maximum magnitude before summing squares.
  Products that overflow before accumulation cannot be recovered.
* The Edition 2026 literal `ml.Scaler { mean: m, scale: s }`, `ml.scaler(xs)`,
  `ml.transform(s, x)` and `s.transform(x)` keep their scalar contracts.
  `s.inverse_transform(x)` undoes the transformation. A multi-column model
  must carry more state than an existing scalar literal can represent.
  `ml.fit_scaler(rows, mode)` therefore constructs a `FeatureScaler` from
  one scalar scaler per feature and an output offset. Its input and output
  use `Array[Array[F64]]`, as in `ml.fit_linear`. Call `matrix.to_rows()`
  for a dense matrix. Keeping the scalar module independent of the dense
  solver also preserves its WasmGC compilation path. The model supports
  `transform_row`, `transform` and `inverse_transform`. `Scaling.Standard`
  uses population deviation, `Robust` uses the median and interquartile
  range, and `MinMax(a, b)` maps the training range to `[a, b]`. A zero
  scale becomes one. A constant column maps to the lower MinMax endpoint.
* `learn.kmeans` and `learn.pca` retain the standard scaling, restarts,
  deterministic labels and sign conventions. `Pca.transform_row` calls
  the existing projection. There is one model type for each algorithm.

## Least squares

`numeric.parameter(initial, lower, upper)` requires finite, strictly ordered
bounds containing the starting point. `levenberg_marquardt(residual, params,
options)` accepts a callback from an array of parameters to a fallible
array of residuals. Its length must stay fixed at `m >= n` for `n` parameters.
`LmOptions` defaults to 200 iterations, 10,000 residual calls and a tolerance
of `1e-10`. Each clipped finite-difference Jacobian costs `2n` calls.
The result reports both counters, the residuals, half their squared norm
and a convergence flag. Check that flag before using the estimates.

The solver holds variables whose descent direction points out of the box.
With column norms `D` it applies Givens rotations to the augmented rows
`[J D^-1 | -r]` and `[sqrt(lambda) I | 0]`. This needs a triangular workspace
of order `n²` in addition to the Jacobian. The solve never squares the
condition number by forming the normal equations. A small gain requires
a projected gradient check. When the budget allows, a less damped step
tests for a hidden direction in a nearly dependent design. The better
trial survives. These checks cover the damped-stall and evaluation-budget
cases from Science Core PR #2.

In a near-exact fit the residuals are rounding errors, so neither the
relative gradient nor the relative gain falls below the tolerance (#694).
Their size follows from the values they are differences of, not from the
starting residual. Each residual `i` therefore has its own bound
`N_i = 8 * F64.EPSILON * (|y_i| + sum_j |J_ij x_j| + |r_i|)`, where `y_i` is
the weighted datum for curve fitting and zero for arbitrary residuals. Once a
step fails to lower the cost, the fit has converged if rounding explains the
gradient in every direction `v`: `|r . J v| <= |N J v|`. This holds when the
projection of `N^-1 r` on the columns of `N J` has at most unit length, so a
tightly weighted observation cannot hide what the others determine. If no
damping lowers the cost, a step below `tolerance * s_j` in every parameter
`j` also counts, where `s_j` is the larger of `|x_j|` and the distance from
its initial value. This serves residuals that hide a larger cancelled value. Damped
steps are always short and prove nothing, so this step and the projection
use damping `1e-24`, the smallest the solver takes. Both tests fail if that
damping still affects a direction (a diagonal of the scaled triangular factor
below `1e-10`), unless the parameter has no influence at all.

The gradient test compares each component with the norm of its own terms
`J_ij r_i` in addition to `|r|`. A component can be small next to `|r|` but
not next to its own terms: with the residuals `(1, p)` the rounded cost stops
changing at `p ≈ 1e-8`, although every step is still as large as `p`. The size
of a step says nothing there, since the optimum may be zero, and neither does
the distance covered, since the start may be far away. The solver instead
checks how much of the component a nearly undamped step (damping at most
`1e-3`) leaves. A residual `x^k` leaves `(1 - 1/k)^k < 1/e`, while `exp(-x)`
and `x^-k` leave at least `1/e`, however far `x` has gone.

If at most a third is left, or a rounding error, and the cost does not rise
beyond rounding, the solver takes the step. It has converged only if each such
step was also at most `sqrt(tolerance) * |x_j|`, or its component before the
step was at most `F64.EPSILON * |r|`. Otherwise it goes on from the new point.
If more is left, only a step of at most `tolerance * |x_j|` counts as
converged. Any larger one means that the parameter still drifts.

At a degenerate root such as `x² = 0`, no component ever becomes small next to
its own terms. There it suffices that every residual is at most
`F64.EPSILON^3` times its initial value (`F64.EPSILON^2` if all parameters are
below `1e-6`, where finite differences lose the shape of `x^k`) and that the
last step removed each component in the sense above. This excludes `exp(-x)`,
whose residual vanishes only at infinity, even if other parameters have
settled.

Apart from that `1e-6`, all limits are relative, so the units of the
parameters do not matter. If observations that share parameters differ in weight by more than about `1e10`,
the damping hides the lighter ones from every step, and only the relative
gradient test remains.

`curve_fit` errors distinguish the iteration limit (`fit did not converge
within N iterations`) from a stall (`fit did not converge: no step reduces
the residuals after N iterations`), where no attempted step did.

`curve_fit`, `curve_fit_bounded` and `curve_fit_with` share this solver.
They retain reverse-mode derivatives, `sigma` weights, the `vary` mask,
the raw residuals and `CurveFit.correlation()`. With `k` free parameters,
the residual variance is weighted chi-square divided by `m - k`. Covariance
uses the undamped triangular factor and the column scales, with zeros
for fixed parameters. A singular fit reports an identifiability error.
For arbitrary residuals, standard errors are optional and require an
interior, converged solution with positive residual degrees of freedom.
If the final step exhausts the budget, the last available Jacobian supplies
a local approximation.

`nnls(matrix, b, free)` uses the Lawson–Hanson active set. Each index in
`free` permits an unrestricted coefficient. The passive subproblem uses
the existing QR least-squares routine and must have full column rank.
Tied departures remove all nonpositive constrained coefficients. A column
that enters and leaves at zero remains blocked until the solution changes.

## Linear algebra and signal processing

`linalg.ComplexMatrix` stores a row-major `Array[Complex[F64]]` using
[ADR 0343](0343-packed-numeric-storage-and-complex-methods.md). Constructors
include `complex_from_rows`, `complex_from_real`, `complex_from_real_imag`,
`complex_zeros` and `complex_identity`. `transpose` and `adjoint` differ
by conjugation. `det_complex` uses pivoted elimination. `cholesky_complex`
requires a Hermitian positive-definite input.

`solve_complex`, `solve_complex_matrix`, `inv_complex`, `pinv_complex`,
`lstsq_complex` and `polar_complex` reuse real factorizations through the
block representation `[[A, -B], [B, A]]` of `A + iB`. This doubles both
dimensions. The 1,048,576-element matrix limit and the 65,536-element
factorization limit apply to expanded matrices. The pseudoinverse and
least squares take a relative singular-value cutoff. The complex polar
factor completes missing null directions in complex coordinates so that
even a singular square input admits a unitary factor. The real `polar`
uses the existing SVD. `solve_matrix` reuses one LU factorization for all
right-hand sides. `expm` uses scaling and squaring with a degree 13 diagonal
Padé approximant, solving the denominator system with `solve_matrix`.

`sparse.solve_pentadiagonal(diagonal, first, second, rhs)` stores the three
lower bands of lengths `n`, `n-1` and `n-2` for `n >= 3`. SPD Cholesky and
both substitutions take linear time and storage. `signal.asls(y, options)`
uses this solver for a uniformly spaced second-difference penalty.
`AslsOptions` defaults to `lambda = 1e5`, `p = 0.01` and 50 iterations.
Unstable weights at the limit produce an error.

`snip(y, half_window)` uses decreasing widths. `snip_with` accepts
`SnipOptions` with optional log-log-square-root compression, off by default.
Both baseline algorithms return the background and corrected signal.
`fwhm(x, y, peak)` interpolates the left and right crossings on corrected
values. `savgol_filter_xy(x, y, options)` fits discrete orthogonal polynomials
on centered, scaled, strictly increasing coordinates. One-sided windows
preserve the endpoints. `SavgolXyOptions` defaults to a five-point quadratic
and derivative order zero. `otsu_threshold(data, bins)` accepts finite
samples and returns the sample value for a constant input.

## Statistics, inference and optimization

`stats.linregress` rejects constant abscissas. Two distinct points have
zero standard errors and a nonconstant response has `r = ±1` and `p = 0`.
A constant response gives zero slope, zero errors, `r = 0`, `r² = 1` and
`p = 1`. `weighted_linregress(x, y, sigma)` takes known, independent positive
standard uncertainties in the response. It returns slope, intercept,
both standard errors, their covariance and chi-square. Common weight
normalization preserves the absolute error scale in the output.

`online_stats()` provides mergeable Welford moments. `ema_tracker(alpha)`
accepts `0 < alpha <= 1`. `online_linregress()` centers updates at the
first observation and supports inference from three pairs. `covariance`
and `cov_matrix` divide by the sample count minus `ddof`. `weibull_pdf`,
`weibull_cdf` and `weibull_ppf` take the variate or probability first,
then shape and scale. The inverse accepts probabilities in `[0, 1)`.

`gp.fit_sparse(x, y, inducing, kernel, noise)` fits a `SparseGaussianProcess`
with 1–256 supplied inducing points, for example existing k-means centroids.
It whitens the inducing covariance with relative diagonal jitter `1e-10`.
FITC adds the residual conditional variance at each observation to the
noise variance. This term matters when observations lie far from the
inducing set. `predict_one` and `predict` report latent mean and standard
deviation. Training requires `O(n m² + m³)` work for `m` inducing points.

`optimize.pareto_indices(values, maximize)` supports mixed objectives and
keeps tied indices in input order. `pareto_front(x, y)` minimizes every
objective. `hypervolume_2d(values, reference)` measures the exact union
of rectangles dominated by the supplied points up to the reference.

`uncertain.propagate_correlated(f, x, covariance)` checks symmetry and
positive semidefiniteness after scaling and propagates the reverse-mode
gradient to first order. `bootstrap_statistic(data, f, options)` returns
a 95% percentile interval. `sobol_sensitivity(f, lower, upper, options)`
assumes independent uniform inputs and uses centered Saltelli first-order
and Jansen total-order estimates. `SamplingOptions` defaults to 1,024
samples and SplitMix64 seed zero. Finite samples can yield estimates
outside the unit interval.

## Coordinates, graphs and data

`geometry.Vec2`, `Vec3` and `Quaternion` keep their maximum-component
scaling. `mat3` takes row-major entries. `transform3d(rotation, translation)`
applies a rotation then a translation. `a.compose(b)` applies `b` first.
`from_euler_zyx(yaw, pitch, roll)` uses radians and the product `Rz Ry Rx`.
`slerp` takes the shorter arc. `to_rotation_matrix`, `from_rotation_matrix`
and `rodrigues_rotation` use the same rotation convention. Spherical
coordinates use radius, polar angle from positive z and azimuth from
positive x. Cylindrical coordinates use radial distance, azimuth and z.
`convex_hull_3d` constructs triangular faces on scaled coordinates.
`lower_hull(x, y)` returns original indices in increasing x order.

`graph.astar(g, start, goal, heuristic)` reopens improved nodes. Supply
an admissible nonnegative heuristic that vanishes at the goal. A missing
route returns `Ok(None)`. `linear_sum_assignment(cost, maximize)` uses the
rectangular Hungarian algorithm. `interp.bspline_basis_row`,
`bspline_basis_matrix` and `bspline(control, u, degree)` use the Cox–de Boor
recursion with open uniform knots and include both endpoints of `[0, 1]`.

`units.dynamic_quantity(value, dim)` stores a coherent SI value and seven
integer exponents in `Dimension`. `from_unit` applies parsed scale and
offset and rejects epoch-bearing units. Typed conversions in both directions
cover meters, seconds, kilograms, kelvins, amperes, joules, pascals, volts
and hertz. Conversion to a built-in `Quantity` checks the dimension.

`csv.parse_xy_columns(text, x_col, y_col)` requires two complete pairs.
`parse_numeric_columns(text, min_cols)` returns complete rows of the modal
width as columns, preferring the wider width on a tie. These helpers read
simple instrument exports, including Fortran exponents and comment lines.
They split tabs before trimming individual cells. A leading tab leaves
column zero empty. The existing `data.read_csv_with` path already preserves
this field as `None` and has a separate regression fixture.

## Verification

Run `SHIKI=/path/to/shiki python3 tests/science-core/run.py` with a release
CLI embedding the phase 11.1 compiler. The runner forces Stage 0 for the
interpreter, clears external compiler overrides for the other targets and
disables Rust and Cargo during execution. It runs each fixture without a
cache on native, JS, WasmGC and WASI as well as the interpreter. A target
failure is printed and makes the runner exit unsuccessfully. Individual
fixture stems may follow the script name.

The [regression fixtures](../tests/science-core/) include cancellation,
near-dependent and bounded fits, tied NNLS columns, weighted and degenerate
regressions, rectangular and singular matrices, irregular grids, sparse GP
conditional variance, parser alignment and legacy scalar calls. The separate
`shiki compat --against specification/edition-2026.json` check covers built-in
methods. The frozen Stage 0 and the phase 11.1 compiler sources are unchanged.

### Phase 11.1 WasmGC coverage

The following fixtures still exercise compiler or host paths outside the
WasmGC subset of the phase 11.1 foundation. Keep running these cases in
the matrix so a compiler update can be checked against the same inputs.

| Fixture | Operation to support |
| --- | --- |
| `curve` | Reverse-mode `ad.grad` for the Edition 2026 curve model |
| `svd` | `Linear.svd` for real and complex polar factors, pseudoinverse and least squares |
| `learning` | Range mapping in k-means and the random integer intrinsic |
| `statistics` and `uncertainty` | Numeric Core lowering of `Quantity` in `std.stats` |
| `data` | The `Csv.columns` host call in `data.read_csv_with` |

The independent `fitting`, `matrix`, `pca`, `scaling` and `columns` fixtures
exercise the corresponding portable operations, including TSV alignment.
