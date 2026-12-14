//! Close-name suggestions, closed-set values and assertion operands in
//! diagnostics. Codes stay fixed; only the message gains a hint.
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, load};

fn diagnose(source: &str) -> Diagnostic {
    let program = match load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())) {
        Ok(program) => program,
        Err(d) => return d,
    };
    match check(&program) {
        Ok(checked) => checked.run(&mut vec![]).unwrap_err(),
        Err(d) => d,
    }
}

fn message(source: &str) -> (&'static str, String) {
    let d = diagnose(source);
    (d.code, d.message)
}

#[test]
fn unknown_host_operations_are_names_with_suggestions() {
    let clock = "async fn main() -> Result[Unit, String] effects { Async, Clock } {\n  let now = (await Clock.now())?\n  Ok(())\n}";
    assert_eq!(
        message(clock),
        (
            "SHK-N001",
            "unknown name 'Clock.now'; did you mean 'Clock.now_millis'?".into()
        )
    );
    // Without await the same name gets the same hint.
    let sync = "fn main() { let now = Clock.now() }";
    assert_eq!(
        message(sync).1,
        "unknown name 'Clock.now'; did you mean 'Clock.now_millis'?"
    );
    // No close member: a small namespace is listed in full.
    let far = "async fn main() -> Result[Unit, String] effects { Async, Clock } {\n  let x = (await Clock.zzz())?\n  Ok(())\n}";
    assert_eq!(
        message(far).1,
        "unknown name 'Clock.zzz'; expected one of 'Clock.handle', 'Clock.now_millis' or 'Clock.monotonic_nanos'"
    );
    // A real but synchronous operation is still a misplaced call.
    let json = "async fn main() -> Result[Unit, String] effects { Async } {\n  let x = (await Json.encode(1))?\n  Ok(())\n}";
    assert_eq!(message(json).0, "SHK-E002");
    assert_eq!(
        message("fn main() { let x = F64.pi }").1,
        "unknown name 'F64.pi'; did you mean 'F64.PI'?"
    );
    assert_eq!(
        message("fn main() { let m: Map[Int, Int] = Map.neww() }").1,
        "unknown name 'Map.neww'; did you mean 'Map.new'?"
    );
}

#[test]
fn unknown_values_suggest_visible_names() {
    let cases = [
        (
            "fn main() { let count = 1\n let y = cuont + 1 }",
            "unknown name 'cuont'; did you mean 'count'?",
        ),
        (
            "fn compute(x: Int) -> Int { x }\nfn main() { let z = compte(1) }",
            "unknown name 'compte'; did you mean 'compute'?",
        ),
        (
            "enum Color { Red, Green }\nfn main() { let y = Color.Gren }",
            "unknown name 'Color.Gren'; did you mean 'Color.Green'?",
        ),
        (
            "struct P { name: String }\nfn main() { let p = P { name: \"a\" }\n let y = p.nmae }",
            "unknown name 'nmae'; did you mean 'name'?",
        ),
        (
            "struct P { name: String }\nimpl P { fn greet(self: Self) -> String { self.name } }\nfn main() { let p = P { name: \"a\" }\n let y = p.gret() }",
            "unknown name 'gret'; did you mean 'greet'?",
        ),
        (
            "fn main() { let n = \"abc\".lenght() }",
            "operator 'lenght' is not defined for String; did you mean 'len'?",
        ),
        // Unrelated names are never offered.
        (
            "fn main() { let total = 1\n let y = zebra }",
            "unknown name 'zebra'",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source).1, expected, "{source}");
    }
}

#[test]
fn module_members_and_unimported_modules() {
    assert_eq!(
        message("import std.stats as stats\nfn main() { let x = stats.std_dev([1.0], 0) }"),
        (
            "SHK-N001",
            "unknown value 'std.stats.std_dev'; did you mean 'std.stats.std'?".into()
        )
    );
    for source in [
        "fn main() { let x = std.stats.std([1.0], 0) }",
        "fn main() { let x = std.stat.mean([1.0]) }",
    ] {
        assert_eq!(
            message(source),
            (
                "SHK-N001",
                "unknown name 'std'; import the module first: 'import std.stats as stats'".into()
            ),
            "{source}"
        );
    }
}

#[test]
fn closed_sets_list_their_values() {
    let d = diagnose("@command(nmae = \"x\")\nstruct Args { x: Int }\nfn main() {}");
    assert_eq!(d.code, "SHK-P001");
    assert_eq!(
        d.message,
        "unknown @command attribute 'nmae'; did you mean 'name'? expected one of 'name' or 'version'"
    );
    let d = diagnose("theorem t(n: Nat): n == n by { rlf }\nfn main() {}");
    assert_eq!(d.code, "SHK-K001");
    assert!(
        d.message
            .starts_with("unknown tactic 'rlf'; did you mean 'rfl'? expected one of 'exact'"),
        "{}",
        d.message
    );
}

#[test]
fn failed_comparisons_show_both_operands() {
    for (test, expected) in [
        (
            "1 + 1 == 3",
            "assertion failed: left == right; left: 2, right: 3",
        ),
        (
            "\"abc\" < \"abb\"",
            "assertion failed: left < right; left: abc, right: abb",
        ),
        (
            "Some(1.5) != Some(1.5)",
            "assertion failed: left != right; left: Some(1.5), right: Some(1.5)",
        ),
        ("1 > 2 || false", "assertion failed"),
    ] {
        let d = diagnose(&format!("fn main() {{ assert {test} }}"));
        assert_eq!((d.code, d.message.as_str()), ("SHK-R003", expected));
    }
    // Long operands are cut per operand, at a character boundary.
    let d = diagnose("fn main() { let s = \"日本\".repeat(100)\n assert s == \"x\" }");
    let left = d.message.split("left: ").nth(1).unwrap();
    let (left, right) = left.split_once(", right: ").unwrap();
    assert_eq!(left.chars().count(), 83);
    assert!(left.ends_with("..."));
    assert_eq!(right, "x");
}

#[test]
fn run_tests_continues_after_a_failure() {
    let source = "@test\nfn a() { assert 1 == 2 }\n@test\nfn b() { assert true }\n@test\nfn c() { let z = 0\n let _ = 1 / z }";
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    let results = checked.run_tests(&mut vec![]);
    let summary: Vec<_> = results
        .iter()
        .map(|(name, r)| (name.as_str(), r.as_ref().err().map(|d| d.code)))
        .collect();
    assert_eq!(
        summary,
        [
            ("a", Some("SHK-R003")),
            ("b", None),
            ("c", Some("SHK-R002"))
        ]
    );
    // The original API still stops at the first failure.
    assert_eq!(checked.tests(&mut vec![]).unwrap_err().code, "SHK-R003");
}

// ADR 0099: each new construct explains the alternative when it is misused.
#[test]
fn completed_syntax_diagnostics_suggest_a_fix() {
    for (source, code, fragment) in [
        (
            "fn main() { let f = fn(x) { x + 1 } }",
            "SHK-T003",
            "annotate it, as in fn(x: Int)",
        ),
        (
            "fn apply(f: fn(Int, Int) -> Int) -> Int { f(1, 2) }\nfn main() { let _ = apply(fn(x) { x }) }",
            "SHK-T002",
            "this closure takes 1 parameter(s), but the expected function type fn(Int, Int) -> Int takes 2",
        ),
        (
            "fn f(o: Option[Int]) -> Int { match o { Some(1 | 1) => 0, _ => 1 } }\nfn main() {}",
            "SHK-M002",
            "unreachable alternative",
        ),
        (
            "fn f(o: Option[Int]) -> Int { match o { Some(1) => 0, Some(1 | 2) => 2, _ => 1 } }\nfn main() {}",
            "SHK-M002",
            "unreachable alternative",
        ),
        (
            "fn f(o: Option[Int]) -> Int {\n  let Some(v) = o else { 0 }\n  v\n}\nfn main() {}",
            "SHK-T005",
            "the else block of let-else must diverge",
        ),
        (
            "fn f(n: Int) -> Int {\n  let v = n else { return 0 }\n  v\n}\nfn main() {}",
            "SHK-M002",
            "always matches, so its else block can never run",
        ),
        (
            "fn f(o: Option[Int]) -> Int {\n  let Some(v) = o\n  v\n}\nfn main() {}",
            "SHK-M001",
            "let-else",
        ),
        (
            "enum E { A(Int), B(Int), C }\nfn f(e: E) -> Int { match e { E.A(x) | E.C => 1, _ => 2 } }\nfn main() {}",
            "SHK-M004",
            "variable 'x' is bound by the first alternative",
        ),
        (
            "enum E { A(Int), B(String) }\nfn f(e: E) -> Int { match e { E.A(x) | E.B(x) => 1 } }\nfn main() {}",
            "SHK-T001",
            "has type Int in the first alternative of this or-pattern but String here",
        ),
        (
            "fn f(n: Int) -> Int { match n { 1 | 2 | 1 => 0, _ => 1 } }\nfn main() {}",
            "SHK-M002",
            "unreachable alternative",
        ),
        (
            "fn main() { 'outer: for i in 0..<2 { for j in 0..<2 { break 'outr } } }",
            "SHK-T005",
            "unknown loop label 'outr; did you mean the label 'outer?",
        ),
        (
            "fn main() { for i in 0..<2 { let f = fn() { break 'x } } }",
            "SHK-T005",
            "a closure or defer body cannot leave an outer loop",
        ),
        (
            "fn main() { 'a: for i in 0..<2 { break 'a 5 } }",
            "SHK-T005",
            "only loop accepts a break value",
        ),
        (
            "const A: Int = B\nconst B: Int = A + 1\nfn main() {}",
            "SHK-C004",
            "cyclic const initializer",
        ),
        (
            "const N: Int = len()\nfn len() -> Int { 1 }\nfn main() {}",
            "SHK-C001",
            "a call is not a constant expression",
        ),
    ] {
        let (actual, message) = message(source);
        assert_eq!(actual, code, "{source}: {message}");
        assert!(message.contains(fragment), "{source}: {message}");
        // No inference variable leaks into an arity message.
        assert!(code != "SHK-T002" || !message.contains('?'), "{message}");
    }
    // Live alternatives nested inside outer or-patterns stay accepted.
    for fine in [
        "fn f(o: Option[Int]) -> Int { match o { Some(1 | 2) | None => 0, Some(_) => 1 } }\nfn main() {}",
        "fn f(o: Option[Int]) -> Int { match o { Some(1 | 2) | Some(_) => 0, None => 1 } }\nfn main() {}",
        "fn f(o: Option[Int]) -> Int { match o { Some(1 | 2) | _ => 0 } }\nfn main() {}",
    ] {
        assert!(
            shiki_interpreter::check(&shiki_syntax::parse(fine).unwrap()).is_ok(),
            "{fine}"
        );
    }
    // Dead alternatives inside nested or-patterns are caught even with live siblings.
    for bad in [
        "fn f(o: Option[Int]) -> Int { match o { Some(1) => 0, None | Some(1 | 2) => 1, _ => 2 } }\nfn main() {}",
        "fn f(o: Option[Int]) -> Int { match o { Some(1) | Some(1 | 2) => 0, _ => 1 } }\nfn main() {}",
        "fn f(o: Option[Int]) -> Int { match o { Some(1 | 2) | Some(2 | 3) => 0, _ => 1 } }\nfn main() {}",
    ] {
        let (actual, _) = message(bad);
        assert_eq!(actual, "SHK-M002", "{bad}");
    }
}

/// ADR 0118: typing and coverage of struct, range, slice and `@` patterns.
#[test]
fn extended_patterns_are_typed_and_covered() {
    let point = "struct P { x: Int, y: Int }\n";
    for (source, code, fragment) in [
        (
            "fn f(xs: Array[Int]) -> Int { match xs { [] => 0, [x] => x } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(xs: Array[Int]) -> Int { match xs { [_, _, ..] => 2, [] => 0 } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(xs: Array[Bool]) -> Int { match xs { [true, ..] => 2, [.., false] => 1, [] => 0 } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(xs: Array[Int]) -> Int { match xs { [x, ..rest] => x, [_, ..] => 1, _ => 0 } }",
            "SHK-M002",
            "unreachable",
        ),
        (
            "fn f(n: Int) -> Int { match n { 1..=9 => 1 } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(c: Char) -> Int { match c { 'a'..='z' => 1 } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(n: Int) -> Int { match n { 1..=9 => 1, 1..=9 => 2, _ => 0 } }",
            "SHK-M002",
            "unreachable",
        ),
        (
            "fn f(n: Int) -> Int { match n { 9..=1 => 1, _ => 0 } }",
            "SHK-T001",
            "matches no value",
        ),
        (
            "fn f(n: Int) -> Int { match n { 1..<1 => 1, _ => 0 } }",
            "SHK-T001",
            "matches no value",
        ),
        (
            "fn f(n: Int) -> Int { match n { 1..='c' => 1, _ => 0 } }",
            "SHK-T001",
            "expected Int",
        ),
        (
            "fn f(s: String) -> Int { match s { [] => 1, _ => 0 } }",
            "SHK-T001",
            "slice pattern",
        ),
        (
            "fn f(xs: Array[Int]) -> Int { match xs { [x, x] => x, _ => 0 } }",
            "SHK-N002",
            "duplicate",
        ),
        (
            "fn f(o: Option[Int]) -> Int { match o { x @ Some(x) => 1, _ => 0 } }",
            "SHK-N002",
            "duplicate",
        ),
        (
            "fn f(xs: Array[Int]) -> Int { let [a, b] = xs\n a + b }",
            "SHK-M001",
            "let-else",
        ),
        (
            "fn f(o: Option[Int]) -> Int { match o { Some(x) => { x += 1\n x }, None => 0 } }",
            "SHK-T004",
            "immutable",
        ),
    ] {
        let source = format!("{source}\nfn main() {{}}");
        let (actual, message) = message(&source);
        assert_eq!(actual, code, "{source}: {message}");
        assert!(message.contains(fragment), "{source}: {message}");
    }
    for (source, code, fragment) in [
        (
            "fn f(p: P) -> Int { match p { P { x } => x } }",
            "SHK-T002",
            "field 'y'",
        ),
        (
            "fn f(p: P) -> Int { match p { P { x, x: _, .. } => x } }",
            "SHK-N002",
            "twice",
        ),
        (
            "fn f(p: P) -> Int { match p { P { x: 0, .. } => 1, P { y: 0, .. } => 2 } }",
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "fn f(p: P) -> Int { let P { x, .. } = p else { return 0 }\n x }",
            "SHK-M002",
            "always matches",
        ),
        (
            "enum E { A }\nfn f(e: E) -> Int { match e { E { .. } => 1 } }",
            "SHK-T001",
            "not a struct",
        ),
    ] {
        let source = format!("{point}{source}\nfn main() {{}}");
        let (actual, message) = message(&source);
        assert_eq!(actual, code, "{source}: {message}");
        assert!(message.contains(fragment), "{source}: {message}");
    }
    for fine in [
        "fn f(xs: Array[Int]) -> Int { match xs { [_, _, ..] => 2, [_] => 1, [] => 0 } }",
        "fn f(xs: Array[Bool]) -> Int { match xs { [true, ..] => 2, [.., false] => 1, [.., true] => 3, [] => 0 } }",
        "fn f(xs: Array[Int]) -> Int { match xs { [] => 0, [x, ..] => x } }",
        "struct Q { on: Bool, n: Int }\nfn f(q: Q) -> Int { match q { Q { on: true, .. } => 1, Q { on: false, n } => n } }",
        "struct Q { on: Bool, n: Int }\nfn f(q: Q) -> Int { let Q { n, .. } = q\n n }",
    ] {
        let source = format!("{fine}\nfn main() {{}}");
        assert!(
            shiki_interpreter::check(&shiki_syntax::parse(&source).unwrap()).is_ok(),
            "{fine}"
        );
    }
}

#[test]
fn supertraits_struct_bounds_and_new_declarations_are_checked() {
    let traits = "trait A { fn a(self: Self) -> Int }\ntrait B: A { fn b(self: Self) -> Int { self.a() + 1 } }\nstruct S { n: Int }\n";
    for (source, code, fragment) in [
        (
            format!("{traits}impl B for S {{}}"),
            "SHK-T007",
            "requires an implementation of its supertrait A",
        ),
        (
            format!(
                "{traits}impl A for S {{ fn a(self: Self) -> Int {{ 1 }} }}\nimpl B for S {{}}\nfn f[T: A](x: T) -> Int {{ x.b() }}"
            ),
            "SHK-T001",
            "'b'",
        ),
        (
            "trait B: Missing { fn b(self: Self) -> Int }".to_owned(),
            "SHK-N001",
            "Missing",
        ),
        (
            "struct Sorted[T: Ord] { items: Array[T] }\nfn f() -> Sorted[F64] { Sorted { items: [1.5] } }"
                .to_owned(),
            "SHK-T007",
            "F64 does not implement Ord",
        ),
        (
            "struct Sorted[T: Ord] { items: Array[T] }\nfn f[T](xs: Array[T]) -> Sorted[T] { Sorted { items: xs } }"
                .to_owned(),
            "SHK-T007",
            "Ord",
        ),
        (
            "enum E { A { x: Int }, B }\nfn f(e: E) -> Int { match e { E.A { x } => x } }".to_owned(),
            "SHK-M001",
            "non-exhaustive",
        ),
        (
            "enum E { A { x: Int, y: Int } }\nfn f(e: E) -> Int { match e { E.A { x } => x } }".to_owned(),
            "SHK-T002",
            "field 'y' of E.A",
        ),
        (
            "fn f() -> Int { let k = 1\nfn g() -> Int { k }\ng() }".to_owned(),
            "SHK-N001",
            "'k'",
        ),
        (
            "struct C { n: Int }\nimpl C { fn new() -> C { C { n: 0 } } }\nfn f(c: C) -> Int { c.new().n }".to_owned(),
            "SHK-N001",
            "'new'",
        ),
    ] {
        let source = format!("{source}\nfn main() {{}}");
        let (actual, message) = message(&source);
        assert_eq!(actual, code, "{source}: {message}");
        assert!(message.contains(fragment), "{source}: {message}");
    }
    let ok = format!(
        "{traits}impl A for S {{ fn a(self: Self) -> Int {{ 1 }} }}\nimpl B for S {{}}\nfn f[T: B](x: T) -> Int {{ x.a() + x.b() }}\nfn main() {{}}"
    );
    assert!(shiki_interpreter::check(&shiki_syntax::parse(&ok).unwrap()).is_ok());
}
