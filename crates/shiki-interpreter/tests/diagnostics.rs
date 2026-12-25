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
            "struct P has no field 'nmae'; did you mean 'name'?",
        ),
        (
            "struct P { name: String }\nimpl P { fn greet(self: Self) -> String { self.name } }\nfn main() { let p = P { name: \"a\" }\n let y = p.gret() }",
            "no method 'gret' on P; did you mean 'greet'?",
        ),
        (
            "fn main() { let n = \"abc\".lenght() }",
            "no method 'lenght' on String; did you mean 'len'?",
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

#[test]
fn checker_messages_name_the_problem_and_the_fix() {
    for (source, code, expected) in [
        // Methods, fields and variants that do not exist.
        (
            "fn main() { let s = \"a\"; let n = s.lenght() }",
            "SHK-T001",
            "no method 'lenght' on String; did you mean 'len'?",
        ),
        (
            "fn main() { let xs = [3, 1]; xs.sort() }",
            "SHK-T001",
            "no method 'sort' on Array[Int]; did you mean 'sorted'?",
        ),
        (
            "struct P { x: Int }\nimpl P { fn len(self: P) -> Int { 1 } }\nfn main() { let p = P { x: 1 }; let n = p.lne() }",
            "SHK-N001",
            "no method 'lne' on P; did you mean 'len'?",
        ),
        (
            "struct P { x: Int, yy: Int }\nfn main() { let p = P { x: 1, yy: 2 }; let n = p.y }",
            "SHK-N001",
            "struct P has no field 'y'; did you mean 'yy'?",
        ),
        (
            "enum C { Red, Green }\nfn main() { let c = C.Blue }",
            "SHK-N001",
            "unknown name 'C.Blue'; expected one of 'C.Red' or 'C.Green'",
        ),
        (
            "fn main() { let s = Deque.from([1]) }",
            "SHK-N001",
            "no associated function 'from' on Deque; expected 'Deque.new'",
        ),
        (
            // `Pair[String].default()` is a call (ADR 0150); the type alone is not a value.
            "@derive(Default)\nstruct Pair[T] { a: T, b: T }\nfn main() { let p = Pair[String] }",
            "SHK-N001",
            "Pair is a type, not a value; write its type arguments on the binding",
        ),
        // Operations a type does not support.
        (
            "fn main() effects { Console } { for c in \"abc\" { println(c) } }",
            "SHK-T001",
            "cannot iterate over String; use .chars()",
        ),
        (
            "fn main() { let m: Map[String, Int] = Map.new(); let x = m[\"a\"] }",
            "SHK-T001",
            "Map[String, Int] does not support indexing; use .get(key)",
        ),
        // #250: an index assignment names insert, not an array index type.
        (
            "fn main() { let mut m: Map[String, Int] = Map.new()\n m[\"a\"] = 1 }",
            "SHK-T001",
            "Map[String, Int] does not support index assignment; insert returns the updated collection: write `m = m.insert(key, value)`",
        ),
        (
            "struct H { m: Map[String, Int] }\nfn main() { let mut h = H { m: Map.new() }\n h.m[\"a\"] = 1 }",
            "SHK-T001",
            "write `h.m = h.m.insert(key, value)`",
        ),
        (
            "fn main() { let mut s: Set[Int] = Set.new()\n s[1] = true }",
            "SHK-T001",
            "Set[Int] does not support index assignment; insert returns the updated collection: write `s = s.insert(item)`",
        ),
        // #250: encoding advice at Json.encode, decoding advice at decode.
        (
            "newtype Id = Int\nfn main() effects { Console } { println(Json.encode([Id(1)])) }",
            "SHK-T011",
            "a newtype cannot be encoded directly; encode its base value with .value()",
        ),
        (
            "struct Spec { n: Int, invariant n > 0 }\nfn main() { let r: Result[Spec, String] = Json.decode(\"{}\") }",
            "SHK-T011",
            "convert a plain record and use try_from to check its invariant",
        ),
        (
            "newtype Id = Int\nfn main() { let r: Result[Id, String] = Json.decode(\"1\") }",
            "SHK-T011",
            "decode the base value and call the newtype constructor",
        ),
        (
            "struct K { a: Int }\nfn main() { let ys = [K { a: 1 }].sorted() }",
            "SHK-T001",
            "K does not implement Ord, which 'sorted' needs to compare its elements",
        ),
        (
            "fn main() { let m: Map[(Int, F64), Int] = Map.new() }",
            "SHK-T008",
            "or a tuple of these as collection key, found (Int, F64); every item of a tuple key must itself be a key",
        ),
        (
            "fn main() { let s = \"n=\" + 1 }",
            "SHK-T001",
            "expected String, found Int; convert the other operand with .to_string()",
        ),
        // Effects.
        (
            "fn main() effects { Consol } { }",
            "SHK-E001",
            "unknown effect 'Consol'; did you mean 'Console'?",
        ),
        (
            "fn main() effects { Console, Console } { }",
            "SHK-E001",
            "duplicate effect 'Console'",
        ),
        (
            "fn helper() { println(1) }\nfn main() {}",
            "SHK-E001",
            "call requires the Console effect; add effects { Console } to the signature of fn helper",
        ),
        // Patterns name a missing value.
        (
            "enum S { Empty, One(Int), Two(Int, Int) }\nfn f(s: S) -> Int { match s { One(x) => x, Two(a, b) => a } }\nfn main() {}",
            "SHK-M001",
            "non-exhaustive match: missing `Empty`",
        ),
        (
            "fn f(s: Option[Option[Bool]]) -> Int { match s { None => 0, Some(None) => 1, Some(Some(true)) => 2 } }\nfn main() {}",
            "SHK-M001",
            "non-exhaustive match: missing `Some(Some(false))`",
        ),
        (
            "fn f(s: (Bool, Bool)) -> Int { match s { (true, _) => 0, (false, true) => 1 } }\nfn main() {}",
            "SHK-M001",
            "missing `(false, false)`",
        ),
        // Declarations and syntax.
        (
            "struct S { s: S }\nfn main() {}",
            "SHK-T001",
            "struct S can never be built: field 's' of type S needs a value that contains it",
        ),
        (
            "fn main() {\n  let x = 1\n  if x > 0 {\n    let y = 2\n",
            "SHK-P001",
            "unclosed '{' opened at 3:12",
        ),
        (
            "fn main() { let x = 1\n  if x = 1 { } }",
            "SHK-P001",
            "use == to compare values",
        ),
        (
            "fn main() {}\nimport std.stats",
            "SHK-P001",
            "imports must come before other declarations",
        ),
        (
            "fn main() { let mut n = 0\n  let r: Result[Int, String] = Ok(1)\n  match r { Ok(b) => n = b, Err(_) => n = 0 } }",
            "SHK-P001",
            "wrap it in braces",
        ),
    ] {
        let (actual, message) = message(source);
        assert_eq!(actual, code, "{source}: {message}");
        assert!(message.contains(expected), "{source}: {message}");
    }
    // An enum without variants has no values to match.
    let void = "enum Void {}\nfn absurd(n: Void) -> Int { match n { } }\nfn main() {}";
    assert!(check(&shiki_syntax::parse(void).unwrap()).is_ok());
    // Recursion through Option, Array or an enum with a base case is fine.
    let list = "struct L { next: Option[L], v: Int }\nenum T { Leaf, Node(T, T) }\nstruct W { t: T, ws: Array[W] }\nfn main() {}";
    assert!(check(&shiki_syntax::parse(list).unwrap()).is_ok());
}

fn run_output(source: &str) -> String {
    let program = load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

// ADR 0122: a statement whose value is its only result is a mistake.
#[test]
fn discarded_pure_values_are_rejected() {
    let main = |body: &str| format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    for (body, expected) in [
        (
            "let mut xs = [1]\nxs.push(2)\nprintln(xs)",
            "the result of xs.push(...) is discarded: push returns a new Array[Int] and does not change xs; write `xs = xs.push(...)` to keep it",
        ),
        (
            "let m: Map[Int, String] = Map.new()\nm.insert(1, \"a\")\nprintln(m)",
            "the result of m.insert(...) is discarded: insert returns a new Map[Int, String] and does not change m; declare `let mut m` and write `m = m.insert(...)` to keep it",
        ),
        (
            "let xs = [2, 1]\nxs.iter().map(fn(x: Int) { x }).collect()\nprintln(xs)",
            "the result of .collect(...) is discarded: it returns a value of type Array[Int] and has no effect; use the value, or write `let _ = ...` to discard it",
        ),
        (
            "1 + 2\nprintln(1)",
            "this expression has no effect: its value of type Int is discarded; use the value, or write `let _ = ...` to discard it",
        ),
        (
            "let x = 1\nif x > 0 { Some(x) } else { None }\nprintln(x)",
            "this expression has no effect: its value of type Option[Int] is discarded; use the value, or write `let _ = ...` to discard it",
        ),
    ] {
        assert_eq!(
            message(&main(body)),
            ("SHK-T015", expected.into()),
            "{body}"
        );
    }
    // Effects, Unit, control flow, assignments, explicit discards and
    // declared functions (which may check contracts) stay allowed.
    let allowed = r#"
fn noisy(n: Int) -> Int effects { Console } { println(n); n }
fn twice(f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(1) + f(2) }
fn positive(n: Int) -> Int
    requires n > 0
{ n }
fn parse(s: String) -> Result[Int, String] { if s == "" { Err("empty") } else { Ok(1) } }
fn first(s: String) -> Result[Int, String] {
    parse(s)?
    Ok(2)
}
struct C { n: Int }
impl C { fn get(self: Self) -> Int { self.n } }
struct H { f: fn(Int) -> Int }
fn report() -> Int effects { Console } { println("captured"); 3 }
fn main() effects { Console } {
    let mut count = 0
    noisy(1)
    twice(noisy)
    let f = fn(x: Int) effects { Console } { println(x); x }
    f(5)
    positive(3)
    C { n: 1 }.get()
    if count == 0 { count += 1; true } else { false }
    let _ = 1 + 2
    Console.capture(report)
    // Operations that stop on a bad value check it; a field holding a
    // function is called like a method.
    let xs = [1, 2]
    let o: Option[Int] = Some(1)
    let r: Result[Int, String] = Ok(1)
    xs[1]
    o.unwrap()
    o.expect("present")
    r.unwrap()
    10 / xs[0]
    H { f: fn(x: Int) { x + 1 } }.f(1)
    println(first("x"))
    println(count)
}
"#;
    assert_eq!(run_output(allowed), "1\n1\n2\n5\nOk(2)\n1\n");
    // A trailing statement of a block that must produce a value keeps the
    // type mismatch.
    assert_eq!(message("fn f() -> Int { 42; }\nfn main() {}").0, "SHK-T001");
}

// Messages name what the user wrote (issue #192).
#[test]
fn messages_name_the_written_construct() {
    let record = "enum Shape { Rect { w: Int, h: Int }, Dot }\nfn main() effects { Console } {\n  let r = Shape.Rect { w: 1, h: 2 }\n  println(Rect { w: 5, ..r })\n}";
    let (code, text) = message(record);
    assert_eq!(code, "SHK-T001");
    assert!(
        text.starts_with("a record variant has no `..base` update"),
        "{text}"
    );
    let arity = "enum Shape { Rect { w: Int, h: Int }, Dot }\nfn main() effects { Console } { println(Shape.Rect(1, 2)) }";
    assert_eq!(
        message(arity),
        (
            "SHK-T002",
            "Shape.Rect has named fields; write Shape.Rect { h: ..., w: ... }".into()
        )
    );
    let tuple = "fn main() effects { Console } { let t = (1, 2); println(t.5) }";
    assert_eq!(
        message(tuple),
        (
            "SHK-N001",
            "tuple (Int, Int) has no element 5; its elements are .0 to .1".into()
        )
    );
    let closure = "fn main() effects { Console } {\n  for i in 0..<3 {\n    let f = fn() { break }\n    f()\n  }\n}";
    let (code, text) = message(closure);
    assert_eq!(code, "SHK-T005");
    assert!(
        text.starts_with("break and continue cannot leave a closure"),
        "{text}"
    );
    let nested = "fn main() effects { Console } {\n  let base = 10\n  println(add(1))\n  fn add(n: Int) -> Int { n + base }\n}";
    assert_eq!(
        message(nested),
        (
            "SHK-N001",
            "unknown name 'base'; a nested fn does not capture the local variables of main: pass base as a parameter, or use a closure".into()
        )
    );
    // `id[String]` names an instance of a generic function (ADR 0150).
    let plain = "fn id(x: String) -> String { x }\nfn main() effects { Console } { let f = id[String]\n println(f(\"a\")) }";
    let (code, text) = message(plain);
    assert_eq!(code, "SHK-T002");
    assert!(
        text.starts_with("id has no type parameters, so id[String] names nothing"),
        "{text}"
    );
}

// A default body copied into a later instance keeps its `i64` suffixes, so
// the result does not depend on the order of the instances (ADR 0161).
#[test]
fn moved_default_bodies_keep_integer_suffixes() {
    let decl = "trait Z[T] {\n  fn zero(self: Self, x: T) -> Bool { x == 0i64 }\n}\nstruct P {}\n";
    for impls in [
        "impl Z[Int] for P {}\nimpl Z[U8] for P {}\n",
        "impl Z[U8] for P {}\nimpl Z[Int] for P {}\n",
    ] {
        let src = format!("{decl}{impls}fn main() {{}}\n");
        let error = message(&src);
        assert_eq!(error.0, "SHK-T001", "{impls}");
        assert!(
            error.1.contains("expected U8, found Int"),
            "{impls}: {}",
            error.1
        );
    }
}

// Generic traits declared in the REPL are expanded like those of a file
// (ADR 0161).
#[test]
fn repl_expands_generic_traits() {
    let mut repl = shiki_interpreter::Session::default();
    let mut value = |input: &str| {
        repl.submit(input, false, &mut vec![])
            .unwrap_or_else(|d| panic!("{input}: {}", d.message))
    };
    value("trait Conv[T] { fn conv(self: Self) -> T }");
    value("struct B { v: Bool }");
    value("impl Conv[Int] for B { fn conv(self: B) -> Int { if self.v { 1 } else { 0 } } }");
    value("impl Conv[String] for B { fn conv(self: B) -> String { \"s\" } }");
    value("let n: Int = B { v: true }.conv()");
    assert_eq!(value("n + 1").as_deref(), Some("2"));
    assert_eq!(
        value("Conv[String].conv(B { v: false })").as_deref(),
        Some("s")
    );
    value("fn f[X: Conv[Int]](x: X) -> Int { x.conv() * 10 }");
    assert_eq!(value("f(B { v: true })").as_deref(), Some("10"));
}

// The REPL prints the value of each input instead of rejecting it.
#[test]
fn repl_shows_discarded_values() {
    let mut repl = shiki_interpreter::Session::default();
    let mut out = vec![];
    repl.submit("let xs = [1]", false, &mut out).unwrap();
    let value = |repl: &mut shiki_interpreter::Session, input: &str| {
        repl.submit(input, false, &mut vec![])
            .map(|v| v.unwrap_or_default())
    };
    assert_eq!(value(&mut repl, "xs.push(2)").unwrap(), "[1, 2]");
    assert_eq!(value(&mut repl, "1 + 2").unwrap(), "3");
    // Earlier statements of one input are still checked.
    let d = value(&mut repl, "xs.push(3)\nxs.len()").unwrap_err();
    assert_eq!(d.code, "SHK-T015");
    assert_eq!(value(&mut repl, "xs").unwrap(), "[1]");
}

// ADR 0124: parsing fixes and literal messages.
#[test]
fn literal_and_syntax_messages_name_the_problem() {
    let body = |line: &str| format!("fn main() effects {{ Console }} {{\n  {line}\n}}");
    for (line, code, text) in [
        (
            "let c = 'ab'",
            "SHK-L002",
            "a Char literal holds exactly one character; use \"...\" for a String",
        ),
        (
            "let s = \"\\q\"",
            "SHK-L002",
            "invalid escape \\q; use \\n, \\r, \\t, \\0, \\\\, \\\", \\' or \\u{hex}",
        ),
        (
            "let b = 256u8",
            "SHK-L002",
            "256u8 is out of range for U8 (0..=255)",
        ),
        (
            "let n = -99999999999999999999",
            "SHK-L002",
            "-99999999999999999999 is out of range for Int (-9223372036854775808..=9223372036854775807)",
        ),
        ("let x = 1 +* 2", "SHK-P001", "expected expression"),
        (
            "const N = 3",
            "SHK-P001",
            "a const needs its type, e.g. `const N: Int = ...`",
        ),
        (
            "assert 1 < 2, \"m\"",
            "SHK-P001",
            "assert takes only a condition, not a message; explain it in a comment, or write `if !(condition) { panic(\"message\") }`",
        ),
        (
            "let None = 5",
            "SHK-N002",
            "'None' is an enum variant; a let binding cannot reuse its name. To match a value against it, use `if let None = value` or match",
        ),
    ] {
        assert_eq!(message(&body(line)), (code, text.into()), "{line}");
    }
    let newtype = "newtype Id = Int\nfn main() effects { Console } { println(Id(3).0) }";
    assert_eq!(
        message(newtype),
        (
            "SHK-N001",
            "newtype Id has no field '0'; read the wrapped value with .value()".into()
        )
    );
    // A fixed-width integer satisfies the operator bounds of a synchronous
    // generic function, which receives its descriptor (ADR 0163), but not
    // those of an async function, which cannot.
    let generic = "fn add[T: Add](a: T, b: T) -> T.Output { a + b }\nfn main() effects { Console } { println(add(1u8, 2u8)) }";
    assert_eq!(run_output(generic), "3\n");
    let asynchronous = "async fn add[T: Add](a: T, b: T) -> T.Output effects { Async } { a + b }\nasync fn main() -> Result[Unit, String] effects { Async, Console } {\n  println(await add(1u8, 2u8))\n  Ok(())\n}";
    assert_eq!(
        message(asynchronous),
        (
            "SHK-T007",
            "U8 does not implement Add in a bound of an async function: a fixed-width integer needs the type's descriptor for its operators, which an async function cannot receive (ADR 0163); call a synchronous generic function instead".into()
        )
    );
    let unsigned = "fn neg[T: Neg](a: T) -> T.Output { -a }\nfn main() effects { Console } { println(neg(1u8)) }";
    assert_eq!(
        message(unsigned),
        (
            "SHK-T007",
            "U8 does not implement Neg, so Neg.Output is undefined; unsigned integers have no negation".into()
        )
    );
    let clock = "fn main() effects { Console, Clock } { println(Clock.monotonic_nanos()) }";
    assert_eq!(
        message(clock),
        (
            "SHK-E002",
            "Clock.monotonic_nanos is an async host operation: call it as `await Clock.monotonic_nanos(...)` inside an async fn that declares the Async effect".into()
        )
    );
    let channel = "async fn main() -> Result[Unit, String] effects { Async } {\n  let c = Channel.new[Int](1)\n  Ok(())\n}";
    assert!(message(channel).1.ends_with("Channel.new is an async host operation: call it as `await Channel.new(...)` inside an async fn that declares the Async effect"));
    // Unary minus binds after a postfix method call on a literal.
    assert_eq!(
        run_output(
            "fn main() effects { Console } { println((-5.abs(), -1.max(0), -2.5.abs(), -9223372036854775808)) }"
        ),
        "(-5, -1, -2.5, -9223372036854775808)\n"
    );
}

#[test]
fn format_fields_are_checked() {
    let body = |line: &str| format!("fn main() effects {{ Console }} {{\n  {line}\n}}");
    for (line, code, text) in [
        (
            "println(format(\"{nope}\"))",
            "SHK-N001",
            "unknown name 'nope'",
        ),
        (
            "println(format(\"{:1$}\", 5, 2.0))",
            "SHK-T001",
            "a width or precision argument (`N$`) must be an integer",
        ),
        (
            "println(format(\"{:g}\", 5))",
            "SHK-T001",
            "this format field expects a floating-point value",
        ),
        (
            "println(format(\"{:,}\", \"s\"))",
            "SHK-T001",
            "this format field expects a number",
        ),
        (
            "println(format(\"{:,x}\", 5))",
            "SHK-T001",
            "invalid format template; a field is {}, {0}, {name} or {:spec}, and braces are written {{ and }}",
        ),
        (
            "println(format(\"{:.2?}\", 5))",
            "SHK-T001",
            "invalid format template; a field is {}, {0}, {name} or {:spec}, and braces are written {{ and }}",
        ),
    ] {
        assert_eq!(message(&body(line)), (code, text.into()), "{line}");
    }
    // A name in a template points into the literal.
    let d = diagnose(&body("println(format(\"a {nope}\"))"));
    assert_eq!((d.span.start, d.span.end), (53, 57));
    // Escapes and the raw prefix count as written.
    let d = diagnose(&body("println(format(\"\\n\\n\u{e9}{zz}\"))"));
    assert_eq!((d.span.start, d.span.end), (57, 59));
    let d = diagnose(&body("println(format(r#\"{yy}\"#))"));
    assert_eq!((d.span.start, d.span.end), (53, 55));
    // An `i64` suffix keeps a literal Int; an unsuffixed one adapts.
    let suffixed = body("let x: I128 = 5\n  println(x == 1_0i64)");
    assert_eq!(message(&suffixed).1, "expected I128, found Int");
    assert_eq!(
        run_output(&body("let x: I128 = 5\n  println(x == 1_0)")),
        "false\n"
    );
    // A file that declares its own format keeps its templates as written.
    let own = "fn format(t: String) -> String { t }\nfn main() effects { Console } { println(format(\"{x}\")) }";
    assert_eq!(run_output(own), "{x}\n");
}

#[test]
fn methods_and_temperatures_name_the_fix() {
    let method = "struct C { n: Int }\nimpl C { fn get(self: Self) -> Int { self.n } }\nfn main() effects { Console } { println(C.get(C { n: 1 })) }";
    assert_eq!(
        message(method),
        (
            "SHK-N001",
            "unknown name 'C.get'; get is a method of C: call it on a value, as value.get(...)"
                .into()
        )
    );
    let sum = "fn main() effects { Console } {\n  let t = Quantity[F64, Celsius](20.0)\n  println(t + t)\n}";
    assert_eq!(
        message(sum),
        (
            "SHK-T010",
            "cannot add two temperatures (Celsius + Celsius); subtract them for a temperature difference, or add a DeltaKelvin, DeltaCelsius or DeltaFahrenheit".into()
        )
    );
    // #190: a temperature on a shifted scale cannot be scaled; Kelvin can.
    for scaled in [
        "t * 2.0",
        "2.0 * t",
        "1.0 / t",
        "t.powi(2)",
        "Quantity[F64, Joule / Kelvin](1.0) * t",
        // min/max keep the shifted scale of either operand.
        "t.max(Quantity[F64, Kelvin](300.0)) * 2.0",
        "Quantity[F64, Kelvin](300.0).min(t) * 2.0",
    ] {
        let program = format!(
            "fn main() effects {{ Console }} {{\n  let t = Quantity[F64, Celsius](20.0)\n  println({scaled})\n}}"
        );
        assert_eq!(
            message(&program),
            (
                "SHK-T010",
                "a Celsius temperature cannot be multiplied, divided or raised to a power, because 0 Celsius is not absolute zero; convert it to Kelvin first (let t: Quantity[F64, Kelvin] = ...), or use DeltaCelsius for a temperature difference".into()
            ),
            "{scaled}"
        );
    }
    let mixed = "fn main() effects { Console } {\n  println(Quantity[F64, Meter](1.0) + Quantity[F64, Fahrenheit](1.0))\n}";
    assert_eq!(
        message(mixed).1,
        "incompatible quantities: Meter + Fahrenheit"
    );
    let range = "fn main() effects { Console } {\n  let x: U8 = 3\n  println(x + 256)\n}";
    assert_eq!(
        message(range),
        (
            "SHK-T001",
            "integer literal 256 is out of range for U8 (0..=255)".into()
        )
    );
}

#[test]
fn variants_shared_by_two_enums_are_written_qualified() {
    // #183: both enums keep `Red`; an unqualified use names the choices,
    // and a missing case is shown qualified.
    let shared = "enum Color { Red, Green }\nenum Light { Red, Yellow }\n";
    let program = format!("{shared}fn main() {{ let c = Red }}");
    assert_eq!(
        message(&program),
        (
            "SHK-N001",
            "variant 'Red' is declared by several enums; write Color.Red or Light.Red".into()
        )
    );
    let program = format!(
        "{shared}fn f(l: Light) -> Int {{ match l {{ Light.Yellow => 1 }} }}\nfn main() {{}}"
    );
    assert_eq!(
        message(&program),
        (
            "SHK-M001",
            "non-exhaustive match: missing `Light.Red`; add the case or an unguarded wildcard"
                .into()
        )
    );
    // A duplicate inside one enum is still a duplicate name.
    assert_eq!(message("enum E { A, A }\nfn main() {}").0, "SHK-N002");
}

#[test]
fn closures_capture_mutable_variables_by_value() {
    let ok = "fn main() effects { Console } {\n  let mut x = 1\n  let f = fn() -> Int { x }\n  x = 2\n  println((f(), x))\n}";
    let program = load(ok, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "(1, 2)\n");
    for body in [
        "let mut total = 0; [1, 2].iter().for_each(fn(v) { total += v })",
        "let mut xs = [1]; let f = fn() { xs[0] = 2 }",
    ] {
        let (code, text) = message(&format!("fn main() {{ {body} }}"));
        assert_eq!(code, "SHK-T004", "{body}");
        assert!(
            text.contains("captures") && text.contains("by value"),
            "{text}"
        );
    }
    // A closure's own `let mut` stays assignable.
    let own = "fn main() effects { Console } {\n  let f = fn() -> Int { let mut n = 1\n n += 1\n n }\n  println(f())\n}";
    let program = load(own, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "2\n");
}

#[test]
fn cells_require_state_and_hold_data() {
    let run = |src: &str| {
        let program = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let mut out = vec![];
        check(&program).unwrap().run(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    let ok = "fn main() effects { Console, State } {\n  let c = Cell.new(1)\n  let d = c\n  [2, 3].iter().for_each(fn(x: Int) effects { State } { d.set(d.get() + x) })\n  let u: Cell[U8] = Cell.new(250)\n  u.update(fn(x: U8) { x + 5 })\n  println((c.get(), c.replace(0), c.get(), u.get(), c))\n}";
    assert_eq!(run(ok), "(6, 6, 0, 255, <Cell>)\n");
    // A user declaration named Cell keeps precedence.
    let own = "struct Cell { x: Int }\nimpl Cell { fn new(x: Int) -> Cell { Cell { x: x } } }\nfn main() effects { Console } { println(Cell.new(2)) }";
    assert_eq!(run(own), "Cell { x: 2 }\n");
    for (body, code, needle) in [
        ("let c = Cell.new(0)", "SHK-E001", "State effect"),
        (
            "let c = Cell.new(fn(x: Int) { x })",
            "SHK-T007",
            "a Cell holds data only",
        ),
        (
            "let c = Cell.new(Cell.new(1))",
            "SHK-T007",
            "a Cell holds data only",
        ),
        (
            "let c = Cell.new(1)\n  let b = c == c",
            "SHK-T001",
            "not defined for Cell[Int]",
        ),
        (
            "let c = Cell.new(1)\n  c.sett(2)",
            "SHK-N001",
            "did you mean 'set'?",
        ),
        (
            "let c = Cell.new(1)\n  let s = Json.encode(c)",
            "SHK-T011",
            "Cell[Int]",
        ),
        (
            "let mut n = 0\n  [1].iter().for_each(fn(v: Int) { n += v })",
            "SHK-T004",
            "Cell.new",
        ),
    ] {
        let src = if code == "SHK-E001" {
            format!("fn main() {{\n  {body}\n}}")
        } else {
            format!("fn main() effects {{ State }} {{\n  {body}\n}}")
        };
        let (found, text) = message(&src);
        assert_eq!(found, code, "{body}: {text}");
        assert!(text.contains(needle), "{body}: {text}");
    }
    let generic = "fn keep[T](v: T) -> Cell[T] effects { State } { Cell.new(v) }\nfn main() {}";
    let (code, text) = message(generic);
    assert_eq!(code, "SHK-T007");
    assert!(text.contains("T: Send"), "{text}");
    let task = "async fn read(c: Cell[Int]) -> Int effects { Async, State } { c.get() }\nasync fn main() effects { Async, State } {\n  let c = Cell.new(0)\n  let pair = await Task.join(read(c), read(c))\n}";
    let (code, text) = message(task);
    assert_eq!(code, "SHK-T007");
    assert!(text.contains("Send"), "{text}");
}

#[test]
fn compound_assignment_through_operator_traits_rejects_indexed_targets() {
    let src = "struct V { x: Int }\nimpl Add for V {\n  type Output = V\n  fn add(self: Self, o: V) -> V { V { x: self.x + o.x } }\n}\nfn main() {\n  let mut vs = [V { x: 1 }]\n  vs[0] += V { x: 2 }\n}";
    let (code, text) = message(src);
    assert_eq!(code, "SHK-T001");
    assert!(text.contains("reads its target once"), "{text}");
    // Wrong Output type is still a type error.
    let src = "struct V { x: Int }\nimpl Add for V {\n  type Output = Int\n  fn add(self: Self, o: V) -> Int { self.x + o.x }\n}\nfn main() {\n  let mut v = V { x: 1 }\n  v += V { x: 2 }\n}";
    let (code, _) = message(src);
    assert_eq!(code, "SHK-T001");
}

#[test]
fn review_findings_name_the_user_program() {
    // Variant suggestions use the enum's own spelling, not its scoped
    // internal name.
    let variant = "enum Color { Red, Green }\nenum Light { Red, Yellow }\nfn main() effects { Console } {\n  println(Light.Green)\n}";
    assert_eq!(
        message(variant),
        (
            "SHK-N001",
            "unknown name 'Light.Green'; expected one of 'Light.Red' or 'Light.Yellow'".into()
        )
    );
    // The compound assignment hint writes out the actual target.
    let compound = "struct V { x: Int }\nimpl Add for V {\n  type Output = V\n  fn add(self: Self, o: V) -> V { V { x: self.x + o.x } }\n}\nstruct H { arr: Array[V] }\nfn main() {\n  let mut h = H { arr: [V { x: 1 }] }\n  h.arr[0] += V { x: 2 }\n}";
    assert_eq!(
        message(compound).1,
        "a compound assignment through an operator trait reads its target once; write the element out (`h.arr[0] = h.arr[0] + value`)"
    );
    // `..=` up to Int.MAX is out of bounds, not an overflow.
    let slice =
        "fn main() effects { Console } {\n  let xs = [1, 2, 3]\n  println(xs[0..=Int.MAX])\n}";
    assert_eq!(
        message(slice),
        ("SHK-R003", "slice range out of bounds".into())
    );
    // Range indexing is built in for Array, String and views only.
    let map =
        "fn main() effects { Console } {\n  let m = Map.new().insert(1, 2)\n  println(m[1..<3])\n}";
    assert_eq!(
        message(map),
        (
            "SHK-T001",
            "cannot slice Map[Int, Int] with a range; `x[lo..<hi]` works on Array, String, Slice and StrView only"
                .into()
        )
    );
    let user = "struct Bag { items: Array[Int] }\nimpl Bag {\n  fn slice(self: Bag, a: Int, b: Int) -> Option[Array[Int]] { self.items.slice(a, b) }\n}\nfn main() effects { Console } {\n  let g = Bag { items: [1, 2] }\n  println(g.slice(0, 1))\n  println(g[0..<1])\n}";
    assert_eq!(
        message(user),
        (
            "SHK-T001",
            "cannot slice Bag with a range; `x[lo..<hi]` works on Array, String, Slice and StrView only".into()
        )
    );
    // An untyped bound of a fixed-width range pattern is checked at the
    // scrutinee's width.
    let bound = "fn f(v: U8) -> Int { match v { 0..=300 => 1, _ => 2 } }\nfn main() {}";
    assert_eq!(
        message(bound),
        (
            "SHK-T001",
            "integer literal 300 is out of range for U8 (0..=255)".into()
        )
    );
    // A repeated literal arm stays an error; only arms that the integer
    // range analysis alone finds unreachable become the lint SHK-W009.
    let repeated = "fn f(v: Int) -> Int { match v { 1 => 1, 1 => 2, _ => 3 } }\nfn main() {}";
    assert_eq!(message(repeated).0, "SHK-M002");
    let ranged =
        "fn f(v: U8) -> Int { match v { 0..=9 => 1, 10..=255 => 2, _ => 3 } }\nfn main() {}";
    let program = load(ranged, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.redundant_arms().len(), 1);
}

#[test]
fn enum_collections_name_variants_shared_by_two_enums_as_written() {
    // `Red` is scoped to each enum (#183); messages show `Red`, and an
    // EnumMap of Color takes the key `Red`.
    let enums = "enum Color { Red, Green }\nenum Light { Red, Yellow }\n";
    let program = |body: &str| format!("{enums}fn main() effects {{ Console }} {{\n{body}\n}}");
    assert_eq!(
        message(&program(
            "  let m: EnumMap[Color, Int] = EnumMap { Color.Green: 2 }"
        )),
        (
            "SHK-T002",
            "missing variant 'Red' in EnumMap for Color".into()
        )
    );
    assert_eq!(
        message(&program(
            "  let m: EnumMap[Color, Int] = EnumMap { Color.Red: 1, Color.Red: 2, Color.Green: 3 }"
        )),
        ("SHK-N002", "duplicate variant 'Red' in EnumMap".into())
    );
    assert_eq!(
        run_output(&program(
            "  let m: EnumMap[Color, Int] = EnumMap { Red: 1, Green: 2 }\n  println(m)"
        )),
        "EnumMap{Red: 1, Green: 2}\n"
    );
    let payload = "enum Color { Red, Green(Int) }\nenum Light { Red, Green }\nfn main() {\n  let s: EnumSet[Color] = EnumSet.empty()\n}";
    assert_eq!(
        message(payload),
        (
            "SHK-T002",
            "EnumSet requires a unit-only enum; 'Color' has payload variant 'Green'".into()
        )
    );
}

#[test]
fn trait_associated_functions_explain_their_rules() {
    let base = "trait Zero {\n  fn zero() -> Self\n}\nstruct N { v: Int }\n";
    let ok = format!(
        "{base}impl Zero for N {{\n  fn zero() -> Self {{ N {{ v: 0 }} }}\n}}\nfn make[T: Zero](_: Array[T]) -> T {{ T.zero() }}\nfn main() effects {{ Console }} {{\n  let none: Array[N] = []\n  println((make(none), N.zero()))\n}}"
    );
    let program = load(&ok, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "(N { v: 0 }, N { v: 0 })\n"
    );
    let imp = "impl Zero for N {\n  fn zero() -> Self { N { v: 0 } }\n}\n";
    for (rest, code, needle) in [
        (
            "impl Zero for N {\n  fn zero(self: Self) -> Self { self }\n}\nfn main() {}",
            "SHK-T007",
            "remove self",
        ),
        (
            "impl Zero for N {\n  fn zero() -> Int { 0 }\n}\nfn main() {}",
            "SHK-T007",
            "must return N as the trait declares, not Int",
        ),
        ("impl Zero for N {}\nfn main() {}", "SHK-T007", "zero"),
        (
            "impl Zero for N {\n  fn zero() -> Self { N { v: 0 } }\n  fn one() -> Self { N { v: 1 } }\n}\nfn main() {}",
            "SHK-T007",
            "not declared in trait",
        ),
        (
            "fn make[T](_: Array[T]) -> T { T.zero() }\nfn main() {}",
            "SHK-T007",
            "add the bound T: Zero",
        ),
        (
            &format!("{imp}fn main() {{\n  let z: dyn Zero = N.zero()\n}}"),
            "SHK-T007",
            "associated function without self",
        ),
        (
            &format!("{imp}fn main() {{\n  let z = N.zeroo()\n}}"),
            "SHK-N001",
            "did you mean 'zero'?",
        ),
        (
            &format!("{imp}fn main() {{\n  let z = N {{ v: 1 }}.zero()\n}}"),
            "SHK-N001",
            "as in N.zero()",
        ),
    ] {
        let src = format!("{base}{rest}");
        let (found, text) = message(&src);
        assert_eq!(found, code, "{rest}: {text}");
        assert!(text.contains(needle), "{rest}: {text}");
    }
    let async_ok = format!(
        "{base}{imp}async fn make[T: Zero](_: Array[T]) -> T effects {{ Async }} {{ T.zero() }}\nasync fn main() effects {{ Async, Console }} {{\n  let none: Array[N] = []\n  println(await make(none))\n}}"
    );
    let program = load(&async_ok, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "N { v: 0 }\n");
    let default = "trait Zero {\n  fn zero() -> Self { 0 }\n}\nfn main() {}";
    let (code, text) = message(default);
    assert_eq!(code, "SHK-T007");
    assert!(text.contains("cannot have a default body"), "{text}");
    let unsafe_super = format!(
        "{base}trait Big: Zero {{\n  fn size(self: Self) -> Int\n}}\n{imp}impl Big for N {{\n  fn size(self: Self) -> Int {{ self.v }}\n}}\nfn main() {{\n  let b: dyn Big = N {{ v: 1 }}\n}}"
    );
    let (code, text) = message(&unsafe_super);
    assert_eq!(code, "SHK-T007");
    assert!(text.contains("its supertrait Zero"), "{text}");
    // An implementation may perform fewer effects than the trait allows, but
    // not more.
    let effects = "trait Log {\n  fn log(self: Self) effects { Console }\n}\nstruct Q {}\nimpl Log for Q {\n  fn log(self: Self) effects { Console, Clock } {}\n}\nfn main() {}";
    let (code, text) = message(effects);
    assert_eq!(code, "SHK-T007", "{text}");
    assert!(text.contains("performs effects { Clock }"), "{text}");
}

#[test]
fn bound_equalities_name_the_item_and_the_rule() {
    let total = "fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {\n  let mut acc = start\n  for x in xs {\n    acc += x\n  }\n  acc\n}\n";
    let program = load(
        &format!("{total}fn main() effects {{ Console }} {{\n  println((total([1, 2], 3), total([\"b\"], \"a\"), total([200u8], 55u8)))\n}}"),
        |_, _| Err(std::io::ErrorKind::NotFound.into()),
    )
    .unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "(6, \"ab\", 255)\n");
    for (src, code, needle) in [
        (
            format!(
                "struct M {{ v: Int }}\nimpl Add for M {{\n  type Output = Int\n  fn add(self: Self, o: M) -> Int {{ self.v + o.v }}\n}}\n{total}fn main() {{\n  let m = total([M {{ v: 1 }}], M {{ v: 2 }})\n}}"
            ),
            "SHK-T007",
            "Add.Output of M is Int, but a bound requires Add[Output = M]",
        ),
        (
            format!(
                "struct W[T] {{ a: T }}\nimpl[T: Add] W[T] {{\n  fn twice(self: Self) -> T.Output {{ self.a + self.a }}\n}}\n{total}fn main() {{\n  let a: U8 = 1\n  let b = W {{ a }}.twice()\n}}"
            ),
            "SHK-T007",
            "U8 does not implement Add here: fixed-width integers satisfy operator-trait bounds only of synchronous top-level generic functions, which receive the type's descriptor (ADR 0163)",
        ),
        (
            format!(
                "{total}async fn run[T: Add[Output = T]](a: T) -> T effects {{ Async }} {{ total([a], a) }}\nasync fn main() -> Result[Unit, String] effects {{ Async }} {{\n  let b = await run(1u8)\n  Ok(())\n}}"
            ),
            "SHK-T007",
            "U8 does not implement Add in a bound of an async function",
        ),
        (
            "fn f[T: Add[Int, Output = T]](a: T) -> T { a }\nfn main() {}".into(),
            "SHK-P001",
            "the right operand of Add in a bound must be T itself",
        ),
        (
            "fn f[T: Add[Out = T]](a: T) -> T { a }\nfn main() {}".into(),
            "SHK-T007",
            "Add has no associated type Out",
        ),
        (
            "struct S[T: Add[Output = T]] { a: T }\nfn main() {}".into(),
            "SHK-P001",
            "supported on functions only",
        ),
        (
            "fn f[T: Add[Output = T, Output = T]](a: T) -> T { a }\nfn main() {}".into(),
            "SHK-P001",
            "duplicate equality for Add.Output",
        ),
        (
            "fn f[T: Add](a: T, b: T) -> T { a + b }\nfn main() {}".into(),
            "SHK-T001",
            "expected T, found T.Output; to make T.Output a known type, write the bound as T: Add[Output = ...]",
        ),
    ] {
        let (found, text) = message(&src);
        assert_eq!(found, code, "{src}: {text}");
        assert!(text.contains(needle), "{src}: {text}");
    }
}

#[test]
fn unsupported_trait_forms_say_what_to_write_instead() {
    let two = "trait A {\n  fn name(self: Self) -> String\n}\ntrait B {\n  fn name(self: Self) -> String\n}\nstruct X {}\nimpl A for X {\n  fn name(self: Self) -> String { \"a\" }\n}\nimpl B for X {\n  fn name(self: Self) -> String { \"b\" }\n}\n";
    let conv = "trait Conv[T] {\n  fn conv(self: Self) -> T\n}\nstruct P { v: Int }\n";
    for (src, code, needle) in [
        // Same-named methods (ADR 0160).
        (
            format!("{two}fn main() effects {{ Console }} {{ println(X {{}}.name()) }}"),
            "SHK-T007",
            "ambiguous method 'name' on X: A and B each declare it; call it as A.name(x) or B.name(x)",
        ),
        (
            format!("{two}fn f[T: A + B](x: T) -> String {{ x.name() }}\nfn main() {{}}"),
            "SHK-T007",
            "ambiguous method 'name' in trait bounds: A and B each declare it; call it as A.name(x) or B.name(x)",
        ),
        // The expected result picks only among instances of one generic
        // trait (ADR 0161), never between unrelated traits.
        (
            "trait A {\n  fn get(self: Self) -> Int\n}\ntrait B {\n  fn get(self: Self) -> String\n}\nstruct X {}\nimpl A for X {\n  fn get(self: Self) -> Int { 1 }\n}\nimpl B for X {\n  fn get(self: Self) -> String { \"b\" }\n}\nfn main() { let n: Int = X {}.get() }".to_string(),
            "SHK-T007",
            "ambiguous method 'get' on X: A and B each declare it; call it as A.get(x) or B.get(x) (ADR 0160)",
        ),
        (
            "trait A {\n  fn get(self: Self) -> Int\n}\ntrait B {\n  fn get(self: Self) -> String\n}\nfn f[T: A + B](x: T) -> Int {\n  let n: Int = x.get()\n  n\n}\nfn main() {}".to_string(),
            "SHK-T007",
            "ambiguous method 'get' in trait bounds: A and B each declare it",
        ),
        (
            format!("{two}fn main() effects {{ Console }} {{ println(A.nme(X {{}})) }}"),
            "SHK-N001",
            "trait A declares no method 'nme'; did you mean 'name'?",
        ),
        (
            format!("{two}struct Y {{}}\nfn main() effects {{ Console }} {{ println(A.name(Y {{}})) }}"),
            "SHK-T007",
            "Y does not implement A, so A.name does not apply to it",
        ),
        (
            format!("{two}fn main() effects {{ Console }} {{ println(A.name()) }}"),
            "SHK-T002",
            "A.name(x) takes the receiver as its first argument",
        ),
        (
            "trait M {\n  fn zero() -> Self\n}\ntrait N {\n  fn zero() -> Self\n}\nstruct X {}\nimpl M for X {\n  fn zero() -> Self { X {} }\n}\nimpl N for X {\n  fn zero() -> Self { X {} }\n}\nfn main() {}".into(),
            "SHK-T007",
            "X cannot implement both M and N because each declares the associated function 'zero'",
        ),
        // Generic traits (ADR 0161).
        (
            format!("{conv}impl Conv[String] for P {{\n  fn conv(self: Self) -> String {{ \"p\" }}\n}}\nimpl Conv[Int] for P {{\n  fn conv(self: Self) -> Int {{ 1 }}\n}}\nfn main() effects {{ Console }} {{ println(P {{ v: 1 }}.conv()) }}"),
            "SHK-T007",
            "call it as Conv[Int].conv(x) or Conv[String].conv(x) or annotate the expected result type",
        ),
        // With an import, linked names gain a module prefix; the message
        // still shows the type argument as written.
        (
            format!("import std.math\n{conv}struct Q {{ v: Int }}\nimpl Conv[Q] for P {{\n  fn conv(self: Self) -> Q {{ Q {{ v: 1 }} }}\n}}\nimpl Conv[Int] for P {{\n  fn conv(self: Self) -> Int {{ 1 }}\n}}\nfn main() effects {{ Console }} {{ println(P {{ v: 1 }}.conv()) }}"),
            "SHK-T007",
            "on P: Conv[Q] and Conv[Int] each declare it; call it as Conv[Q].conv(x) or Conv[Int].conv(x)",
        ),
        (
            format!("{conv}impl Conv for P {{\n  fn conv(self: Self) -> Int {{ 1 }}\n}}\nfn main() {{}}"),
            "SHK-T007",
            "the generic trait Conv takes 1 type argument(s), found 0; write Conv[T] with types for T",
        ),
        (
            format!("{conv}struct W[T] {{ v: T }}\nimpl[T] Conv[T] for W[T] {{\n  fn conv(self: Self) -> T {{ self.v }}\n}}\nfn main() {{}}"),
            "SHK-T007",
            "the type arguments of Conv in an impl must be concrete types",
        ),
        (
            format!("{conv}fn f[T, X: Conv[T]](x: X) -> T {{ x.conv() }}\nfn main() {{}}"),
            "SHK-T007",
            "a bound on the generic trait Conv takes concrete type arguments, not type parameters",
        ),
        (
            format!("{conv}fn f(x: dyn Conv[Int]) -> Int {{ 1 }}\nfn main() {{}}"),
            "SHK-P001",
            "a trait object of a generic trait (dyn Conv[...]) is not supported yet",
        ),
        (
            format!("{conv}struct S[X: Conv] {{ x: X }}\nfn main() {{}}"),
            "SHK-T007",
            "the generic trait Conv can be a bound of a function only",
        ),
        (
            format!("{conv}type Text = String\nimpl Conv[String] for P {{\n  fn conv(self: Self) -> String {{ \"p\" }}\n}}\nfn f[X: Conv[Text]](x: X) -> String {{ x.conv() }}\nfn main() {{}}"),
            "SHK-T007",
            "name the same instance of Conv",
        ),
        (
            format!("{conv}impl Conv[Int] for P {{\n  fn conv(self: Self) -> Int {{ 1 }}\n}}\nfn main() effects {{ Console }} {{ println(Conv[String].conv(P {{ v: 1 }})) }}"),
            "SHK-T007",
            "no type implements Conv[String]",
        ),
        (
            "trait Plain {\n  fn conv(self: Self) -> Int\n}\nfn f[X: Plain[Int]](x: X) -> Int { 1 }\nfn main() {}".into(),
            "SHK-P001",
            "trait Plain has no type parameters",
        ),
        (
            "trait Conv[T: Display] {\n  fn conv(self: Self) -> T\n}\nfn main() {}".into(),
            "SHK-P001",
            "a type parameter of a trait takes no bound",
        ),
        // Type parameters of trait methods and specialized trait impls
        // (ADR 0162).
        (
            "trait T1 {\n  fn ap[U](self: Self, u: U) -> U\n}\nstruct P { v: Int }\nimpl T1 for P {\n  fn ap(self: Self, u: Int) -> Int { u }\n}\nfn main() {}".into(),
            "SHK-T007",
            "method 'ap' must declare the type parameters the trait declares: [U]",
        ),
        (
            "trait T1 {\n  fn ap[U: Display](self: Self, u: U) -> U\n}\nfn main() {}".into(),
            "SHK-P001",
            "a type parameter of the trait method 'ap' takes no bound yet",
        ),
        (
            "struct Box[T] { v: T }\nimpl Display for Box[Int] {\n  fn to_string(self: Self) -> String { \"b\" }\n}\nfn main() {}".into(),
            "SHK-T007",
            "a trait is implemented for every instance of a generic type, not for one such as Box[Int]; write impl[T] Display for Box[T]",
        ),
        // A method's type parameter under the impl's name would be one type.
        (
            "struct Box[T] { v: T }\nimpl[T] Box[T] {\n  fn twice[T](self: Self, x: T) -> (T, T) { (x, x) }\n}\nfn main() {}".into(),
            "SHK-P001",
            "the type parameter T of method 'twice' is already a type parameter of the impl; rename it, as in fn twice[T2](...)",
        ),
        (
            "trait T1 {\n  fn ap[T](self: Self, u: T) -> T\n}\nstruct Box[T] { v: T }\nimpl[T] T1 for Box[T] {\n  fn ap[T](self: Self, u: T) -> T { u }\n}\nfn main() {}".into(),
            "SHK-P001",
            "the type parameter T of method 'ap' is already a type parameter of the impl; rename the impl's, as in impl[T2]",
        ),
    ] {
        let (found, text) = message(&src);
        assert_eq!(found, code, "{src}: {text}");
        assert!(text.contains(needle), "{src}: {text}");
    }
}

/// A bound may name two instances of one generic trait (ADR 0161); each
/// keeps its own type arguments.
#[test]
fn a_bound_names_two_instances_of_a_generic_trait() {
    let conv = "trait Conv[T] { fn conv(self: Self) -> T }\nstruct P { x: Int }\nimpl Conv[String] for P { fn conv(self: Self) -> String { \"s\" } }\nimpl Conv[Int] for P { fn conv(self: Self) -> Int { 1 } }\n";
    let both = format!(
        "{conv}fn both[X: Conv[String] + Conv[Int]](x: X) -> (Int, String) {{\n  let a: Int = x.conv()\n  let b: String = x.conv()\n  (a, b)\n}}\nfn main() effects {{ Console }} {{ println(both(P {{ x: 0 }})) }}"
    );
    let program = load(&both, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "(1, \"s\")\n");
    let ambiguous = format!(
        "{conv}fn g[X: Conv[String] + Conv[Int]](x: X) -> Int {{\n  let v = x.conv()\n  1\n}}\nfn main() {{}}"
    );
    let (code, text) = message(&ambiguous);
    assert_eq!(code, "SHK-T007");
    assert!(
        text.contains("Conv[Int] and Conv[String] each declare it; call it as Conv[Int].conv(x) or Conv[String].conv(x)"),
        "{text}"
    );
}

#[test]
fn explicit_type_arguments_and_deferred_syntax_explain_themselves() {
    let generic = "fn id[T](x: T) -> T { x }\nfn main() effects { Console } { let f = id[String]\n println(f(\"a\")) }";
    let program = load(generic, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "a\n");
    let default = "@derive(Default)\nstruct Pair[T] { a: T, b: T }\nfn main() effects { Console } { println(Pair[U8].default()) }";
    let program = load(default, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "Pair { a: 0, b: 0 }\n");
    // A call of an EnumMap element indexed by a variant is not a method.
    let table = "enum Color { Red, Green }\nstruct T { table: EnumMap[Color, fn(Int) -> Int] }\nfn main() effects { Console } {\n  let t = T { table: EnumMap.from_fn(fn(c: Color) -> fn(Int) -> Int { fn(x: Int) { x + 1 } }) }\n  println(t.table[Red](1))\n}";
    let program = load(table, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "2\n");
    let boxed = "struct Box[T] { v: T }\nimpl[T] Box[T] {\n  fn of(v: T) -> Box[T] { Box { v: v } }\n  fn map[U](self: Self, f: fn(T) -> U) -> Box[U] { Box { v: f(self.v) } }\n  fn get(self: Self) -> T { self.v }\n}\n";
    for (src, code, needle) in [
        (
            format!("{boxed}fn main() {{\n  let g = Box.of(1).get[Int]()\n}}"),
            "SHK-T002",
            "method 'get' has no type parameters of its own",
        ),
        (
            format!("{boxed}fn main() {{\n  let g = Box.of(1).map[String](fn(x: Int) {{ x }})\n}}"),
            "SHK-T001",
            "expected String, found Int",
        ),
        // Standard methods take their own type parameters (ADR 0169).
        (
            "fn main() {\n  let s = [1].iter().map[Int](fn(x: Int) { x.to_string() }).collect()\n}".into(),
            "SHK-T001",
            "expected Int, found String",
        ),
        (
            "fn main() {\n  let s = [1].iter().fold[U8](300, fn(a: U8, x: Int) { a })\n}".into(),
            "SHK-T001",
            "integer literal 300 is out of range for U8",
        ),
        (
            "fn main() {\n  let s = [1].iter().map[Int, String](fn(x: Int) { x })\n}".into(),
            "SHK-T002",
            "method 'map' on Iterator[Int] takes 1 type argument, found 2; write all of them, or none to infer them (U)",
        ),
        (
            "fn main() {\n  let n = [1].len[Int]()\n}".into(),
            "SHK-T002",
            "method 'len' on Array[Int] has no type parameters",
        ),
        (
            "fn main() {\n  let s = [1].iter().map[_](fn(x: Int) { x })\n}".into(),
            "SHK-T002",
            "`_` cannot stand for a type argument of method 'map'",
        ),
        (
            "fn main() {\n  let a = [[1]]\n  let x = a[0, 0]\n}".into(),
            "SHK-T002",
            "an index is a single expression (write `a[i][j]` for an array of arrays)",
        ),
        (
            "fn f(x: Int) -> Int { x }\nfn main() {\n  let g = f[Int, String]\n}".into(),
            "SHK-T002",
            "f has no type parameters; remove the type arguments",
        ),
        (
            "fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }\nfn main() {\n  let p = pair[Int, 1]\n}".into(),
            "SHK-T002",
            "pair takes type arguments in brackets, and this is not a type",
        ),
        (
            "fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }\nfn main() {\n  let p = pair[_, String](1, \"a\")\n}".into(),
            "SHK-T002",
            "`_` cannot stand for a type argument of pair; write every type argument, or none to infer them all",
        ),
        (
            "fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }\nfn main() {\n  let p = pair[Int](1, \"a\")\n}".into(),
            "SHK-T002",
            "pair takes 2 type arguments, found 1",
        ),
        (
            "struct P[A, B] { a: A, b: B }\nimpl[A, B] P[A, B] {\n  fn of(a: A, b: B) -> P[A, B] { P { a: a, b: b } }\n}\nfn main() {\n  let p = P[Int].of(1, 2)\n}".into(),
            "SHK-T002",
            "P takes 2 type arguments, found 1",
        ),
        (
            "struct P[A, B] { a: A, b: B }\nimpl[A, B] P[A, B] {\n  fn of(a: A, b: B) -> P[A, B] { P { a: a, b: b } }\n}\nfn main() {\n  let p = P[U8, String].of(300, \"a\")\n}".into(),
            "SHK-T001",
            "out of range for U8",
        ),
        (
            format!("{boxed}fn main() {{\n  let g = Box.of(1).map[String, Int](fn(x: Int) {{ x.to_string() }})\n}}"),
            "SHK-T002",
            "method 'map' takes 1 type argument of its own, found 2",
        ),
        (
            format!("{boxed}fn main() {{\n  let d = Box[U8].of(300)\n}}"),
            "SHK-T001",
            "out of range for U8",
        ),
        (
            "fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }\nfn main() {\n  let p = pair[Int]\n}".into(),
            "SHK-T002",
            "pair takes 2 type arguments, found 1; write all of them, or none to infer them",
        ),
        (
            "fn main() {\n  let m: Map[U8, String] = Map.new().insert(300, \"a\")\n}".into(),
            "SHK-T001",
            "integer literal 300 is out of range for U8",
        ),
        (
            "pub import geo\nfn main() {}".into(),
            "SHK-P001",
            "`pub import` re-exports selected names only, not a whole module",
        ),
        // Array constants (ADR 0168).
        (
            "const XS: Array[Int] = []\nfn main() {}".into(),
            "SHK-C001",
            "array const 'XS' holds no element; an array const needs at least one",
        ),
        (
            "const XS: Array[Array[Int]] = [[]]\nfn main() {}".into(),
            "SHK-C001",
            "array const 'XS' holds no element",
        ),
        (
            "const XS: Array[U8] = [1, 300]\nfn main() {}".into(),
            "SHK-T001",
            "300 is out of range for U8",
        ),
        (
            "fn f() -> Int { 1 }\nconst XS: Array[Int] = [1, f()]\nfn main() {}".into(),
            "SHK-C001",
            "a call is not a constant expression; a const initializer may only use literals, array literals,",
        ),
        (
            "const XS: Array[Int] = 5\nfn main() {}".into(),
            "SHK-T001",
            "expected Array[Int], found a scalar",
        ),
        (
            "const X: Int = [1]\nfn main() {}".into(),
            "SHK-T001",
            "expected Int, found an array",
        ),
        (
            "const XS: Array[Int] = [1, \"a\"]\nfn main() {}".into(),
            "SHK-T001",
            "expected Int, found String",
        ),
        (
            "const XS: Array[Int] = [1] + [2]\nfn main() {}".into(),
            "SHK-T001",
            "an operator in a const initializer applies to a scalar, not an array",
        ),
        (
            "const XS: Array[(Int, Int)] = [(1, 2)]\nfn main() {}".into(),
            "SHK-T001",
            "a const has type Int, Nat, F64, Bool, Char, String, a fixed-width integer type such as U8, or an Array of them",
        ),
        (
            "const XS: Array[Int] = [1, 2]\nconst N: Int = XS.len()\nfn main() {}".into(),
            "SHK-C001",
            "a call is not a constant expression",
        ),
        (
            "const XS: Array[Int] = [1, 2]\nfn g(xs: Array[Int]) -> Int {\n  match xs {\n    XS => 1\n    _ => 0\n  }\n}\nfn main() {}".into(),
            "SHK-P001",
            "array const 'XS' cannot be a pattern; compare in a guard: `xs if xs == XS`",
        ),
        (
            "const XS: Array[Int] = [1, 2]\nfn main() {\n  XS[0] = 5\n}".into(),
            "SHK-T004",
            "'XS' is a const, which cannot be assigned or updated; copy it into a variable to change the copy: `let mut copy = XS`",
        ),
        (
            "const LIMIT: Int = 1\nfn main() {\n  LIMIT = 5\n}".into(),
            "SHK-T004",
            "'LIMIT' is a const, which cannot be assigned or updated",
        ),
        (
            "fn main() {\n  let x = 1\n  x = 2\n}".into(),
            "SHK-T004",
            "declare it with `let mut x = ...`",
        ),
        (
            "fn main() {\n  let o: Option[Int] = None\n  let z = o + 1\n}".into(),
            "SHK-T001",
            "operator '+' is not defined for Option[Int]; take the value out first",
        ),
    ] {
        let (found, text) = message(&src);
        assert_eq!(found, code, "{src}: {text}");
        assert!(text.contains(needle), "{src}: {text}");
    }
}

#[test]
fn copied_array_constant_elements_keep_their_own_use() {
    // Two array constants used side by side in a generic trait default:
    // the U8 copy reports 300 at the use of B, not past the end of the
    // file (ADR 0168).
    let source = "const A: Array[Int] = [1]\nconst B: Array[Int] = [300]\nstruct P {}\ntrait Two[T] {\n  fn two(self: Self) -> (Array[T], Array[T]) { (A, B) }\n}\nimpl Two[Int] for P {}\nimpl Two[U8] for P {}\nfn main() {}";
    let d = diagnose(source);
    assert_eq!(d.code, "SHK-T001", "{d:?}");
    assert!(
        d.message.contains("300 is out of range for U8"),
        "{}",
        d.message
    );
    assert_eq!(d.span.start, source.find("B) }").unwrap(), "{d:?}");
}

// ADR 0375. The REPL calls the frozen checker with its own module layout.
#[test]
fn repl_checks_c_declarations() {
    let mut repl = shiki_interpreter::Session::default();
    let mut submit = |input: &str| repl.submit(input, false, &mut vec![]);
    for bad in [
        r#"extern "C" fn bad(x: String) -> Int effects { Unsafe }"#,
        r#"extern "C" fn bad(x: Int) -> Array[Int] effects { Unsafe }"#,
    ] {
        assert_eq!(submit(bad).unwrap_err().code, "SHK-T011", "{bad}");
    }
    // A rejected declaration is not kept, and a valid one is accepted.
    assert_eq!(submit("1 + 1").unwrap().as_deref(), Some("2"));
    submit(r#"extern "C" fn good(a: Int, b: Int, c: Array[F64]) -> Int effects { Unsafe }"#)
        .unwrap();
    let bad = r#"extern "C" fn worse(x: String) -> Int effects { Unsafe }"#;
    assert_eq!(submit(bad).unwrap_err().code, "SHK-T011");
    assert_eq!(submit("2 + 2").unwrap().as_deref(), Some("4"));
}
