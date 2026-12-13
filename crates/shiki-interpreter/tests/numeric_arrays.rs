#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::check;
use shiki_syntax::parse;
use std::sync::Arc;

// Debugging observes individual AST visits, making it a reference evaluator
// for the same checked program, including side effects and diagnostic spans.
fn compare(body: &str, expected: &str, trap: Option<(&str, &str)>) {
    let src = format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    let program = parse(&src).unwrap();
    let checked = check(&program).unwrap();
    for debug in [false, true] {
        let mut out = vec![];
        let result = if debug {
            checked.debug(&mut out, Arc::new(|_, _, _| true))
        } else {
            checked.run(&mut out)
        };
        match trap {
            Some((code, text)) => {
                let error = result.unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(&src[error.span.start..error.span.end], text);
            }
            None => result.unwrap(),
        }
        assert_eq!(String::from_utf8(out).unwrap(), expected);
    }
}

#[test]
fn transfers_snapshots_and_executes_scopes_in_order() {
    compare(
        r#"
        let mut x = [1, 2, 3]
        let before = x
        let items = x.iter()
        let mut end = x.len()
        for i in 0..<end {
          let n = end
          end = 0
          let mut y = x
          y[i] += x[i] + n
          x = y
        }
        println(x)
        println(before)
        println(items.collect())
        let mut a = [0.0, 1.0, 0.0]
        let old = a
        let f = fn(i: Int) { old[i] }
        let mut step = 0
        while step < 2 {
          let mut b = a
          for k in 1..<(a.len() - 1) {
            b[k] = (a[k] - 0.25).abs()
          }
          a = b
          step += 1
        }
        println(a)
        println(f(1))
    "#,
        "[5, 4, 6]\n[1, 2, 3]\n[1, 2, 3]\n[0, 0.5, 0]\n1\n",
        None,
    );
}

#[test]
fn arithmetic_branches_and_ieee_values_match_reference() {
    compare(
        r#"
        let mut xs = [-0.0, 0.0, 0.0 / 0.0]
        let mut ok = true
        for i in 0..<xs.len() {
          if i == 0 || xs[i-1] == 0.0 {
            ok = ok && (i == 2 || xs[i] == 0.0)
          }
          if xs[i] != xs[i] { xs[i] = i.to_f64() }
        }
        println(ok)
        println(xs)
        println(xs == [0.0, -0.0, 2.0])
        println([0.0 / 0.0] == [0.0 / 0.0])
    "#,
        "true\n[-0, 0, 2]\ntrue\nfalse\n",
        None,
    );
}

#[test]
fn traps_restore_live_bindings_before_defer_and_keep_source_spans() {
    for (statement, code, at) in [
        ("xs[3] = 1 / zero", "SHK-R007", "3"),
        ("xs[-1] += 42", "SHK-R007", "-1"),
        ("xs[0] = max + 1", "SHK-R001", "max + 1"),
        ("xs[0] = 7 % zero", "SHK-R002", "7 % zero"),
        ("xs[0] = min / -1", "SHK-R001", "min / -1"),
        ("xs[0] = -min", "SHK-R001", "-min"),
    ] {
        let body = format!(
            "
          let mut xs = [1]
          let zero = 0
          let min = Int.MIN
          let max = Int.MAX
          let mut count = 0
          defer {{ println(xs[0]); println(count) }}
          for i in 0..<2 {{
            xs[0] += 1
            count += 1
            {statement}
          }}
        "
        );
        compare(&body, "2\n1\n", Some((code, at)));
    }
}

#[test]
fn rebinds_and_tracked_autodiff_values_fall_back_safely() {
    compare(
        r#"
        let mut a = [1, 2]
        for i in 0..<1 {
          a[0] += { a = [8, 9]; 3 }
          println(a[{ a = [7]; 1 }])
        }
        println(a)
        println(3.0.grad(fn(x: F64) {
          let mut b = [0.0, 0.0]
          for i in 0..<2 { b[i] = x * x }
          b[1]
        }))
    "#,
        "9\n[7]\nOk(6)\n",
        None,
    );
}

#[test]
fn numeric_cache_handles_empty_first_call_and_in_place_if_push() {
    let source = r#"
        fn sum_f64(xs: Array[F64]) -> F64 {
          let mut s = 0.0
          for i in 0..<xs.len() { s += xs[i] }
          s
        }
        fn main() effects { Console } {
          let empty: Array[F64] = []
          println(sum_f64(empty))
          let mut big: Array[F64] = []
          for i in 0..<100 {
            big = big.push(if i % 2 == 0 { 1.0 } else { 2.0 })
          }
          println(sum_f64(big))
        }
    "#;
    let program = parse(source).unwrap();
    let checked = check(&program).unwrap();
    let mut out = Vec::new();
    checked.run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "0\n150\n");
}
