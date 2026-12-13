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

#[test]
fn recovery_preserves_bytes_and_resynchronizes_at_statements_and_declarations() {
    let src = "\u{feff}// 測定\r\nfn broken() { let = 1; let x = ; let y = 7 }\r\n\
               fn bad(x: ) { }\r\nfn ok() { let a = 1 }\r\nfn last() { let z = $ }";
    let (tree, errors) = parse_recovering(src, 42);
    assert_eq!(tree.text(src), src);
    assert_eq!(errors.len(), 4, "{errors:?}");
    let spans: Vec<_> = errors
        .iter()
        .map(|d| {
            assert_eq!(d.span.file, 42);
            (d.code, &src[d.span.start..d.span.end])
        })
        .collect();
    assert_eq!(
        spans,
        [
            ("SHK-P001", "="),
            ("SHK-P001", ";"),
            ("SHK-P001", ")"),
            ("SHK-L001", "$")
        ]
    );
    let functions = tree
        .children
        .iter()
        .filter_map(|child| match child {
            Element::Node(n) if n.kind == "Function" => Some(n.text(src)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 3);
    assert!(functions[1].starts_with("fn ok"));
    assert!(parse(src).is_err());
    assert!(format_source(src).is_err());
}

#[test]
fn recovery_consumes_truncated_and_malformed_input_without_panicking() {
    let src = "module .\r\nimport .\nfn a() { let s = \"あ\n let y = ; }\n\
               fn f() { foo(\n let z = ;\nfn g() { let t = ; }\n/* 終";
    for end in src.char_indices().map(|(i, _)| i).chain([src.len()]) {
        let prefix = &src[..end];
        let (tree, errors) = parse_recovering(prefix, 3);
        assert_eq!(tree.text(prefix), prefix);
        assert_eq!(
            errors.is_empty(),
            parse(prefix).is_ok(),
            "{prefix:?}: {errors:?}"
        );
        assert!(
            errors
                .iter()
                .all(|e| e.span.file == 3 && prefix.get(e.span.start..e.span.end).is_some())
        );
        assert!(errors.windows(2).all(|pair| pair[0].span < pair[1].span));
    }
    let (_, errors) = parse_recovering(src, 3);
    assert!(errors.len() >= 7, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| e.span.start == src.rfind(';').unwrap())
    );
}

#[test]
fn recovered_cst_keeps_successful_files_unchanged_and_bounds_depth() {
    let good = include_str!("../../../examples/tree.shiki");
    let (tree, errors) = parse_recovering(good, 0);
    assert!(errors.is_empty());
    assert_eq!(tree.text(good), good);
    let src = format!(
        "fn too_big() {{ 1{} }}\nfn f() {{ let b = ; }}",
        "+1".repeat(1000)
    );
    let (tree, errors) = parse_recovering(&src, 0);
    assert_eq!(tree.text(&src), src);
    assert_eq!(errors.len(), 2, "{errors:?}");
}

#[test]
fn conditional_patterns_loop_and_power_preserve_source_and_precedence() {
    let src = include_str!("../../../tests/conformance/branching.shiki");
    assert_eq!(parse(src).unwrap().cst.text(src), src);
    let (tree, diagnostics) = parse_recovering(src, 7);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(tree.text(src), src);
    let formatted = format_source(src).unwrap();
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    let power = parse_expression("5 * -2 ** 3 ** 2 + 1").unwrap();
    let ExprKind::Binary(plus, product, _) = power.kind else {
        panic!()
    };
    let ExprKind::Binary(times, _, lhs) = product.kind else {
        panic!()
    };
    let ExprKind::Binary(pow, base, rhs) = lhs.kind else {
        panic!()
    };
    assert_eq!(
        (plus.as_str(), times.as_str(), pow.as_str()),
        ("+", "*", "**")
    );
    assert!(matches!(base.kind, ExprKind::Lit(Literal::Int(-2))));
    assert!(matches!(rhs.kind, ExprKind::Binary(op,_,_) if op == "**"));
    let compact = "fn f(){loop{break(2.0**-3.0)}}";
    let formatted = format_source(compact).unwrap();
    assert!(formatted.contains("break (2.0 ** -3.0)"), "{formatted}");
    for src in [
        "if let Some(x) y {}",
        "while let = x {}",
        "loop 42",
        "2 **",
        "a *** b",
    ] {
        assert!(parse_expression(src).is_err(), "{src}");
    }
}

#[test]
fn command_attributes_keep_adjacent_doc_comments_and_tokens() {
    let src =
        "\u{feff}/// 測定\r\n/// コマンド\r\n@command(name = \"measure\")\r\npub struct Options {
  /// 入力
  @arg(positional)
  pub file: String, /// unrelated
  @arg(short = \"v\", count) pub verbose: Int,
}";
    let parsed = parse(src).unwrap();
    assert_eq!(parsed.cst.text(src), src);
    let cli = &parsed.structs[0].cli;
    assert_eq!(cli.name.as_deref(), Some("measure"));
    assert_eq!(cli.about, "測定 コマンド");
    assert!(cli.args["file"].positional);
    assert_eq!(cli.args["file"].help, "入力");
    assert_eq!(cli.args["verbose"].help, "");
    assert!(cli.args["verbose"].count);
    for invalid in [
        "@command(name = \"tool\") fn main() {}",
        "struct Args { @arg(unknown) field: Bool }",
        "struct Args { @arg(short = 1) field: Bool }",
        "struct Args { @arg(count, count) verbose: Int }",
    ] {
        assert_eq!(parse(invalid).unwrap_err().code, "SHK-P001");
    }
}

#[test]
fn cli_intrinsic_follows_the_bundled_module_across_package_boundaries() {
    let source = "import std.cli as cli\nasync fn main() effects { Async, Console } { let _ = await cli.parse() }";
    load_package(
        source,
        |_, path| (3, path.into()),
        |_, name, _| Ok(standard_module(name).unwrap().into()),
    )
    .unwrap();
    let shadowed = load(source, |_, _| Ok("module std.cli".into())).unwrap_err();
    assert_eq!(shadowed.code, "SHK-N001");
}

#[test]
fn ghost_functions_parse_format_and_keep_ghost_reserved() {
    // ADR 0074: `ghost` was already reserved in Edition 2026.
    let src = "pub ghost fn sum_to(n:Int)->Int\nrequires n>=0\ndecreases n\n{if n==0{0}else{sum_to(n-1)+n}}\nfn plain() {}";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let (ghost, plain) = (&program.functions[0], &program.functions[1]);
    assert!(ghost.ghost && ghost.name.public && ghost.decreases.is_some());
    assert!(!plain.ghost);
    let formatted = format_source(src).unwrap();
    assert!(
        formatted
            .starts_with("pub ghost fn sum_to(n: Int) -> Int\n  requires n >= 0\n  decreases n\n"),
        "{formatted}"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    for bad in [
        "fn ghost() {}",
        "fn f() { let ghost = 1 }",
        "ghost async fn f() effects { Async } {}",
        "ghost generator fn f() -> Iterator[Int] {}",
        "@test ghost fn f() {}",
        "ghost struct S {}",
        "ghost let x = 1",
        "ghost extern \"C\" fn f()",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    // A broken declaration resynchronizes at the next ghost fn.
    let src = "fn broken() { let = 1 }\nghost fn ok() -> Int { 1 }";
    let (tree, errors) = parse_recovering(src, 0);
    assert_eq!(tree.text(src), src);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(tree.children.iter().any(|child| matches!(
        child,
        Element::Node(n) if n.kind == "Function" && n.text(src).starts_with("ghost fn ok")
    )));
}
