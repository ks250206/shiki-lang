//! Reference verification tests for ADR 0096 (`std.stats` probability distributions,
//! hypothesis tests, multiple-testing corrections, KDE, bootstrap, MCMC, and Quantity policy).
//! Reference values match SciPy (`scipy.stats`) analytical formulas on the same inputs.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(src: &str) -> Result<String, shiki_syntax::Diagnostic> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn verify(src: &str) {
    assert_eq!(run(src).unwrap(), "");
}

const HELPERS: &str = r#"
import std.stats as stats
import std.random as random

fn close(actual: F64, expected: F64, tol: F64) -> Bool {
  (actual - expected).abs() <= tol * (1.0 + expected.abs())
}
"#;

#[test]
fn continuous_distributions_match_reference_values_and_roundtrip_ppf() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  // Normal(2.5, 1.5)
  let n = stats.normal(2.5, 1.5).unwrap()
  assert close(n.mean().unwrap(), 2.5, 1.0e-15)
  assert close(n.variance().unwrap(), 2.25, 1.0e-15)
  assert close(n.pdf(3.2).unwrap(), 0.238522286111979, 1.0e-12)
  assert close(n.log_pdf(3.2).unwrap(), 0.238522286111979.ln(), 1.0e-12)
  assert close(n.cdf(3.2).unwrap(), 0.67963080909873, 1.0e-12)
  for p in [1.0e-6, 0.025, 0.25, 0.5, 0.75, 0.975, 1.0 - 1.0e-6] {{
    let x = n.ppf(p).unwrap()
    assert close(n.cdf(x).unwrap(), p, 1.0e-12)
  }}
  let sn = stats.standard_normal()
  assert close(sn.ppf(0.975).unwrap(), 1.959963984540054, 1.0e-12)

  // StudentT(df = 5.0)
  let st = stats.student_t(5.0).unwrap()
  assert st.mean().unwrap() == 0.0
  assert close(st.variance().unwrap(), 5.0 / 3.0, 1.0e-15)
  assert close(st.pdf(1.5).unwrap(), 0.124517344646355, 1.0e-12)
  assert close(st.cdf(1.5).unwrap(), 0.903048159878763, 1.0e-12)
  for p in [0.01, 0.1, 0.5, 0.9, 0.99] {{
    let x = st.ppf(p).unwrap()
    assert close(st.cdf(x).unwrap(), p, 1.0e-11)
  }}
  // Cauchy (df = 1) and df = 2 moment boundaries & closed-form ppf
  let t1 = stats.student_t(1.0).unwrap()
  assert t1.mean().is_err() && t1.variance().is_err()
  assert close(t1.ppf(0.75).unwrap(), 1.0, 1.0e-14)
  let t2 = stats.student_t(2.0).unwrap()
  assert t2.mean().unwrap() == 0.0 && t2.variance().is_err()
  assert close(t2.cdf(t2.ppf(0.8).unwrap()).unwrap(), 0.8, 1.0e-12)

  // Chi2(df = 4.0)
  let c2 = stats.chi2(4.0).unwrap()
  assert c2.mean().unwrap() == 4.0 && c2.variance().unwrap() == 8.0
  assert close(c2.pdf(3.5).unwrap(), 0.15205220051914, 1.0e-12)
  assert close(c2.cdf(3.5).unwrap(), 0.522121655511276, 1.0e-12)
  assert c2.pdf(-1.0).unwrap() == 0.0 && c2.cdf(-1.0).unwrap() == 0.0
  assert c2.ppf(0.0).unwrap() == 0.0
  for p in [0.01, 0.25, 0.5, 0.95, 0.99] {{
    assert close(c2.cdf(c2.ppf(p).unwrap()).unwrap(), p, 1.0e-12)
  }}

  // FDist(dfn = 5.0, dfd = 10.0)
  let fd = stats.f_dist(5.0, 10.0).unwrap()
  assert close(fd.mean().unwrap(), 10.0 / 8.0, 1.0e-15)
  assert close(fd.variance().unwrap(), 2.0 * 100.0 * 13.0 / (5.0 * 64.0 * 6.0), 1.0e-15)
  assert close(fd.pdf(2.0).unwrap(), 0.162005742180115, 1.0e-12)
  assert close(fd.cdf(2.0).unwrap(), 0.835805049100261, 1.0e-12)
  assert fd.ppf(0.0).unwrap() == 0.0
  for p in [0.05, 0.25, 0.5, 0.9, 0.95] {{
    assert close(fd.cdf(fd.ppf(p).unwrap()).unwrap(), p, 1.0e-11)
  }}
  assert stats.f_dist(5.0, 2.0).unwrap().mean().is_err()
  assert stats.f_dist(5.0, 4.0).unwrap().variance().is_err()

  // Gamma(shape = 3.0, rate = 2.0) and gamma_scale
  let g = stats.gamma_dist(3.0, 2.0).unwrap()
  let gs = stats.gamma_scale(3.0, 0.5).unwrap()
  assert g.rate == gs.rate
  assert close(g.mean().unwrap(), 1.5, 1.0e-15)
  assert close(g.variance().unwrap(), 0.75, 1.0e-15)
  assert close(g.pdf(1.2).unwrap(), 0.522535410947016, 1.0e-12)
  assert close(g.cdf(1.2).unwrap(), 0.43029125334249, 1.0e-12)
  for p in [0.01, 0.25, 0.5, 0.9, 0.99] {{
    assert close(g.cdf(g.ppf(p).unwrap()).unwrap(), p, 1.0e-12)
  }}
  // Small shape < 1 ppf round-trip
  let g_small = stats.gamma_dist(0.3, 1.0).unwrap()
  for p in [0.01, 0.5, 0.95] {{
    assert close(g_small.cdf(g_small.ppf(p).unwrap()).unwrap(), p, 1.0e-11)
  }}

  // Beta(alpha = 2.5, beta = 5.0)
  let b = stats.beta_dist(2.5, 5.0).unwrap()
  assert close(b.mean().unwrap(), 2.5 / 7.5, 1.0e-15)
  assert close(b.variance().unwrap(), (2.5 * 5.0) / (7.5 * 7.5 * 8.5), 1.0e-15)
  assert close(b.pdf(0.3).unwrap(), 2.31397900036607, 1.0e-12)
  assert close(b.cdf(0.3).unwrap(), 0.458996616692894, 1.0e-12)
  assert b.pdf(-0.1).unwrap() == 0.0 && b.pdf(1.1).unwrap() == 0.0
  assert b.cdf(-0.1).unwrap() == 0.0 && b.cdf(1.1).unwrap() == 1.0
  assert b.ppf(0.0).unwrap() == 0.0 && b.ppf(1.0).unwrap() == 1.0
  for p in [0.01, 0.25, 0.5, 0.75, 0.99] {{
    assert close(b.cdf(b.ppf(p).unwrap()).unwrap(), p, 1.0e-12)
  }}

  // Exponential(rate = 1.5)
  let e = stats.exponential(1.5).unwrap()
  assert close(e.mean().unwrap(), 1.0 / 1.5, 1.0e-15)
  assert close(e.variance().unwrap(), 1.0 / 2.25, 1.0e-15)
  assert close(e.pdf(0.8).unwrap(), 0.451791317868303, 1.0e-12)
  assert close(e.cdf(0.8).unwrap(), 0.698805788087798, 1.0e-12)
  assert e.ppf(0.0).unwrap() == 0.0
  assert close(e.cdf(e.ppf(0.9).unwrap()).unwrap(), 0.9, 1.0e-14)

  // LogNormal(mu = 0.5, sigma = 0.4)
  let ln = stats.log_normal(0.5, 0.4).unwrap()
  assert close(ln.mean().unwrap(), (0.5 + 0.08).exp(), 1.0e-14)
  assert close(ln.variance().unwrap(), ((0.16).exp() - 1.0) * (1.16).exp(), 1.0e-14)
  assert close(ln.pdf(2.0).unwrap(), 0.443802466358175, 1.0e-12)
  assert close(ln.cdf(2.0).unwrap(), 0.68540525058859, 1.0e-12)
  assert ln.pdf(0.0).unwrap() == 0.0 && ln.cdf(0.0).unwrap() == 0.0
  assert ln.ppf(0.0).unwrap() == 0.0
  assert close(ln.cdf(ln.ppf(0.85).unwrap()).unwrap(), 0.85, 1.0e-12)

  // Uniform(-2.0, 6.0)
  let u = stats.uniform_dist(-2.0, 6.0).unwrap()
  assert close(u.mean().unwrap(), 2.0, 1.0e-15)
  assert close(u.variance().unwrap(), 64.0 / 12.0, 1.0e-15)
  assert close(u.pdf(0.0).unwrap(), 0.125, 1.0e-15)
  assert close(u.log_pdf(0.0).unwrap(), -(8.0).ln(), 1.0e-15)
  assert u.pdf(-3.0).unwrap() == 0.0 && u.pdf(7.0).unwrap() == 0.0
  assert close(u.cdf(0.0).unwrap(), 0.25, 1.0e-15)
  assert u.ppf(0.0).unwrap() == -2.0 && u.ppf(1.0).unwrap() == 6.0
  assert close(u.ppf(0.25).unwrap(), 0.0, 1.0e-15)
}}
"#
    ));
}

#[test]
fn discrete_distributions_match_reference_values() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  // Binomial(10, 0.3)
  let b = stats.binomial(10, 0.3).unwrap()
  assert close(b.mean().unwrap(), 3.0, 1.0e-15)
  assert close(b.variance().unwrap(), 2.1, 1.0e-15)
  assert close(b.pmf(3).unwrap(), 0.266827932, 1.0e-11)
  assert close(b.log_pmf(3).unwrap(), 0.266827932.ln(), 1.0e-11)
  assert close(b.cdf(3).unwrap(), 0.6496107184, 1.0e-11)
  assert b.pmf(-1).unwrap() == 0.0 && b.pmf(11).unwrap() == 0.0
  assert b.cdf(-1).unwrap() == 0.0 && b.cdf(10).unwrap() == 1.0
  assert b.ppf(0.0).unwrap() == 0 && b.ppf(1.0).unwrap() == 10
  assert b.ppf(b.cdf(3).unwrap()).unwrap() == 3
  assert b.ppf(0.6496107183).unwrap() == 3
  assert b.ppf(0.6496107185).unwrap() == 4
  // Degenerate p = 0 and p = 1
  let b0 = stats.binomial(5, 0.0).unwrap()
  assert b0.pmf(0).unwrap() == 1.0 && b0.pmf(1).unwrap() == 0.0 && b0.ppf(0.5).unwrap() == 0
  let b1 = stats.binomial(5, 1.0).unwrap()
  assert b1.pmf(5).unwrap() == 1.0 && b1.pmf(4).unwrap() == 0.0 && b1.ppf(0.5).unwrap() == 5

  // Poisson(4.5)
  let po = stats.poisson(4.5).unwrap()
  assert po.mean().unwrap() == 4.5 && po.variance().unwrap() == 4.5
  assert close(po.pmf(3).unwrap(), 0.168717884924555, 1.0e-12)
  assert close(po.log_pmf(3).unwrap(), 0.168717884924555.ln(), 1.0e-12)
  assert close(po.cdf(3).unwrap(), 0.342295955834591, 1.0e-12)
  assert po.pmf(-1).unwrap() == 0.0 && po.cdf(-1).unwrap() == 0.0
  assert po.ppf(0.0).unwrap() == 0
  assert po.ppf(po.cdf(3).unwrap()).unwrap() == 3
  assert po.ppf(0.34229595583459).unwrap() == 3
  assert po.ppf(0.35).unwrap() == 4

  // Geometric(0.25) on {{1, 2, ...}}
  let g = stats.geometric(0.25).unwrap()
  assert close(g.mean().unwrap(), 4.0, 1.0e-15)
  assert close(g.variance().unwrap(), 12.0, 1.0e-15)
  assert close(g.pmf(3).unwrap(), 0.140625, 1.0e-15)
  assert close(g.log_pmf(3).unwrap(), 0.140625.ln(), 1.0e-14)
  assert close(g.cdf(3).unwrap(), 0.578125, 1.0e-15)
  assert g.pmf(0).unwrap() == 0.0 && g.cdf(0).unwrap() == 0.0
  assert g.ppf(0.0).unwrap() == 1
  assert g.ppf(0.578125).unwrap() == 3
  assert g.ppf(0.58).unwrap() == 4
  let g1 = stats.geometric(1.0).unwrap()
  assert g1.pmf(1).unwrap() == 1.0 && g1.pmf(2).unwrap() == 0.0 && g1.ppf(1.0).unwrap() == 1
}}
"#
    ));
}

#[test]
fn trait_polymorphism_dyn_dispatch_and_deterministic_sampling() {
    verify(&format!(
        r#"{HELPERS}
fn check_generic_cont[D: stats.Distribution + stats.ContinuousDistribution](d: D, x: F64) -> Result[(F64, F64), String] {{
  let m = d.mean()?
  let c = d.cdf(x)?
  Ok((m, c))
}}

fn main() {{
  let n = stats.normal(2.0, 0.5).unwrap()
  let g = stats.gamma_dist(4.0, 2.0).unwrap()
  let e = stats.exponential(0.5).unwrap()
  let po = stats.poisson(2.0).unwrap()
  let bn = stats.binomial(4, 0.5).unwrap()

  // Static generic bounds
  let (nm, nc) = check_generic_cont(n, 2.0).unwrap()
  assert close(nm, 2.0, 1.0e-15) && close(nc, 0.5, 1.0e-14)

  // Dynamic dispatch via Array[dyn Distribution] mixing continuous & discrete
  let all_dists: Array[dyn stats.Distribution] = [n, g, e, po, bn]
  for d in all_dists {{
    assert close(d.mean().unwrap(), 2.0, 1.0e-14)
  }}

  // Dynamic dispatch via Array[dyn ContinuousDistribution]
  let conts: Array[dyn stats.ContinuousDistribution] = [
    n,
    stats.student_t(5.0).unwrap(),
    stats.chi2(4.0).unwrap(),
    stats.f_dist(5.0, 10.0).unwrap(),
    g,
    stats.beta_dist(2.0, 3.0).unwrap(),
    e,
    stats.log_normal(0.0, 0.5).unwrap(),
    stats.uniform_dist(0.0, 4.0).unwrap(),
  ]
  let mut r = random.rng(42)
  for d in conts {{
    let (v, next) = d.sample(r).unwrap()
    assert v.is_finite()
    assert d.cdf(v).unwrap() >= 0.0 && d.cdf(v).unwrap() <= 1.0
    r = next
  }}

  // Dynamic dispatch via Array[dyn DiscreteDistribution]
  let discs: Array[dyn stats.DiscreteDistribution] = [
    bn,
    po,
    stats.geometric(0.4).unwrap(),
  ]
  for d in discs {{
    let (k, next) = d.sample(r).unwrap()
    assert d.pmf(k).unwrap() > 0.0
    r = next
  }}

  // Deterministic reproducibility and empirical moment agreement
  let (xs1, r1) = stats.sample_continuous(stats.gamma_dist(3.0, 1.5).unwrap(), 1500, random.rng(1234)).unwrap()
  let (xs2, r2) = stats.sample_continuous(stats.gamma_dist(3.0, 1.5).unwrap(), 1500, random.rng(1234)).unwrap()
  assert xs1 == xs2 && r1.state() == r2.state()
  assert (stats.mean(xs1).unwrap() - 2.0).abs() < 0.12
  assert (stats.variance(xs1, 1).unwrap() - (4.0 / 3.0)).abs() < 0.2

  let (ks1, rk1) = stats.sample_discrete(stats.binomial(12, 0.4).unwrap(), 1000, random.rng(99)).unwrap()
  let (ks2, rk2) = stats.sample_discrete(stats.binomial(12, 0.4).unwrap(), 1000, random.rng(99)).unwrap()
  assert ks1 == ks2 && rk1.state() == rk2.state()
  let ksf = ks1.iter().map(fn(k: Int) {{ k.to_f64() }}).collect()
  assert (stats.mean(ksf).unwrap() - 4.8).abs() < 0.2

  let (gs1, _) = stats.sample_discrete(stats.geometric(0.25).unwrap(), 1000, random.rng(77)).unwrap()
  let gsf = gs1.iter().map(fn(k: Int) {{ k.to_f64() }}).collect()
  assert (stats.mean(gsf).unwrap() - 4.0).abs() < 0.3
}}
"#
    ));
}

#[test]
fn hypothesis_tests_match_scipy_reference_values() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  // 1. Chi-squared goodness of fit
  let gof = stats.chi2_gof([16.0, 18.0, 16.0, 14.0, 12.0, 12.0], [16.0, 16.0, 16.0, 16.0, 16.0, 8.0]).unwrap()
  assert close(gof.statistic, 3.5, 1.0e-14)
  assert close(gof.p_value, 0.623387627749582, 1.0e-12)
  assert gof.dof == 5.0
  let gof_d1 = stats.chi2_gof_ddof([16.0, 18.0, 16.0, 14.0, 12.0, 12.0], [16.0, 16.0, 16.0, 16.0, 16.0, 8.0], 1).unwrap()
  assert gof_d1.dof == 4.0 && close(gof_d1.statistic, 3.5, 1.0e-14)

  // 2. Chi-squared independence (2x3 and 2x2 with/without Yates)
  let c23 = stats.chi2_independence([[10.0, 20.0, 30.0], [20.0, 15.0, 25.0]]).unwrap()
  assert close(c23.statistic, 4.5021645021645, 1.0e-12)
  assert close(c23.p_value, 0.105285217840091, 1.0e-12)
  assert c23.dof == 2.0
  let c22 = stats.chi2_independence([[12.0, 5.0], [6.0, 17.0]]).unwrap()
  assert close(c22.statistic, 7.82143687514531, 1.0e-12)
  assert close(c22.p_value, 0.00516301321320259, 1.0e-12)
  assert c22.dof == 1.0
  let c22y = stats.chi2_independence_with([[12.0, 5.0], [6.0, 17.0]], true).unwrap()
  assert close(c22y.statistic, 6.12674055129298, 1.0e-12)
  assert close(c22y.p_value, 0.0133152129083652, 1.0e-12)

  // 3. One-way ANOVA
  let anova = stats.anova_oneway([
    [23.0, 25.0, 27.0, 24.0],
    [30.0, 32.0, 29.0, 31.0, 33.0],
    [21.0, 22.0, 20.0, 23.0],
  ]).unwrap()
  assert close(anova.statistic, 44.6194331983806, 1.0e-12)
  assert close(anova.p_value, 1.03894133790996e-5, 1.0e-10)
  assert anova.dof == 2.0
  assert anova.is_significant(0.001).unwrap()

  // 4. Mann-Whitney U (exact small untied, asymptotic with ties, identical samples)
  let mwe = stats.mann_whitney_u([1.0, 2.0, 3.0, 5.0], [4.0, 6.0, 7.0, 8.0, 9.0]).unwrap()
  assert close(mwe.statistic, 1.0, 1.0e-15)
  assert close(mwe.p_value, 0.0317460317460317, 1.0e-13)
  assert mwe.dof == 0.0
  let mwa = stats.mann_whitney_u(
    [1.0, 2.0, 2.0, 3.0, 4.0, 5.0, 5.0, 6.0, 7.0],
    [5.0, 6.0, 7.0, 8.0, 8.0, 9.0, 10.0, 11.0, 12.0],
  ).unwrap()
  assert close(mwa.statistic, 5.0, 1.0e-15)
  assert close(mwa.p_value, 0.00191302577133387, 1.0e-12)
  let mwid = stats.mann_whitney_u([2.0, 2.0, 2.0], [2.0, 2.0, 2.0]).unwrap()
  assert close(mwid.statistic, 4.5, 1.0e-15) && mwid.p_value == 1.0

  // 5. Wilcoxon signed-rank (exact untied dropping zero, asymptotic with ties)
  let we = stats.wilcoxon(
    [10.0, 12.0, 15.0, 20.0, 22.0, 25.0, 30.0],
    [8.5, 11.0, 15.0, 16.0, 19.0, 21.5, 25.0],
  ).unwrap()
  assert we.statistic == 0.0
  assert close(we.p_value, 0.03125, 1.0e-14)
  assert we.dof == 0.0
  let wa = stats.wilcoxon(
    [125.0, 115.0, 130.0, 140.0, 140.0, 115.0, 140.0, 125.0, 140.0, 135.0],
    [110.0, 122.0, 125.0, 120.0, 140.0, 124.0, 123.0, 137.0, 135.0, 145.0],
  ).unwrap()
  assert close(wa.statistic, 18.0, 1.0e-15)
  assert close(wa.p_value, 0.593630591442529, 1.0e-12)

  // 6. Kruskal-Wallis H with ties
  let kw = stats.kruskal_wallis([
    [1.0, 2.0, 2.0, 3.0],
    [4.0, 5.0, 5.0, 6.0],
    [7.0, 8.0, 9.0],
  ]).unwrap()
  assert close(kw.statistic, 8.9908256880734, 1.0e-12)
  assert close(kw.p_value, 0.0111600722946279, 1.0e-12)
  assert kw.dof == 2.0

  // 7. One-sample KS (exact small-n, also via dyn ContinuousDistribution, plus large-n asymptotic)
  let ks1 = stats.ks_1samp([-1.2, -0.5, 0.1, 0.4, 0.9, 1.4], stats.standard_normal()).unwrap()
  assert close(ks1.statistic, 0.206494503943696, 1.0e-12)
  assert close(ks1.p_value, 0.916605286951078, 1.0e-11)
  let dyn_norm: dyn stats.ContinuousDistribution = stats.standard_normal()
  let ks1_dyn = stats.ks_1samp([-1.2, -0.5, 0.1, 0.4, 0.9, 1.4], dyn_norm).unwrap()
  assert close(ks1_dyn.statistic, ks1.statistic, 1.0e-15)
  assert close(ks1_dyn.p_value, ks1.p_value, 1.0e-15)
  // Large-n asymptotic path detects shifted mean strongly
  let (shifted, _) = stats.sample_continuous(stats.normal(2.0, 1.0).unwrap(), 80, random.rng(7)).unwrap()
  let ks1_big = stats.ks_1samp(shifted, stats.standard_normal()).unwrap()
  assert ks1_big.p_value < 1.0e-6

  // 8. Two-sample KS (exact small-n, ties, and large-n asymptotic)
  let ks2 = stats.ks_2samp([1.0, 2.0, 3.0, 4.0, 5.0], [3.5, 4.5, 5.5, 6.5, 7.5, 8.5]).unwrap()
  assert close(ks2.statistic, 2.0 / 3.0, 1.0e-14)
  assert close(ks2.p_value, 0.108225108225108, 1.0e-12)
  let ks2_tie = stats.ks_2samp([1.0, 1.0, 2.0, 2.0], [1.0, 2.0, 2.0, 2.0]).unwrap()
  assert close(ks2_tie.statistic, 0.25, 1.0e-15)
  let (g_a, r_a) = stats.sample_continuous(stats.normal(0.0, 1.0).unwrap(), 70, random.rng(11)).unwrap()
  let (g_b, _) = stats.sample_continuous(stats.normal(1.2, 1.0).unwrap(), 70, r_a).unwrap()
  assert stats.ks_2samp(g_a, g_b).unwrap().p_value < 1.0e-4
}}
"#
    ));
}

#[test]
fn multiple_testing_kde_bootstrap_and_mcmc() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  // Multiple-testing corrections (unsorted input to verify order preservation)
  let ps = [0.039, 0.005, 0.25, 0.011, 0.041]
  let bonf = stats.bonferroni(ps).unwrap()
  assert close(bonf[0], 0.195, 1.0e-14) && close(bonf[1], 0.025, 1.0e-14) && bonf[2] == 1.0
  assert close(bonf[3], 0.055, 1.0e-14) && close(bonf[4], 0.205, 1.0e-14)
  let hm = stats.holm(ps).unwrap()
  assert close(hm[0], 0.117, 1.0e-14) && close(hm[1], 0.025, 1.0e-14) && close(hm[2], 0.25, 1.0e-14)
  assert close(hm[3], 0.044, 1.0e-14) && close(hm[4], 0.117, 1.0e-14)
  let bh = stats.benjamini_hochberg(ps).unwrap()
  assert close(bh[0], 0.05125, 1.0e-14) && close(bh[1], 0.025, 1.0e-14) && close(bh[2], 0.25, 1.0e-14)
  assert close(bh[3], 0.0275, 1.0e-14) && close(bh[4], 0.05125, 1.0e-14)

  // KDE (Scott, Silverman, Fixed)
  let xs = [1.0, 2.0, 2.5, 3.0, 4.5, 5.0]
  let k_scott = stats.kde(xs, stats.Scott).unwrap()
  assert close(k_scott.bandwidth, 1.05982379971406, 1.0e-12)
  assert close(k_scott.evaluate(3.0).unwrap(), 0.203255428878027, 1.0e-12)
  assert close(k_scott.log_evaluate(3.0).unwrap(), 0.203255428878027.ln(), 1.0e-12)
  let k_silv = stats.kde(xs, stats.Silverman).unwrap()
  assert close(k_silv.bandwidth, 1.12259063596807, 1.0e-12)
  assert close(k_silv.evaluate(3.0).unwrap(), 0.201182929315376, 1.0e-12)
  let k_fix = stats.kde([2.0, 2.0, 2.0], stats.Fixed(0.5)).unwrap()
  assert close(k_fix.evaluate(2.0).unwrap(), stats.normal(2.0, 0.5).unwrap().pdf(2.0).unwrap(), 1.0e-14)
  assert close(k_fix.cdf(2.0).unwrap(), 0.5, 1.0e-14)
  assert k_scott.evaluate_many([1.0, 3.0, 5.0]).unwrap().len() == 3
  let (ks_draw1, kr1) = k_scott.sample(random.rng(55)).unwrap()
  let (ks_draw2, kr2) = k_scott.sample(random.rng(55)).unwrap()
  assert ks_draw1 == ks_draw2 && kr1.state() == kr2.state()

  // Bootstrap CI (reproducible with Rng)
  let data = [9.8, 10.1, 10.4, 9.9, 10.2, 10.5, 9.7, 10.0, 10.3, 10.1]
  let (ci1, br1) = stats.bootstrap_ci(data, stats.mean, 400, 0.95, random.rng(2026)).unwrap()
  let (ci2, br2) = stats.bootstrap_ci(data, stats.mean, 400, 0.95, random.rng(2026)).unwrap()
  assert ci1 == ci2 && br1.state() == br2.state()
  assert close(ci1.estimate, 10.1, 1.0e-12)
  assert ci1.lower < ci1.estimate && ci1.estimate < ci1.upper
  assert ci1.std_error > 0.0 && ci1.confidence == 0.95 && ci1.resamples == 400

  // MCMC: Metropolis-Hastings on 2D Normal([3.0, -2.0], I)
  let target_mh = fn(x: Array[F64]) -> Result[F64, String] {{
    let d0 = x[0] - 3.0
    let d1 = x[1] + 2.0
    Ok(-0.5 * (d0 * d0 + d1 * d1))
  }}
  let mh_opts = stats.mcmc_options(600, 200, 2, 1.2).unwrap()
  let (ch1, mr1) = stats.metropolis_hastings(target_mh, [0.0, 0.0], mh_opts, random.rng(314)).unwrap()
  let (ch2, mr2) = stats.metropolis_hastings(target_mh, [0.0, 0.0], mh_opts, random.rng(314)).unwrap()
  assert ch1 == ch2 && mr1.state() == mr2.state()
  assert ch1.samples.len() == 600 && ch1.log_probs.len() == 600
  assert ch1.acceptance_rate > 0.2 && ch1.acceptance_rate < 0.8
  let col0 = ch1.samples.iter().map(fn(s: Array[F64]) {{ s[0] }}).collect()
  let col1 = ch1.samples.iter().map(fn(s: Array[F64]) {{ s[1] }}).collect()
  assert (stats.mean(col0).unwrap() - 3.0).abs() < 0.35
  assert (stats.mean(col1).unwrap() + 2.0).abs() < 0.35

  // Metropolis-Hastings cleanly rejects out-of-support Err proposals (Gamma target)
  let g_dist = stats.gamma_dist(3.0, 1.0).unwrap()
  let target_gamma = fn(x: Array[F64]) -> Result[F64, String] {{ g_dist.log_pdf(x[0]) }}
  let (chg, _) = stats.metropolis_hastings(target_gamma, [2.0], stats.mcmc_options(300, 100, 1, 1.5).unwrap(), random.rng(7)).unwrap()
  for s in chg.samples {{ assert s[0] > 0.0 }}

  // MCMC: Basic HMC using Shiki autodiff `value_and_grad` on 2D correlated Normal
  // Precision matrix [[2, -1], [-1, 2]] => covariance [[2/3, 1/3], [1/3, 2/3]], mean [1.0, -1.0]
  let target_hmc = fn(x: Array[F64]) -> F64 {{
    let a = x[0] - 1.0
    let b = x[1] + 1.0
    -0.5 * (2.0 * a * a - 2.0 * a * b + 2.0 * b * b)
  }}
  let h_opts = stats.hmc_options(200, 50, 0.25, 8).unwrap()
  let (hc1, hr1) = stats.hmc(target_hmc, [0.0, 0.0], h_opts, random.rng(999)).unwrap()
  let (hc2, hr2) = stats.hmc(target_hmc, [0.0, 0.0], h_opts, random.rng(999)).unwrap()
  assert hc1 == hc2 && hr1.state() == hr2.state()
  assert hc1.samples.len() == 200 && hc1.acceptance_rate > 0.7
  let h0 = hc1.samples.iter().map(fn(s: Array[F64]) {{ s[0] }}).collect()
  let h1 = hc1.samples.iter().map(fn(s: Array[F64]) {{ s[1] }}).collect()
  assert (stats.mean(h0).unwrap() - 1.0).abs() < 0.3
  assert (stats.mean(h1).unwrap() + 1.0).abs() < 0.3
}}
"#
    ));
}

#[test]
fn quantity_dimensionless_policy_and_static_unit_safety() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  // Direct helpers for dimensionless Quantity[F64, One]
  let ratios = [Quantity[F64, One](1.1), Quantity[F64, One](1.3), Quantity[F64, One](1.2), Quantity[F64, One](1.4)]
  let raw = stats.from_dimensionless(ratios).unwrap()
  let t = stats.ttest_1samp(raw, 1.0).unwrap()
  let stat_q: Quantity[F64, One] = stats.as_dimensionless(t.statistic).unwrap()
  let p_q: Quantity[F64, One] = stats.as_dimensionless(t.p_value).unwrap()
  assert close(stat_q.to(One), t.statistic, 1.0e-15)
  assert close(p_q.to(One), t.p_value, 1.0e-15)

  // Physical quantities projected to a common unit are scale-invariant across SI prefixes
  let mv_a = [Quantity[F64, Milli[Volt]](1020.0), Quantity[F64, Milli[Volt]](1100.0), Quantity[F64, Milli[Volt]](980.0), Quantity[F64, Milli[Volt]](1050.0)]
  let mv_b = [Quantity[F64, Milli[Volt]](1210.0), Quantity[F64, Milli[Volt]](1180.0), Quantity[F64, Milli[Volt]](1250.0), Quantity[F64, Milli[Volt]](1190.0)]
  let v_a = mv_a.iter().map(fn(q: Quantity[F64, Milli[Volt]]) {{ q.to(Volt) }}).collect()
  let v_b = mv_b.iter().map(fn(q: Quantity[F64, Milli[Volt]]) {{ q.to(Volt) }}).collect()
  let m_a = mv_a.iter().map(fn(q: Quantity[F64, Milli[Volt]]) {{ q.to(Milli[Volt]) }}).collect()
  let m_b = mv_b.iter().map(fn(q: Quantity[F64, Milli[Volt]]) {{ q.to(Milli[Volt]) }}).collect()
  let tv = stats.ttest_ind(v_a, v_b, false).unwrap()
  let tm = stats.ttest_ind(m_a, m_b, false).unwrap()
  assert close(tv.statistic, tm.statistic, 1.0e-12)
  assert close(tv.p_value, tm.p_value, 1.0e-12)
  let an_v = stats.anova_oneway([v_a, v_b]).unwrap()
  let an_m = stats.anova_oneway([m_a, m_b]).unwrap()
  assert close(an_v.statistic, an_m.statistic, 1.0e-12)
}}
"#
    ));

    // Incompatible physical dimensions are rejected statically (SHK-T010)
    let bad = r#"
import std.stats as stats
fn main() {
  let xs = [Quantity[F64, Meter](1.0), Quantity[F64, Meter](2.0)]
  let _ = stats.from_dimensionless(xs)
}
"#;
    let err = run(bad).unwrap_err();
    assert_eq!(err.code, "SHK-T001");

    let bad_unit = r#"
fn main() {
  let _ = Quantity[F64, Meter](1.0).to(Second)
}
"#;
    assert_eq!(run(bad_unit).unwrap_err().code, "SHK-T010");
}

#[test]
fn edge_cases_and_invalid_inputs_return_err() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  let nan = (-1.0).sqrt()
  let inf = 1.0 / 0.0
  let ninf = -1.0 / 0.0

  // Distribution construction validation
  assert stats.normal(0.0, 0.0).is_err()
  assert stats.normal(0.0, -1.0).is_err()
  assert stats.normal(nan, 1.0).is_err()
  assert stats.normal(0.0, inf).is_err()
  assert stats.student_t(0.0).is_err() && stats.student_t(nan).is_err()
  assert stats.chi2(0.0).is_err() && stats.chi2(-2.0).is_err()
  assert stats.f_dist(0.0, 5.0).is_err() && stats.f_dist(5.0, 0.0).is_err()
  assert stats.gamma_dist(0.0, 1.0).is_err() && stats.gamma_scale(1.0, 0.0).is_err()
  assert stats.beta_dist(0.0, 1.0).is_err() && stats.beta_dist(1.0, -1.0).is_err()
  assert stats.exponential(0.0).is_err() && stats.exponential(inf).is_err()
  assert stats.log_normal(0.0, 0.0).is_err() && stats.log_normal(inf, 1.0).is_err()
  assert stats.uniform_dist(2.0, 2.0).is_err() && stats.uniform_dist(3.0, 1.0).is_err()
  assert stats.binomial(-1, 0.5).is_err() && stats.binomial(5, 1.5).is_err() && stats.binomial(5, nan).is_err()
  assert stats.poisson(0.0).is_err() && stats.poisson(-1.0).is_err()
  assert stats.geometric(0.0).is_err() && stats.geometric(1.2).is_err()

  // Out-of-domain / non-finite / pole evaluations
  let n = stats.standard_normal()
  assert n.pdf(nan).is_err() && n.pdf(inf).is_err() && n.cdf(ninf).is_err()
  assert n.ppf(0.0).is_err() && n.ppf(1.0).is_err() && n.ppf(-0.1).is_err() && n.ppf(nan).is_err()
  assert stats.chi2(1.0).unwrap().pdf(0.0).is_err()
  assert stats.chi2(4.0).unwrap().log_pdf(-1.0).is_err()
  assert stats.chi2(4.0).unwrap().ppf(1.0).is_err()
  assert stats.beta_dist(0.5, 0.5).unwrap().pdf(0.0).is_err()
  assert stats.beta_dist(0.5, 0.5).unwrap().pdf(1.0).is_err()
  assert stats.beta_dist(2.0, 2.0).unwrap().log_pdf(-0.1).is_err()
  assert stats.exponential(1.0).unwrap().log_pdf(-1.0).is_err()
  assert stats.exponential(1.0).unwrap().ppf(1.0).is_err()
  assert stats.log_normal(0.0, 1.0).unwrap().log_pdf(0.0).is_err()
  assert stats.uniform_dist(0.0, 1.0).unwrap().log_pdf(2.0).is_err()
  assert stats.binomial(5, 0.5).unwrap().log_pmf(-1).is_err()
  assert stats.binomial(5, 0.5).unwrap().log_pmf(6).is_err()
  assert stats.poisson(2.0).unwrap().log_pmf(-1).is_err()
  assert stats.poisson(2.0).unwrap().ppf(1.0).is_err()
  assert stats.geometric(0.5).unwrap().log_pmf(0).is_err()
  assert stats.geometric(0.5).unwrap().ppf(1.0).is_err()
  assert stats.sample_continuous(n, -1, random.rng(1)).is_err()
  assert stats.sample_discrete(stats.poisson(1.0).unwrap(), -1, random.rng(1)).is_err()

  // Hypothesis test error handling
  assert stats.chi2_gof([10.0], [10.0]).is_err()
  assert stats.chi2_gof([10.0, 10.0], [10.0]).is_err()
  assert stats.chi2_gof([10.0, 10.0], [5.0, 5.0]).is_err()
  assert stats.chi2_gof([-1.0, 11.0], [5.0, 5.0]).is_err()
  assert stats.chi2_gof([5.0, 5.0], [0.0, 10.0]).is_err()
  assert stats.chi2_gof_ddof([5.0, 5.0], [5.0, 5.0], 1).is_err()
  assert stats.chi2_independence([[1.0, 2.0]]).is_err()
  assert stats.chi2_independence([[1.0, 2.0], [3.0]]).is_err()
  assert stats.chi2_independence([[0.0, 0.0], [1.0, 2.0]]).is_err()
  assert stats.chi2_independence([[1.0, 0.0], [2.0, 0.0]]).is_err()
  assert stats.anova_oneway([[1.0, 2.0]]).is_err()
  assert stats.anova_oneway([[1.0], [2.0]]).is_err()
  assert stats.anova_oneway([[2.0, 2.0], [2.0, 2.0]]).is_err()
  assert stats.anova_oneway([[1.0, nan], [2.0, 3.0]]).is_err()
  assert stats.mann_whitney_u([], [1.0]).is_err()
  assert stats.mann_whitney_u([inf], [1.0]).is_err()
  assert stats.wilcoxon([1.0, 2.0], [1.0]).is_err()
  assert stats.wilcoxon([2.0, 3.0], [2.0, 3.0]).is_err()
  assert stats.kruskal_wallis([[1.0]]).is_err()
  assert stats.kruskal_wallis([[5.0, 5.0], [5.0, 5.0]]).is_err()
  assert stats.kruskal_wallis([[1.0], []]).unwrap_err() == "expected 1 to 1048576 samples"
  let half = Array.filled(524289, 1.0)
  assert stats.kruskal_wallis([half, half]).unwrap_err() == "total sample count exceeds 1048576"
  assert stats.ks_1samp([], n).is_err()
  assert stats.ks_1samp([nan], n).is_err()
  assert stats.ks_2samp([], [1.0]).is_err()

  // Multiple-testing, KDE, Bootstrap, MCMC, Quantity errors
  assert stats.bonferroni([]).is_err()
  assert stats.bonferroni([-0.01]).is_err()
  assert stats.holm([1.01]).is_err()
  assert stats.benjamini_hochberg([nan]).is_err()
  assert stats.kde([1.0], stats.Scott).is_err()
  assert stats.kde([2.0, 2.0, 2.0], stats.Scott).is_err()
  assert stats.kde([2.0, 2.0, 2.0], stats.Silverman).is_err()
  assert stats.kde([1.0, 2.0], stats.Fixed(0.0)).is_err()
  assert stats.bootstrap_ci([1.0], stats.mean, 100, 0.95, random.rng(1)).is_err()
  assert stats.bootstrap_ci([1.0, 2.0], stats.mean, 1, 0.95, random.rng(1)).is_err()
  assert stats.bootstrap_ci([1.0, 2.0], stats.mean, 100, 1.0, random.rng(1)).is_err()
  assert stats.mcmc_options(0, 10, 1, 1.0).is_err()
  assert stats.mcmc_options(10, 0, 1, 0.0).is_err()
  assert stats.hmc_options(10, 0, 0.0, 5).is_err()
  assert stats.hmc_options(10, 0, 0.1, 0).is_err()
  assert stats.as_dimensionless(nan).is_err()
  assert stats.from_dimensionless([Quantity[F64, One](inf)]).is_err()
}}
"#
    ));
}

#[test]
fn numerical_edge_cases_and_extreme_parameters() {
    verify(&format!(
        r#"{HELPERS}
fn main() {{
  let nan = (-1.0).sqrt()
  let inf = 1.0 / 0.0

  // P0 #1: ks_2samp exact p-value for non-overlapping small samples (d == 1.0 => 2 / C(n1+n2, n1))
  let ks_1_1 = stats.ks_2samp([1.0], [2.0]).unwrap()
  assert close(ks_1_1.statistic, 1.0, 1.0e-15)
  assert close(ks_1_1.p_value, 1.0, 1.0e-15)
  let ks_3_3 = stats.ks_2samp([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]).unwrap()
  assert close(ks_3_3.statistic, 1.0, 1.0e-15)
  assert close(ks_3_3.p_value, 0.1, 1.0e-14)
  let ks_2_3 = stats.ks_2samp([1.0, 2.0], [3.0, 4.0, 5.0]).unwrap()
  assert close(ks_2_3.statistic, 1.0, 1.0e-15)
  assert close(ks_2_3.p_value, 0.2, 1.0e-14)

  // P0 #2: gamma_inc_inv & beta_inc_inv convergence for large shape / df
  let t2000 = stats.student_t(2000.0).unwrap()
  let q_t2000 = t2000.ppf(0.975).unwrap()
  assert close(q_t2000, 1.96115082609979, 1.0e-9)
  assert close(t2000.cdf(q_t2000).unwrap(), 0.975, 1.0e-11)

  let t10000 = stats.student_t(10000.0).unwrap()
  let q_t10000 = t10000.ppf(0.975).unwrap()
  assert close(q_t10000, 1.96020123989365, 1.0e-8)
  assert close(t10000.cdf(q_t10000).unwrap(), 0.975, 1.0e-10)

  let g10000 = stats.gamma_dist(10000.0, 1.0).unwrap()
  let q_g10000 = g10000.ppf(0.5).unwrap()
  assert close(q_g10000, 9999.66666864354, 1.0e-6)
  assert close(g10000.cdf(q_g10000).unwrap(), 0.5, 1.0e-11)

  let c4000 = stats.chi2(4000.0).unwrap()
  let q_c4000 = c4000.ppf(0.75).unwrap()
  assert close(q_c4000, 4059.95935242607, 1.0e-6)
  assert close(c4000.cdf(q_c4000).unwrap(), 0.75, 1.0e-10)

  let b5000 = stats.beta_dist(5000.0, 5000.0).unwrap()
  assert close(b5000.ppf(0.5).unwrap(), 0.5, 1.0e-11)
  assert close(b5000.ppf(0.975).unwrap(), 0.509799123778087, 1.0e-10)

  // P1 #3: beta_inc_inv extreme lower tail
  let b25 = stats.beta_dist(2.0, 5.0).unwrap()
  let q_tail = b25.ppf(1.0e-35).unwrap()
  assert close(q_tail, 8.16496580927726e-19, 1.0e-30)
  assert close(b25.cdf(q_tail).unwrap(), 1.0e-35, 1.0e-47)

  // P1 #4: finite extreme-tail inputs return Ok(0.0) / Ok(1.0) without spurious Err
  let n01 = stats.standard_normal()
  assert n01.cdf(1.0e200).unwrap() == 1.0
  assert n01.cdf(-1.0e200).unwrap() == 0.0
  assert n01.pdf(1.0e200).unwrap() == 0.0
  assert n01.pdf(-1.0e200).unwrap() == 0.0
  assert n01.pdf(inf).is_err() && n01.cdf(nan).is_err()

  let n_narrow = stats.normal(0.0, 1.0e-200).unwrap()
  assert n_narrow.cdf(1.0e200).unwrap() == 1.0
  assert n_narrow.cdf(-1.0e200).unwrap() == 0.0
  assert n_narrow.pdf(1.0e200).unwrap() == 0.0

  let t5 = stats.student_t(5.0).unwrap()
  assert t5.pdf(1.0e200).unwrap() == 0.0
  assert t5.cdf(1.0e200).unwrap() == 1.0
  assert t5.cdf(-1.0e200).unwrap() == 0.0

  let fd = stats.f_dist(5.0, 10.0).unwrap()
  assert fd.cdf(1.0e308).unwrap() == 1.0
  assert fd.pdf(1.0e308).unwrap() == 0.0

  let gm = stats.gamma_dist(2.0, 1.0e10).unwrap()
  assert gm.cdf(1.0e300).unwrap() == 1.0
  assert gm.pdf(1.0e300).unwrap() == 0.0

  let ln_narrow = stats.log_normal(0.0, 1.0e-200).unwrap()
  assert ln_narrow.cdf(10.0).unwrap() == 1.0
  assert ln_narrow.cdf(0.1).unwrap() == 0.0
  assert ln_narrow.pdf(10.0).unwrap() == 0.0

  let k_far = stats.kde([0.0, 1.0], stats.Fixed(1.0)).unwrap()
  assert k_far.evaluate(1.0e200).unwrap() == 0.0
  assert k_far.cdf(1.0e200).unwrap() == 1.0
  assert k_far.cdf(-1.0e200).unwrap() == 0.0
  assert k_far.log_evaluate(1.0e200).is_err()
  // P2 #6: small bandwidth avoids 1/h overflow and summed-log norm stays finite
  let k_small = stats.kde([0.0, 1.0], stats.Fixed(1.0e-200)).unwrap()
  assert k_small.evaluate(1.0e200).unwrap() == 0.0
  assert k_small.log_evaluate(0.0).is_ok()

  // Poles still return Err
  assert stats.beta_dist(0.5, 0.5).unwrap().pdf(0.0).is_err()

  // P1 #5: hmc rejects non-finite initial gradient and never accepts non-finite leapfrog states
  let sqrt_density = fn(x: Array[F64]) -> F64 {{ x[0].sqrt() }}
  let h_opts = stats.hmc_options(10, 2, 0.1, 4).unwrap()
  assert stats.hmc(sqrt_density, [0.0], h_opts, random.rng(1)).is_err()

  let steep = fn(x: Array[F64]) -> F64 {{ -(x[0] * x[0] * x[0] * x[0]) }}
  let (steep_chain, _) = stats.hmc(steep, [10.0], stats.hmc_options(10, 2, 5.0, 10).unwrap(), random.rng(2)).unwrap()
  for s in steep_chain.samples {{
    assert s[0].is_finite()
  }}

  // P2 #7, #10, #11: expm1 precision above 1e-5, Uniform exact endpoints, chi2_gof total overflow
  let ln_small = stats.log_normal(0.0, 0.01).unwrap()
  // expm1(1e-4) * exp(1e-4) = 0.00010001500116672917
  assert close(ln_small.variance().unwrap(), 0.00010001500116672917, 1.0e-18)

  let u_wide = stats.uniform_dist(-1.0e300, 1.0e300).unwrap()
  assert u_wide.ppf(0.0).unwrap() == -1.0e300
  assert u_wide.ppf(1.0).unwrap() == 1.0e300

  assert stats.chi2_gof([1.0e308, 1.0e308], [1.0e308, 1.0e308]).is_err()
}}
"#
    ));
}

/// Issue #1155: tails, extreme exponents, shifted samples and Complex.abs.
#[test]
fn extreme_values_keep_their_accuracy() {
    let out = run(include_str!(
        "../../shiki-cli/tests/fixtures/v0143/precision.shiki"
    ))
    .unwrap();
    assert!(!out.contains("BAD"), "{out}");
    assert_eq!(
        out,
        include_str!("../../shiki-cli/tests/fixtures/v0143/precision.txt")
    );
}
