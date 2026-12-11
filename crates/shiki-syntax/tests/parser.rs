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
