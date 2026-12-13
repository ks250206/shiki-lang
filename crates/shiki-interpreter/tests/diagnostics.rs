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
