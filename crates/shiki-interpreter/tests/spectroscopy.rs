//! Line shapes in std.spectroscopy all take their width as FWHM.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(body: &str) {
    let src = format!(
        r#"
import std.spectroscopy as sp
fn close(a: F64, b: F64) -> Bool {{ (a - b).abs() <= 1e-12 }}
fn main() -> Result[Unit, String] {{
  {body}
  Ok(())
}}
"#
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    check(&program).unwrap().run(&mut Vec::new()).unwrap();
}

#[test]
fn every_line_shape_is_at_half_maximum_half_a_fwhm_from_the_center() {
    verify(
        r#"
  let (a, c, w) = (3.0, 284.8, 1.2)
  for x in [c - 0.5 * w, c + 0.5 * w] {
    assert close(sp.gaussian(x, a, c, w)?, 0.5 * a)
    assert close(sp.lorentzian(x, a, c, w)?, 0.5 * a)
    assert close(sp.pseudo_voigt(x, a, c, w, 0.3)?, 0.5 * a)
    assert close(sp.doniach_sunjic(x, a, c, w, 0.0)?, 0.5 * a)
  }
  assert close(sp.gaussian(c, a, c, w)?, a)
  assert close(sp.lorentzian(c, a, c, w)?, a)
  assert close(sp.pseudo_voigt(c, a, c, w, 0.7)?, a)
  assert close(sp.doniach_sunjic(c, a, c, w, 0.0)?, a)
"#,
    );
}

#[test]
fn gaussian_sigma_and_doniach_sunjic_limit_follow_from_fwhm() {
    verify(
        r#"
  let w = 2.0
  let sigma = w / (2.0 * (2.0 * 2.0.ln()).sqrt())
  assert close(sp.gaussian(sigma, 1.0, 0.0, w)?, (-0.5).exp())
  for x in [-3.0, -0.4, 0.0, 0.9, 5.0] {
    assert close(sp.doniach_sunjic(x, 2.0, 0.0, w, 0.0)?, sp.lorentzian(x, 2.0, 0.0, w)?)
  }
  // The asymmetric tail lies on the low-x side.
  assert sp.doniach_sunjic(-3.0, 1.0, 0.0, w, 0.2)? > sp.doniach_sunjic(3.0, 1.0, 0.0, w, 0.2)?
"#,
    );
}

#[test]
fn non_positive_fwhm_is_rejected() {
    verify(
        r#"
  assert sp.gaussian(0.0, 1.0, 0.0, 0.0).is_err()
  assert sp.lorentzian(0.0, 1.0, 0.0, -1.0).is_err()
  assert sp.pseudo_voigt(0.0, 1.0, 0.0, 0.0, 0.5).is_err()
  assert sp.doniach_sunjic(0.0, 1.0, 0.0, 0.0, 0.1).is_err()
"#,
    );
}

#[test]
fn gl_product_spans_gaussian_and_lorentzian() {
    verify(
        r#"
  for x in [283.0, 284.8, 285.5] {
    assert close(sp.gl_product(x, 2.0, 284.8, 1.2, 0.0)?, sp.gaussian(x, 2.0, 284.8, 1.2)?)
    assert close(sp.gl_product(x, 2.0, 284.8, 1.2, 1.0)?, sp.lorentzian(x, 2.0, 284.8, 1.2)?)
  }
  assert close(sp.gl_product(284.8, 2.0, 284.8, 1.2, 0.4)?, 2.0)
  assert sp.gl_product(1.0, 1.0, 0.0, 1.0, 1.5).is_err()
  assert sp.gl_product(1.0, 1.0, 0.0, 0.0, 0.5).is_err()
"#,
    );
}
