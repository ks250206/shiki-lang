//! ADR 0099: multiline and raw strings, or-patterns, closure parameter
//! inference, let-else, loop labels and module-level constants.
use shiki_syntax::*;

fn string(source: &str) -> String {
    match parse_expression(source).unwrap().kind {
        ExprKind::Lit(Literal::String(s)) => s.into_string(),
        other => panic!("{source}: {other:?}"),
    }
}

fn body<'a>(program: &'a Program, name: &str) -> &'a Expr {
    &program
        .functions
        .iter()
        .find(|f| f.name.text == name)
        .unwrap()
        .body
}

fn error(source: &str) -> Diagnostic {
    parse(source).expect_err(source)
}

#[test]
fn multiline_strings_strip_common_indentation() {
    // The opening line break and the closing delimiter's line are not text.
    assert_eq!(
        string("\"\"\"\n    one\n      two\n    \"\"\""),
        "one\n  two"
    );
    // The closing delimiter's indentation counts toward the common prefix.
    assert_eq!(string("\"\"\"\n    one\n  \"\"\""), "  one");
    // A closing delimiter after text keeps the last line, without a newline.
    assert_eq!(string("\"\"\"\n  a\n  b\"\"\""), "a\nb");
    // Blank lines become empty and do not limit the indentation.
    assert_eq!(
        string("\"\"\"\n    a\n\n      \n    b\n    \"\"\""),
        "a\n\n\nb"
    );
    // An empty line before the closing delimiter is a trailing newline.
    assert_eq!(string("\"\"\"\n  a\n\n  \"\"\""), "a\n");
    // A single line is kept verbatim; quotes need no escapes.
    assert_eq!(string("\"\"\"say \"hi\" \"\"\""), "say \"hi\" ");
    assert_eq!(string("\"\"\"\"\"\""), "");
    // Escapes are processed after the indentation is removed.
    assert_eq!(
        string("\"\"\"\n  a\\tb\\n\n  \\u{3042}\n  \"\"\""),
        "a\tb\n\nあ"
    );
    // CRLF source lines become LF in the value.
    assert_eq!(string("\"\"\"\r\n  x\r\n  y\r\n  \"\"\""), "x\ny");
    // Tabs and spaces are compared literally.
    assert_eq!(string("\"\"\"\n\tx\n\t\ty\n\t\"\"\""), "x\n\ty");
}

#[test]
fn raw_strings_keep_backslashes_and_quotes() {
    assert_eq!(string(r#"r"C:\temp\n""#), r"C:\temp\n");
    assert_eq!(string(r##"r#"say "hi""#"##), r#"say "hi""#);
    assert_eq!(string(r###"r##"a "# b"##"###), r##"a "# b"##);
    assert_eq!(string(r#"r"""#), "");
    assert_eq!(
        string("r\"\"\"\n  \\d+\n    \"q\"\n  \"\"\""),
        "\\d+\n  \"q\""
    );
    // `r` stays an identifier everywhere else.
    assert!(matches!(
        parse_expression("r + 1").unwrap().kind,
        ExprKind::Binary(..)
    ));
}

#[test]
fn unclosed_or_misplaced_strings_suggest_the_new_forms() {
    for (source, message) in [
        ("fn f() { \"\"\"\nabc }", "unterminated multiline string"),
        (
            "fn f() { r\"abc }",
            "unterminated raw string; close it with \"",
        ),
        (
            "fn f() { r#\"abc\" }",
            "unterminated raw string; close it with \"#",
        ),
        ("fn f() { r\"a\nb\" }", "newline in raw string; use r\"\"\""),
        (
            "fn f() { \"a\nb\" }",
            "newline in literal; use \\n or a multiline",
        ),
    ] {
        let d = error(source);
        assert_eq!(d.code, "SHK-L001", "{source}");
        assert!(d.message.starts_with(message), "{source}: {}", d.message);
    }
}

#[test]
fn labels_are_distinct_from_character_literals() {
    let source = "'outer 'a' '_' 'é' 'x";
    let kinds: Vec<_> = lex(source)
        .unwrap()
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Eof))
        .map(|t| (t.kind, t.text(source)))
        .collect();
    assert_eq!(
        kinds,
        [
            (Kind::Label, "'outer"),
            (Kind::Char, "'a'"),
            (Kind::Char, "'_'"),
            (Kind::Char, "'é'"),
            (Kind::Label, "'x"),
        ]
    );
}

#[test]
fn labeled_loops_and_exits_parse() {
    let p = parse(
        "fn f() -> Int {\n  'rows: for i in 0..<3 {\n    'cols: while true {\n      if i == 1 { continue 'rows }\n      break 'cols\n    }\n  }\n  'search: loop { break 'search 7 }\n}",
    )
    .unwrap();
    let ExprKind::Block(stmts, Some(tail)) = &body(&p, "f").kind else {
        panic!()
    };
    let Statement::Discard(Expr {
        kind: ExprKind::For(_, _, spec, inner),
        ..
    }) = &stmts[0]
    else {
        panic!("{:?}", stmts[0])
    };
    assert_eq!(spec.label.as_ref().unwrap().text, "rows");
    assert!(inner.any(&mut |e| matches!(&e.kind, ExprKind::Continue(Some(l)) if l.text == "rows")));
    assert!(
        inner.any(&mut |e| matches!(&e.kind, ExprKind::Break(Some(l), None) if l.text == "cols"))
    );
    let ExprKind::While(_, spec, body) = &tail.kind else {
        panic!()
    };
    assert_eq!(spec.form, LoopForm::Loop);
    assert_eq!(spec.label.as_ref().unwrap().text, "search");
    assert!(body.any(&mut |e| matches!(&e.kind, ExprKind::Break(Some(_), Some(_)))));
    let d = error("fn f() { 'a: if true {} }");
    assert_eq!(d.code, "SHK-P001");
    assert!(d.message.contains("while, for or loop"), "{}", d.message);
}

#[test]
fn or_patterns_nest_and_bind_their_first_alternative() {
    let p = parse(
        "fn f(x: Option[Int]) -> Int {\n  match x {\n    Some(1 | 2) | None => 0,\n    Some(n) => n,\n  }\n}",
    )
    .unwrap();
    let ExprKind::Block(_, Some(tail)) = &body(&p, "f").kind else {
        panic!()
    };
    let ExprKind::Match(_, arms) = &tail.kind else {
        panic!()
    };
    let PatKind::Or(alternatives) = &arms[0].pattern.kind else {
        panic!("{:?}", arms[0].pattern)
    };
    assert_eq!(alternatives.len(), 2);
    let PatKind::Variant(_, fields) = &alternatives[0].kind else {
        panic!()
    };
    assert!(matches!(&fields[0].kind, PatKind::Or(inner) if inner.len() == 2));
    let both =
        parse("fn f(p: (Int, Int)) -> Int { match p { (a, 0) | (0, a) => a, _ => 0 } }").unwrap();
    let ExprKind::Block(_, Some(tail)) = &body(&both, "f").kind else {
        panic!()
    };
    let ExprKind::Match(_, arms) = &tail.kind else {
        panic!()
    };
    let names: Vec<_> = arms[0]
        .pattern
        .bindings()
        .iter()
        .map(|n| n.text.as_str())
        .collect();
    assert_eq!(names, ["a"]);
}

#[test]
fn closure_parameters_may_omit_their_types() {
    let e = parse_expression("fn(a, b: Int) { a + b }").unwrap();
    let ExprKind::Closure(c) = &e.kind else {
        panic!()
    };
    assert!(c.params[0].1.is_none());
    assert!(c.params[1].1.is_some());
    assert!(c.result.is_none());
}

#[test]
fn let_else_guards_the_rest_of_its_block() {
    let p = parse(
        "fn f(o: Option[Int]) -> Int {\n  let a = 1\n  let Some(v) = o else { return 0 }\n  let w = v + a\n  w\n}",
    )
    .unwrap();
    let ExprKind::Block(stmts, Some(tail)) = &body(&p, "f").kind else {
        panic!()
    };
    // `let a` stays; the rest moves into the matching arm.
    assert_eq!(stmts.len(), 1);
    let ExprKind::Match(_, arms) = &tail.kind else {
        panic!("{tail:?}")
    };
    assert!(matches!(&arms[0].pattern.kind, PatKind::Variant(n, _) if n.text == "Some"));
    assert!(!arms[0].let_else && arms[1].let_else);
    assert!(matches!(arms[1].pattern.kind, PatKind::Wild));
    let ExprKind::Block(rest, Some(_)) = &arms[0].body.kind else {
        panic!()
    };
    assert_eq!(rest.len(), 1);
    // Unit variants, qualified variants, literals and alternatives.
    for source in [
        "fn f(o: Option[Int]) { let None = o else { return } }",
        "fn f(c: C) { let C.Red = c else { return } }",
        "fn f(n: Int) { let 0 | 1 = n else { return } }",
        "fn f(n: Int) { let -1 = n else { return } }",
        "fn f(p: (Int, Int)) { let (0, y) = p else { return }\n  let z = y }",
    ] {
        parse(source).unwrap_or_else(|d| panic!("{source}: {d:?}"));
    }
    for (source, message) in [
        (
            "fn f(o: Option[Int]) { let mut Some(v) = o else { return } }",
            "expected '='",
        ),
        (
            "fn f(o: Option[Int]) { let mut v = o else { return } }",
            "let mut cannot have an else block",
        ),
        (
            "fn f(o: Option[Int]) { let v: Int = o else { return } }",
            "remove the type annotation",
        ),
    ] {
        let d = error(source);
        assert!(d.message.contains(message), "{source}: {}", d.message);
    }
    // An expression ending in `if` keeps its else (`let x = if c {} else {}`).
    let p = parse("fn f(c: Bool) -> Int { let x = if c { 1 } else { 2 }\n x }").unwrap();
    let ExprKind::Block(stmts, _) = &body(&p, "f").kind else {
        panic!()
    };
    assert!(matches!(stmts[0], Statement::Let { .. }));
}

fn loader(
    files: &'static [(&'static str, &'static str)],
) -> impl FnMut(&str, usize) -> std::io::Result<String> {
    move |path, _| {
        files
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, source)| source.to_string())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
}

#[test]
fn constants_are_evaluated_and_substituted_while_parsing() {
    let p = parse(
        "const B: Int = A * 2 + 1\nconst A: Int = 1 << 4\npub const T: String = \"x\" + \"y\"\nconst H: F64 = 1.0 / 4.0\nconst Q: Bool = A > 3 && !(B == 0)\nconst C: Char = 'c'\nconst P: Int = if A > 10 { -A } else { A }\nconst M: Int = Int.MAX - I64.MAX\nconst E: Bool = F64.PI > F64.E\nfn f(n: Int) -> Int {\n  match n {\n    A => B,\n    _ => A,\n  }\n}\nfn g(A: Int) -> Int { A }\n",
    )
    .unwrap();
    let values: Vec<_> = p
        .consts
        .iter()
        .map(|c| match &c.value {
            Constant::Literal(l) => (c.name.text.as_str(), l.clone()),
            Constant::Array(_) => panic!("scalar constants only"),
        })
        .collect();
    assert_eq!(
        values,
        [
            ("B", Literal::Int(33)),
            ("A", Literal::Int(16)),
            ("T", Literal::String("xy".into())),
            ("H", Literal::Float(0.25)),
            ("Q", Literal::Bool(true)),
            ("C", Literal::Char('c')),
            ("P", Literal::Int(-16)),
            ("M", Literal::Int(0)),
            ("E", Literal::Bool(true)),
        ]
    );
    assert!(p.consts[2].name.public);
    let ExprKind::Block(_, Some(tail)) = &body(&p, "f").kind else {
        panic!()
    };
    let ExprKind::Match(_, arms) = &tail.kind else {
        panic!()
    };
    assert!(matches!(
        arms[0].pattern.kind,
        PatKind::Lit(Literal::Int(16))
    ));
    assert!(matches!(arms[0].body.kind, ExprKind::Lit(Literal::Int(33))));
    // A parameter or local with the same name shadows the constant.
    let ExprKind::Block(_, Some(tail)) = &body(&p, "g").kind else {
        panic!()
    };
    assert!(matches!(&tail.kind, ExprKind::Var(n) if n.text == "A"));
    // `[const N: Nat]` stays a type parameter.
    parse("fn h[const N: Nat](xs: Tensor[F64, N]) {}").unwrap();
}

#[test]
fn constant_errors_explain_the_fix() {
    for (source, code, message) in [
        (
            "const X: Int = f()\nfn f() -> Int { 1 }",
            "SHK-C001",
            "a call is not a constant expression",
        ),
        (
            "const X: Int = y",
            "SHK-C001",
            "'y' is not a constant expression",
        ),
        (
            "const A: Int = B\nconst B: Int = A",
            "SHK-C004",
            "cyclic const initializer: A -> B -> A",
        ),
        ("const X: Int = Int.MAX + 1", "SHK-C003", "overflow"),
        ("const X: Int = Int.MIN * -1", "SHK-C003", "overflow"),
        ("const X: Int = 1 / 0", "SHK-C003", "division by zero"),
        (
            "const X: F64 = 1",
            "SHK-T001",
            "expected F64, found Int; write 1.0",
        ),
        (
            "const X: Int = 1 + true",
            "SHK-T001",
            "operands of one type",
        ),
        // Arrays of these types are constants too (ADR 0168); other
        // types are not.
        (
            "const X: Map[Int, Int] = 1",
            "SHK-T001",
            "Int, Nat, F64, Bool, Char, String, a fixed-width integer type such as U8, or an Array of them",
        ),
        (
            "const X: Array[Int] = 1",
            "SHK-T001",
            "expected Array[Int], found a scalar",
        ),
        (
            "const X: Int = 1\nconst X: Int = 2",
            "SHK-N002",
            "duplicate const",
        ),
        (
            "const X: Int = 1\nfn X() {}",
            "SHK-N002",
            "conflicts with a function",
        ),
        (
            "const Red: Int = 1\nenum C { Red, Blue }",
            "SHK-N002",
            "conflicts with an enum variant",
        ),
        (
            "const None: Int = 1",
            "SHK-N002",
            "conflicts with a prelude constructor",
        ),
        ("const lower: Int = 1", "SHK-P001", "uppercase"),
        (
            "const H: F64 = 0.5\nfn f(x: F64) { match x { H => {}, _ => {} } }",
            "SHK-P001",
            "float patterns",
        ),
    ] {
        let d = error(source);
        assert_eq!(d.code, code, "{source}: {d:?}");
        assert!(d.message.contains(message), "{source}: {}", d.message);
    }
}

#[test]
fn imported_constants_resolve_through_the_loader() {
    let files: &'static [(&str, &str)] = &[(
        "lib",
        "module lib\npub const LIMIT: Int = 4 * STEP\nconst STEP: Int = 2\n",
    )];
    let p = load(
        "import lib\nconst TWICE: Int = lib.LIMIT * 2\nfn f(n: Int) -> Int { match n { lib.LIMIT => TWICE, _ => lib.LIMIT } }",
        loader(files),
    )
    .unwrap();
    assert_eq!(p.consts[0].value, Constant::Literal(Literal::Int(16)));
    let f = p
        .functions
        .iter()
        .find(|f| f.name.text.ends_with("f"))
        .unwrap();
    assert!(
        !f.body
            .any(&mut |e| matches!(&e.kind, ExprKind::Var(n) if n.text != "n"))
    );
    let d = load("import lib\nfn f() -> Int { lib.STEP }", loader(files)).unwrap_err();
    assert_eq!(d.code, "SHK-N004");
    assert!(d.message.contains("pub const"), "{}", d.message);
    // Without the loader only metadata clients can read such a module.
    let source = "import lib\nconst TWICE: Int = lib.LIMIT * 2\n";
    assert_eq!(parse(source).unwrap_err().code, "SHK-I002");
    let info = module_info(source).unwrap();
    assert!(info.values.iter().any(|n| n.text == "TWICE"));
    assert_eq!(format_source(source).unwrap(), source);
}

#[test]
fn formatter_keeps_new_syntax_stable() {
    let src = "pub   const   MAX :Int=2+3\nfn f(o:Option[Int])->Int{\nlet Some(v)=o else{return 0}\nlet s=\"\"\"\n   keep   this\n     exactly\n   \"\"\"\n'outer:for i in 0..<3{for j in 0..<3{if j==1{continue 'outer}}}\nlet g=fn(x){x+MAX}\nmatch v{1|2=>g(r#\"a\"b\"#.len()),_=>v}}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "pub const MAX: Int = 2 + 3\nfn f(o: Option[Int]) -> Int {\n  let Some(v) = o else {\n    return 0\n  }\n  let s = \"\"\"\n   keep   this\n     exactly\n   \"\"\"\n  'outer: for i in 0..<3 {\n    for j in 0..<3 { if j == 1 { continue 'outer } }\n  }\n  let g = fn(x) { x + MAX }\n  match v { 1 | 2 => g(r#\"a\"b\"#.len()), _ => v }\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}

#[test]
fn new_syntax_recovers_and_preserves_every_byte() {
    let source = "const N: Int = 3\nfn f(o: Option[Int]) -> Int {\n  let Some(v) = o else { return N }\n  'a: for i in 0..<v { if i == 2 { break 'a } }\n  let s = r#\"x\"#\n  let t = \"\"\"\n    y\n    \"\"\"\n  match v { 1 | 2 => 0, _ => [1].iter().map(fn(x) { x }).count() }\n}\n";
    parse(source).unwrap();
    for (end, _) in source.char_indices() {
        let prefix = &source[..end];
        let (tree, _) = parse_recovering(prefix, 0);
        assert_eq!(tree.text(prefix), prefix);
        if let Err(d) = parse(prefix) {
            assert!(prefix.get(d.span.start..d.span.end).is_some());
        }
    }
}

// Review follow-ups to ADR 0099.

#[test]
fn single_line_triple_quoted_strings_keep_their_spaces() {
    assert_eq!(string("\"\"\"  hello\"\"\""), "  hello");
    assert_eq!(string("\"\"\"   \"\"\""), "   ");
    assert_eq!(string("r\"\"\" a\\b \"\"\""), " a\\b ");
}

#[test]
fn formatter_spaces_operands_after_a_break_label() {
    for (body, expected) in [
        ("break 'outer (1, 2)", "break 'outer (1, 2)"),
        ("break 'outer -1", "break 'outer -1"),
        ("break 'outer !flag", "break 'outer !flag"),
        ("break 'outer [1][0]", "break 'outer [1][0]"),
    ] {
        let src = format!("fn f(flag: Bool) {{\n  'outer: loop {{\n    {body}\n  }}\n}}\n");
        let formatted = format_source(&src).unwrap();
        assert!(
            formatted.contains(&format!("    {expected}\n")),
            "{body}: {formatted}"
        );
        assert_eq!(format_source(&formatted).unwrap(), formatted);
    }
}

#[test]
fn metadata_parses_skip_const_evaluation_and_strings_are_bounded() {
    // Formatting and completion only read names, even of invalid constants.
    let invalid = "const X: Int = 1 / 0\nconst Y: Int = Y\nconst Red: Int = 1\nenum C { Red }\n";
    assert!(parse(invalid).is_err());
    let info = module_info(invalid).unwrap();
    assert!(info.values.iter().any(|n| n.text == "X"));
    assert_eq!(format_source(invalid).unwrap(), invalid);
    // Repeated doubling stops at 1 MiB instead of exhausting memory.
    let mut source = format!("const S0: String = \"{}\"\n", "x".repeat(1024));
    for i in 1..=64 {
        source.push_str(&format!("const S{i}: String = S{0} + S{0}\n", i - 1));
    }
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("1 MiB"), "{}", d.message);
    assert!(module_info(&source).is_ok());
    // So does an array constant that doubles by naming the previous one:
    // each name is a copy of its elements (ADR 0168).
    let mut source = String::from("const A0: Array[Int] = [1]\n");
    for i in 1..=24 {
        let ty = format!("{}Int{}", "Array[".repeat(i + 1), "]".repeat(i + 1));
        source.push_str(&format!("const A{i}: {ty} = [A{0}, A{0}]\n", i - 1));
    }
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("65536 elements"), "{}", d.message);
    // A long String copied into a chain of arrays stays under the element
    // limit, so its text is bounded too: each use is a copy.
    let mut source = format!(
        "const S: String = \"{}\"\nconst A0: Array[String] = [S, S]\n",
        "x".repeat(60 * 1024)
    );
    for i in 1..=13 {
        let ty = format!("{}String{}", "Array[".repeat(i + 1), "]".repeat(i + 1));
        source.push_str(&format!("const A{i}: {ty} = [A{0}, A{0}]\n", i - 1));
    }
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("16 MiB of text"), "{}", d.message);
}

#[test]
fn uppercase_locals_do_not_hide_constants_in_patterns() {
    let p = parse(
        "const LIMIT: Int = 3\nfn f(n: Int) -> Int {\n  let LIMIT = 0\n  match n { LIMIT => 1, _ => LIMIT }\n}\n",
    )
    .unwrap();
    let ExprKind::Block(_, Some(tail)) = &body(&p, "f").kind else {
        panic!()
    };
    let ExprKind::Match(_, arms) = &tail.kind else {
        panic!()
    };
    // The pattern is the constant; the expression is the local.
    assert!(matches!(
        arms[0].pattern.kind,
        PatKind::Lit(Literal::Int(3))
    ));
    assert!(matches!(&arms[1].body.kind, ExprKind::Var(n) if n.text == "LIMIT"));
}

/// ADR 0118: struct, range, slice and `@` patterns, grouping and `mut`.
#[test]
fn extended_patterns_parse_into_their_forms() {
    let p = parse(
        "const LOW: Int = 1\nfn f(v: Option[Array[Int]]) -> Int {\n  match v {\n    Some([a, ..rest, z]) => a,\n    Some(xs @ [_]) => 0,\n    Some([.., 9]) | Some([]) => 1,\n    _ => 2,\n  }\n}\nfn g(n: Int) -> Int { match n { LOW..=9 => 1, -3..<0 => 2, x @ (10 | 11) => x, _ => 0 } }\nstruct P { x: Int, y: Int }\nfn h(p: P) -> Int { let P { x, y: mut b } = p\n b += 1\n match p { P { x: 0, .. } => b, P { mut y, .. } => { y += x\n y } } }\n",
    )
    .unwrap();
    let arms = |name: &str| {
        let mut e = body(&p, name);
        while let ExprKind::Block(_, Some(tail)) = &e.kind {
            e = tail;
        }
        let ExprKind::Match(_, arms) = &e.kind else {
            panic!("{e:?}")
        };
        arms.clone()
    };
    let f = arms("f");
    let PatKind::Variant(_, inner) = &f[0].pattern.kind else {
        panic!()
    };
    assert!(
        matches!(&inner[0].kind, PatKind::Slice(pre, Some(rest), post)
        if pre.len() == 1 && post.len() == 1 && matches!(&rest.kind, PatKind::Bind(n) if n.text == "rest"))
    );
    assert_eq!(
        f[1].pattern
            .bindings()
            .iter()
            .map(|n| n.text.as_str())
            .collect::<Vec<_>>(),
        ["xs"]
    );
    let g = arms("g");
    // A constant bound is replaced by its value like any constant pattern.
    assert!(matches!(
        g[0].pattern.kind.range(),
        Some((Literal::Int(1), Literal::Int(9), true))
    ));
    assert!(matches!(
        g[1].pattern.kind.range(),
        Some((Literal::Int(-3), Literal::Int(0), false))
    ));
    // `(p)` groups without making a one-element tuple.
    assert!(
        matches!(&g[2].pattern.kind, PatKind::At(_, inner) if matches!(inner.kind, PatKind::Or(_)))
    );
    // `mut y` binds the pattern name, then rebinds a mutable copy in the arm.
    let h = arms("h");
    assert!(
        matches!(&h[1].pattern.kind, PatKind::Struct(n, fields, true) if n.text == "P" && fields.len() == 1)
    );
    assert!(matches!(&h[1].body.kind, ExprKind::Block(lets, _)
        if matches!(&lets[0], Statement::Let { mutable: true, name, .. } if name.text == "y")));
    let ExprKind::Block(statements, _) = &body(&p, "h").kind else {
        panic!()
    };
    assert!(
        matches!(&statements[0], Statement::Bind(pattern, None, _) if matches!(pattern.kind, PatKind::Struct(_, _, false)))
    );
    assert!(
        matches!(&statements[1], Statement::Let { mutable: true, name, .. } if name.text == "b")
    );
    for (source, fragment) in [
        (
            "fn f(x: Array[Int]) { match x { [.., ..] => 1, _ => 0 } }",
            "at most one '..'",
        ),
        (
            "fn f(x: Int) { match x { 1..=y => 1, _ => 0 } }",
            "end of a range pattern",
        ),
        (
            "fn f(x: Int) { match x { 1.5..=2.5 => 1, _ => 0 } }",
            "float patterns",
        ),
        (
            "fn f(x: Option[Int]) { match x { Some(mut y @ 1) => 1, _ => 0 } }",
            "without mut",
        ),
    ] {
        let d = error(source);
        assert!(d.message.contains(fragment), "{source}: {}", d.message);
    }
    // Formatting keeps the new forms and spaces a binding's `@`.
    let source = "fn f(v: Option[Int]) -> Int {\n  match v { Some(n @ 1..=5) => n, Some([first, ..rest]) => first, x @ _ => 0 }\n}\n";
    assert_eq!(format_source(source).unwrap(), source);
    assert_eq!(
        format_source("fn f(v: Int) -> Int { match v { n@1..=2 => n, _ => 0 } }\n").unwrap(),
        "fn f(v: Int) -> Int { match v { n @ 1..=2 => n, _ => 0 } }\n"
    );
}

/// ADR 0118: a parameter pattern is a hidden parameter destructured first.
#[test]
fn parameter_patterns_destructure_hidden_parameters() {
    let p = parse("fn f((a, b): (Int, Int), mut n: Int) -> Int { a + b + n }\nfn g() { let h = fn((x, _)) { x } }\n").unwrap();
    let f = p.functions.iter().find(|f| f.name.text == "f").unwrap();
    let names: Vec<_> = f.params.iter().map(|(n, _)| n.text.as_str()).collect();
    assert_eq!(names, ["param$0", "param$1"]);
    let ExprKind::Block(statements, Some(_)) = &f.body.kind else {
        panic!()
    };
    assert!(matches!(&statements[0], Statement::Bind(p, None, v)
        if matches!(p.kind, PatKind::Variant(..)) && matches!(&v.kind, ExprKind::Var(n) if n.text == "param$0")));
    assert!(
        matches!(&statements[1], Statement::Bind(p, None, _) if matches!(p.kind, PatKind::Bind(_)))
    );
    assert!(
        matches!(&statements[2], Statement::Let { mutable: true, name, .. } if name.text == "n")
    );
    // Declarations without a body keep plain parameter names.
    let d = error("trait T { fn f((a, b): (Int, Int)) -> Int }");
    assert_eq!(d.code, "SHK-P001");
    let source = "fn f((a, b): (Int, Int)) -> Int { a + b }\n";
    assert_eq!(format_source(source).unwrap(), source);
}

#[test]
fn associated_functions_become_module_functions() {
    let p = parse(
        "fn main() { let c = C.new(1)\nlet f = C.new\nlet d = c.get() }\nstruct C { n: Int }\nimpl C {\n  fn new(n: Int) -> Self { Self.make(n) }\n  fn make(n: Int) -> C { C { n: n } }\n  fn get(self: Self) -> Int { self.n }\n}\n",
    )
    .unwrap();
    let names: Vec<_> = p.functions.iter().map(|f| f.name.text.as_str()).collect();
    assert!(names.contains(&"C@new") && names.contains(&"C@make"));
    assert_eq!(p.impls[0].methods.len(), 1);
    let main = p.functions.iter().find(|f| f.name.text == "main").unwrap();
    let ExprKind::Block(statements, _) = &main.body.kind else {
        panic!()
    };
    assert!(matches!(&statements[0], Statement::Let { value, .. }
        if matches!(&value.kind, ExprKind::Call(c, _) if c.text == "C@new")));
    assert!(matches!(&statements[1], Statement::Let { value, .. }
        if matches!(&value.kind, ExprKind::Var(n) if n.text == "C@new")));
    assert!(matches!(&statements[2], Statement::Let { value, .. }
        if matches!(&value.kind, ExprKind::Method(..))));
    let new = p.functions.iter().find(|f| f.name.text == "C@new").unwrap();
    assert!(matches!(&new.body.kind, ExprKind::Block(_, Some(e))
        if matches!(&e.kind, ExprKind::Call(c, _) if c.text == "C@make")));
}

#[test]
fn struct_like_variants_carry_a_hidden_payload_struct() {
    let p = parse(
        "pub enum E[T] { A, B { x: T, y: Int } }\nfn f(e: E[Int]) -> Int { match e { E.B { x, .. } => x, B { y, x: _ } => y, _ => 0 } }\nfn g() -> E[Int] { B { x: 1, y: 2 } }\n",
    )
    .unwrap();
    let payload = p.structs.iter().find(|s| s.name.text == "E@B").unwrap();
    assert!(payload.name.public && payload.fields.iter().all(|(n, _)| n.public));
    assert_eq!(payload.generics.len(), 1);
    assert!(
        matches!(&p.enums[0].variants[1].1[..], [Type::Named(n, args)] if n.text == "E@B" && args.len() == 1)
    );
    let f = p.functions.iter().find(|f| f.name.text == "f").unwrap();
    let ExprKind::Block(_, Some(m)) = &f.body.kind else {
        panic!()
    };
    let ExprKind::Match(_, arms) = &m.kind else {
        panic!()
    };
    for arm in &arms[..2] {
        assert!(matches!(&arm.pattern.kind, PatKind::Variant(v, inner)
            if v.text == "E.B" && matches!(&inner[..], [Pattern { kind: PatKind::Struct(s, _, _), .. }] if s.text == "E@B")));
    }
    let g = p.functions.iter().find(|f| f.name.text == "g").unwrap();
    assert!(matches!(&g.body.kind, ExprKind::Block(_, Some(e))
        if matches!(&e.kind, ExprKind::Call(c, args) if c.text == "E.B" && args.len() == 1)));
}

#[test]
fn nested_functions_are_lifted_with_block_scope() {
    let source = "fn main() {\n  let a = twice(1)\n  fn twice(x: Int) -> Int { inc(inc(x)) }\n  fn inc(x: Int) -> Int { x + 1 }\n  {\n    fn inc(x: Int) -> Int { x }\n    let b = inc(a)\n  }\n  let inc = 3\n  let c = inc\n}\n";
    let p = parse(source).unwrap();
    let mut names: Vec<_> = p.functions.iter().map(|f| f.name.text.as_str()).collect();
    names.sort();
    assert_eq!(names, ["main", "main$inc", "main$inc$2", "main$twice"]);
    let twice = p
        .functions
        .iter()
        .find(|f| f.name.text == "main$twice")
        .unwrap();
    assert!(matches!(&twice.body.kind, ExprKind::Block(_, Some(e))
        if matches!(&e.kind, ExprKind::Call(c, args) if c.text == "main$inc"
            && matches!(&args[0].kind, ExprKind::Call(c, _) if c.text == "main$inc"))));
    let main = body(&p, "main");
    let ExprKind::Block(statements, _) = &main.kind else {
        panic!()
    };
    assert!(matches!(&statements[0], Statement::Let { value, .. }
        if matches!(&value.kind, ExprKind::Call(c, _) if c.text == "main$twice")));
    // A later local shadows the function.
    assert!(
        matches!(statements.last(), Some(Statement::Let { value, .. })
        if matches!(&value.kind, ExprKind::Var(n) if n.text == "inc"))
    );
    let (_, errors) = parse_recovering(source, 0);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(format_source(source).unwrap(), source);
}

#[test]
fn copied_trait_defaults_copy_each_array_constant_range_once() {
    // Each instance after the first copies the default body and its array
    // constant's element range (ADR 0161, ADR 0168): one range per copy.
    let mut source = String::from(
        "const ONES: Array[Int] = [1, 2]\nstruct P {}\ntrait Fill[T] {\n  fn ones(self: Self) -> Array[T] { ONES }\n}\n",
    );
    let widths = ["U8", "U16", "U32", "U64", "I8", "I16", "I32", "I64"];
    for t in widths {
        source.push_str(&format!("impl Fill[{t}] for P {{}}\n"));
    }
    let p = parse(&source).unwrap();
    assert_eq!(p.synthetic.len(), widths.len(), "{:?}", p.synthetic);
}

#[test]
fn uses_of_large_constants_are_bounded() {
    // Each use of a constant is a copy (ADR 0168): naming a large array
    // constant many times fails before the copies exhaust memory.
    let mut source = format!(
        "const S: String = \"{}\"\nconst A0: Array[String] = [S, S]\n",
        "x".repeat(60 * 1024)
    );
    for i in 1..=6 {
        let ty = format!("{}String{}", "Array[".repeat(i + 1), "]".repeat(i + 1));
        source.push_str(&format!("const A{i}: {ty} = [A{0}, A{0}]\n", i - 1));
    }
    source.push_str("fn main() {\n");
    for _ in 0..256 {
        source.push_str("  let _ = A6\n");
    }
    source.push_str("}\n");
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("64 MiB of text"), "{}", d.message);
    // So does a String constant named many times.
    let mut source = format!(
        "const S: String = \"{}\"\nfn main() {{\n",
        "x".repeat(1 << 20)
    );
    for _ in 0..100 {
        source.push_str("  let _ = S\n");
    }
    source.push_str("}\n");
    let d = parse(&source).unwrap_err();
    assert!(d.message.contains("64 MiB of text"), "{}", d.message);
    // And an array constant named many times.
    let mut source = format!(
        "const A: Array[Int] = [{}]\nfn main() {{\n",
        vec!["1"; 60_000].join(", ")
    );
    for _ in 0..10 {
        source.push_str("  let _ = A\n");
    }
    source.push_str("}\n");
    let d = parse(&source).unwrap_err();
    assert!(d.message.contains("524288 elements"), "{}", d.message);
}

#[test]
fn instances_of_generic_traits_copy_bounded_defaults() {
    // Every instance copies the template's default bodies (ADR 0161): many
    // small impls of a template with a large default fail before the
    // copies exhaust memory.
    let mut source = format!(
        "const S: String = \"{}\"\nconst A0: Array[String] = [S, S]\n",
        "x".repeat(60 * 1024)
    );
    for i in 1..=6 {
        let ty = format!("{}String{}", "Array[".repeat(i + 1), "]".repeat(i + 1));
        source.push_str(&format!("const A{i}: {ty} = [A{0}, A{0}]\n", i - 1));
    }
    let ty = format!("{}String{}", "Array[".repeat(7), "]".repeat(7));
    source.push_str(&format!(
        "struct P {{}}\ntrait Bomb[T] {{\n  fn big(self: Self) -> {ty} {{ A6 }}\n}}\n"
    ));
    for i in 0..250 {
        source.push_str(&format!("struct X{i} {{}}\nimpl Bomb[X{i}] for P {{}}\n"));
    }
    source.push_str("fn main() {}\n");
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(
        d.message.contains("instances of generic traits"),
        "{}",
        d.message
    );
}

#[test]
fn the_modules_of_a_package_share_the_budgets_of_constants() {
    // Each module alone stays under the limits; together they pass them, so
    // splitting a program into modules does not multiply them (ADR 0168).
    let big = "x".repeat(1 << 20);
    let declares = format!(
        "pub const S: String = \"{big}\"\npub const A: Array[String] = [S, S, S, S, S, S, S, S]\n"
    );
    let mut uses = format!("pub const S: String = \"{big}\"\npub fn f() {{\n");
    for _ in 0..40 {
        uses.push_str("  let _ = S\n");
    }
    uses.push_str("}\n");
    for (module, code) in [(&declares, "16 MiB of text"), (&uses, "64 MiB of text")] {
        assert!(parse(module).is_ok());
        let loaded = load_package(
            "import m1\nimport m2\nfn main() {}\n",
            |_, path| (0, path.into()),
            |_, _, _| Ok(module.clone()),
        );
        let d = loaded.unwrap_err();
        assert_eq!(d.code, "SHK-C002", "{d:?}");
        assert!(d.message.contains(code), "{}", d.message);
        // The budgets of one load do not carry over to the next.
        assert!(parse(module).is_ok());
    }
}

#[test]
fn copies_of_patterns_reexports_and_elements_are_bounded() {
    // A String pattern of a default body is copied into every instance.
    let mut source = format!(
        "struct P {{}}\ntrait Bomb[T] {{\n  fn big(self: Self, s: String) -> Int {{\n    match s {{\n      \"{}\" => 1\n      _ => 0\n    }}\n  }}\n}}\n",
        "x".repeat(1 << 20)
    );
    let one = format!("{source}fn main() {{}}\n");
    for i in 0..70 {
        source.push_str(&format!("struct X{i} {{}}\nimpl Bomb[X{i}] for P {{}}\n"));
    }
    source.push_str("fn main() {}\n");
    assert!(parse(&one).is_ok());
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(
        d.message.contains("instances of generic traits"),
        "{}",
        d.message
    );
    // `pub import base.{A}` copies A into each re-exporting module.
    let base = format!(
        "pub const S: String = \"{}\"\npub const A: Array[String] = [S, S, S, S, S, S, S, S]\n",
        "x".repeat(1 << 20)
    );
    let d = load_package(
        "import w1\nimport w2\nfn main() {}\n",
        |_, path| (0, path.into()),
        |_, name, _| {
            Ok(if name == "base" {
                base.clone()
            } else {
                "pub import base.{A}\n".into()
            })
        },
    )
    .unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("16 MiB of text"), "{}", d.message);
    // The elements of array constants count across the modules.
    let module = format!(
        "pub const A: Array[Int] = [{}]\n",
        vec!["1"; 40_000].join(", ")
    );
    assert!(parse(&module).is_ok());
    let d = load_package(
        "import m1\nimport m2\nfn main() {}\n",
        |_, path| (0, path.into()),
        |_, _, _| Ok(module.clone()),
    )
    .unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(d.message.contains("65536 elements"), "{}", d.message);
}

#[test]
fn copies_of_large_defaults_take_linear_time() {
    // Each copy of a default body finds the spans inside it by binary
    // search: a default with many uses of an array constant, copied into a
    // second instance, does not compare every span with every use.
    let mut source = String::from(
        "const A: Array[Int] = [1]\nstruct P {}\ntrait Many[T] {\n  fn f(self: Self) -> Int {\n",
    );
    for _ in 0..100_000 {
        source.push_str("    let _ = A\n");
    }
    source.push_str("    0\n  }\n}\nstruct X {}\nstruct Y {}\nimpl Many[X] for P {}\nimpl Many[Y] for P {}\nfn main() {}\n");
    let start = std::time::Instant::now();
    parse(&source).unwrap();
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(60), "{elapsed:?}");
}

#[test]
fn type_arguments_substituted_into_defaults_are_bounded() {
    // Every use of a type parameter in a default copies its argument: a
    // large argument used many times stops at the budget of copies.
    let mut source = String::from(
        "struct Q[A, B, C, D, E, F, G, H] { a: A, b: B, c: C, d: D, e: E, f: F, g: G, h: H }\nstruct P {}\ntrait Wide[T] {\n  fn f(self: Self) -> Int {\n",
    );
    for _ in 0..5_000 {
        source.push_str("    let _: Option[T] = None\n");
    }
    source.push_str("    0\n  }\n}\n");
    // An argument of 585 nodes, three levels deep.
    let wide = |inner: &str| format!("Q[{}]", [inner; 8].join(", "));
    let deep = wide(&wide(&wide("Int")));
    let small = format!("{source}impl Wide[Int] for P {{}}\nfn main() {{}}\n");
    assert!(parse(&small).is_ok());
    source.push_str(&format!("impl Wide[{deep}] for P {{}}\nfn main() {{}}\n"));
    let d = parse(&source).unwrap_err();
    assert_eq!(d.code, "SHK-C002", "{d:?}");
    assert!(
        d.message.contains("instances of generic traits"),
        "{}",
        d.message
    );
}
