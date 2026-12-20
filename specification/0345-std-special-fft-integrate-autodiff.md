# ADR 0345 — Special functions, spectral transforms, quadrature and forward differentiation

Accepted for v0.9.0.

[Issue #562](https://github.com/ks250206/shiki-lang/issues/562) covers Phase 11.2
of [#558](https://github.com/ks250206/shiki-lang/issues/558). The numerical
reference is [shiki-ext/science at b959f79](https://github.com/ks250206/shiki-ext/tree/b959f79/science/src).
The four modules are ordinary Shiki sources. They use the packed arrays and
complex arithmetic of [ADR 0343](0343-packed-numeric-storage-and-complex-methods.md)
and preserve the Edition 2026 built-in signatures.

## Decision

Each domain has an explicit import. Functions shared with an established
module forward to its implementation, preserving its argument order, result
type and error handling. The forwarding declarations also expose the names
to the self-hosted resolver and to `shiki doc`.

| Import | Owns | Uses |
| --- | --- | --- |
| `std.special` | Bessel and Faddeeva functions, Voigt profiles, inverse error functions, Fermi–Dirac and Boys integrals, digamma and orthogonal polynomials | `std.math` for error, gamma, beta and regularized incomplete functions, `std.numeric.quad` for adaptive integration |
| `std.fft` | Spectral transforms, plans, frequency bins and Kaiser windows | Built-in one-dimensional transforms, `std.dsp` for Hann, Hamming and Blackman windows, `std.special.i0e` for Kaiser |
| `std.integrate` | Reusable high-order rules, rectangular and spherical integration, sampled Simpson integration | `std.numeric` for adaptive, composite Simpson and trapezoidal integration |
| `std.autodiff` | Explicit forward-mode tangents and dense or sparse Jacobians | `std.linalg.Matrix` for dense results and `std.numeric.csr_mul` for compressed rows |

### Special functions

`bessel_jn(n, x)` uses upward recurrence for `|x| > n` at positive orders.
In the downward branch, Miller normalization rescales both working values,
the requested term and the even-order sum together. For `bessel_in`, the
ratio to I₀ is accumulated in logarithmic form, so I₀ can overflow while
the requested order remains representable. J and I respect integer parity.
The real Y and K functions require positive arguments. J, Y and K tend to
zero at positive infinity. I diverges, with the sign set by parity at
negative infinity.

`wofz` returns a `Complex[F64]`. The rational approximation in the upper
half-plane switches to a continued fraction far from the origin. Reflection
gives the lower half-plane. `voigt_profile` uses a Gaussian standard deviation
and a Lorentzian half-width. Either width may vanish individually.

`erfinv` solves directly for the signed argument near zero. In the tails it
uses `erfcinv` on the complementary probability. Near one, `erfcinv`
solves for `1 - y` directly. In the extreme tail it compares logarithms
using `erfcx` to retain precision for subnormal probabilities. Both
functions exclude the endpoints of their real finite domains. `fermi_dirac(j, eta)` divides
the integral by Γ(j + 1), with finite j > −1 and finite eta. The change
of variable near zero removes the integrable singularity at negative orders.
For large orders the quadrature integrates a scaled density relative to
its peak and restores the normalization in log space.

### Spectra

Use `fft2` and `fft3` on rectangular arrays of packed complex rows. The
inverse transforms apply the one-dimensional inverse normalization along
each axis. `rfft2` and `rfft3` first transform the last axis and retain
`floor(n / 2) + 1` bins. The inverse undoes the outer axes before Hermitian
completion. Pass the original final width to `irfft2` or `irfft3`, since two
different widths can have the same one-sided length.

`fftfreq` and `rfftfreq` return cycles per unit of sample spacing.
`fftshift` and `ifftshift` use complementary offsets for odd lengths.
`FftPlan` checks a fixed transform length. The runtime manages the actual
FFT workspace. DCT and DST are type II with an optional orthonormal scaling.
`hilbert` returns the analytic signal. `czt` evaluates the contour
`z[k] = a / w^k` by FFT convolution.

`kramers_kronig` integrates the positive-frequency dispersion relation on
the supplied finite window. It subtracts the singular value, uses the local
derivative at the pole and integrates the subtracted term analytically.
The caller supplies the additive offset. No contribution is assumed outside
the measured window. The regression uses the imaginary part `w / (1 + w²)`
of a unit-width Lorentzian response. On [0, B], the exact real part at
an interior frequency x, before adding the offset, is

```text
(2 atan(B) + x ln((B - x) / (B + x))) / (π (1 + x²)).
```

### Integration

`quad`, `quad_error` and `simpson` take a callable first.
`trapezoid(x, y)`, `cumulative_trapezoid(x, y)` and
`simpson_samples(x, y)` take coordinates first, following
[ADR 0067](0067-stdlib-api.md). The sampled Simpson rule accepts a strictly
monotone irregular grid. The last unpaired interval uses the final three
points.

The node constructors accept 1 through 512 points. `Rule.apply` uses the
rule's own measure. Legendre and Clenshaw–Curtis use unit weight on [−1, 1].
`Rule.interval` maps these rules to a finite oriented interval. Hermite
uses exp(−x²) on the real line and generalized Laguerre uses x^α exp(−x)
on the positive half-line for α > −1. The Gaussian rules use the first
eigenvector components of a symmetric tridiagonal Jacobi matrix.
`dblquad` applies the same Legendre rule along both axes, passing `f(x, y)`.
Lebedev grid weights sum to 4π, so integrating a constant gives its integral
over the unit sphere.

### Differentiation

`std.autodiff` occupies the name reserved by SPECIFICATION.md §9.1.
`Dual.new(value, tangent)` carries one directional derivative. A zero seed
at a finite square root or power result stays zero, even when the local
derivative at zero is singular. `forward_diff` seeds one scalar, `jvp`
computes a Jacobian-vector product in one sweep and `forward_jacobian`
seeds one column per sweep. `forward_gradient` specializes the latter to
a scalar result. These functions accept code written in terms of `Dual`.

Use the language's built-in `grad` or `value_and_grad` on an ordinary
scalar loss for reverse-mode differentiation. Use `hvp` for a Hessian-vector
product. The built-ins own the differentiation tape and its limits.
The forward module uses ordinary values and allocates no reverse-mode tape.

For `sparse_jacobian`, supply every potentially nonzero column index once
per output row. The greedy coloring prevents two columns in the same row
from sharing a seed. One sweep per color fills a `SparseJacobian` with
compressed row offsets, column indices and values in the supplied order.
The caller is responsible for completeness of the pattern. Duplicate and
out-of-range indices and inconsistent row counts are errors. The portable
result provides `mul_vec`. On hosts supporting the Linear solvers, pass its
five fields to `std.sparse.csr` for a solver matrix. This keeps the solver
intrinsics out of forward-mode programs on WebAssembly.

## Registration and verification

[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) freezes
the seed linker. The interpreter's `extra_std` registry extends the bundled
source iterator used by the CLI, compiler host, notebook, assist and
reference generator. The Stage 0 file reader falls back only on a missing
file. Stage 2 already requests dotted standard paths through its standard
and provider reads. The host also accepts a dotted module name as the
argument to `shiki doc`.

The WasmGC emitter uses the existing floating-point printer and capture
buffer for `F64.to_string()`, including error messages in adaptive quadrature.
The Rust WasmGC emitter tests infinity by comparing the absolute value to
positive infinity, as in the self-hosted emitter.

Run `cargo test --release --locked -p shiki-cli --test suite numerical_standard_modules`
with the Stage 0 CLI or with `SHIKI_STAGE2_BIN` pointing to Stage 2.
Each fixture in `tests/science` exposes the same assertions to `shiki test`
and to the interpreter, native, JavaScript, WasmGC and WASI runners.
