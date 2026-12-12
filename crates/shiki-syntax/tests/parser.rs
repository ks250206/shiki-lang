use shiki_syntax::*;

#[test]
fn preserves_source() {
    let src = "\u{feff}/// 式\r\nfn main() { /* a /* b */ */ let 変数 = \"//\"; }\r\n";
    let parsed = parse(src).unwrap();
    assert_eq!(parsed.cst.text(src), src);
    assert_eq!(parsed.cst.kind, "Program");
}

#[test]
fn rejects_invalid_syntax() {
    for src in [
        "/*",
        "fn f() { 1 2 }",
        "fn f() { 1 < 2 < 3 }",
        "fn f() { true == 2 < 3 }",
        "fn f(x: Int[]) {}",
        "fn f() { 0x }",
        "fn f() { 1e }",
        "fn f() { 'ab' }",
        "let x = 1",
    ] {
        assert!(parse(src).is_err(), "{src}");
    }
}

#[test]
fn truncated_sources_always_parse_or_diagnose() {
    let source = include_str!("../../../examples/tree.shiki");
    for (end, _) in source.char_indices() {
        let prefix = &source[..end];
        match parse(prefix) {
            Ok(parsed) => assert_eq!(parsed.cst.text(prefix), prefix),
            Err(d) => assert!(prefix.get(d.span.start..d.span.end).is_some()),
        }
    }
}

#[test]
fn precedence_and_pipeline() {
    let p = parse("fn f() { 1 + 2 *\n 3 |> add(4) }").unwrap();
    let ExprKind::Block(_, Some(tail)) = &p.functions[0].body.kind else {
        panic!()
    };
    let ExprKind::Call(n, args) = &tail.kind else {
        panic!()
    };
    assert_eq!(n.text, "add");
    assert_eq!(args.len(), 2);
    let ExprKind::Binary(op, _, right) = &args[0].kind else {
        panic!()
    };
    assert_eq!(op, "+");
    assert!(matches!(&right.kind,ExprKind::Binary(op,_,_) if op=="*"));
}

#[test]
fn bounds_tree_depth_across_parenthesized_chains() {
    let chain = format!(
        "{}1{}",
        "(".repeat(50),
        format!("){}", "+1".repeat(45)).repeat(50)
    );
    let err = parse(&format!("fn main() {{ {chain} }}")).unwrap_err();
    assert_eq!(err.code, "SHK-P001");
    let nested = format!("{}(){}", "if true { ".repeat(120), " }".repeat(120));
    assert!(parse(&format!("fn main() {{ {nested} }}")).is_err());
}

#[test]
fn edition_line_endings_reserved_words_and_unicode() {
    for word in RESERVED {
        assert!(parse(&format!("fn {word}() {{}}")).is_err());
        assert!(parse(&format!("fn {word}_() {{}}")).is_ok());
    }
    for sep in ["\n", "\r\n", "\r"] {
        let input = format!("\u{feff}fn café() -> Int {{{sep}  1 +{sep}  2{sep}}}{sep}");
        let program = parse(&input).unwrap();
        assert_eq!(program.cst.text(&input), input);
        let formatted = format_source(&input).unwrap();
        assert!(!formatted.starts_with('\u{feff}'));
        assert!(!formatted.contains('\r'));
        assert_eq!(format_source(&formatted).unwrap(), formatted);
        assert_eq!(parse(&formatted).unwrap().functions[0].name.text, "café");
    }
}

#[test]
fn edition_numeric_and_unicode_boundaries() {
    for bad in [
        "0b2",
        "0x_1",
        "3__4",
        "1_e2",
        "1e_9",
        "1e400",
        "9223372036854775808",
        "-9223372036854775809",
        r#"'\u{d800}'"#,
        r#""\u{110000}""#,
    ] {
        let d = parse_expression(bad).unwrap_err();
        assert_eq!(d.code, "SHK-L002", "{bad}");
        assert!(bad.get(d.span.start..d.span.end).is_some());
    }
    for good in [
        "0x7fff_ffff_ffff_ffff",
        "-9223372036854775808i64",
        "1.2e-3f64",
        "0o77",
        "0b1010",
        r#"'\u{10ffff}'"#,
    ] {
        parse_expression(good).unwrap();
    }
}
