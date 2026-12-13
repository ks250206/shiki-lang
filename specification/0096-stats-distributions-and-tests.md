# ADR 0096: Probability Distribution API, Hypothesis Tests, KDE, Bootstrap, and MCMC in `std.stats`

## Context

`std.stats` previously provided descriptive statistics (`mean`, `variance`, `std`, `sem`, `median`, `quantile`, `rank`), special functions (`ln_gamma`, `beta_inc`, `gamma_inc`), two CDF helpers (`normal_cdf`, `t_cdf`), t-tests (`ttest_1samp`, `ttest_ind`, `ttest_rel`), Pearson/Spearman correlation, and ordinary least-squares regression (`linregress`).

Scientific and data-analysis workflows require a unified probability distribution abstraction, standard parametric and non-parametric hypothesis tests, multiple-testing corrections, kernel density estimation, bootstrap resampling, and Markov chain Monte Carlo (MCMC) — all deterministic, pure-Shiki, portable across targets, and 100% backwards-compatible with Edition 2026.

## Decisions

### 1. Module Placement

All new traits, distribution structs, hypothesis tests, corrections, KDE, bootstrap, and MCMC functions live in `std.stats` (`crates/shiki-syntax/std/stats.shiki`), which imports only `std.random`. Keeping a single flat `std.stats` module matches the rest of the Shiki standard library (`STANDARD_MODULES` and `std_reference`) and requires no new import paths or Cargo/npm dependencies.

### 2. Common Probability Distribution Trait Hierarchy

We separate moment queries from continuous vs. discrete support into three **object-safe** traits (ADR 0080):

- **`Distribution`**:
  - `mean(self: Self) -> Result[F64, String]`
  - `variance(self: Self) -> Result[F64, String]`
- **`ContinuousDistribution`** (support on `F64`):
  - `pdf(self: Self, x: F64) -> Result[F64, String]`
  - `log_pdf(self: Self, x: F64) -> Result[F64, String]`
  - `cdf(self: Self, x: F64) -> Result[F64, String]`
  - `ppf(self: Self, p: F64) -> Result[F64, String]`
  - `sample(self: Self, rng: random.Rng) -> Result[(F64, random.Rng), String]`
- **`DiscreteDistribution`** (support on `Int`):
  - `pmf(self: Self, k: Int) -> Result[F64, String]`
  - `log_pmf(self: Self, k: Int) -> Result[F64, String]`
  - `cdf(self: Self, k: Int) -> Result[F64, String]`
  - `ppf(self: Self, p: F64) -> Result[Int, String]`
  - `sample(self: Self, rng: random.Rng) -> Result[(Int, random.Rng), String]`

**Rationale**:
- **Why `pmf`/`log_pmf` instead of unified `pdf` for discrete distributions?** Mathematically, discrete distributions define a probability *mass* function on `Int` (bounded in `[0, 1]`), whereas continuous distributions define a probability *density* function on `F64` (which may exceed 1). Separating `ContinuousDistribution` (`F64`) and `DiscreteDistribution` (`Int`) avoids an associated `type Support`, which would disable `dyn` trait objects under ADR 0080.
- **Zero method overlap & full object safety**: Every distribution implements `Distribution` plus either `ContinuousDistribution` or `DiscreteDistribution`, with zero method name collisions and zero non-receiver `Self` references. Callers can use both static bounds (`[D: stats.Distribution + stats.ContinuousDistribution]`) and heterogeneous trait objects (`Array[dyn stats.Distribution]`, `Array[dyn stats.ContinuousDistribution]`, `Array[dyn stats.DiscreteDistribution]`).
- **Fallible moments (`Result[F64, String]`)**: Distributions with undefined moments in parts of their parameter space (`StudentT` for `df <= 1` or `df <= 2`; `FDist` for `dfd <= 2` or `dfd <= 4`) return `Err(...)` instead of `NaN` or `Inf`.
- **Batch sampling**: Generic helpers `sample_continuous` and `sample_discrete` draw arrays deterministically from any `ContinuousDistribution` or `DiscreteDistribution` using `std.random.Rng`.

### 3. Implemented Distributions & Parameterizations

Every distribution is a checked `struct` with a runtime `invariant` (preventing construction with invalid or non-finite parameters) plus a validated factory function:

| Distribution | Struct / Factory | Parameterization |
| --- | --- | --- |
| Normal | `Normal` / `normal(mu, sigma)`, `standard_normal()` | Mean `mu`, std dev `sigma > 0` |
| Student-t | `StudentT` / `student_t(df)` | Degrees of freedom `df > 0` |
| Chi-squared | `Chi2` / `chi2(df)` | Degrees of freedom `df > 0` |
| F | `FDist` / `f_dist(dfn, dfd)` | Numerator `dfn > 0`, denominator `dfd > 0` |
| Gamma | `Gamma` / `gamma_dist(shape, rate)`, `gamma_scale(shape, scale)` | `shape > 0`, `rate > 0` (mean `shape / rate`; `gamma_scale` converts `rate = 1 / scale`) |
| Beta | `Beta` / `beta_dist(alpha, beta)` | `alpha > 0`, `beta > 0` on `[0, 1]` |
| Exponential | `Exponential` / `exponential(rate)` | `rate > 0` (mean `1 / rate`) |
| Log-Normal | `LogNormal` / `log_normal(mu, sigma)` | `ln(X) ~ Normal(mu, sigma^2)` (`sigma > 0`) |
| Uniform | `Uniform` / `uniform_dist(low, high)` | Continuous `[low, high]` with `low < high` |
| Binomial | `Binomial` / `binomial(n, p)` | `n >= 0`, `0 <= p <= 1`, support `{0, ..., n}` |
| Poisson | `Poisson` / `poisson(lambda)` | `lambda > 0`, support `{0, 1, ...}` |
| Geometric | `Geometric` / `geometric(p)` | `0 < p <= 1`, support `{1, 2, ...}` (trials until first success, matching `scipy.stats.geom`) |

**Finite-only boundary semantics**:
- Non-finite inputs (`NaN`, `±Inf`) always return `Err`.
- `pdf(x)` / `pmf(k)` returns `Ok(0.0)` for finite values outside support, and `Err` at poles where density diverges to `+Inf` (e.g. `Beta(0.5, 0.5).pdf(0.0)`).
- `log_pdf(x)` / `log_pmf(k)` returns `Err` whenever the probability density/mass is zero (avoiding non-finite `-Inf`).
- `cdf(x)` returns `Ok(0.0)` below support and `Ok(1.0)` above support.
- `ppf(p)` returns `Err` for `p` outside `[0, 1]` or when the quantile is infinite (`p == 0.0` for unbounded-below distributions, `p == 1.0` for unbounded-above distributions); finite endpoints return their exact support boundary (`min { x in support : CDF(x) >= p }`).
- `ppf` numerical accuracy: `Normal` uses Acklam's rational approximation refined with 2 Halley steps (~1e-15); `Gamma`/`Chi2` and `Beta`/`StudentT`/`FDist` use bracketed, geometrically-safeguarded Halley/Newton inversion of `gamma_inc_pq` and `beta_inc`; `Binomial`/`Poisson` use exact binary search over their closed-form `beta_inc`/`gamma_inc_q` CDFs.
- Sampling uses `std.random.Rng` (`SplitMix64`): Box–Muller (`Normal`), Marsaglia–Tsang (2000) (`Gamma`, `Chi2`, `Beta`, `StudentT`, `FDist`), exact inversion (`Exponential`, `Uniform`, `Geometric`, `Binomial`), and `Rng.next_poisson` (`Poisson`).

### 4. Statistical Hypothesis Tests

All new tests return `Result[Test, String]` using the existing Edition 2026 `Test { statistic, p_value, dof }` struct:

- **`chi2_gof(observed, expected)` / `chi2_gof_ddof(observed, expected, ddof)`**: Pearson chi-squared goodness-of-fit test; validates non-negative `observed`, positive `expected`, matching totals within `1e-8` relative tolerance, and positive `dof = k - 1 - ddof`.
- **`chi2_independence(table)` / `chi2_independence_with(table, yates)`**: Pearson chi-squared test on an `r x c` (`r, c >= 2`) contingency table with `dof = (r - 1)(c - 1)`. Default `chi2_independence` omits Yates' correction (matching `scipy.stats.chi2_contingency(table, correction=False)`); `yates = true` applies Yates' continuity correction for `2 x 2` tables.
- **`anova_oneway(groups)`**: One-way ANOVA F-test across `k >= 2` groups using Welford's single-pass variance accumulation. `Test.dof` stores the between-groups numerator degrees of freedom `k - 1` (the denominator `N - k` is determined by group sizes and used internally to compute the exact F-distribution p-value).
- **`mann_whitney_u(a, b)`**: Two-sided Mann–Whitney U test returning `U_1` and `dof = 0.0`. Uses exact DP when `n1 <= 8 && n2 <= 8` with no ties (matching SciPy's `method='auto'`), and normal approximation with tie correction and `0.5` continuity correction otherwise.
- **`wilcoxon(a, b)` / `wilcoxon_1samp(diffs)`**: Two-sided Wilcoxon signed-rank test dropping zero differences (`zero_method='wilcox'`), returning `W = min(W+, W-)` and `dof = 0.0`. Uses exact subset-sum DP when `n <= 25` with no ties, and normal approximation with tie correction (`correction=False`, matching SciPy's default) otherwise.
- **`kruskal_wallis(groups)`**: Kruskal–Wallis H test across `k >= 2` groups with tie correction and chi-squared (`dof = k - 1`) p-value. Rejects all-identical data (`Err`).
- **`ks_1samp[D: ContinuousDistribution](xs, dist)`**: One-sample two-sided Kolmogorov–Smirnov test against any `ContinuousDistribution` (including `dyn ContinuousDistribution`). Uses Marsaglia–Tsang–Wang (2003) exact matrix exponentiation for small samples (`n <= 40` and matrix dimension `<= 45`) and Stephens-adjusted Kolmogorov survival series otherwise; `dof = 0.0`.
- **`ks_2samp(a, b)`**: Two-sample two-sided Kolmogorov–Smirnov test handling ties exactly by advancing equal values together. Uses Hodges (1958) exact lattice path counting for `n1, n2 <= 50` and Stephens-adjusted Kolmogorov survival series otherwise; `dof = 0.0`.

### 5. Multiple-Testing Corrections, KDE, Bootstrap, and MCMC

- **Multiple-testing adjustments**: `bonferroni`, `holm` (step-down FWER), and `benjamini_hochberg` (step-up FDR), validating all inputs in `[0, 1]` and preserving input order.
- **Kernel Density Estimation**: `kde(xs, rule)` with `BandwidthRule` (`Scott`, `Silverman`, `Fixed(F64)`). `Scott` uses `s * n^(-1/5)` and `Silverman` uses `s * (3n / 4)^(-1/5)` (matching `scipy.stats.gaussian_kde`). `Kde` supports `evaluate`, `evaluate_many`, numerically stable `log_evaluate` (via log-sum-exp), exact Gaussian-mixture `cdf`, and `Rng`-based `sample`.
- **Bootstrap**: `bootstrap_ci(xs, statistic, resamples, confidence, rng)` computes nonparametric percentile confidence intervals and bootstrap standard error with full seed reproducibility via threaded `std.random.Rng`.
- **MCMC**:
  - `metropolis_hastings(log_density, initial, options, rng)`: random-walk isotropic Gaussian Metropolis–Hastings with configurable `samples`, `burn_in`, `thin`, `proposal_std`, explicit `Rng`, and clean rejection of out-of-support `Err` proposals.
  - `hmc(log_density, initial, options, rng)`: basic Hamiltonian Monte Carlo using Shiki's built-in reverse-mode automatic differentiation (`Array[F64].value_and_grad`) with fixed leapfrog step size, fixed leapfrog steps, and identity mass matrix. Targets without reverse-mode autodiff (such as `--target js`) still lower all other `std.stats` APIs cleanly via tree-shaking.
  - **Deferred phase (NUTS / adaptive HMC)**: No-U-Turn Sampling (NUTS), dual-averaging step-size adaptation, and diagonal/dense mass-matrix warmup adaptation are deferred to a future ADR once multi-chain diagnostics (split-Rhat, ESS) and autodiff-friendly special functions are stabilized.

### 6. Physical Units (`Quantity`) Policy

Shiki's `Quantity[F64, U]` enforces dimensional homogeneity statically (`SHK-T010`), and unit expressions are compile-time dimensions rather than generic type parameters:

- Test statistics (`t`, `F`, `chi2`, `U`, `W`, `H`, `D`), p-values, probabilities, and standardized quantiles are **dimensionless** (`Quantity[F64, One]` / `F64`).
- Callers testing samples with physical units `Quantity[F64, U]` explicitly project every sample to a common unit `U` via `.to(U)` (e.g. `xs.iter().map(fn(q: Quantity[F64, Volt]) { q.to(Volt) }).collect()`). Shiki's type checker statically rejects mixing incompatible dimensions (such as `Meter` and `Second`) before any projection can happen, and scale-invariant tests (`ttest_ind`, `anova_oneway`, `mann_whitney_u`, `kruskal_wallis`, `ks_2samp`) yield identical dimensionless test statistics regardless of SI prefix (`Milli[Volt]` vs. `Volt`).
- `from_dimensionless(xs: Array[Quantity[F64, One]]) -> Result[Array[F64], String]` and `as_dimensionless(x: F64) -> Result[Quantity[F64, One], String]` provide direct conversion for dimensionless quantities and test statistics.

## Consequences

- **Edition 2026 compatibility**: Zero existing signatures, structs, or behaviors in `std.stats` are altered; `shiki compat --against specification/edition-2026.json` remains 100% compatible.
- **Zero new dependencies**: Pure Shiki implementation works across interpreter, native, WASM, and JavaScript targets without adding Cargo or npm crates.
- **Determinism**: Every stochastic routine (`sample`, `kde.sample`, `bootstrap_ci`, `metropolis_hastings`, `hmc`) takes and returns an immutable `std.random.Rng`, guaranteeing bit-exact seed reproducibility.
