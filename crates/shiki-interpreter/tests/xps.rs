//! std.xps (ADR 0070): spectra, VAMAS and CSV reading, backgrounds, singlet
//! and doublet fitting, quantification and the fit plot.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(body: &str) -> String {
    let src = format!(
        r#"
import std.xps
import std.spectroscopy as sp

fn main() -> Result[Unit, String] effects {{ Console }} {{
  {body}
  Ok(())
}}
"#
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = Vec::new();
    check(&program)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .run(&mut out)
        .unwrap_or_else(|e| panic!("{e:?}"));
    String::from_utf8(out).unwrap()
}

fn numbers(out: &str) -> Vec<f64> {
    out.lines()
        .map(|l| {
            l.trim()
                .parse()
                .unwrap_or_else(|_| panic!("not a number: {l}"))
        })
        .collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} differs from {expected} by more than {tolerance}"
    );
}

fn simpson(f: impl Fn(f64) -> f64, a: f64, b: f64, n: usize) -> f64 {
    let h = (b - a) / n as f64;
    let mut sum = f(a) + f(b);
    for k in 1..n {
        sum += if k % 2 == 1 { 4.0 } else { 2.0 } * f(a + k as f64 * h);
    }
    sum * h / 3.0
}

#[test]
fn spectra_are_validated_and_shifted_cropped_and_found() {
    let out = run(r##"
  println(xps.Spectrum.try_from([1.0, 1.0], [1.0, 2.0], "flat").is_err())
  println(xps.Spectrum.try_from([1.0, 2.0, 1.5], [1.0, 2.0, 3.0], "back").is_err())
  println(xps.Spectrum.try_from([1.0, 2.0], [1.0], "short").is_err())
  println(xps.Spectrum.try_from([1.0, 2.0], [1.0, 0.0 / 0.0], "nan").is_err())
  let s = xps.Spectrum.try_from([290.0, 289.0, 288.0, 287.0], [1.0, 2.0, 3.0, 4.0], "C 1s")?
  let moved = s.shift(-0.5)?
  println(moved.energy)
  let part = s.crop(287.5, 289.5)?
  println((part.energy, part.counts, part.len()))
  println(s.crop(289.5, 287.5).is_err())
  println(s.crop(289.9, 290.0).is_err())
  println(xps.find([s, moved], "C 1s").map(fn(x: xps.Spectrum) { x.len() }))
  println(xps.find([s], "O 1s").is_none())
  let csv = xps.from_csv("# exported\nBE,O 1s\n531.0, 10\n530.9\t12\n\n530.8 15\n")?
  println((csv.label, csv.energy, csv.counts))
  println(xps.from_csv("1,2\nx,y\n").is_err())
  "##);
    assert_eq!(
        out,
        "true\ntrue\ntrue\ntrue\n[289.5, 288.5, 287.5, 286.5]\n([289, 288], [2, 3], 2)\n\
         true\ntrue\nSome(4)\ntrue\n(\"O 1s\", [531, 530.9, 530.8], [10, 12, 15])\ntrue\n"
    );
}

/// Block name, abscissa label, start, step, corresponding variables, values.
type Block<'a> = (&'a str, &'a str, f64, f64, usize, &'a [f64]);

/// A minimal ISO 14976 file in NORM mode with REGULAR scans.
fn vamas(blocks: &[Block], inclusion: &str) -> String {
    let mut l: Vec<String> = [
        "VAMAS Surface Chemical Analysis Standard Data Transfer Format 1988 May 4",
        "Institution",
        "Instrument",
        "Operator",
        "Experiment",
        "1",
        "a comment",
        "NORM",
        "REGULAR",
        "1",
        "1",
        "Etch time",
        "s",
        inclusion,
        "0",
        "0",
        "0",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    l.push(blocks.len().to_string());
    for (name, abscissa, start, step, columns, values) in blocks {
        let (species, transition) = name.split_once(' ').unwrap_or((name, ""));
        for s in [
            *name,
            "sample",
            "2026",
            "12",
            "13",
            "10",
            "30",
            "0",
            "9",
            "1",
            "block note",
            "XPS",
            "0",
            "Al",
            "1486.6",
            "100",
            "1",
            "1",
            "54.7",
            "0",
            "FAT",
            "20",
            "1",
            "4.5",
            "0",
            "1",
            "1",
            "0",
            "0",
            species,
            transition,
            "-1",
            abscissa,
            "eV",
        ] {
            l.push(s.to_string());
        }
        l.push(start.to_string());
        l.push(step.to_string());
        l.push(columns.to_string());
        for c in 0..*columns {
            l.push(format!("counts {c}"));
            l.push("d".into());
        }
        for s in [
            "pulse counting",
            "0.1",
            "1",
            "0",
            "0",
            "0",
            "0",
            "1",
            "Escape depth",
            "nm",
            "2",
        ] {
            l.push(s.into());
        }
        l.push(values.len().to_string());
        for _ in 0..*columns {
            l.push("0".into());
            l.push("1000".into());
        }
        l.extend(values.iter().map(|v| format!("{v:e}")));
    }
    l.push("end of experiment".into());
    l.join("\r\n")
}

#[test]
fn vamas_blocks_become_binding_energy_spectra() {
    let text = vamas(
        &[
            (
                "C 1s",
                "Kinetic Energy",
                1196.0,
                0.5,
                1,
                &[10.0, 20.0, 30.0],
            ),
            (
                "Si 2p",
                "Binding Energy",
                100.0,
                0.25,
                2,
                &[1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0],
            ),
        ],
        "0",
    );
    let body = format!(
        r#"
  let spectra = xps.from_vamas("{}")?
  for s in spectra {{ println((s.label, s.energy.iter().map(fn(e: F64) {{ e.to_fixed(3).unwrap_or("?") }}).collect(), s.counts)) }}
  "#,
        text.replace("\r\n", "\\n")
    );
    assert_eq!(
        run(&body),
        "(\"C 1s\", [\"286.100\", \"285.600\", \"285.100\"], [10, 20, 30])\n\
         (\"Si 2p\", [\"100.000\", \"100.250\", \"100.500\", \"100.750\"], [1, 2, 3, 4])\n"
    );
    let excluded = vamas(&[("C 1s", "Binding Energy", 1.0, 1.0, 1, &[1.0, 2.0])], "1");
    let truncated = vamas(&[("C 1s", "Binding Energy", 1.0, 1.0, 1, &[1.0, 2.0])], "0");
    let truncated = &truncated[..truncated.len() - 30];
    let body = format!(
        r#"
  println(xps.from_vamas("{}"))
  println(xps.from_vamas("{}"))
  println(xps.from_vamas("not vamas"))
  "#,
        excluded.replace("\r\n", "\\n"),
        truncated.replace("\r\n", "\\n")
    );
    assert_eq!(
        run(&body),
        "Err(\"VAMAS parameter inclusion lists are not supported\")\n\
         Err(\"VAMAS block C 1s is truncated\")\n\
         Err(\"not a VAMAS file\")\n"
    );
}

/// Tougaard's background by the trapezoid rule, written independently.
fn tougaard(energy: &[f64], counts: &[f64], b: f64, c: f64, match_end: bool) -> Vec<f64> {
    let mut pairs: Vec<(f64, f64)> = energy.iter().copied().zip(counts.iter().copied()).collect();
    pairs.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap());
    let low = pairs[0].1;
    let k = |t: f64| b * t / (c + t * t).powi(2);
    let integral: Vec<f64> = (0..pairs.len())
        .map(|i| {
            (0..i)
                .map(|j| {
                    let (e0, y0) = pairs[j];
                    let (e1, y1) = pairs[j + 1];
                    0.5 * (k(pairs[i].0 - e0) * (y0 - low) + k(pairs[i].0 - e1) * (y1 - low))
                        * (e1 - e0)
                })
                .sum()
        })
        .collect();
    let last = *integral.last().unwrap();
    let scale = if match_end {
        (pairs.last().unwrap().1 - low) / last
    } else {
        1.0
    };
    let by_energy: Vec<(f64, f64)> = pairs
        .iter()
        .zip(&integral)
        .map(|(p, v)| (p.0, low + scale * v))
        .collect();
    energy
        .iter()
        .map(|e| by_energy.iter().find(|p| p.0 == *e).unwrap().1)
        .collect()
}

#[test]
fn tougaard_shirley_and_linear_backgrounds() {
    let energy: Vec<f64> = (0..81).map(|i| 700.0 + 0.5 * i as f64).collect();
    let counts: Vec<f64> = energy
        .iter()
        .map(|e| {
            50.0 + 400.0 * (-((e - 715.0) / 2.0).powi(2)).exp()
                + if *e > 715.0 { 30.0 } else { 0.0 }
        })
        .collect();
    let list = |xs: &[f64]| {
        format!(
            "[{}]",
            xs.iter()
                .map(|x| format!("{x:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let descending: Vec<f64> = energy.iter().rev().copied().collect();
    let reversed: Vec<f64> = counts.iter().rev().copied().collect();
    let body = format!(
        r#"
  let up = xps.Spectrum.try_from({e}, {y}, "Fe 2p")?
  let down = xps.Spectrum.try_from({de}, {dy}, "Fe 2p")?
  for v in xps.tougaard(up, xps.tougaard_options())? {{ println(v) }}
  let matched = xps.TougaardOptions {{ match_end: true, ..xps.tougaard_options() }}
  for v in xps.tougaard(down, matched)? {{ println(v) }}
  let line = xps.linear_background(down)
  println(line[0])
  println(line[80])
  let shirley = xps.shirley(down, xps.shirley_options())?
  println(shirley[0])
  println(shirley[80])
  "#,
        e = list(&energy),
        y = list(&counts),
        de = list(&descending),
        dy = list(&reversed)
    );
    let got = numbers(&run(&body));
    let plain = tougaard(&energy, &counts, 2866.0, 1643.0, false);
    let matched = tougaard(&descending, &reversed, 2866.0, 1643.0, true);
    for (a, b) in got[..81].iter().zip(&plain) {
        close(*a, *b, 1e-9 * b.abs().max(1.0));
    }
    for (a, b) in got[81..162].iter().zip(&matched) {
        close(*a, *b, 1e-9 * b.abs().max(1.0));
    }
    // match_end meets the counts at the high binding-energy end.
    close(got[81], reversed[0], 1e-9);
    close(got[162], reversed[0], 1e-12);
    close(got[163], reversed[80], 1e-12);
    close(got[164], reversed[0], 1e-9);
    close(got[165], reversed[80], 1e-9);
    let body = r#"
  let s = xps.Spectrum.try_from([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], "x")?
  println(xps.tougaard(s, xps.TougaardOptions { b: 0.0, c: 1643.0, match_end: false }).is_err())
  "#;
    assert_eq!(run(body), "true\n");
}

// Si 2p-like doublet (pseudo-Voigt, eta 0.3) on a known Shirley-type step.
const DOUBLET: &str = r#"
  let energy = (0..<161).map(fn(i: Int) { 104.0 - 0.05 * i.to_f64() }).collect()
  let unit = 0.8 * (0.3 * 3.141592653589793 / 2.0 + 0.7 * (3.141592653589793 / (4.0 * 0.6931471805599453)).sqrt())
  let peaks = energy.iter().map(fn(e: F64) {
    sp.pseudo_voigt(e, 500.0 / unit, 99.4, 0.8, 0.3).unwrap_or(0.0) + sp.pseudo_voigt(e, 250.0 / unit, 100.0, 0.8, 0.3).unwrap_or(0.0)
  }).collect()
  // Background = 40 + 25 * (peak area at lower binding energy) / total.
  let mut below = (0..<161).map(fn(i: Int) { 0.0 }).collect()
  for k in 1..<161 {
    let i = 160 - k
    below[i] = below[i + 1] + 0.5 * (peaks[i] + peaks[i + 1]) * 0.05
  }
  let area = below
  let bg = (0..<161).map(fn(i: Int) { 40.0 + 25.0 * area[i] / area[0] }).collect()
  let counts = (0..<161).map(fn(i: Int) { peaks[i] + bg[i] }).collect()
  let s = xps.Spectrum.try_from(energy, counts, "Si 2p")?
  let guess = xps.Component { center: 99.2, fwhm: 1.0, area: 300.0, shape: xps.Sum(0.3) }
"#;

#[test]
fn doublet_parameters_are_recovered_with_fixed_and_free_constraints() {
    let body = format!(
        r#"{DOUBLET}
  let fixed = xps.fit(s, bg, [xps.Pair(xps.p_doublet(guess, 0.6))], xps.fit_options())?
  let p = fixed.peaks[0]
  println(p.center.value)
  println(p.fwhm.value)
  println(p.area.value)
  println(p.splitting.map(fn(e: xps.Estimate) {{ e.value }}).unwrap_or(0.0))
  println(p.ratio.map(fn(e: xps.Estimate) {{ e.error }}).unwrap_or(1.0))
  println(fixed.curves.len())
  println(fixed.r_squared)
  let open = xps.Doublet {{ main: guess, splitting: 0.5, ratio: 0.4, vary_splitting: true, vary_ratio: true }}
  let q = xps.fit(s, bg, [xps.Pair(open)], xps.fit_options())?.peaks[0]
  println(q.splitting.map(fn(e: xps.Estimate) {{ e.value }}).unwrap_or(0.0))
  println(q.ratio.map(fn(e: xps.Estimate) {{ e.value }}).unwrap_or(0.0))
  println(q.area.error > 0.0)
  "#
    );
    let got = run(&body);
    let v = numbers(&got.replace("true", "1").replace("false", "0"));
    close(v[0], 99.4, 2e-3);
    close(v[1], 0.8, 2e-3);
    close(v[2], 500.0, 1.0);
    assert_eq!(v[3], 0.6);
    assert_eq!(v[4], 0.0);
    assert_eq!(v[5], 2.0);
    assert!(v[6] > 0.9999, "{got}");
    close(v[7], 0.6, 2e-3);
    close(v[8], 0.5, 2e-3);
    assert_eq!(v[9], 1.0);
}

#[test]
fn gl_product_and_asymmetric_areas_match_independent_integrals() {
    let ln2 = std::f64::consts::LN_2;
    let m = 0.3;
    let gl = simpson(
        |u: f64| (-4.0 * ln2 * (1.0 - m) * u * u).exp() / (1.0 + 4.0 * m * u * u),
        -60.0,
        60.0,
        240_000,
    );
    let alpha: f64 = 0.15;
    let ds = simpson(
        |u: f64| {
            let gamma: f64 = 0.5;
            let phase = 0.5 * std::f64::consts::PI * alpha + (1.0 - alpha) * (u / gamma).atan();
            gamma.powf(1.0 - alpha) * phase.cos()
                / (u * u + gamma * gamma).powf(0.5 * (1.0 - alpha))
        },
        -10.0,
        10.0,
        200_000,
    );
    let body = r#"
  let energy = (0..<201).map(fn(i: Int) { 535.0 - 0.05 * i.to_f64() }).collect()
  let counts = energy.iter().map(fn(e: F64) { 10.0 + sp.gl_product(e, 200.0, 530.0, 1.5, 0.3).unwrap_or(0.0) }).collect()
  let o = xps.Spectrum.try_from(energy, counts, "O 1s")?
  let flat = o.energy.iter().map(fn(e: F64) { 10.0 }).collect()
  let guess = xps.Component { center: 530.3, fwhm: 1.2, area: 100.0, shape: xps.Product(0.3) }
  let r = xps.fit(o, flat, [xps.Single(guess)], xps.fit_options())?.peaks[0]
  println(r.center.value)
  println(r.fwhm.value)
  println(r.area.value)
  let be = (0..<241).map(fn(i: Int) { 90.0 - 0.05 * i.to_f64() }).collect()
  let tail = be.iter().map(fn(e: F64) { sp.doniach_sunjic(168.0 - e, 300.0, 84.0, 0.6, 0.15).unwrap_or(0.0) }).collect()
  let au = xps.Spectrum.try_from(be, tail, "Au 4f")?
  let zero = au.energy.iter().map(fn(e: F64) { 0.0 }).collect()
  let start = xps.Component { center: 83.8, fwhm: 0.8, area: 200.0, shape: xps.Tail(0.15) }
  let t = xps.fit(au, zero, [xps.Single(start)], xps.fit_options())?.peaks[0]
  println(t.center.value)
  println(t.fwhm.value)
  println(t.area.value)
  // The tail is on the high binding-energy side.
  println(au.counts[80] - au.counts[160])
  "#;
    let v = numbers(&run(body));
    close(v[0], 530.0, 1e-4);
    close(v[1], 1.5, 1e-4);
    close(v[2], 200.0 * 1.5 * gl, 1e-3 * 200.0 * 1.5 * gl);
    close(v[3], 84.0, 1e-4);
    close(v[4], 0.6, 1e-4);
    close(v[5], 300.0 * 0.6 * ds, 1e-3 * 300.0 * 0.6 * ds);
    assert!(v[6] > 0.0);
}

#[test]
fn fit_options_link_widths_restrict_the_range_and_reject_bad_models() {
    let body = format!(
        r#"{DOUBLET}
  let a = xps.Component {{ center: 99.3, fwhm: 0.6, area: 400.0, shape: xps.Sum(0.3) }}
  let b = xps.Component {{ center: 100.1, fwhm: 1.2, area: 200.0, shape: xps.Sum(0.3) }}
  let linked = xps.FitOptions {{ range: Some((97.99, 101.51)), link_fwhm: true, ..xps.fit_options() }}
  let f = xps.fit(s, bg, [xps.Single(a), xps.Single(b)], linked)?
  println(f.peaks[0].fwhm.value == f.peaks[1].fwhm.value)
  println(f.energy.iter().all(fn(e: F64) {{ e >= 97.99 && e <= 101.51 }}))
  println((f.energy.len(), f.residuals.len(), f.curves.len()))
  let bad = xps.Component {{ center: 99.3, fwhm: 0.6, area: 400.0, shape: xps.Sum(1.5) }}
  println(xps.fit(s, bg, [xps.Single(bad)], xps.fit_options()))
  println(xps.fit(s, [1.0], [xps.Single(a)], xps.fit_options()).is_err())
  println(xps.fit(s, bg, [], xps.fit_options()).is_err())
  let svg = xps.plot_fit(s, f)?
  println(svg.starts_with("<svg") && svg.contains("Binding energy") && svg.contains("Residual"))
  "#
    );
    assert_eq!(
        run(&body),
        "true\ntrue\n(71, 71, 2)\nErr(\"pseudo-Voigt eta must be in 0..=1\")\ntrue\ntrue\ntrue\n"
    );
}

#[test]
fn quantify_normalises_areas_by_sensitivity() {
    let out = run(r#"
  println(xps.quantify([xps.Intensity { area: 100.0, sensitivity: 1.0 }, xps.Intensity { area: 300.0, sensitivity: 3.0 }, xps.Intensity { area: 0.0, sensitivity: 2.0 }])?)
  println(xps.quantify([]).is_err())
  println(xps.quantify([xps.Intensity { area: 1.0, sensitivity: 0.0 }]).is_err())
  println(xps.quantify([xps.Intensity { area: 0.0, sensitivity: 1.0 }]).is_err())
  "#);
    assert_eq!(out, "[0.5, 0.5, 0]\ntrue\ntrue\ntrue\n");
}

#[test]
fn gl_product_preserves_area_near_both_endpoints() {
    let out = run(r#"
  let energy = (0..<41).map(fn(i: Int) { 5.0 - 0.25 * i.to_f64() }).collect()
  let zero = energy.iter().map(fn(e: F64) { 0.0 }).collect()
  for m in [0.0, 1.0e-8, 1.0e-6, 0.999999999999, 1.0] {
    let counts = energy.iter().map(fn(e: F64) { sp.gl_product(e, 1.0, 0.0, 1.0, m).unwrap() }).collect()
    let s = xps.Spectrum.try_from(energy, counts, "test")?
    let c = xps.Component { center: 0.0, fwhm: 1.0, area: 1.0, shape: xps.Product(m) }
    println(xps.fit(s, zero, [xps.Single(c)], xps.fit_options())?.peaks[0].area.value)
  }
  assert xps.quantify([xps.Intensity { area: 1e300, sensitivity: 1e-100 }]).is_err()
"#);
    let v = numbers(&out);
    assert_eq!(v.len(), 5);
    let gaussian = (std::f64::consts::PI / (4.0 * std::f64::consts::LN_2)).sqrt();
    for &x in &v[..3] {
        close(x, gaussian, 2e-6);
    }
    for &x in &v[3..] {
        close(x, std::f64::consts::FRAC_PI_2, 2e-6);
    }
}
