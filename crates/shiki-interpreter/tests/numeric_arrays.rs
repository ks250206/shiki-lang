#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::check;
use shiki_syntax::parse;
use std::sync::Arc;

// Debugging observes individual AST visits, making it a reference evaluator
// for the same checked program, including side effects and diagnostic spans.
fn compare(body: &str, expected: &str, trap: Option<(&str, &str)>) {
    compare_program(
        &format!("fn main() effects {{ Console }} {{\n{body}\n}}"),
        expected,
        trap,
    );
}

fn compare_program(src: &str, expected: &str, trap: Option<(&str, &str)>) {
    let program = parse(src).unwrap();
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
fn integer_methods_run_in_compiled_loops() {
    compare(
        r#"
        let mut lo = 0
        let mut hi = 0
        let mut q = 0
        for r in -50..<50 {
          lo = lo.min(r * 3)
          hi = hi.max(r * r)
          q += r.div_euclid(7) * 100 + r.rem_euclid(-6) + (r - 7).rem_euclid(64)
        }
        println(lo)
        println(hi)
        println(q)
    "#,
        "-150\n2500\n-1852\n",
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
        (
            "xs[0] = 7.rem_euclid(zero)",
            "SHK-R002",
            "7.rem_euclid(zero)",
        ),
        (
            "xs[0] = min.div_euclid(-1)",
            "SHK-R001",
            "min.div_euclid(-1)",
        ),
        (
            "xs[0] = min.rem_euclid(-1)",
            "SHK-R001",
            "min.rem_euclid(-1)",
        ),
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

/// Runs a whole program on the numeric fast path and on the debugging
/// reference evaluator, asserts they agree, and returns the output and the
/// trap code and source text, if any.
fn agree(src: &str) -> (String, Option<(String, String)>) {
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    let mut results = vec![];
    for debug in [false, true] {
        let mut out = vec![];
        let result = if debug {
            checked.debug(&mut out, Arc::new(|_, _, _| true))
        } else {
            checked.run(&mut out)
        };
        let trap = result
            .err()
            .map(|e| (e.code.to_string(), src[e.span.start..e.span.end].to_owned()));
        results.push((String::from_utf8(out).unwrap(), trap));
    }
    assert_eq!(results[0], results[1], "{src}");
    results.pop().unwrap()
}

#[test]
fn inlined_closures_capture_by_value_and_nest() {
    // Closures called from numeric loops are inlined (issue #137): captures
    // are read from the closure value, not from a later shadowing binding,
    // nested calls and block bodies with lets work, and loops inside the
    // closure keep their own break/continue targets.
    compare(
        r#"
        let n = 4
        let xs = [1.0, 2.0, 3.0, 4.0]
        let w = 0.5
        let at = fn(i: Int) { xs[i] * w }
        let xs = [100.0, 100.0, 100.0, 100.0]
        let pair = fn(i: Int, j: Int) {
          let a = at(i)
          let b = at(j)
          a * b + xs[0]
        }
        let first_big = fn(limit: F64) {
          let mut k = 0
          for i in 0..<n {
            if at(i) > limit { break }
            k += 1
          }
          k
        }
        let mut total = 0.0
        let mut count = 0
        for j in 0..<n {
          for i in 0..<n {
            total += pair(i, j)
            if i == j { continue }
            count += first_big(i.to_f64() * 0.5)
          }
        }
        println(total)
        println(count)
        let mut grid = [0.0, 0.0, 0.0, 0.0]
        let f = fn(i: Int) { if i % 2 == 0 { xs[i] } else { -at(i) } }
        for i in 0..<n { grid[i] = f(i) }
        println(grid)
    "#,
        "1625\n18\n[100, -1, 100, -2]\n",
        None,
    );
}

#[test]
fn inlined_closure_traps_keep_closure_spans() {
    for (call, code, at) in [
        ("hit(5)", "SHK-R007", "k + 1"),
        ("div(0)", "SHK-R002", "10 / d"),
        ("grow(Int.MAX)", "SHK-R001", "x + 1"),
    ] {
        let body = format!(
            "
          let xs = [1, 2, 3]
          let hit = fn(k: Int) {{ xs[k + 1] }}
          let div = fn(d: Int) {{ 10 / d }}
          let grow = fn(x: Int) {{ x + 1 }}
          let mut out = [0]
          let mut seen = 0
          defer {{ println(seen); println(out) }}
          for i in 0..<3 {{
            out[0] += hit(i - 1)
            seen += 1
            if i == 2 {{ out[0] = {call} }}
          }}
        "
        );
        compare(&body, "3\n[6]\n", Some((code, at)));
    }
}

#[test]
fn rebound_closures_and_changed_captures_are_not_reused() {
    // The same loop sees a different closure value (and different captured
    // values) on each outer iteration; cached code must not reuse a stale one.
    compare(
        r#"
        let xs = [1.0, 2.0, 3.0]
        let mut results = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        for t in 0..<6 {
          let k = t.to_f64()
          let g = if t % 2 == 0 {
            fn(i: Int) { xs[i] * k }
          } else {
            fn(i: Int) { xs[i] + k }
          }
          let mut s = 0.0
          for i in 0..<xs.len() { s += g(i) }
          results[t] = s
        }
        println(results)
        let mut h = fn(i: Int) { i * 2 }
        let mut acc = 0
        for i in 0..<4 {
          acc += h(i)
          h = fn(j: Int) { j * 3 }
        }
        println(acc)
    "#,
        "[0, 9, 12, 15, 24, 21]\n18\n",
        None,
    );
}

#[test]
fn inlined_closures_respect_the_call_depth_limit() {
    // Near the call depth limit a numeric loop that calls closures must
    // trap exactly where the tree-walking evaluator does.
    let mut traps = 0;
    let limit = shiki_interpreter::CALL_DEPTH_LIMIT;
    for n in [limit - 7, limit - 4, limit - 3, limit - 2, limit - 1, limit] {
        let src = format!(
            r#"
fn deep(n: Int, xs: Array[F64]) -> F64 {{
  if n == 0 {{
    let w = 2.0
    let inner = fn(i: Int) {{ xs[i] * w }}
    let outer = fn(i: Int) {{ inner(i) + 1.0 }}
    let mut s = 0.0
    for i in 0..<xs.len() {{ s += outer(i) }}
    s
  }} else {{
    deep(n - 1, xs)
  }}
}}
fn main() effects {{ Console }} {{
  println(deep({n}, [1.0, 2.0, 3.0]))
}}
"#
        );
        let (out, trap) = agree(&src);
        match trap {
            Some((code, _)) => {
                assert_eq!(code, "SHK-R005");
                assert!(out.is_empty());
                traps += 1;
            }
            None => assert_eq!(out, "15\n"),
        }
    }
    // The boundary lies inside the tested range.
    assert!(traps > 0 && traps < 6, "{traps}");
}

#[test]
fn shared_arrays_are_read_only_on_the_numeric_path() {
    // Arrays captured by closures or held by other frames can be read by the
    // compiled loop but never written in place.
    compare(
        r#"
        let base = [1.0, 2.0, 3.0]
        let read = fn(i: Int) { base[i] }
        let mut copy = base
        for i in 0..<copy.len() {
          copy[i] = read(i) * 10.0 + base[i]
        }
        println(base)
        println(copy)
        let scale = fn(k: F64) {
          let mut local = base
          for i in 0..<local.len() { local[i] = local[i] * k }
          local[2]
        }
        let mut s = 0.0
        for i in 0..<3 { s += scale(i.to_f64()) }
        println(s)
        println(base)
    "#,
        "[1, 2, 3]\n[11, 22, 33]\n9\n[1, 2, 3]\n",
        None,
    );
}

#[test]
fn bulk_operations_reject_mismatched_shapes() {
    for (call, message) in [
        ("a.add([1.0])", "array lengths differ: 4 and 1"),
        ("a.add_scaled(2.0, [])", "array lengths differ: 4 and 0"),
        ("[true].select(a, a)", "array lengths differ: 1 and 4"),
        (
            "a.shift2d(3, 1, 0, 0.0)",
            "invalid grid width 3 for 4 elements",
        ),
        ("a.roll2d(0, 1, 1)", "invalid grid width 0 for 4 elements"),
        (
            "a.stencil2d(2, [1.0], 0.0)",
            "expected 9 stencil weights, got 1",
        ),
    ] {
        let src = format!(
            "fn main() effects {{ Console }} {{\n  let a = [1.0, 2.0, 3.0, 4.0]\n  println(a.scale(2.0))\n  let b = {call}\n  println(b)\n}}\n"
        );
        let program = parse(&src).unwrap();
        let checked = check(&program).unwrap();
        let mut out = vec![];
        let error = checked.run(&mut out).unwrap_err();
        assert_eq!(error.code, "SHK-R007");
        assert_eq!(&src[error.span.start..error.span.end], call);
        assert!(error.message.contains(message), "{}", error.message);
        assert_eq!(String::from_utf8(out).unwrap(), "[2, 4, 6, 8]\n");
    }
}

#[test]
fn bulk_operations_report_derivatives_and_wide_empty_grids() {
    compare(
        r#"
        println([2.0].grad(fn(x: Array[F64]) { [1.0, 2.0].scale(x[0])[1] }).is_err())
        println([2.0].grad(fn(x: Array[F64]) { x.add([1.0])[0] }).is_err())
        println([3.0].grad(fn(x: Array[F64]) { x[0] * x[0] }))
        let empty: Array[F64] = []
        println(empty.shift2d(Int.MAX, 1, 1, 0.0))
        println(empty.stencil2d(Int.MAX, [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0], 0.0))
        println(empty.roll2d(Int.MAX, -1, Int.MIN))
        println([1.0, 2.0].roll2d(1, Int.MIN, Int.MAX))
    "#,
        "true\ntrue\nOk([6])\n[]\n[]\n[]\n[2, 1]\n",
        None,
    );
}

#[test]
fn nested_blocks_in_expressions_keep_evaluation_order() {
    // A block in expression position may only bind lets: an assignment in a
    // nested block (here after `x` was read, or to the index being written)
    // must leave the numeric path rather than run out of order.
    compare(
        r#"
        let mut x = 10
        let mut y = 0
        for _ in 0..<1 { y = x + { { x = 20; 1 } } }
        println(y)
        println(x)
        let mut xs = [1.0, 2.0]
        let mut i = 0
        for _ in 0..<1 { xs[i] = { { i = 100; 9.0 } } }
        println(xs)
        println(i)
        let mut z = 0.0
        for k in 0..<3 { z += { let a = k.to_f64(); { let b = a * 2.0; b + 1.0 } } }
        println(z)
    "#,
        "11\n20\n[9, 2]\n100\n9\n",
        None,
    );
}

#[test]
fn record_fields_run_on_the_numeric_path() {
    // ADR 0229: `t.tape[t.pos] = ..` and `t.pos = ..` on a local record
    // run on the numeric path; a shared record is copied before the first
    // write, and an index out of bounds traps at the same place.
    compare_program(
        r#"struct T { tape: Array[Int], pos: Int, f: F64, rows: Array[Array[Int]] }

fn main() effects { Console } {
  let mut t = T { tape: [0, 0, 0, 0], pos: 1, f: 0.5, rows: [[1, 2], [3, 4]] }
  let snap = t
  for i in 0..<10 {
    t.tape[t.pos] = t.tape[t.pos] + i + t.rows[1][0]
    t.pos = (t.pos + 1) % 4
    t.f = t.f * 2.0
  }
  println(t.tape.to_string() + " " + t.pos.to_string() + " " + t.f.to_string())
  println(snap.tape.to_string() + " " + snap.pos.to_string() + " " + snap.f.to_string())
  let g = fn(k: Int) {
    let mut s = 0
    for i in 0..<k { s += t.tape[i % 4] + t.pos }
    s
  }
  println(g(8).to_string())
  let u = t
  let mut s = 0
  for i in 0..<4 { s += u.tape[i] * u.pos }
  println(s.to_string() + " " + t.tape.to_string())
  let mut v = T { tape: [1], pos: 3, f: 0.0, rows: [] }
  for i in 0..<2 { v.tape[v.pos] = 1 }
}
"#,
        "[16, 21, 24, 14] 3 512\n[0, 0, 0, 0] 1 0.5\n174\n225 [16, 21, 24, 14]\n",
        Some(("SHK-R007", "v.pos")),
    );
}

#[test]
fn self_recursive_functions_and_string_loops_match_reference() {
    // Issue #268: self-recursive compiled frames preserve value semantics
    // (including mut array/struct rebinds and shared snapshots), UTF-8 string
    // ops match the reference evaluator, and depth limits / traps match.
    compare_program(
        r#"struct Node { item: Int, left: Int, right: Int }
struct Tape { tape: Array[Int], pos: Int }

fn build(mut nodes: Array[Node], item: Int, depth: Int) -> (Array[Node], Int) {
  let idx = nodes.len()
  nodes = nodes.push(Node { item: item, left: -1, right: -1 })
  if depth > 0 {
    let (n1, l) = build(nodes, item * 2 + 1, depth - 1)
    let (n2, r) = build(n1, item * 2 + 2, depth - 1)
    nodes = n2
    nodes[idx] = Node { item: item, left: l, right: r }
  }
  (nodes, idx)
}

fn step_tape(t: Tape, n: Int) -> Tape {
  let Tape { tape: mut tape, pos: mut pos } = t
  if n == 0 {
    return Tape { tape: tape, pos: pos }
  }
  tape[pos] = tape[pos] + n
  pos = (pos + 1) % tape.len()
  step_tape(Tape { tape: tape, pos: pos }, n - 1)
}

fn mutate_copy(mut xs: Array[Int], n: Int) -> Array[Int] {
  if n <= 0 {
    return xs
  }
  xs[n % xs.len()] = xs[n % xs.len()] + n
  mutate_copy(xs, n - 1)
}

fn main() effects { Console } {
  let (nodes, root) = build([], 0, 3)
  println(nodes.len().to_string() + " " + root.to_string() + " " + nodes[root].left.to_string())

  let orig = [1, 2, 3]
  let updated = mutate_copy(orig, 5)
  println(orig.to_string() + " " + updated.to_string())

  let t0 = Tape { tape: [0, 0, 0], pos: 0 }
  let t1 = step_tape(t0, 6)
  println(t0.tape.to_string() + " " + t1.tape.to_string() + " " + t1.pos.to_string())

  let s = "abあ🙂z"
  let mut rebuilt = ""
  let mut codes = 0
  for c in s.chars() {
    rebuilt = rebuilt + c.to_string()
    codes += c.to_int()
  }
  println(rebuilt + " " + s.len().to_string() + " " + s.byte_len().to_string() + " " + codes.to_string())
  println(s.get(2).unwrap().to_string() + " " + s.get(3).unwrap().to_string())
}
"#,
        "15 0 1\n[1, 2, 3] [4, 7, 10]\n[0, 0, 0] [9, 7, 5] 0\nabあ🙂z 5 10 141249\nあ 🙂\n",
        None,
    );

    // String.get(oob).unwrap() traps with the same code and span.
    compare_program(
        r#"fn main() effects { Console } {
  let s = "abc"
  let mut c = 'a'
  for i in 0..<5 {
    c = s.get(i).unwrap()
  }
  println(c)
}
"#,
        "",
        Some(("SHK-R003", "s.get(i).unwrap()")),
    );

    // Self-recursive call depth limit traps with SHK-R005 at the function name.
    compare_program(
        r#"fn dive(n: Int) -> Int {
  if n == 0 { 0 } else { 1 + dive(n - 1) }
}
fn main() effects { Console } {
  println(dive(12000))
}
"#,
        "",
        Some(("SHK-R005", "dive")),
    );
}

#[test]
fn sort_by_compiled_fast_path_matches_reference_and_traps() {
    // Issue #270: compiled comparator fast path for packed scalars and values
    // preserves tie-breaking stability, captures, and trap diagnostics.
    compare_program(
        r#"struct Item { k: Int, id: Int }

fn cmp_desc(a: Int, b: Int) -> Int { b - a }

fn main() effects { Console } {
  let bias = 3
  let xs = [5, 1, 4, 2, 3, 2]
  println(xs.sort_by(cmp_desc))
  println(xs.sort_by(fn(a: Int, b: Int) { (a + bias) % 4 - (b + bias) % 4 }))
  let items = [
    Item { k: 2, id: 1 },
    Item { k: 1, id: 2 },
    Item { k: 2, id: 3 },
    Item { k: 1, id: 4 },
  ]
  let sorted = items.sort_by(fn(a: Item, b: Item) { a.k - b.k })
  for it in sorted {
    println(it.k.to_string() + ":" + it.id.to_string())
  }
}
"#,
        "[5, 4, 3, 2, 2, 1]\n[5, 1, 2, 2, 3, 4]\n1:2\n1:4\n2:1\n2:3\n",
        None,
    );

    compare_program(
        r#"fn main() effects { Console } {
  let xs = [2, 0, 1]
  println(xs.sort_by(fn(a: Int, b: Int) { 10 / a - 10 / b }))
}
"#,
        "",
        Some(("SHK-R002", "10 / b")),
    );
}

#[test]
fn inlined_callee_traps_keep_exact_backtrace_frames() {
    // Issue #268: traps inside a callee inlined into a compiled `FnTemplate`
    // (including non-scalar Array arguments and recursive callers) must match
    // the exact backtrace frames produced by the debug reference evaluator.
    let src = r#"fn pick(xs: Array[Int], i: Int) -> Int {
  xs[i]
}

fn outer(xs: Array[Int], i: Int) -> Int {
  pick(xs, i) + 1
}

fn main() effects { Console } {
  println(outer([1, 2], 9))
}
"#;
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    let mut fast_out = vec![];
    let fast_err = checked.run(&mut fast_out).unwrap_err();
    let mut dbg_out = vec![];
    let dbg_err = checked
        .debug(&mut dbg_out, Arc::new(|_, _, _| true))
        .unwrap_err();
    assert_eq!(fast_err.code, dbg_err.code);
    assert_eq!(fast_err.span, dbg_err.span);
    assert_eq!(fast_err.backtrace, dbg_err.backtrace);
    let frames = &fast_err.backtrace.as_ref().expect("backtrace").frames;
    assert_eq!(frames.len(), 3, "{frames:?}");
    assert_eq!(frames[0].function, "pick");
    assert_eq!(frames[1].function, "outer");
    assert_eq!(frames[2].function, "main");
}
