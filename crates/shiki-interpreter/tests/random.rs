//! std.random: stateful `Rng`, the 2^24 batch limit and the exponential,
//! Poisson and weighted distributions (Issue #119).
use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(json!({})).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(body: &str) {
    let source = format!("import std.random\n\nfn main() {{\n{body}\n}}\n");
    assert_eq!(run(&source).unwrap(), "");
}

fn output(body: &str) -> String {
    let source = format!("import std.random\n\nfn main() effects {{ Console }} {{\n{body}\n}}\n");
    run(&source).unwrap()
}

#[test]
fn rng_streams_continue_the_seeded_batch_functions() {
    verify(
        r#"
  let r = random.rng(42)
  assert r.state() == 42
  // The receiver is immutable: drawing twice from it repeats the value.
  let (x, r1) = r.next_f64()
  let (again, _) = r.next_f64()
  assert x == again
  assert r1.state() != r.state()
  assert random.rng(r1.state()).next_f64() == r1.next_f64()

  // Successive next_f64 draws equal one uniform batch from the same seed.
  let batch = random.uniform(42, 4).unwrap()
  let (y, r2) = r1.next_f64()
  let (z, r3) = r2.next_f64()
  let (w, r4) = r3.next_f64()
  assert [x, y, z, w] == batch

  // fill_* equals the batch function and advances past the same draws.
  let (filled, after) = r.fill_uniform(4).unwrap()
  assert filled == batch
  assert after.state() == r4.state()
  assert r.fill_integers(9, -3, 17).unwrap().0 == random.integers(42, 9, -3, 17).unwrap()
  assert r.fill_normal(9, 1.0, 2.0).unwrap().0 == random.normal(42, 9, 1.0, 2.0).unwrap()
  assert r.fill_bernoulli(9, 0.3).unwrap().0 == random.bernoulli(42, 9, 0.3).unwrap()
  assert r.fill_exponential(9, 0.5).unwrap().0 == random.exponential(42, 9, 0.5).unwrap()
  assert r.fill_poisson(9, 4.0).unwrap().0 == random.poisson(42, 9, 4.0).unwrap()
  assert r.fill_poisson(9, 400.0).unwrap().0 == random.poisson(42, 9, 400.0).unwrap()
  assert r.fill_sample_indices(10, 4).unwrap().0 == random.sample_indices(42, 10, 4).unwrap()
  assert r.fill_weighted_indices([1.0, 0.0, 2.0], 9).unwrap().0 == random.weighted_indices(42, [1.0, 0.0, 2.0], 9).unwrap()

  // Single draws agree with one-element batches and advance the same way.
  let (n, rn) = r.next_normal(1.0, 2.0).unwrap()
  let (ns, rns) = r.fill_normal(1, 1.0, 2.0).unwrap()
  assert [n] == ns && rn.state() == rns.state()
  let (e, _) = r.next_exponential(0.5).unwrap()
  assert [e] == random.exponential(42, 1, 0.5).unwrap()
  let (p, _) = r.next_poisson(400.0).unwrap()
  assert [p] == random.poisson(42, 1, 400.0).unwrap()
  let (i, _) = r.next_int(-3, 17).unwrap()
  assert [i] == random.integers(42, 1, -3, 17).unwrap()
  let (b, _) = r.next_bernoulli(0.3).unwrap()
  assert [b] == random.bernoulli(42, 1, 0.3).unwrap()
  let (coin, _) = r.next_bool()
  assert [coin] == random.bernoulli(42, 1, 0.5).unwrap()

  // Generic helpers draw through the same stream.
  let values = [101, 102, 103, 104]
  assert random.next_shuffle(random.rng(0), values).unwrap().0 == random.shuffle(0, values).unwrap()
  assert random.next_sample(random.rng(5), values, 2).unwrap().0 == random.sample(5, values, 2).unwrap()
  let (pick, _) = (r |> random.next_choice(values)).unwrap()
  let (index, _) = r.next_index(4).unwrap()
  assert pick == values[index]
  let (heavy, _) = random.next_weighted_choice(r, ["a", "b"], [0.0, 1.0]).unwrap()
  assert heavy == "b"
  assert random.weighted_choice(9, ["a", "b", "c"], [0.0, 0.0, 1.0], 5).unwrap() == ["c", "c", "c", "c", "c"]
"#,
    );
}

#[test]
fn rng_values_are_pinned() {
    // Golden values shared with the native, WASM and JavaScript targets.
    assert_eq!(
        output(
            r#"
  println(random.uniform(1, 3))
  println(random.exponential(7, 3, 2.0))
  println(random.poisson(7, 5, 2.5))
  println(random.poisson(7, 5, 80.0))
  println(random.weighted_choice(7, ["a", "b", "c"], [1.0, 2.0, 3.0], 6))
  println(random.normal(7, 2, 0.0, 1.0))
  let r = random.rng(7)
  let (a, r1) = r.next_u64()
  let (b, r2) = r1.next_int(-10, 10).unwrap()
  let (c, r3) = r2.next_range(5.0, 6.0).unwrap()
  let (d, r4) = r3.next_bool()
  println((a, b, c, d, r4.state()))
"#
        ),
        "Ok([0.5665615751722809, 0.7457817572627011, 0.9710027535867962])
Ok([0.24700862987915123, 0.008465407658603518, 1.1551104891865704])
Ok([2, 0, 5, 3, 2])
Ok([77, 94, 79, 79, 68])
Ok([\"b\", \"a\", \"c\", \"c\", \"b\", \"b\"])
Ok([0.9884743323187353, -1.8642558067312274])
(7191089600892374487, -6, 5.900760680606884, false, 8709371129873690715)
"
    );
}

#[test]
fn monte_carlo_draws_two_hundred_thousand_points() {
    // A stateful loop and a single 400,000-element batch see the same points.
    assert_eq!(
        output(
            r#"
  let n = 200000
  let mut r = random.rng(2026)
  let mut inside = 0
  for i in 0..<n {
    let (x, r1) = r.next_f64()
    let (y, r2) = r1.next_f64()
    if x * x + y * y < 1.0 { inside = inside + 1 }
    r = r2
  }
  let (xs, last) = random.rng(2026).fill_uniform(2 * n).unwrap()
  assert last.state() == r.state()
  let mut batch = 0
  for i in 0..<n {
    if xs[2 * i] * xs[2 * i] + xs[2 * i + 1] * xs[2 * i + 1] < 1.0 { batch = batch + 1 }
  }
  assert batch == inside
  let pi = 4.0 * inside.to_f64() / n.to_f64()
  assert (pi - 3.14159).abs() < 0.01
  assert random.normal(1, n, 0.0, 1.0).unwrap().len() == n
  assert random.integers(1, n, 0, 6).unwrap().len() == n
  assert random.bernoulli(1, n, 0.5).unwrap().len() == n
  assert random.exponential(1, n, 1.0).unwrap().len() == n
  assert random.poisson(1, n, 1000.0).unwrap().len() == n
  assert random.weighted_indices(1, [1.0, 2.0], n).unwrap().len() == n
  println(inside)
"#
        ),
        "157233\n"
    );
}

#[test]
fn distributions_have_the_expected_moments() {
    verify(
        r#"
  let n = 200000
  let nf = n.to_f64()
  for lam in [0.5, 4.5, 9.99, 10.0, 37.5, 1000.0, 1.0e6, 4503599627370496.0] {
    let ks = random.poisson(3, n, lam).unwrap()
    let mut s = 0.0
    let mut q = 0.0
    let mut tail3 = 0
    let bound3 = 3.0 * lam.sqrt()
    for k in ks {
      assert k >= 0
      let x = k.to_f64() - lam
      s = s + x
      q = q + x * x
      if x.abs() > bound3 { tail3 = tail3 + 1 }
    }
    let mean = s / nf
    let variance = q / nf - mean * mean
    // Five standard errors of the mean and a 3% relative variance band.
    assert mean.abs() < 5.0 * (lam / nf).sqrt()
    assert (variance / lam - 1.0).abs() < 0.03
    if lam >= 1000.0 {
      // Three-sigma tail frequency of a large-mean Poisson is ~0.0027.
      let freq = tail3.to_f64() / nf
      assert (freq - 0.0027).abs() < 0.0008
    }
  }
  for rate in [0.25, 1.0, 8.0] {
    let xs = random.exponential(4, n, rate).unwrap()
    let mut s = 0.0
    for x in xs {
      assert x >= 0.0
      s = s + x
    }
    assert (s / nf * rate - 1.0).abs() < 0.015
  }
  let picks = random.weighted_indices(5, [1.0, 0.0, 3.0, 4.0], n).unwrap()
  let mut counts = [0, 0, 0, 0]
  for i in picks { counts[i] = counts[i] + 1 }
  assert counts[1] == 0
  assert (counts[0].to_f64() / nf - 0.125).abs() < 0.005
  assert (counts[2].to_f64() / nf - 0.375).abs() < 0.005
  assert (counts[3].to_f64() / nf - 0.5).abs() < 0.005
  let mut r = random.rng(6)
  let mut total = 0.0
  for i in 0..<10000 {
    let (x, next) = r.next_range(-2.0, 3.0).unwrap()
    assert x >= -2.0 && x < 3.0
    total = total + x
    r = next
  }
  assert (total / 10000.0 - 0.5).abs() < 0.05
"#,
    );
}

#[test]
fn arguments_are_validated_with_clear_errors() {
    assert_eq!(
        output(
            r#"
  let r = random.rng(1)
  println(random.uniform(1, 16777217))
  println(random.uniform(1, -1))
  println(random.sample_indices(1, 16777217, 0))
  println(random.sample_indices(1, 16777216, 2).map(fn(xs: Array[Int]) { xs.len() }))
  println(r.fill_uniform(16777217))
  println(random.exponential(1, 2, 0.0))
  println(random.exponential(1, 2, (-1.0).sqrt()))
  println(random.exponential(1, 2, 1.0e-320))
  println(random.poisson(1, 2, 0.0))
  println(random.poisson(1, 2, 4503599627370497.0))
  println(random.poisson(1, 2, (1.0e308 * 10.0)))
  println(random.weighted_choice(1, [1, 2], [1.0], 2))
  println(random.weighted_choice(1, [1, 2], [1.0, -1.0], 2))
  println(random.weighted_choice(1, [1, 2], [0.0, 0.0], 2))
  println(random.weighted_choice(1, [1, 2], [1.0, (1.0e308 * 10.0)], 2))
  println(random.weighted_choice(1, [1, 2], [1.0e308, 1.0e308], 2))
  let empty: Array[Int] = []
  println(random.weighted_choice(1, empty, [], 2))
  println(r.next_int(3, 3))
  println(r.next_range(1.0, 1.0))
  println(r.next_range(-1.0e308, 1.0e308))
  println(r.next_normal(0.0, 0.0))
  println(r.next_bernoulli(1.5))
  println(r.next_index(0))
  println(random.next_choice(r, empty))
  println(random.next_weighted_choice(r, [1], [1.0, 2.0]))
  println(random.next_weighted_choice(r, [1], [(-1.0).sqrt()]))
"#
        ),
        "Err(\"expected a count in 0..=16777216\")
Err(\"expected a count in 0..=16777216\")
Err(\"expected a count in 0..=16777216\")
Ok(2)
Err(\"expected a count in 0..=16777216\")
Err(\"expected a positive rate\")
Err(\"expected a finite F64\")
Err(\"non-finite exponential sample\")
Err(\"expected a lambda in (0, 2^52]\")
Err(\"expected a lambda in (0, 2^52]\")
Err(\"expected a lambda in (0, 2^52]\")
Err(\"expected items and weights of equal length\")
Err(\"expected finite non-negative weights\")
Err(\"expected a finite positive weight sum\")
Err(\"expected finite non-negative weights\")
Err(\"expected a finite positive weight sum\")
Err(\"expected at least one weight\")
Err(\"expected low < high\")
Err(\"expected low < high\")
Err(\"expected a finite range width\")
Err(\"expected positive standard deviation\")
Err(\"expected a probability in [0, 1]\")
Err(\"expected a non-empty population\")
Err(\"expected a non-empty array\")
Err(\"expected items and weights of equal length\")
Err(\"expected finite non-negative weights\")
"
    );
}
