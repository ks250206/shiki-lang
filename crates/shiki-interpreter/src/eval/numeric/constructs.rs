//! Every construct of #1159 run twice, compiled and by the evaluator: the
//! output, the trap, its place and its backtrace must be the same.
use super::tests::TEMPLATES;
use std::cell::Cell;

thread_local! {
    /// The index at which compiled code takes `enumerate` to run out.
    pub(super) static LOST_INDEX: Cell<Option<u64>> = const { Cell::new(None) };
}

/// What a run printed, how it trapped and the loop nests it compiled.
type Run = (String, Option<String>, usize);

fn run(src: &str) -> Run {
    let program = shiki_syntax::parse(src).unwrap_or_else(|d| panic!("{}\n{src}", d.message));
    let checked = crate::check(&program).unwrap_or_else(|d| panic!("{}\n{src}", d.message));
    TEMPLATES.with(|c| c.set(0));
    let mut out = vec![];
    let error = checked.run(&mut out).err().map(|d| format!("{d:?}"));
    (
        String::from_utf8(out).unwrap(),
        error,
        TEMPLATES.with(Cell::get),
    )
}

/// Runs `src` compiled and by the evaluator, and returns what both printed
/// and how they trapped. `@` ends the body of a loop that compiles, where
/// `templates` nests do, and `§` starts a function that would otherwise
/// compile as a whole; it is run that way too.
#[track_caller]
fn same(src: &str, templates: usize) -> (String, Option<String>) {
    // A statement that only the evaluator runs. Spaces as long as it keep
    // every place the same.
    const WALK: &str = "if false { let q = \"a\".to_upper() }";
    let blank = " ".repeat(WALK.len());
    let walked = run(&src.replace(['@', '§'], WALK));
    assert_eq!(walked.2, 0, "{src}");
    for function in [WALK, &blank] {
        let compiled = run(&src.replace('§', function).replace('@', &blank));
        assert_eq!(compiled.0, walked.0, "{src}");
        assert_eq!(compiled.1, walked.1, "{src}");
        if function == WALK {
            assert_eq!(compiled.2, templates, "{src}");
        }
    }
    (walked.0, walked.1)
}

/// The values where F64 operations differ in more than rounding.
const FLOATS: &str = "[0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 0.75, 2.5, -2.5, 1.0e-300, -5.0e-324, 1.7e308, \
     -1.7e308, 709.9, -745.2, 3.0e10, 1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0, -(0.0 / 0.0)]";

/// `expression` of every pair of [`FLOATS`], compared by bits.
#[track_caller]
fn floats(expression: &str) {
    let src = format!(
        r#"
fn main() effects {{ Console }} {{
  let xs = {FLOATS}
  let mut out: Array[F64] = []
  for i in 0..<xs.len() {{
    for j in 0..<xs.len() {{
      let x = xs[i]
      let y = xs[j]
      out = out.push({expression})
      @
    }}
  }}
  for r in out {{ println(r.to_bits()) }}
}}
"#
    );
    let (out, error) = same(&src, 1);
    assert_eq!((out.lines().count(), error), (400, None), "{expression}");
}

#[test]
fn unary_f64_methods() {
    for name in [
        "atan", "tan", "asin", "acos", "sinh", "cosh", "log10", "log2", "cbrt", "signum", "fract",
        "ln_1p", "exp_m1", "exp2", "recip",
    ] {
        floats(&format!("(x + y).{name}()"));
        floats(&format!("(x * y).{name}()"));
    }
}

#[test]
fn f64_methods_of_several_operands() {
    floats("x.atan2(y)");
    floats("x.pow(y)");
    floats("x.mul_add(y, x)");
    floats("x.mul_add(0.1, y)");
    floats("x.clamp(-1.0, 1.0)");
    floats("x.clamp(-0.0, 0.0) + y");
    for n in [
        "0",
        "1",
        "-1",
        "2",
        "3",
        "-7",
        "1023",
        "9223372036854775807",
        "(-9223372036854775807 - 1)",
    ] {
        floats(&format!("x.powi({n})"));
    }
}

#[test]
fn clamp_traps_on_bounds_out_of_order_or_nan() {
    for bounds in ["1.0, x", "x, 1.0", "x, x"] {
        for xs in ["[1.0, 2.0]", "[1.0, 0.5]", "[1.0, 0.0 / 0.0]"] {
            let (_, error) = same(
                &format!(
                    r#"
fn main() effects {{ Console }} {{
  let xs = {xs}
  let mut s = 0.0
  for x in xs {{
    s += x.clamp({bounds})
    @
  }}
  println(s)
}}
"#
                ),
                1,
            );
            if xs.contains("0.0 / 0.0") {
                assert!(error.unwrap().contains("invalid clamp bounds"));
            }
        }
    }
}

/// `for i, x, y ..` over a sequence, whose items are pushed as Ints or F64s.
#[track_caller]
fn sequence(pattern: &str, items: &str, item: &str) -> (String, Option<String>) {
    same(
        &format!(
            r#"
fn main() effects {{ Console }} {{
  let xs = [1.5, -0.0, 0.0 / 0.0, 4.0]
  let ys = [10.0, 20.0, 30.0]
  let ns = [7, 8, 9]
  let empty: Array[F64] = []
  let rows = [[1.0, 2.0], [3.0], [4.0, 5.0, 6.0]]
  let words = ["a", "あ", ""]
  let max = 9223372036854775807
  let min = -9223372036854775807 - 1
  let mut k = 2
  let mut out = [0.25]
  let mut steps = 0
  for {pattern} in {items} {{
    steps += 1
    if steps > 5 {{ break }}
    if steps == 2 {{ continue }}
    k = 100
    out = out.push({item})
    @
  }}
  println((out, steps, k))
}}
"#
        ),
        // An empty array does not show the type of its elements.
        usize::from(!items.contains("empty")),
    )
}

#[test]
fn enumerate_and_zip() {
    for (pattern, items, item) in [
        ("(i, x)", "xs.iter().enumerate()", "x * i.to_f64()"),
        ("(i, x)", "empty.iter().enumerate()", "x * i.to_f64()"),
        ("(i, _)", "xs.iter().enumerate()", "i.to_f64()"),
        ("(_, x)", "xs.iter().enumerate()", "x"),
        ("_", "xs.iter().enumerate()", "k.to_f64()"),
        ("(i, n)", "ns.iter().enumerate()", "(n * 10 + i).to_f64()"),
        ("(i, j)", "(3..<9).enumerate()", "(i * 10 + j).to_f64()"),
        ("(i, j)", "(3..=3).enumerate()", "(i * 10 + j).to_f64()"),
        ("(i, r)", "rows.iter().enumerate()", "r[0] + i.to_f64()"),
        (
            "(i, w)",
            "words.iter().enumerate()",
            "(w.len() * 10 + i).to_f64()",
        ),
        ("(x, y)", "xs.iter().zip(ys.iter())", "x - y"),
        ("(y, x)", "ys.iter().zip(xs.iter())", "x - y"),
        ("(x, y)", "xs.iter().zip(empty.iter())", "x - y"),
        ("(x, y)", "empty.iter().zip(xs.iter())", "x - y"),
        ("(x, n)", "xs.iter().zip(ns.iter())", "x * n.to_f64()"),
        ("(x, i)", "xs.iter().zip(5..<100)", "x * i.to_f64()"),
        (
            "(i, (x, y))",
            "xs.iter().zip(ys.iter()).enumerate()",
            "x * y + i.to_f64()",
        ),
        (
            "((i, x), y)",
            "xs.iter().enumerate().zip(ys.iter())",
            "x * y + i.to_f64()",
        ),
        ("x", "xs.iter()", "x"),
    ] {
        let (_, error) = sequence(pattern, items, item);
        assert_eq!(error, None);
    }
}

#[test]
fn step_by_and_rev() {
    for items in [
        "(0..<10).step_by(3)",
        "(0..=9).step_by(3)",
        "(0..<9).step_by(3)",
        "(0..<10).step_by(k)",
        "(0..<10).step_by(1)",
        "(0..<10).step_by(100)",
        "(5..<5).step_by(2)",
        "(9..<5).step_by(2)",
        "(9..=5).step_by(2)",
        "(-4..<4).step_by(3)",
        "(min..<min + 4).step_by(2)",
        "(max - 4..=max).step_by(2)",
        "(min..=max).step_by(max)",
        "(0..<10).step_by(max)",
        "(0..<10).rev()",
        "(0..=10).rev()",
        "(3..<3).rev()",
        "(3..=3).rev()",
        "(4..<3).rev()",
        "(min..<min + 3).rev()",
        "(min..=max).rev()",
        "(max - 2..=max).rev()",
        "(0..<10).step_by(3).rev()",
        "(0..<10).rev().step_by(3)",
        "(0..<20).step_by(2).step_by(3)",
        "(0..<10).rev().step_by(2).rev()",
        "(min..=max).step_by(max).rev()",
        "ns.iter().rev()",
        "ns.iter().step_by(2)",
    ] {
        let (_, error) = sequence("i", items, "(i % 1000).to_f64()");
        assert_eq!(error, None, "{items}");
    }
    for (pattern, items) in [
        ("(j, i)", "(0..<10).rev().enumerate()"),
        ("(j, i)", "(0..<10).enumerate().rev()"),
        ("(j, i)", "(0..<10).enumerate().step_by(4)"),
        ("(j, i)", "(0..<10).step_by(3).zip((0..<9).rev())"),
        ("(i, j)", "ns.iter().rev().zip(2..<4)"),
    ] {
        let (_, error) = sequence(pattern, items, "(i * 100 + j).to_f64()");
        assert_eq!(error, None, "{items}");
    }
}

/// Sequences of more items than `enumerate` has indices, as far as the
/// evaluator can run them: it pulls every item that it passes over.
#[test]
fn enumerate_of_more_items_than_indices() {
    for (pattern, items, item) in [
        ("(i, n)", "(min..=max).enumerate()", "i + n % 1000"),
        ("(i, n)", "(-1..=max).enumerate()", "i * 10 + n"),
        (
            "(i, n)",
            "(min..=max).enumerate().step_by(3)",
            "i + n % 1000",
        ),
        (
            "(i, n)",
            "(min..=max).step_by(2).enumerate()",
            "i + n % 1000",
        ),
        ("(i, n)", "(min..=max).rev().enumerate()", "i + n % 1000"),
        (
            "(j, (i, _))",
            "(min..=max).enumerate().enumerate()",
            "i + j",
        ),
        (
            "((i, _), n)",
            "(min..=max).enumerate().zip(ns.iter())",
            "i * n",
        ),
        (
            "(n, (i, _))",
            "ns.iter().zip((min..=max).enumerate())",
            "i * n",
        ),
        (
            "(n, (i, _))",
            "ns.iter().zip((min..=max).enumerate()).rev()",
            "i * n",
        ),
        // Neither side is pulled where the other is known to be empty.
        (
            "((i, _), n)",
            "(min..=max).enumerate().rev().zip(0..<0)",
            "i * n",
        ),
        (
            "(n, (i, _))",
            "(0..<0).zip((-1..=max).enumerate().rev())",
            "i * n",
        ),
        ("(i, n)", "(max..<min).enumerate().rev()", "i * n"),
    ] {
        let (_, error) = sequence(pattern, items, &format!("({item}).to_f64()"));
        assert_eq!(error, None, "{items}");
    }
}

/// Where the indices of `enumerate` run out, for every way to get there.
/// The evaluator would first pull 2^63 items, so here they run out at `lost`
/// in compiled code, and the evaluator maps each pair to itself or traps.
#[test]
fn enumerate_runs_out_of_indices_like_the_evaluator() {
    let program = |pattern: &str, items: &str, item: &str, stop: usize, walk: &str| {
        format!(
            r#"
fn main() effects {{ Console }} {{
  let mut out = [-1]
  let mut steps = 0
  for {pattern} in {items} {{
    out = out.push({item})
    steps += 1
    if steps == {stop} {{ break }}
    {walk}
  }}
  println(out)
}}
"#
        )
    };
    let lost = 4;
    let mut trapped = 0;
    let mut finished = 0;
    for range in ["(0..<0)", "(0..<1)", "(0..<4)", "(10..=14)", "(0..<9)"] {
        for (pattern, items, item) in [
            ("(i, n)", "R.E", "i * 100 + n"),
            ("(i, n)", "R.E.rev()", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(1)", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(2)", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(3)", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(4)", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(7)", "i * 100 + n"),
            ("(i, n)", "R.E.step_by(3).rev()", "i * 100 + n"),
            ("(i, n)", "R.E.rev().step_by(3)", "i * 100 + n"),
            ("(i, n)", "R.E.rev().rev()", "i * 100 + n"),
            ("(i, n)", "R.step_by(2).E", "i * 100 + n"),
            ("(i, n)", "R.rev().E", "i * 100 + n"),
            ("(j, (i, n))", "R.E.step_by(2).E", "i * 100 + n + j * 1000"),
            ("(j, (i, n))", "R.E.rev().E.rev()", "i * 100 + n + j * 1000"),
            ("((i, n), k)", "R.E.zip(0..<K)", "i * 100 + n + k * 1000"),
            ("((i, n), k)", "R.E.rev().zip(0..<K)", "i * 100 + n + k"),
            ("((i, n), k)", "R.E.zip(0..<K).rev()", "i * 100 + n + k"),
            (
                "((i, n), k)",
                "R.E.step_by(2).zip(0..<K)",
                "i * 100 + n + k",
            ),
            ("(k, (i, n))", "(0..<K).zip(R.E)", "i * 100 + n + k * 1000"),
            ("(k, (i, n))", "(0..<K).zip(R.E.rev())", "i * 100 + n + k"),
            ("(k, (i, n))", "(0..<K).zip(R.E).rev()", "i * 100 + n + k"),
            (
                "(k, (i, n))",
                "(0..<K).zip(R.E.step_by(3))",
                "i * 100 + n + k",
            ),
            // The end of a `zip` is not known before it is pulled.
            (
                "((i, n), (j, k))",
                "R.E.zip((0..<K).zip(0..<8))",
                "i * 100 + n + j + k",
            ),
            (
                "((i, n), (j, k))",
                "R.E.zip((0..<K).zip(0..<8).rev())",
                "i * 100 + n + j + k",
            ),
            (
                "((i, n), (j, k))",
                "R.E.zip((0..<8).E.step_by(K + 1))",
                "i * 100 + n + j + k",
            ),
            (
                "((i, n), (j, k))",
                "(0..<8).E.step_by(K + 1).zip(R.E)",
                "i * 100 + n + j + k",
            ),
            (
                "((i, n), (j, k))",
                "R.E.step_by(2).zip((0..<K).E.step_by(5))",
                "i * 100 + n + j + k",
            ),
            (
                "(((i, n), k), m)",
                "R.E.zip(0..<K).zip(0..<6)",
                "i * 100 + n + k + m",
            ),
        ] {
            let ends: &[&str] = if items.contains('K') {
                &["0", "1", "2", "3", "4", "5"]
            } else {
                &["0"]
            };
            for end in ends {
                let items = items.replace('R', range).replace('K', end);
                for stop in [1, 2, 3, 4, 100] {
                    let checked = format!(
                        "enumerate().map(fn(p: (Int, Int)) {{ assert p.0 != {lost}\n p }})"
                    );
                    // The items of a second `enumerate` are pairs.
                    let pairs = checked.replace("(Int, Int)", "(Int, (Int, Int))");
                    let mut walked = items.clone();
                    if let Some(at) = pattern
                        .starts_with("(j, (i")
                        .then(|| walked.rfind('E'))
                        .flatten()
                    {
                        walked.replace_range(at..=at, &pairs);
                    }
                    let walked = walked.replace('E', &checked);
                    let walk = "if false { let q = \"a\".to_upper() }";
                    let expected = run(&program(pattern, &walked, item, stop, walk));
                    LOST_INDEX.set(Some(lost));
                    let items = items.replace('E', "enumerate()");
                    let compiled = run(&program(pattern, &items, item, stop, ""));
                    LOST_INDEX.set(None);
                    let place = format!("{items}, {stop} steps");
                    assert_eq!((expected.2, compiled.2), (0, 1), "{place}");
                    assert_eq!(compiled.0, expected.0, "{place}");
                    match (&compiled.1, &expected.1) {
                        (None, None) => finished += 1,
                        (Some(a), Some(b)) => {
                            assert!(a.contains("enumeration overflow"), "{place}: {a}");
                            assert!(b.contains("assertion failed"), "{place}: {b}");
                            trapped += 1;
                        }
                        (a, b) => panic!("{place}: {a:?}, but {b:?} in the evaluator"),
                    }
                }
            }
        }
    }
    assert!(trapped > 300 && finished > 300, "{trapped}, {finished}");
}

/// The evaluator's own `enumerate` near `Int.MAX`: it traps in place of the
/// item with that index, and `rev` traps before its first item.
#[test]
fn the_evaluator_never_gives_the_last_index() {
    use crate::value::{Source, Stage, Value};
    let src = r#"
fn forward(it: Iterator[(Int, Int)], stop: Int) -> Int {
  let mut last = 0
  for (i, n) in it { last = i
    if n == stop { break } }
  last
}
fn backward(it: Iterator[(Int, Int)], stop: Int) -> Int {
  let mut last = 0
  for (i, n) in it.rev() { last = i
    if n == stop { break } }
  last
}
fn main() {}
"#;
    let program = shiki_syntax::parse(src).unwrap();
    let checked = crate::check(&program).unwrap();
    // The items count from 0 and the indices from `Int.MAX - 2`.
    let call = |name: &str, items: i64, stop: i64| {
        let mut it = Source::Range(0..items).pipeline();
        std::sync::Arc::make_mut(&mut it)
            .stages
            .push(Stage::Enumerate(i64::MAX - 2));
        let mut sink = std::io::sink();
        let value = crate::eval::Vm {
            #[cfg(not(target_family = "wasm"))]
            control: crate::host::Control::default(),
            globals: &checked.globals,
            types: &checked.types,
            cells: None,
            widgets: None,
            captures: &checked.captures,
            out: &mut sink,
            #[cfg(not(target_family = "wasm"))]
            policy: &crate::Policy::default(),
            depth: 0,
            expr_depth: 0,
            console: vec![],
            #[cfg(not(target_family = "wasm"))]
            capture_stderr: false,
            handlers: vec![],
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: None,
            call_stack: Vec::new(),
        }
        .invoke(
            checked.globals.functions[name].function,
            vec![
                Value::Iterator(it, 1),
                Value::Lit(shiki_syntax::Literal::Int(stop)),
            ],
        );
        value.map(|v| v.to_string()).map_err(|d| {
            (
                d.code.to_string(),
                d.message.to_string(),
                place(src, d.span),
            )
        })
    };
    let trap = |items: &str| {
        let at = src.find(&format!("for (i, n) in {items} {{")).unwrap();
        let end = at + src[at..].find("} }").unwrap() + 3;
        Err((
            "SHK-R001".to_owned(),
            "enumeration overflow".to_owned(),
            src[at..end].to_owned(),
        ))
    };
    assert_eq!(call("forward", 2, 9), Ok((i64::MAX - 1).to_string()));
    assert_eq!(call("backward", 2, 1), Ok((i64::MAX - 1).to_string()));
    assert_eq!(call("forward", 3, 1), Ok((i64::MAX - 1).to_string()));
    assert_eq!(call("forward", 3, 2), trap("it"));
    assert_eq!(call("backward", 3, 2), trap("it.rev()"));
}

fn place(src: &str, span: shiki_syntax::Span) -> String {
    src[span.start..span.end].to_owned()
}

/// Compiled loops at the real limit, where the evaluator does not finish.
#[test]
fn enumerate_traps_at_the_last_index() {
    let run = |items: &str, stop: usize| {
        let src = format!(
            r#"
fn main() effects {{ Console }} {{
  let max = 9223372036854775807
  let min = -9223372036854775807 - 1
  let mut out = [0]
  for (i, n) in {items} {{
    out = out.push(i).push(n)
    if out.len() > {stop} * 2 {{ break }}
  }}
  println(out)
}}
"#
        );
        let program = shiki_syntax::parse(&src).unwrap();
        let checked = crate::check(&program).unwrap();
        TEMPLATES.with(|c| c.set(0));
        let mut out = vec![];
        let result = checked.run(&mut out);
        assert_eq!(TEMPLATES.with(Cell::get), 1, "{items}");
        match result {
            Ok(()) => String::from_utf8(out).unwrap().trim_end().to_owned(),
            Err(d) => {
                assert_eq!(
                    (d.code, d.message.as_str()),
                    ("SHK-R001", "enumeration overflow")
                );
                let place = place(&src, d.span);
                assert!(place.starts_with("for (i, n)") && place.ends_with('}'));
                "trap".to_owned()
            }
        }
    };
    const MAX: i64 = i64::MAX;
    for (items, stop, expected) in [
        ("(min..=max).enumerate().rev()", 1, "trap".to_owned()),
        ("(-1..=max).enumerate().rev()", 1, "trap".to_owned()),
        // The item with the index Int.MAX cannot be built (see above).
        ("(0..=max).enumerate().rev()", 1, "trap".to_owned()),
        (
            "(0..<max).enumerate().rev()",
            2,
            format!("[0, {0}, {0}, {1}, {1}]", MAX - 1, MAX - 2),
        ),
        (
            "(min..<-1).enumerate().rev()",
            1,
            format!("[0, {}, -2]", MAX - 1),
        ),
        (
            "(min..=max).enumerate().step_by(max)",
            1,
            format!("[0, 0, {}]", i64::MIN),
        ),
        ("(min..=max).enumerate().step_by(max)", 2, "trap".to_owned()),
        (
            "(min..=max).enumerate().step_by(max - 1)",
            2,
            format!("[0, 0, {}, {}, -2]", i64::MIN, MAX - 1),
        ),
        (
            "(min..=max).enumerate().step_by(max - 1)",
            3,
            "trap".to_owned(),
        ),
        (
            "(0..<max).enumerate().step_by(max - 1)",
            3,
            format!("[0, 0, 0, {0}, {0}]", MAX - 1),
        ),
    ] {
        assert_eq!(run(items, stop), expected, "{items}, {stop} steps");
    }
}

#[test]
fn step_by_traps_on_a_count_that_is_not_positive() {
    for items in [
        "(0..<10).step_by(0)",
        "(0..<10).step_by(-1)",
        "(0..<10).step_by(min)",
        // The count is checked even where there is nothing to step over.
        "(5..<5).step_by(0)",
        "(0..<10).step_by(k - 2)",
        "(0..<10).rev().step_by(k - 3)",
        // ... and before what follows it.
        "(0..<ns[0]).step_by(0).step_by(ns[3])",
    ] {
        let (_, error) = sequence("i", items, "i.to_f64()");
        assert!(error.unwrap().contains("invalid step_by count"), "{items}");
    }
}

#[test]
fn a_sequence_iterates_the_arrays_it_started_with() {
    let (out, _) = same(
        r#"
fn main() effects { Console } {
  let mut xs = [1.0, 2.0, 3.0]
  let mut ns = [5, 6, 7]
  let mut s = 0.0
  for (i, (x, n)) in xs.iter().zip(ns.iter()).enumerate() {
    xs[i] = x + 10.0
    ns[2] = 100
    xs = xs.push(s)
    s += x * n.to_f64() + i.to_f64()
    @
  }
  println((s, xs, ns))
}
"#,
        1,
    );
    assert_eq!(out, "(41, [11, 12, 13, 0, 5, 18], [5, 6, 100])\n");
}

#[test]
fn labeled_exits_and_returns_leave_sequences() {
    same(
        r#"
fn find(xs: Array[Int], t: Int) -> Int {
  §
  'outer: for (i, x) in xs.iter().enumerate() {
    for j in (0..<x).rev().step_by(2) {
      if j == 1 { continue 'outer }
      if i == 4 { break 'outer }
      if j * x == t { return i * 1000 + j }
    }
    @
  }
  -1
}
fn main() effects { Console } {
  let xs = [3, 5, 6, 8, 20, 4]
  println((find(xs, 20), find(xs, 30), find(xs, 56), find(xs, 1), find(xs, 12)))
}
"#,
        1,
    );
}

/// A write to `c[i][j]` for the pairs of `ij`.
#[track_caller]
fn nested(ij: &str, write: &str) -> (String, Option<String>) {
    same(
        &format!(
            r#"
fn main() effects {{ Console }} {{
  let mut c = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  let mut n = [[1, 2, 3], [4, 5]]
  let mut b = [[true, false], [false, true]]
  let whole = c
  let row = c[0]
  let nan = 0.0 / 0.0
  let mut m = [row, row, row]
  let at = {ij}
  let mut s = 0
  defer {{ println((c, n, b, whole, row, m, s)) }}
  for t in 0..<at.len() {{
    let i = at[t] / 10
    let j = at[t] % 10
    {write}
    s += 1
    @
  }}
}}
"#
        ),
        1,
    )
}

#[test]
fn nested_writes() {
    let all = "[0, 1, 2, 10, 11, 12, 0]";
    for write in [
        "c[i][j] = 7.5",
        "c[i][j] = -0.0",
        "c[i][j] = nan",
        "c[i][j] += 0.1",
        "c[i][j] -= 0.1",
        "c[i][j] *= 0.0 - 0.0",
        "c[i][j] /= 0.0",
        "c[i][j] %= 0.7",
        "c[i][j] += c[1 - i][j] * c[i][2 - j]",
        "c[i][j] = c[i][0]\n    c[i][0] = 9.0",
        "n[i][0] += j\n    n[i][1] = n[i][0] * 2",
        "b[i][j % 2] = !b[j % 2][i]",
        "m[j][i] += 1.0\n    m[2 - j][i] = m[j][0]",
        "c[i][j] += 1.0\n    m[j][2] -= c[i][j]\n    n[i][0] += 1",
        "let old = c[i]\n    c[i][j] = old[2 - j] + 1.0\n    m[j] = old",
        "for x in c[i] { c[i][j] += x\n@\n}",
        "c[i] = c[1 - i]\n    c[i][j] += 1.0",
    ] {
        let (_, error) = nested(all, write);
        assert_eq!(error, None, "{write}");
    }
}

#[test]
fn nested_writes_trap_like_the_evaluator() {
    for at in ["[0, 20]", "[0, 3]", "[1, -10]", "[1, -1]", "[0, 23]"] {
        for write in [
            "c[i][j] = 7.5",
            "c[i][j] += 0.1",
            // Both indices come before the right-hand side.
            "c[i][j] += 1.0 / (at[t] / 0).to_f64()",
            "c[i][at[t + 100]] = 1.0",
            "c[i][j] = c[j][i]",
        ] {
            let (_, error) = nested(at, write);
            assert!(error.is_some(), "{at} {write}");
        }
    }
    // The elements written before a trap stay.
    let (out, error) = nested("[0, 10, 11]", "n[i][j] += 9223372036854775803");
    assert!(error.unwrap().contains("overflow"));
    assert!(out.contains("[9223372036854775804, 2, 3]"), "{out}");
}

#[test]
fn matrix_product_and_records_with_matrices() {
    same(
        r#"
struct Grid { cells: Array[Array[F64]], count: Int }
fn multiply(a: Array[Array[F64]], b: Array[Array[F64]], n: Int) -> Array[Array[F64]] {
  §
  let mut c = [[0.0, 0.0], [0.0, 0.0]]
  for i in 0..<n { for k in 0..<n { for j in 0..<n {
    c[i][j] += a[i][k] * b[k][j]
    @
  } } }
  c
}
fn fill(mut g: Grid) -> Grid {
  §
  for i in 0..<2 { for j in 0..<2 {
    g.cells[i][j] += (i * 2 + j).to_f64()
    g.cells[j][i] *= 1.5
    g.count += 1
    @
  } }
  g
}
fn main() effects { Console } {
  let a = [[1.0, 2.0], [3.0, 4.0]]
  println((multiply(a, a, 2), a))
  let g = Grid { cells: a, count: 0 }
  println((fill(g), g))
}
"#,
        2,
    );
}

#[test]
fn asserts() {
    for (test, holds) in [
        ("x > 0.0", true),
        ("n >= 1 && x < 100.0", true),
        ("o.unwrap_or(1.0) == 1.0", true),
        ("true", true),
        ("x < 2.0", false),
        ("x != x * 1.0", false),
        ("n % 3 != 0", false),
        ("n + 1 == xs.len() + 100", false),
        ("w == \"no\"", false),
        ("[x, 1.0][0] == 5.0", false),
        ("!(n == 2)", false),
        ("n == 1 || x > 5.0", false),
        ("half(x) == Ok(0.75)", false),
        ("b == (n < 2)", false),
        ("c == 'z'", false),
    ] {
        let templates = usize::from(!test.starts_with('['));
        let (_, error) = same(
            &format!(
                r#"
fn half(x: F64) -> Result[F64, String] {{ if x > 9.0 {{ Err("big") }} else {{ Ok(x / 2.0) }} }}
fn main() effects {{ Console }} {{
  let xs = [1.5, 2.5, 3.5]
  let w = "é"
  let b = true
  let c = 'c'
  let o: Option[F64] = None
  let mut n = 0
  defer {{ println(n) }}
  for x in xs {{
    n += 1
    assert {test}
    @
  }}
}}
"#
            ),
            templates,
        );
        assert_eq!(error.is_none(), holds, "{test}: {error:?}");
    }
}

#[test]
fn options_and_results_propagate() {
    let program = |x: &str| {
        format!(
            r#"
fn half(x: F64) -> Result[F64, String] {{
  if x < 0.0 {{ Err("negative " + "x") }} else {{ Ok(x * 0.5) }}
}}
fn twice(x: F64) -> Result[F64, String] {{ Ok(half(half(x)?)? + half(x - 1.0)?) }}
fn some(x: F64) -> Option[Int] {{ if x < 0.0 {{ None }} else {{ Some(3) }} }}
fn first(xs: Array[F64]) -> Option[F64] {{
  §
  for i in 0..<xs.len() {{ if some(xs[i])? > i {{ return Some(xs[i]) }}
    @
  }}
  None
}}
fn sum(mut xs: Array[F64]) -> Result[F64, String] {{
  §
  let mut s = 0.0
  for i in 0..<xs.len() {{
    xs[i] += 1.0
    s += twice(xs[i] - 1.0)?
    xs[i] = s
    @
  }}
  Ok(s + xs[0])
}}
fn known(xs: Array[F64], given: Result[F64, String]) -> Result[F64, String] {{
  §
  let mut s = 0.0
  for x in xs {{
    s += given? + x
    @
  }}
  Ok(s)
}}
fn count(xs: Array[F64]) -> Option[Int] {{
  §
  let mut s = 0
  for x in xs {{
    s += some(x)?
    @
  }}
  Some(s)
}}
fn picked(xs: Array[F64], n: Int) -> Option[F64] {{
  §
  let mut s = 0.0
  for i in 0..<n {{
    s += xs.get(i)?
    @
  }}
  Some(s)
}}
fn main() effects {{ Console }} {{
  let xs = {x}
  println((sum(xs), count(xs), first(xs), picked(xs, 3), picked(xs, 4), xs))
  println((known(xs, half(xs[0])), known(xs, half(-xs[0]))))
}}
"#
        )
    };
    let (out, _) = same(&program("[1.0, 2.0, 3.5]"), 5);
    assert!(out.starts_with("(Ok(3.625), Some(9)"), "{out}");
    let (out, _) = same(&program("[2.0, -2.0, 3.5]"), 5);
    assert!(out.starts_with("(Err(\"negative x\"), None"), "{out}");
}

#[test]
fn unwrap_or_of_options_results_and_elements() {
    let (_, error) = same(
        r#"
fn half(x: F64) -> Result[F64, String] { if x < 0.0 { Err("negative") } else { Ok(x * 0.5) } }
fn some(n: Int) -> Option[Int] { if n % 2 == 0 { None } else { Some(n) } }
fn main() effects { Console } {
  let xs = [1.0, -2.0, 0.0 / 0.0, 4.0]
  let ns = [3, 4]
  let words = ["a", "b"]
  let none: Option[F64] = None
  let given = Some(2.5)
  let min = -9223372036854775807 - 1
  let mut s = [0.0]
  let mut n = 0
  for i in -2..<6 {
    s = s.push(xs.get(i).unwrap_or(-0.0))
    s = s.push(xs.get(i.min(i + min / 2)).unwrap_or(i.to_f64()))
    s = s.push(half(i.to_f64()).unwrap_or(9.0))
    s = s.push(none.unwrap_or(0.5) + given.unwrap_or(1.0))
    n += some(i).unwrap_or(100) + ns.get(i).unwrap_or(1000)
    @
  }
  println((s, n))
}
"#,
        1,
    );
    assert_eq!(error, None);
    // The default runs even where it is not used.
    let (_, error) = same(
        r#"
fn main() effects { Console } {
  let xs = [1, 2]
  let mut n = 0
  for i in 0..<2 {
    n += xs.get(i).unwrap_or(10 / (1 - i))
    @
  }
  println(n)
}
"#,
        1,
    );
    assert!(error.unwrap().contains("division by zero"));
}

/// A trait of the program may name a method as a built-in conversion: it is
/// the one that runs where the built-in type has none.
#[test]
fn a_program_can_have_its_own_conversions() {
    let program = |value: &str| {
        format!(
            r#"
trait Odd {{ fn to_int(self: Self) -> Option[Int] }}
impl[T] Odd for T {{ fn to_int(self: Self) -> Option[Int] {{ Some(7) }} }}
fn main() effects {{ Console }} {{
  let xs = [1.5, 2.5]
  let mut n = 0
  for x in xs {{
    n += {value}.to_int().unwrap()
    @
  }}
  println(n)
}}
"#
        )
    };
    assert_eq!(same(&program("x"), 1), ("3\n".to_owned(), None));
    for value in ["(x > 2.0)", "xs", "n"] {
        assert_eq!(same(&program(value), 0), ("14\n".to_owned(), None));
    }
}

/// `t = value` for a number of another type than Int or F64.
#[track_caller]
fn number(start: &str, other: &str, show: &str, value: &str) -> (String, Option<String>) {
    same(
        &format!(
            r#"
fn main() effects {{ Console }} {{
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  let mut t = {start}
  let h = {other}
  defer {{ println(({show})) }}
  for i in 0..<6 {{
    let x = i.to_f64()
    t = {value}
    @
  }}
}}
"#
        ),
        1,
    )
}

#[test]
fn narrow_floats() {
    for (width, start, other) in [
        ("f32", "0.1", "0.3"),
        ("f32", "1.0e38", "-3.0"),
        ("f32", "-0.0", "0.0"),
        ("f32", "inf", "nan"),
        ("f16", "0.1", "1000.0"),
        ("bf16", "0.1", "3.7"),
    ] {
        for value in [
            "t * h + h",
            "t / h - t",
            "-(t % h)",
            "if t < h { t + h } else { t - h }",
            "if t == h || t != t { h } else { t * t }",
            "(t.to_f64() * 1.1 + x).to_WIDTH()",
            "(x * 0.1).to_WIDTH() - t",
        ] {
            let (_, error) = number(
                &format!("({start}).to_{width}()"),
                &format!("({other}).to_{width}()"),
                "t, t.to_f64().to_bits()",
                &value.replace("WIDTH", width),
            );
            assert_eq!(error, None);
        }
    }
}

#[test]
fn fixed_width_integers() {
    let mut traps = 0;
    for (width, start, other) in [
        ("i32", "2147483600", "7"),
        ("i32", "-2147483600", "-7"),
        ("i32", "5", "0"),
        ("u8", "3", "2"),
        ("u8", "200", "31"),
        ("i8", "-128", "-1"),
        ("u64", "9223372036854775800", "9223372036854775807"),
        ("u32", "4294967290", "2"),
        ("i16", "-300", "5"),
    ] {
        for value in [
            "t + h",
            "t - h",
            "t * h",
            "t / h",
            "t % h",
            "(t & h) | (t ^ h)",
            "t << h",
            "t >> h",
            "~t",
            "if t < h { t + h } else if t == h { h } else { t }",
            "if t >= h && t != h { h } else { t }",
            "t.wrapping_add(h).wrapping_mul(h)",
            "t.wrapping_sub(h)",
            "t.saturating_add(h)",
            "t.saturating_mul(h).saturating_sub(h)",
            "(i * 40 - 1).to_WIDTH().unwrap()",
            "if t.to_f64() > x { h } else { t }",
        ] {
            let (_, error) = number(
                &format!("({start}).to_{width}().unwrap()"),
                &format!("({other}).to_{width}().unwrap()"),
                "t, h",
                &value.replace("WIDTH", width),
            );
            traps += usize::from(error.is_some());
        }
    }
    assert!(traps > 20, "{traps}");
}

#[test]
fn typed_literals_arrays_and_functions_of_fixed_widths() {
    let (out, error) = same(
        r#"
struct S { n: I32, x: F32, q: Array[I32] }
fn add(a: I32, b: I32) -> I32 { a + b }
fn main() effects { Console } {
  let ns: Array[I32] = [1i32, 2i32, 3i32]
  let xs = [0.5f32, 0.1f32, -0.0f32]
  let zs = [Complex(1.0, 2.0), Complex(-0.0, 0.5), Complex(3.0, 0.0)]
  let mut s = S { n: 4i32, x: 0.25f32, q: ns }
  let mut last: I32 = 7
  let mut z = Complex(0.0, 0.0)
  for i in 0..<3 {
    let one: I32 = 1
    s.n = add(s.n, ns[i] * one)
    s.x += xs[i]
    s.q[i] += 10i32
    z = z + zs[i] * zs[2 - i]
    last = ns[i] - 2i32
    @
  }
  println((s, last, z, ns))
}
"#,
        1,
    );
    assert_eq!(error, None);
    assert!(out.contains("[11, 12, 13]"), "{out}");
}

#[test]
fn complex_numbers() {
    for (start, other) in [
        ("Complex(0.5, -0.25)", "Complex(1.1, 0.7)"),
        ("Complex(-0.0, 0.0)", "Complex(0.0, 0.0)"),
        ("Complex(1.0e200, 1.0e200)", "Complex(1.0e200, -1.0e-200)"),
        ("Complex(inf, nan)", "Complex(1.0, -inf)"),
    ] {
        for value in [
            "t * h + h",
            "t - h",
            "t / h",
            "-t * h.conj()",
            "t * 1.5 + 0.5 * h",
            "t / 3.0",
            "t / 0.0",
            "Complex(t.imag() + x, h.real())",
            "Complex(t.abs(), h.arg())",
            "if t == h { h } else { t + h }",
            "if t != h && t.is_finite() { t * t } else { h }",
        ] {
            let (_, error) = number(
                start,
                other,
                "t, t.real().to_bits(), t.imag().to_bits()",
                value,
            );
            assert_eq!(error, None);
        }
    }
}

#[test]
fn quantities() {
    for (start, other) in [
        ("0.0", "0.5"),
        ("-0.0", "0.0"),
        ("inf", "nan"),
        ("1.0e308", "9.0e307"),
    ] {
        for value in [
            "t + h",
            "t - h * 2.0",
            "2.0 * t - h / 3.0",
            "t * (h / t)",
            "-t",
            "t.min(h).max(t)",
            "(t * t).sqrt()",
            "(t - h).abs()",
            "if t < h || t == h { h } else { t }",
            "Quantity[F64, Meter](x + t.value())",
            "(h / Quantity[F64, Second](2.0)) * Quantity[F64, Second](x)",
        ] {
            let (_, error) = number(
                &format!("Quantity[F64, Meter]({start})"),
                &format!("Quantity[F64, Meter]({other})"),
                "t, t.value().to_bits()",
                value,
            );
            assert_eq!(error, None);
        }
    }
}

#[test]
fn traps_in_inlined_functions_name_them() {
    let (_, error) = same(
        r#"
fn inner(x: Int) -> Int { 10 / x }
fn outer(x: Int) -> Int { inner(x) + 1 }
fn sum(n: Int) -> Int {
  §
  let mut s = 0
  for i in 0..<n {
    s += outer(2 - i)
    @
  }
  s
}
fn main() effects { Console } { println(sum(3)) }
"#,
        1,
    );
    let error = error.unwrap();
    for name in ["inner", "outer", "sum", "main"] {
        assert!(error.contains(&format!("\"{name}\"")), "{error}");
    }
}

#[test]
fn results_taken_apart_keep_every_way_out_of_a_function() {
    for tail in ["Ok((i, s))", "Err(\"after \" + s)"] {
        let (out, error) = same(
            &format!(
                r#"
enum Shape {{ Dot, Box(Int), Wide(Int, Int) }}
fn area(s: Shape, k: Int) -> Result[Int, String] {{
  match s {{
    Dot => Ok(k),
    Box(n) => if n > k {{ Ok(n * n) }} else {{ Err("small " + "box") }},
    Wide(a, b) => {{
      let mut t = 0
      for i in 0..<a {{
        if i == 7 {{ return Err("wide") }}
        if i == b {{ return Ok(t) }}
        t += i
        @
      }}
      part(t, k)
    }},
  }}
}}
fn part(n: Int, k: Int) -> Result[Int, String] {{
  if n % 2 == 1 {{ return Ok(-n) }}
  let known: Result[Int, String] = Ok(n / k)
  known
}}
fn part_of(ns: Array[Int], i: Int) -> Option[Int] {{ if i == 5 {{ None }} else {{ ns.get(i) }} }}
fn name(n: Int) -> Option[String] {{ if n < 0 {{ None }} else {{ Some("n" + "!") }} }}
fn row(m: Array[Array[Int]], i: Int) -> Result[Array[Int], Int] {{
  if i < m.len() {{ Ok(m[i]) }} else {{ Err(i) }}
}}
fn both(i: Int, m: Array[Array[Int]]) -> Result[(Int, String), Int] {{
  let mut r = row(m, i)?
  r[0] += 1
  let label = name(r[0]).unwrap_or("none")
  if i == 2 {{ return Ok((r[0] + row(m, 0)?.len(), label)) }}
  Ok((r[0], label))
}}
fn all(shapes: Array[Shape], m: Array[Array[Int]], stop: Int) -> Result[(Int, String), String] {{
  §
  let mut s = ""
  let mut i = 0
  for shape in shapes {{
    i += area(shape, 3).unwrap_or(1000) + part_of(m[0], i % 7).unwrap_or(-i)
    if i > stop {{ i += area(shape, 100)? }}
    let (n, label) = both(i.abs() % 3, m).unwrap_or((0, "-"))
    s = s + label + name(-n).unwrap_or("x")
    i += n
    @
  }}
  {tail}
}}
fn main() effects {{ Console }} {{
  let m = [[-5, 2, 3], [4, 5], [6]]
  let shapes = [Dot, Box(9), Box(1), Wide(3, 9), Wide(4, 2), Wide(9, 9), Wide(5, 9), Dot]
  println((all(shapes, m, 1000000), all(shapes, m, 1000), all(shapes, m, -1), m))
}}
"#
            ),
            1,
        );
        assert_eq!(error, None);
        assert!(out.contains("Err(\""), "{out}");
    }
}
