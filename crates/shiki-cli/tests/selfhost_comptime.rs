//! Differential checks of the self-hosted compile-time stage (ADR 0293):
//! `comptime.evaluate(parser.parse_syntax(s))` against
//! `shiki_syntax::parse_file(s, 0)`, the Rust program after macro
//! expansion, `const` evaluation and `comptime` folding but before generic
//! trait instantiation. The checked driver then compares evaluate_all against
//! parse + check, including the interpreter's deferred rewrites.
#[path = "selfhost/literal.rs"]
mod literal;
#[path = "selfhost/program.rs"]
mod program;
use literal::describe_literal;
use program::*;
use shiki_syntax::{Constant, Span, parse_file, parse_syntax};

fn diagnostic(d: &shiki_syntax::Diagnostic) -> String {
    format!(
        "! {} {} {} {}\n",
        d.code,
        d.span.start,
        d.span.end,
        literal::escape(&d.message)
    )
}

fn constant(value: &Constant, span: Span, out: &mut String) {
    match value {
        Constant::Literal(shiki_syntax::Literal::Unit) => {
            out.push_str(&format!("Lit unit {} {}\n", span.start, span.end))
        }
        Constant::Literal(l) => out.push_str(&format!(
            "Lit {} {} {}\n",
            describe_literal(Ok(l.clone())),
            span.start,
            span.end
        )),
        Constant::Array(items) => {
            for (at, item) in items.iter() {
                constant(item, *at, out);
            }
            out.push_str(&format!(
                "Array {} {} {}\n",
                items.len(),
                span.start,
                span.end
            ));
        }
    }
}

/// The Rust reference in the line format of `comptime.describe`.
fn reference(source: &str) -> String {
    let syntax = match parse_syntax(source) {
        Ok(p) => p,
        Err(d) => return diagnostic(&d),
    };
    let program = match parse_file(source, 0) {
        Ok(p) => p,
        Err(d) => return diagnostic(&d),
    };
    let mut out = describe_program(&program, source);
    // A constant's value sits at its initializer, which the evaluated
    // program no longer holds.
    let initializers = &syntax.syntax.as_ref().unwrap().initializers;
    assert_eq!(initializers.len(), program.consts.len());
    for (c, (name, init)) in program.consts.iter().zip(initializers) {
        assert_eq!(c.name.text, name.text);
        out.push_str(&format!("init {}\n", c.name.text));
        constant(&c.value, init.span, &mut out);
    }
    for x in &program.expansions {
        out.push_str(&format!(
            "expansion {} {} {} {} {}\n",
            x.call.start, x.call.end, x.reference.start, x.reference.end, x.definition.name.text
        ));
    }
    let mut arrays = program.constant_arrays.iter().collect::<Vec<_>>();
    arrays.sort_by_key(|s| (s.start, s.end));
    for s in arrays {
        out.push_str(&format!("array {} {}\n", s.start, s.end));
    }
    let mut deferred = program.deferred_comptime.iter().collect::<Vec<_>>();
    deferred.sort_by_key(|s| (s.start, s.end));
    for s in deferred {
        out.push_str(&format!("deferred {} {}\n", s.start, s.end));
    }
    out
}

// Two frames per case: the pre-comptime program of ADR 0278, then the
// post-comptime program or the first diagnostic.
const DRIVER: &str = r#"let parsed = parser.parse_syntax(s)
let syntax = match parsed {
  Ok(p) => ast.describe_program(p).join("\n"),
  Err(d) => ast.diagnostic(d),
}
println(syntax.len())
print(syntax)
let report = match parsed {
  Ok(p) => match comptime.evaluate(p) {
    Ok(e) => {
      for i in 0..<e.program.arena.len() {
        for child in e.program.arena[i].children { assert child >= 0 && child < i }
      }
      let lines = comptime.describe(e)
      if lines.is_empty() { "" } else { lines.join("\n") + "\n" }
    },
    Err(d) => ast.diagnostic(d) + "\n",
  },
  Err(d) => ast.diagnostic(d) + "\n",
}
println(report.len())
print(report)"#;

fn frame<'a>(input: &mut &'a str) -> &'a str {
    let (len, rest) = input.split_once('\n').unwrap();
    let count = len.parse::<usize>().unwrap();
    let mut chars = rest.chars();
    for _ in 0..count {
        chars.next().unwrap();
    }
    *input = chars.as_str();
    &rest[..rest.len() - input.len()]
}

/// The lines only this stage produces: constant values, expansions, the
/// uses of array constants, deferred blocks, or the diagnostic.
fn stage_lines(report: &str) -> String {
    let from = report
        .lines()
        .position(|l| {
            ["init ", "expansion ", "array ", "deferred ", "! "]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .unwrap_or(usize::MAX);
    report.lines().skip(from).collect::<Vec<_>>().join("\n")
}

fn mismatch(name: &str, want: &str, got: &str) -> String {
    let n = got
        .lines()
        .zip(want.lines())
        .take_while(|(a, b)| a == b)
        .count();
    let context = |text: &str| {
        text.lines()
            .skip(n.saturating_sub(3))
            .take(4)
            .collect::<Vec<_>>()
            .join(" | ")
    };
    format!(
        "{name}: line {n}: wanted {:?}, got {:?}",
        context(want),
        context(got)
    )
}

/// Compares every case and returns the cases whose pre-comptime programs
/// already differ (gaps of the ADR 0278 parser). For those only the stage
/// lines are compared, since their bodies differ before this stage.
fn compare(names: &[String], cases: &[String]) -> Vec<String> {
    let actual = std::thread::scope(|scope| {
        let jobs = cases
            .chunks(cases.len().div_ceil(8).max(1))
            .map(|chunk| scope.spawn(move || run(chunk, DRIVER)))
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<String>()
    });
    let mut parts = actual.as_str();
    let mut failures = vec![];
    let mut gaps = vec![];
    for (name, s) in names.iter().zip(cases) {
        let syntax = frame(&mut parts);
        let got = frame(&mut parts);
        // Long generated chains recurse deeply in the debug describer.
        let (want, parsed) = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn_scoped(scope, || {
                    let parsed = match parse_syntax(s) {
                        Ok(p) => describe_program(&p, s),
                        Err(d) => diagnostic(&d),
                    };
                    (reference(s), parsed)
                })
                .unwrap()
                .join()
                .unwrap()
        });
        if syntax.trim_end() != parsed.trim_end() {
            if std::env::var("SHIKI_SELFHOST_REPORT").is_ok() {
                eprintln!("{}", mismatch(name, &parsed, syntax));
            }
            gaps.push(name.clone());
            let (want, got) = (stage_lines(&want), stage_lines(got));
            if got != want {
                failures.push(mismatch(name, &want, &got));
            }
        } else if got != want {
            failures.push(mismatch(name, &want, got));
        }
    }
    assert!(parts.is_empty());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    gaps
}

#[test]
fn repository_corpus() {
    let mut paths = vec![];
    for folder in [
        "examples",
        "tests/conformance",
        "compiler",
        "crates/shiki-syntax/std",
    ] {
        shiki_files(&root().join(folder), &mut paths);
    }
    paths.sort();
    // `SHIKI_SELFHOST_FILTER=std/` narrows the corpus while developing.
    if let Ok(filter) = std::env::var("SHIKI_SELFHOST_FILTER") {
        paths.retain(|p| p.to_string_lossy().contains(&filter));
    }
    let names = paths
        .iter()
        .map(|p| p.strip_prefix(root()).unwrap_or(p).display().to_string())
        .collect::<Vec<_>>();
    let cases = paths
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>();
    // The corpus must exercise every part of the stage.
    let joined = cases.concat();
    if std::env::var("SHIKI_SELFHOST_FILTER").is_err() {
        for form in ["comptime {", "const ", "macro ", "!("] {
            assert!(joined.contains(form), "{form}");
        }
    }
    // Standard modules use syntax that the ADR 0278 corpus does not cover
    // and the self-hosted parser does not yet match; their constant values,
    // expansions and diagnostics must still agree.
    let gaps = compare(&names, &cases);
    // process.shiki now matches because qualified() recognizes Process.spawn
    // and Process.run as built-in calls. Keep it out of the gap list.
    let known = [
        "collections.shiki",
        "exact.shiki",
        "http.shiki",
        "nanoid.shiki",
        "optimize.shiki",
        "text.shiki",
        "time.shiki",
        "ulid.shiki",
        "url.shiki",
        "uuid.shiki",
    ];
    let expected = names
        .iter()
        .filter(|n| {
            known
                .iter()
                .any(|k| *n == &format!("crates/shiki-syntax/std/{k}"))
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(gaps, expected);
}

fn named(cases: Vec<String>) -> (Vec<String>, Vec<String>) {
    (cases.iter().map(|c| format!("{c:?}")).collect(), cases)
}

#[test]
fn values_macros_and_uses() {
    let cases = [
        "const A: Int = 2 * 3\nconst B: Array[Int] = [A, comptime { A + 1 }]\nfn f() -> Int { comptime { let mut i = 0; while i < A { i += 1 }; i } + B[1] + A }",
        "const S: String = \"日本\" + \"語\"\nconst N: Nat = 7\nconst M: U8 = 0x0F\nconst P: F64 = F64.PI * 2.0\nconst C: Char = 'λ'\nconst L: Int = Int.MIN\nconst T: Bool = S < \"z\" && N == 7\nfn f() -> String { S }",
        "const G: Array[Array[Int]] = [[1, 2], [3]]\nconst H: Array[Array[Int]] = [G[0], [4]]\nfn f() -> Int { 0 }",
        "const G: Array[Array[Int]] = [[1, 2], [3]]\nconst H: Array[Array[Int]] = [[0], [4]]\nfn f() -> Array[Array[Int]] { let x = G; let y = H; G }",
        "const K: Int = if 3 > 2 { 10 } else { 20 }\nconst J: Int = -K + ~1 + (7 % 3) ** 2 - (1 << 3) + (256 >> 4) + (6 & 3 | 8 ^ 1)\nfn f(x: Int) -> Bool { match x { K => true, J => false, _ => x == K } }",
        "const W: F64 = F64.MAX\nconst E: F64 = F64.EPSILON + F64.E\nconst Q: F64 = 7.5 % 2.0 + 2.0 ** 0.5\nfn f() -> F64 { W }",
        "macro sq(x: Int) -> Int { let y = x; y * y }\nmacro both(a: Int, b: Bool) -> Int { if b { sq!(a) } else { { let z = a + 1; z } } }\nfn f() -> Int { sq!(3) + both!(2, true) }",
        "macro twice(x: Int) -> Int { comptime { 2 * 21 } + x }\nfn f() -> Int { twice!(1) }",
        "macro pick(x: Int) -> Int { if x > 0 { x } else { 0 } }\nconst Z: Int = 5\nfn f() -> Int { comptime { pick!(Z) } + pick!(Z) }",
        "fn f() -> Int { const X: Int = 3; const Y: Array[Int] = [X, X]; comptime { X * 2 } + Y[0] }",
        "const A: Int = 1\nfn f(A: Int) -> Int { A }\nfn g() -> Int { let A = 2; A }\nfn h() -> Int { A }",
        "const A: Int = 1\nfn f(xs: Array[Int]) -> Int { let mut t = 0; for A in xs { t += A }; t + A }",
        "const A: Array[Int] = [1, 2]\nfn f() -> Int { let mut xs = A; xs[0] = A[1]; xs[0] + A.len() }",
        "const N: Int = 3\nfn f() -> Int requires N > 0 ensures result > N { N + 1 }",
        "fn f() -> String { comptime { let mut s = \"ab\"; s += \"c\"; let t = s.trim(); if t.starts_with(\"a\") && t.contains(\"b\") { t } else { \"\" } } }",
        "fn f() -> Int { comptime { let xs: Array[Int] = []; let ys = xs.push(4).push(5); ys.len() + ys[1] + \"é\".len() + \"é\".byte_len() } }",
        "fn f() -> Bool { comptime { [1, 2] == [1, 2] && !(\"a\" != \"a\") && [true].is_empty() == false } }",
        "fn f() -> Int { comptime { let mut x = 4; x <<= 1; x } }",
        "fn f() { comptime { } }\nfn g() -> Int { comptime { let a = 1; { let b = a; b } } }",
        "fn f() -> Int { comptime { comptime { 2 } + 1 } }",
        "fn g() -> Int { 1 }\nfn f() -> Int { comptime { g() + comptime { 3 } } }",
        "const L: Array[String] = [\"a\", \"b\"]\nfn f() -> Int { comptime { L.len() + L[0].len() } }",
        "struct P { x: Int = comptime { 2 } }\nfn f() -> P { P {} }",
        "impl Int { fn k(self: Self) -> Int { comptime { 7 } } }\ntrait T { fn d(self: Self) -> Int { comptime { 8 } } }",
    ]
    .map(String::from)
    .to_vec();
    let (names, cases) = named(cases);
    assert!(compare(&names, &cases).is_empty());
}

#[test]
fn evaluation_limits() {
    let mut cases = vec![
        "fn f() { comptime { let mut i = 0; while true { i += 1 } } }".to_owned(),
        "fn f() -> Int { comptime { loop { } } }".to_owned(),
        "fn f() -> String { comptime { let mut s = \"abcdefgh\"; let mut i = 0; while i < 20 { s = s + s; i += 1 }; s } }".to_owned(),
        "fn f() -> Int { comptime { let mut xs = [0]; let mut i = 0; while i < 2000 { xs = xs.push(i); i += 1 }; xs.len() } }".to_owned(),
        "fn f() -> Int { comptime { let mut xs: Array[String] = []; let mut i = 0; while i < 500 { xs = xs.push(\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"); i += 1 }; xs.len() } }".to_owned(),
    ];
    // Depth, node and literal-size limits of the closed validator.
    cases.push(format!(
        "fn f() -> Int {{ comptime {{ {}1{} }} }}",
        "(".repeat(70),
        ")".repeat(70)
    ));
    cases.push(format!(
        "fn f() -> Int {{ comptime {{ {} }} }}",
        vec!["1"; 70].join(" + ")
    ));
    cases.push(format!(
        "fn f() -> Int {{ comptime {{ [{}].len() }} }}",
        vec!["1"; 1025].join(", ")
    ));
    cases.push(format!(
        "fn f() -> Int {{ comptime {{ let a = [{}]; a.len() }} }}",
        vec!["[1, 2]"; 30].join(", ")
    ));
    cases.push(format!(
        "fn f() -> Int {{ comptime {{ {} }} }}",
        (0..2100)
            .map(|i| format!("let x{i} = {i};"))
            .collect::<String>()
            + " 1"
    ));
    cases.push(format!(
        "fn f() -> String {{ comptime {{ \"{}\" }} }}",
        "x".repeat(65537)
    ));
    // Macro expansion budget and template limits.
    cases.push(format!(
        "macro big(x: Int) -> Int {{ {} }}\nfn f() -> Int {{ {} }}",
        vec!["x"; 200].join(" + "),
        vec!["big!(1)"; 400].join(" + ")
    ));
    cases.push(format!(
        "macro deep(x: Int) -> Int {{ {}x{} }}",
        "(".repeat(70),
        ")".repeat(70)
    ));
    // Constant budgets: chains, elements and text.
    cases.push(
        (0..70)
            .map(|i| format!("const C{i}: Int = C{} + 1\n", i + 1))
            .collect::<String>()
            + "const C70: Int = 0\n",
    );
    let row = vec!["1"; 256].join(", ");
    let rows = vec!["A"; 256].join(", ");
    cases.push(format!(
        "const A: Array[Int] = [{row}]\nconst B: Array[Array[Int]] = [{rows}]\n"
    ));
    let mut text = format!("const S0: String = \"{}\"\n", "x".repeat(1024));
    for i in 1..12 {
        text.push_str(&format!("const S{i}: String = S{} + S{}\n", i - 1, i - 1));
    }
    cases.push(text);
    let mut uses = format!(
        "const A: Array[Int] = [{}]\nfn f() {{",
        vec!["1"; 1000].join(", ")
    );
    for _ in 0..530 {
        uses.push_str(" A;");
    }
    uses.push_str(" }\n");
    cases.push(uses);
    let (names, cases) = (
        cases
            .iter()
            .map(|c| format!("{:?}", c.chars().take(80).collect::<String>()))
            .collect::<Vec<_>>(),
        cases,
    );
    assert!(compare(&names, &cases).is_empty());
}

#[test]
fn effects_and_purity() {
    let cases = [
        // Deferred to the post-check evaluator (#450): calls, effects, host
        // operations and constructs the closed evaluator cannot run.
        "fn g() -> Int { 1 }\nfn f() -> Int { comptime { g() } }",
        "fn f() effects { Console } { comptime { println(\"x\") } }",
        "fn f() -> String effects { FileSystem } { comptime { Fs.read_text(\"a\").unwrap() } }",
        "async fn f() -> Int effects { Async } { comptime { await g() } }",
        "extern \"C\" fn c(x: Int) -> Int effects { Unsafe }\nfn f() -> Int { comptime { c(1) } }",
        "fn f() -> Int { comptime { let xs = [1, 2]; xs.map(fn(x: Int) -> Int { x }).len() } }",
        "fn f() -> Int { comptime { assert false; 1 } }",
        "fn f() -> Int { comptime { let (a, b) = (1, 2); a } }",
        "fn f() -> Int { comptime { for i in 0..<3 { }; 1 } }",
        "fn f() -> Int { comptime { return 1 } }",
        "fn f() -> F64 { comptime { 1.5 } }",
        "fn f(x: Int) -> Int { comptime { x + 1 } }",
        "fn f() -> Int { comptime { let x = 1; x = 2; x } }",
        "fn f() -> Int { comptime { let mut xs = [1]; xs[0] = 2; xs[0] } }",
        "fn f() -> Int { comptime { 1..<3 } }",
        "fn f() -> Int { comptime { let mut xs = []; xs.len() } }",
        "fn f() -> Int { comptime { \"a\".to_upper().len() } }",
        // Rejected outright: an initializer and a macro have no deferral.
        "fn g() -> Int { 1 }\nconst X: Int = comptime { g() }",
        "fn g() -> Int { 1 }\nconst X: Int = g()",
        "const X: Int = [1, 2][0]",
        "const X: Int = { let y = 1; y }",
        "const X: Int = comptime { }",
        "macro m(x: Int) -> Int { comptime { g() } }",
        "macro m(x: Int) -> Int { \"s\".len() }",
        "macro m(x: String) -> Int { 1 }",
        "macro m(x: Int, x: Int) -> Int { x }",
        "macro m(x: Int) { x }",
        "macro m(x: Int) -> Int effects { Console } { x }",
        "macro m(x: Int) -> Bool { x }",
        "macro m(x: Int) -> Int { x }\nmacro m(y: Int) -> Int { y }",
        "macro m(x: Int) -> Int { let mut y = x; y }",
        "fn f() -> Int { m!(1) }\nmacro m(x: Int) -> Int { x }",
        "fn f() -> Int { nope!(1) }",
        "import geo\nfn f() -> Int { geo.m!(1) }",
        "import geo\nconst X: Int = geo.LIMIT",
        "import geo\nfn f() -> Int { comptime { geo.LIMIT } }",
        "import geo\nconst X: Int = comptime { geo.LIMIT }",
    ]
    .map(String::from)
    .to_vec();
    let (names, cases) = named(cases);
    assert!(compare(&names, &cases).is_empty());
}

#[test]
fn runtime_like_failures() {
    let cases = [
        "fn f() -> Int { comptime { Int.MAX + 1 } }",
        "fn f() -> Int { comptime { -Int.MIN } }",
        "fn f() -> Int { comptime { Int.MIN / -1 } }",
        "fn f() -> Int { comptime { 1 / 0 } }",
        "fn f() -> Int { comptime { 1 % 0 } }",
        "fn f() -> Int { comptime { 2 ** -1 } }",
        "fn f() -> Int { comptime { 2 ** 64 } }",
        "fn f() -> Int { comptime { 1 << 64 } }",
        "fn f() -> Int { comptime { 1 >> -1 } }",
        "fn f() -> Int { comptime { [1, 2][2] } }",
        "fn f() -> Int { comptime { [1, 2][-1] } }",
        "fn f() -> Int { comptime { 1 + true } }",
        "fn f() -> Int { comptime { if 1 { 2 } else { 3 } } }",
        "fn f() -> Int { comptime { if true { 2 } else { false } } }",
        "fn f() -> Int { comptime { let x: Bool = 1; 2 } }",
        "fn f() -> Int { comptime { [1, true].len() } }",
        "fn f() -> Int { comptime { let mut s = \"a\"; s -= \"b\"; 1 } }",
        "fn f() -> Int { comptime { while 1 { }; 1 } }",
        "fn f() -> Int { comptime { 1[0] } }",
        "const A: Int = Int.MAX + 1",
        "const A: Int = -Int.MIN",
        "const A: Int = 1 / 0",
        "const A: Int = 5 % 0",
        "const A: Int = 2 ** -3",
        "const A: Int = 1 << 64",
        "const A: Int = 1 + true",
        "const A: Int = !1",
        "const A: Int = if 1 { 2 } else { 3 }",
        "const A: F64 = 1.0 / 0.0",
        "const A: F64 = 1",
        "const A: U8 = 300",
        "const A: Nat = -1",
        "const A: Nat = true",
        "const A: Int = [1, 2]",
        "const A: Array[Int] = 1",
        "const A: Array[Int] = []",
        "const A: Int = [1] + 1",
        "const A: Bool = 'a' < 'b' && \"a\" < \"b\" && 1.0 < 2.0",
        "const A: Int = B\nconst B: Int = A",
        "const A: Int = A",
        "const A: Int = B + C\nconst B: Int = 1\nconst C: Int = comptime { A }",
        "const A: Int = 1\nconst A: Int = 2",
        "const A: Option[Int] = None",
        "const A: Int = 1\nfn A() {}",
        "const Some: Int = 1",
        "enum E { V }\nconst V: Int = 1",
        "const UNKNOWN: Int = MISSING",
        "const A: Array[Int] = [1]\nfn f(x: Array[Int]) -> Bool { match x { A => true, _ => false } }",
        "const A: F64 = 1.0\nfn f(x: F64) -> Bool { match x { A => true, _ => false } }",
        "const S: String = \"x\"\nfn f() -> Int { comptime { S.len() } + comptime { 1 / 0 } }",
        "const A: F64 = 1.5\nfn f() -> Int { comptime { A } }",
        "const A: Array[Array[Int]] = [[1]]\nfn f() -> Int { comptime { A.len() } }",
    ]
    .map(String::from)
    .to_vec();
    let (names, cases) = named(cases);
    assert!(compare(&names, &cases).is_empty());
}

const CHECKED_DRIVER: &str = r#"
let report = match parser.parse_syntax(s) {
  Err(d) => ast.diagnostic(d),
  Ok(parsed) => match comptime.evaluate_all(parsed) {
    Err(d) => ast.diagnostic(d),
    Ok(stage) => {
      assert stage.deferred.is_empty()
      let p = stage.program
      for i in 0..<p.arena.len() {
        for child in p.arena[i].children { assert child >= 0 && child < i }
      }
      let f = p.functions[p.functions.len() - 1]
      ast.expressions(ast.Program { functions: [f], ..p }).join("\n")
    },
  },
}
println(report.len())
print(report)"#;

fn checked_reference(source: &str) -> String {
    let program = shiki_syntax::parse(source).unwrap();
    let checked = match shiki_interpreter::check(&program) {
        Ok(c) => c,
        Err(d) => return diagnostic(&d),
    };
    let body = &program.functions.last().unwrap().body;
    let mut out = String::new();
    if program.deferred_comptime.is_empty() {
        expression(body, &mut out);
    } else {
        let shiki_syntax::ExprKind::Block(_, Some(tail)) = &body.kind else {
            panic!("expected probe tail")
        };
        expression(
            checked.rewrite(tail).expect("missing comptime rewrite"),
            &mut out,
        );
        out.push_str(&format!("Block 1 {} {}\n", body.span.start, body.span.end));
    }
    out
}

fn post_check(cases: Vec<String>) {
    let output = run(&cases, CHECKED_DRIVER);
    let mut parts = output.as_str();
    let mut errors = vec![];
    for source in &cases {
        let got = frame(&mut parts);
        let want = checked_reference(source);
        if want.trim_end() != got {
            errors.push(mismatch(
                &source.chars().take(135).collect::<String>(),
                &want,
                got,
            ));
        }
    }
    assert!(parts.is_empty());
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn checked_values_and_errors() {
    let mut cases = vec![std::fs::read_to_string(root().join("examples/comptime.shiki")).unwrap()];
    for (defs, ty, expr) in [
        (
            "struct P { a: Int, b: Bool }",
            "Bool",
            "P { a: 1, b: true } == P { b: true, a: 1 }",
        ),
        (
            "enum E { A(Int), B }",
            "Bool",
            "A(1) == A(1) && B == B && A(1) != A(2)",
        ),
        ("", "Bool", "Some(1) == Some(1)"),
        (
            "fn f(n: Int) -> Int { let x = if n == 0 { return 42 } else { 10 }; x + 1 }",
            "Int",
            "f(0)",
        ),
        (
            "fn f(n: Int) -> Int { 1 + if n == 0 { return 42 } else { 10 } }",
            "Int",
            "f(0)",
        ),
        (
            "fn f() -> Int { let mut s = 0; loop { let x = if s == 2 { break } else { 1 }; s += x }; s }",
            "Int",
            "f()",
        ),
        (
            "fn f() -> Int { let mut s = 0; for i in 0..<3 { let x = if i == 1 { continue } else { 1 }; s += x }; s }",
            "Int",
            "f()",
        ),
        ("", "Int", "let _ = 2; _"),
        ("fn g() -> Int { 1 }", "fn() -> Int", "g"),
        ("fn f() -> String { Fs.read_text(\"a\") }", "String", "f()"),
        ("", "Int", "let mut xs = [1]; xs[2] = 2; xs[0]"),
        ("", "Option[Int]", "None(1)"),
        ("", "Result[Int, Int]", "Ok()"),
        ("", "Result[Int, Int]", "Err(1, 2)"),
        ("fn g() -> Int { 1 }", "Int", "g"),
        (
            "struct P { a: Int, b: Bool }",
            "P",
            "let p = P { a: 1, b: true }; P { a: 7, ..p }",
        ),
        ("struct P { a: Int, b: Int = 3 }", "P", "P { a: 7, .. }"),
        (
            "enum E { A(Int), B } fn get(e: E) -> Int { match e { E.A(x) => x, E.B => 0 } }",
            "Int",
            "get(A(5)) + get(B)",
        ),
        (
            "fn g(a: Int) -> Int { a }",
            "Int",
            "let a = 1; comptime { g(a) }",
        ),
        ("fn f() -> Int { let y = 1; y = 2; y }", "Int", "f()"),
        ("fn f() -> Int { y = 2; 1 }", "Int", "f()"),
        ("fn f() -> Int { await g() }", "Int", "f()"),
        (
            "fn f() -> Int { let mut y = Int.MAX; y += 1; y }",
            "Int",
            "f()",
        ),
        ("", "Int", "let mut xs = [1]; xs[0] = 2; xs[0]"),
        ("", "Int", "let t = (1, true); t.0"),
        (
            "fn f() -> Int { let mut s = 0; for i in 0..=3 { s += i }; s }",
            "Int",
            "f()",
        ),
        ("", "Int", "panic(\"boom\")"),
        ("enum E { A(Int), B }", "E", "A()"),
        ("", "Option[Int]", "Some(1, 2)"),
        ("fn f() { if true { } }", "Unit", "f()"),
        (
            "fn fact(n: Int) -> Int { if n == 0 { 1 } else { n * fact(n - 1) } }",
            "Int",
            "fact(5)",
        ),
        (
            "fn sum(n: Int) -> Int { let mut i = 0; let mut x = 0; while i < n { x += i; i += 1 }; x }",
            "Int",
            "sum(8)",
        ),
        (
            "struct P { a: Int, b: Bool } fn point() -> P { P { b: true, a: 7 } }",
            "P",
            "point()",
        ),
        (
            "enum E { A(Int), B } fn make() -> E { A(9) }",
            "E",
            "make()",
        ),
        (
            "enum E { A(Int), B } fn get(e: E) -> Int { match e { A(x) => x, B => 0 } }",
            "Int",
            "get(A(5))",
        ),
        (
            "fn pair() -> (Int, Bool) { (1, true) }",
            "(Int, Bool)",
            "pair()",
        ),
        (
            "fn values() -> Array[Int] { [1, 2, 3] }",
            "Array[Int]",
            "values()",
        ),
        (
            "fn greet(x: String) -> String { x + \"!\" }",
            "String",
            "greet(\"hi\")",
        ),
        ("", "Int", "if false { println(\"x\") } else { 1 }"),
        ("", "Unit", "println(\"x\")"),
        ("", "Int", "x + 1"),
        ("", "String", "Fs.read_text(\"a\")"),
        (
            "fn say() effects { Console } { println(1) }",
            "Unit",
            "say()",
        ),
        ("fn id(n: Int) -> Int { n }", "Int", "id(true)"),
        ("fn id(n: Int) -> Int { n }", "Int", "id(1) + true"),
        ("fn bad(x: F64) -> F64 { 1.0 / x }", "F64", "bad(0.0)"),
        ("fn bad(x: Int) -> Int { 1 / x }", "Int", "bad(0)"),
        (
            "fn bad(x: Int) -> Int { x + 1 }",
            "Int",
            "bad(9223372036854775807)",
        ),
        ("fn bad(x: Int) -> Int { [1, 2][x] }", "Int", "bad(2)"),
        ("fn bad() -> Int { assert false; 1 }", "Int", "bad()"),
        ("fn bad(n: Int) -> Int { assert n > 0; n }", "Int", "bad(0)"),
        ("fn bad(n: Int) -> Int { 4 % n }", "Int", "bad(0)"),
        ("fn id(x: Char) -> Char { x }", "Char", "id('a')"),
        ("fn noop() { }", "Unit", "noop()"),
        ("fn id(x: F64) -> F64 { x }", "F64", "id(1.25)"),
        (
            "const N: Int = 4\nfn inc(x: Int) -> Int { x + 1 }",
            "Int",
            "inc(N)",
        ),
        ("", "Int", "match true { true => 1, false => println(1) }"),
        ("", "Int", "return 1"),
        ("", "Int", "for i in 0..<3 { }; 1"),
        ("", "Int", "break"),
        ("", "Int", "let x = 1; x = 2; x"),
        ("", "Int", "await g()"),
        ("", "Int", "unknown_fn(1)"),
        (
            "fn flag() -> Bool { true }",
            "Bool",
            "if false { flag() + true } else { false }",
        ),
        (
            "fn id(x: Int) -> Int { x }",
            "Int",
            "if false { id(true) } else { 1 }",
        ),
        (
            "fn sum(n: Int) -> Int { let mut s = 0; for i in 0..<n { s += i }; s }",
            "Int",
            "sum(7)",
        ),
        (
            "fn pair() -> (Int, Int) { (1, 2) }",
            "Int",
            "let (a, b) = pair(); a + b",
        ),
        ("fn bad() -> F64 { F64.NAN }", "F64", "bad()"),
        (
            "fn text(n: Int) -> String { \"abc\".repeat(n) }",
            "String",
            "text(3)",
        ),
        (
            "extern \"C\" fn c(x: Int) -> Int effects { Unsafe }",
            "Int",
            "c(1)",
        ),
        (
            "fn bad(n: Int) -> Int { if false { println(n) }; n }\nfn middle() -> Int { bad(1) }",
            "Int",
            "middle()",
        ),
        (
            "fn f(n: Int) -> Int { if n == 0 { return 1 }; n * f(n - 1) }",
            "Int",
            "f(4)",
        ),
        ("", "Int", "let f = fn(x: Int) -> Int { x }; 1"),
    ] {
        cases.push(format!(
            "{defs}\nfn probe(x: Int) -> {ty} {{ comptime {{ {expr} }} }}"
        ));
    }
    for body in [
        "let (a, b) = if n == 0 { return 42 } else { (1, 2) }; a + b",
        "let mut a = 0; a = if n == 0 { return 42 } else { 1 }; a + 1",
        "assert if n == 0 { return 42 } else { true }; 1",
        "assert 1 == if n == 0 { return 42 } else { 1 }; 1",
        "if (if n == 0 { return 42 } else { true }) { 1 } else { 2 }",
        "match (if n == 0 { return 42 } else { true }) { true => 1, false => 2 }",
        "match n { _ if (if n == 0 { return 42 } else { true }) => 1, _ => 2 }",
        "while (if n == 0 { return 42 } else { false }) { }; 1",
    ] {
        cases.push(format!(
            "fn f(n: Int) -> Int {{ {body} }}\nfn probe() -> Int {{ comptime {{ f(0) }} }}"
        ));
    }
    cases.push("fn probe() -> Int { let local = 1; comptime { local + 1 } }".into());
    post_check(cases);
}

#[test]
fn checked_limits() {
    let mut cases = vec![];
    for (ty, body) in [
        ("Int", "while true { }; 1"),
        ("Int", "build()"),
        ("String", "\"x\".repeat(65537)"),
        (
            "Array[Int]",
            "let mut a: Array[Int] = []; while a.len() < 4097 { a = a.push(1) }; a",
        ),
        (
            "String",
            "let mut s = \"界\"; while s.len() < 32768 { s += s }; s",
        ),
        (
            "Array[String]",
            "let mut s = \"a\"; while s.len() < 65536 { s += s }; [s, s, s, s]",
        ),
    ] {
        let src = format!(
            "fn build() -> {ty} {{ {body} }}\nfn probe() -> {ty} {{ comptime {{ build() }} }}"
        );
        assert!(
            checked_reference(&src).starts_with("! SHK-C002 "),
            "{}",
            checked_reference(&src)
        );
        cases.push(src);
    }
    post_check(cases);
}
