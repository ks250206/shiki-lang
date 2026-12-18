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
    // Each parenthesized group continues the chain, so the height adds up.
    let terms = SYNTAX_HEIGHT_LIMIT / 50 + 1;
    let chain = format!(
        "{}1{}",
        "(".repeat(50),
        format!("){}", "+1".repeat(terms)).repeat(50)
    );
    match parse(&format!("fn main() {{ {chain} }}")) {
        Err(err) => assert_eq!(err.code, "SHK-P001"),
        Ok(_) => panic!("a {}-tall chain parsed", 50 * terms),
    }
    let nested = format!("{}(){}", "if true { ".repeat(120), " }".repeat(120));
    assert!(parse(&format!("fn main() {{ {nested} }}")).is_err());
}

#[test]
fn tall_flat_chains_parse_and_drop_on_a_small_stack() {
    // The parser and the syntax trees it frees must not recurse per operator:
    // library callers may parse on an ordinary 2 MiB thread.
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            let chain = |n: usize| format!("fn main() -> Int {{ {} }}", vec!["1"; n].join(" + "));
            let src = chain(SYNTAX_HEIGHT_LIMIT - 10);
            let program = parse(&src).unwrap();
            assert_eq!(program.cst.text(&src), src);
            drop(program);
            match parse(&chain(SYNTAX_HEIGHT_LIMIT * 2)) {
                Err(err) => assert!(err.message.contains("syntax tree depth limit exceeded")),
                Ok(_) => panic!("an over-tall chain parsed"),
            }
        })
        .unwrap()
        .join()
        .unwrap();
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
        "+1".repeat(SYNTAX_HEIGHT_LIMIT + 10)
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

#[test]
fn lemma_functions_parse_format_and_keep_lemma_reserved() {
    // ADR 0089: `lemma` was already reserved in Edition 2026.
    let src = "enum L { N, C(Int, L) }\npub lemma fn step(l:L,n:Int)\nrequires n>=0\nensures n+1>0\ndecreases l\n{match l {N=>{},C(_,t)=>step(t,n)}}\nghost fn g()->Int {1}\nfn plain() {}";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let (lemma, ghost, plain) = (
        &program.functions[0],
        &program.functions[1],
        &program.functions[2],
    );
    assert!(lemma.lemma && lemma.ghost && lemma.name.public);
    assert!(lemma.result.is_none() && lemma.decreases.is_some());
    assert!(ghost.ghost && !ghost.lemma);
    assert!(!plain.ghost && !plain.lemma);
    let formatted = format_source(src).unwrap();
    assert!(
        formatted.contains(
            "pub lemma fn step(l: L, n: Int)\n  requires n >= 0\n  ensures n + 1 > 0\n  decreases l\n"
        ),
        "{formatted}"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    for bad in [
        "fn lemma() {}",
        "fn f() { let lemma = 1 }",
        "lemma f(n: Int): n == n by { rfl }",
        "lemma fn f() -> Bool { true }",
        "lemma fn f() -> Unit {}",
        "lemma ghost fn f() {}",
        "ghost lemma fn f() {}",
        "lemma async fn f() effects { Async } {}",
        "@test lemma fn f() {}",
        "lemma struct S {}",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    let error = parse("lemma fn f() -> Int { 1 }").unwrap_err();
    assert_eq!(error.code, "SHK-P001");
    assert!(
        error.message.contains("no result type"),
        "{}",
        error.message
    );
    // A broken declaration resynchronizes at the next lemma fn.
    let src = "fn broken() { let = 1 }\nlemma fn ok() {}";
    let (tree, errors) = parse_recovering(src, 0);
    assert_eq!(tree.text(src), src);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(tree.children.iter().any(|child| matches!(
        child,
        Element::Node(n) if n.kind == "Function" && n.text(src).starts_with("lemma fn ok")
    )));
}

#[test]
fn bitwise_complement_is_a_prefix_operator_with_canonical_spacing() {
    let src = include_str!("../../../tests/conformance/bits.shiki");
    assert_eq!(parse(src).unwrap().cst.text(src), src);
    assert_eq!(format_source(src).unwrap(), src);
    // `~` binds like the other prefix operators: before `**` and `&`.
    let e = parse_expression("~x ** 2 & ~-1").unwrap();
    let ExprKind::Binary(and, power, rhs) = e.kind else {
        panic!()
    };
    let ExprKind::Binary(pow, base, _) = power.kind else {
        panic!()
    };
    assert_eq!((and.as_str(), pow.as_str()), ("&", "**"));
    assert!(matches!(base.kind, ExprKind::Unary(op, _) if op == "~"));
    assert!(matches!(&rhs.kind, ExprKind::Unary(op, x)
        if op == "~" && matches!(x.kind, ExprKind::Lit(Literal::Int(-1)))));
    let formatted = format_source("fn f(y: Int) -> Int { y&~ y+(~ -y) }").unwrap();
    assert!(formatted.contains("y & ~y + (~-y)"), "{formatted}");
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    for src in ["x ~ y", "~", "x ~= 1"] {
        assert!(parse_expression(src).is_err(), "{src}");
    }
}

#[test]
fn bit_methods_use_the_two_complement_width() {
    for (op, n) in [
        ("count_ones", 0),
        ("leading_zeros", 0),
        ("trailing_zeros", 0),
    ] {
        assert_eq!(
            bit_method(0u8, op, n, false),
            Some(BitOutcome::Int(if op == "count_ones" { 0 } else { 8 }))
        );
    }
    assert_eq!(
        bit_method(-1i8, "count_zeros", 0, false),
        Some(BitOutcome::Int(0))
    );
    assert_eq!(
        bit_method(0x81u8, "rotate_left", -1, false),
        Some(BitOutcome::Value(0xc0))
    );
    // Int.MIN + 1 is 1 modulo 64.
    assert_eq!(
        bit_method(1i64, "rotate_right", i64::MIN + 1, false),
        Some(BitOutcome::Value(i64::MIN))
    );
    assert_eq!(
        bit_method(0u128, "with_bit", 127, true),
        Some(BitOutcome::Value(1 << 127))
    );
    for index in [-1, 8, i64::MAX, i64::MIN] {
        assert_eq!(bit_method(0u8, "bit", index, false), None);
        assert_eq!(bit_method(0i8, "with_bit", index, true), None);
    }
    assert_eq!(!Fixed::U8(0x0f), Fixed::U8(0xf0));
    assert_eq!(!Fixed::I128(5), Fixed::I128(-6));
}

#[test]
fn field_paths_and_struct_updates_parse_format_and_recover() {
    // Issue #114: assignment targets are a variable plus projections, and a
    // literal may end with `..base`. The range operators keep their tokens.
    let src = "import m\nfn f() {\n  p.a.xs[i+1].b += 2\n  xs[0].x = 1\n  q = m.S { x: 0..<n, ..base }\n  let r = S {\n    y: 1,\n    ..q\n  }\n}";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let ExprKind::Block(stmts, None) = &program.functions[0].body.kind else {
        panic!()
    };
    let Statement::Assign(name, path, op, _) = &stmts[0] else {
        panic!()
    };
    assert_eq!((name.text.as_str(), op.as_str()), ("p", "+="));
    let steps: Vec<_> = path
        .iter()
        .map(|step| match step {
            Place::Field(n) => n.text.clone(),
            Place::Index(i) => src[i.span.start..i.span.end].to_owned(),
        })
        .collect();
    assert_eq!(steps, ["a", "xs", "i+1", "b"]);
    assert!(Place::element(path).is_none());
    let Statement::Assign(_, path, _, _) = &stmts[1] else {
        panic!()
    };
    assert!(matches!(path.as_slice(), [Place::Index(_), Place::Field(x)] if x.text == "x"));
    let Statement::Assign(_, path, _, value) = &stmts[2] else {
        panic!()
    };
    assert!(path.is_empty());
    let ExprKind::Update(callee, fields, base) = &value.kind else {
        panic!("{value:?}")
    };
    assert_eq!(callee.text, "m::S");
    assert!(matches!(&fields[0].1.kind, ExprKind::Binary(op, _, _) if op == "..<"));
    assert!(matches!(&base.kind, ExprKind::Var(n) if n.text == "base"));
    fn spread(node: &Cst) -> bool {
        node.kind == "Spread"
            || node
                .children
                .iter()
                .any(|c| matches!(c, Element::Node(n) if spread(n)))
    }
    assert!(spread(&program.cst));
    let formatted =
        format_source("fn f(){\np . x+=1\nlet q=S{y:1,..  p}\nlet r=S{..q}\n}").unwrap();
    assert_eq!(
        formatted,
        "fn f() {\n  p.x += 1\n  let q = S { y: 1, ..p }\n  let r = S { ..q }\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    for bad in [
        "fn f() { p.len() = 1 }",
        "fn f() { (a + b).x = 1 }",
        "fn f() { let q = S { ..p, x: 1 } }",
        "fn f() { let q = S { ..p ..r } }",
        "fn f() { let q = S { x: 1 ..p } }",
        "fn f() { let q = S { .., x: 1 } }",
        "fn f() { let r = 0..5 }",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    // Each broken update is reported where it goes wrong, and recovery
    // reaches the following declaration.
    let src =
        "fn f() {\n  let q = S { ..p, x: 1 }\n  p.x = 2\n}\nfn g() { let r = S { .., y: 1 } }";
    let (tree, errors) = parse_recovering(src, 0);
    assert_eq!(tree.text(src), src);
    let found: Vec<_> = errors
        .iter()
        .map(|d| (d.span.start, d.message.as_str()))
        .collect();
    assert!(
        found.contains(&(
            src.find("x: 1").unwrap(),
            "expected '}' after the struct update base"
        )),
        "{found:?}"
    );
    assert!(
        found.contains(&(src.find("y: 1").unwrap(), "expected '}' after '..'")),
        "{found:?}"
    );
}

#[test]
fn trait_objects_parse_and_dyn_stays_contextual() {
    // ADR 0080: `dyn` is not reserved; it starts a trait object only in a
    // type position when an identifier follows on the same line.
    let src = "import geo\nfn f(xs:Array[dyn Shape+Send+Sync],g:fn(dyn geo.Shape)->Int)->dyn Shape{xs[0]}";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let f = &program.functions[0];
    let bounds = |ty: &Type| match ty {
        Type::Dyn(bounds, span) => (
            bounds.iter().map(|n| n.text.clone()).collect::<Vec<_>>(),
            &src[span.start..span.end],
        ),
        other => panic!("{other:?}"),
    };
    let Type::Named(_, args) = &f.params[0].1 else {
        panic!("{:?}", f.params[0].1)
    };
    assert_eq!(
        bounds(&args[0]),
        (
            vec!["Shape".into(), "Send".into(), "Sync".into()],
            "dyn Shape+Send+Sync"
        )
    );
    let Type::Function(parts, _, _) = &f.params[1].1 else {
        panic!("{:?}", f.params[1].1)
    };
    assert_eq!(
        bounds(&parts[0]),
        (vec!["geo::Shape".into()], "dyn geo.Shape")
    );
    assert_eq!(
        bounds(f.result.as_ref().unwrap()),
        (vec!["Shape".into()], "dyn Shape")
    );
    assert_eq!(
        format_source(src).unwrap(),
        "import geo\nfn f(xs: Array[dyn Shape + Send + Sync], g: fn(dyn geo.Shape) -> Int) -> dyn Shape { xs[0] }\n"
    );
    // Edition 2026 programs that spell an identifier `dyn` keep their meaning.
    for ok in [
        "struct dyn { value: Int }",
        "fn f(dyn: dyn) -> dyn { let dyn = dyn; dyn }",
        "fn g[dyn](x: dyn) -> dyn { x }",
        "struct S {\n  a: dyn\n  b: Int\n}",
        "fn h() -> Array[dyn] { [] }",
        "fn k(x: Map[dyn, Int]) {}",
    ] {
        let program = parse(ok).unwrap_or_else(|e| panic!("{ok}: {e:?}"));
        assert_eq!(program.cst.text(ok), ok);
        assert!(
            !program
                .functions
                .iter()
                .flat_map(|f| f.params.iter().map(|p| &p.1).chain(f.result.as_ref()))
                .any(|t| matches!(t, Type::Dyn(..))),
            "{ok}"
        );
    }
    // A declaration may follow a type on the same line. Contextual
    // declaration starters after `dyn` begin that declaration instead.
    for decl in [
        "affine struct Ticket {}",
        "affine enum Slot { Empty }",
        "generator fn g() -> Iterator[Int] { yield 1 }",
        "effect Ask() -> Int",
        "extern \"C\" fn abs(x: I32) -> I32 effects { Unsafe }",
        "macro twice(x: Int) -> Int { x * 2 }",
        "pub fn p() {}",
        "async fn a() effects { Async } {}",
    ] {
        let src = format!("struct dyn {{}}\ntype A = dyn {decl}\nfn main() {{}}");
        let program = parse(&src).unwrap_or_else(|e| panic!("{decl}: {e:?}"));
        assert_eq!(program.cst.text(&src), src);
        assert!(
            matches!(&program.aliases[0].target, Type::Named(n, _) if n.text == "dyn"),
            "{decl}: {:?}",
            program.aliases[0].target
        );
    }
    // Words that only start a declaration in context still name a trait.
    for name in ["affine", "generator", "effect", "macro", "extern"] {
        let src = format!("fn f(x: dyn {name}) {{}}");
        let program = parse(&src).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        assert!(
            matches!(&program.functions[0].params[0].1, Type::Dyn(..)),
            "{src}"
        );
    }
    for bad in [
        "fn f(x: dyn Shape +) {}",
        "fn f(x: dyn Shape + 1) {}",
        "fn f(x: dyn fn) {}",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

// ADR 0087: test groups, hooks and @test options are additive syntax.
#[test]
fn test_runner_attributes_parse_into_test_items() {
    let src = r#"@before_each
fn open() -> Int { 1 }
@test
fn plain() {}
@describe("math") {
  @after_each
  fn close(n: Int) {}
  @test(cases = [(1, -2), (3, 4)], timeout_ms = 250)
  async fn adds(n: Int, a: Int, b: Int) effects { Async } {}
  @describe("text") {
    @test(snapshot, cases = ["a", 'b', [true, false], [], -1.5])
    fn shows(n: Int, x: String) -> String { x }
  }
}
"#;
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let roles: Vec<_> = program
        .functions
        .iter()
        .map(|f| (f.name.text.as_str(), f.test_role()))
        .collect();
    assert_eq!(
        roles,
        [
            ("open", Some(TestRole::BeforeEach)),
            ("plain", Some(TestRole::Test)),
            ("close", Some(TestRole::AfterEach)),
            ("adds", Some(TestRole::Test)),
            ("shows", Some(TestRole::Test)),
        ]
    );
    // A plain top-level @test keeps the Edition 2026 representation.
    assert!(program.functions[1].testing.is_none());
    let adds = program.functions[3].testing.as_deref().unwrap();
    assert!(program.functions[3].asynchronous);
    assert_eq!(adds.groups, ["math"]);
    assert_eq!(adds.timeout_ms, Some(250));
    let cases: Vec<_> = adds
        .cases
        .as_ref()
        .unwrap()
        .iter()
        .map(|(_, v)| v.to_string())
        .collect();
    assert_eq!(cases, ["(1, -2)", "(3, 4)"]);
    let shows = program.functions[4].testing.as_deref().unwrap();
    assert_eq!(shows.groups, ["math", "text"]);
    assert!(shows.snapshot);
    let cases: Vec<_> = shows
        .cases
        .as_ref()
        .unwrap()
        .iter()
        .map(|(_, v)| v.to_string())
        .collect();
    assert_eq!(cases, ["\"a\"", "'b'", "[true, false]", "[]", "-1.5"]);
    let describes = program
        .cst
        .children
        .iter()
        .filter(|e| matches!(e, Element::Node(n) if n.kind == "Describe"))
        .count();
    assert_eq!(describes, 1);
}

#[test]
fn test_runner_attributes_reject_open_or_ambiguous_forms() {
    for (src, message) in [
        (
            "@test() fn a() {}",
            "expected cases, timeout_ms or snapshot in @test(...)",
        ),
        (
            "@test(case = [1]) fn a(x: Int) {}",
            "unknown @test attribute 'case'; did you mean 'cases'?",
        ),
        ("@test(snapshot, snapshot) fn a() {}", "duplicate attribute"),
        (
            "@test(cases = []) fn a(x: Int) {}",
            "expected at least one test case",
        ),
        (
            "@test(cases = [x]) fn a(x: Int) {}",
            "a test case is a literal, a tuple or an array of literals",
        ),
        (
            "@test(cases = [f(1)]) fn a(x: Int) {}",
            "a test case is a literal, a tuple or an array of literals",
        ),
        (
            "@test(cases = [(1)]) fn a(x: Int) {}",
            "expected at least two tuple elements",
        ),
        (
            "@test(timeout_ms = 0) fn a() {}",
            "timeout_ms must be an integer from 1 to 4294967295",
        ),
        (
            "@test(timeout_ms = 4294967296) fn a() {}",
            "timeout_ms must be an integer from 1 to 4294967295",
        ),
        (
            "@before_each(x) fn a() {}",
            "@before_each takes no arguments",
        ),
        (
            "@describe(\"\") { @test fn a() {} }",
            "a @describe name is non-empty text without '/' or control characters",
        ),
        (
            "@describe(\"a/b\") { @test fn a() {} }",
            "a @describe name is non-empty text without '/' or control characters",
        ),
        (
            "@describe(\"a\") { fn helper() {} }",
            "@describe holds only @test, @before_each, @after_each and @describe items",
        ),
        (
            "@describe(\"a\") { struct S {} }",
            "@describe holds only @test, @before_each, @after_each and @describe items",
        ),
        (
            "@describe(\"a\") { @test fn x() {} }\n@describe(\"a\") { @test fn y() {} }",
            "duplicate @describe name 'a' in this scope",
        ),
        (
            "@describe(\"a\") {\n@describe(\"b\") {}\n@describe(\"b\") {}\n}",
            "duplicate @describe name 'b' in this scope",
        ),
        (
            "@describe(\"a\") { @test async fn x() {} }",
            "async fn requires the Async effect",
        ),
        (
            "@tst fn a() {}",
            "unknown attribute '@tst'; did you mean 'test'?",
        ),
    ] {
        let error = parse(src).unwrap_err();
        assert!(
            error.message.starts_with(message),
            "{src}: {}",
            error.message
        );
    }
    // The same group name may repeat in different scopes.
    assert!(parse("@describe(\"a\") { @describe(\"a\") { @test fn x() {} } }").is_ok());
}

#[test]
fn formatter_lays_out_test_groups_and_options() {
    let src = "@describe(\"g\"){\n@test(cases=[(1,-2),( 3 ,4)],timeout_ms=5)\nfn a(x:Int,y:Int){assert x!=y}\n@before_each\nfn b(){}\n}\n@test( snapshot )\nfn s()->String{\"x\"}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "@describe(\"g\") {\n  @test(cases = [(1, -2), (3, 4)], timeout_ms = 5)\n  fn a(x: Int, y: Int) {\n    assert x != y\n  }\n  @before_each\n  fn b() {}\n}\n@test(snapshot)\nfn s() -> String { \"x\" }\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}

#[test]
fn recovery_keeps_test_groups_as_one_declaration() {
    let src = "@describe(\"g\") {\n  @test fn a( {\n}\nfn ok() {}\n";
    let (tree, errors) = parse_recovering(src, 0);
    assert_eq!(tree.text(src), src);
    assert_eq!(errors.len(), 1, "{errors:?}");
    // Recovery resynchronizes at the next declaration after the group.
    let kinds: Vec<_> = tree
        .children
        .iter()
        .filter_map(|e| match e {
            Element::Node(n) => Some(n.kind),
            Element::Token(_) => None,
        })
        .collect();
    assert_eq!(kinds.last(), Some(&"Function"), "{kinds:?}");
}

#[test]
fn no_alloc_attributes_parse_format_and_stay_unreserved() {
    // ADR 0106: an attribute, not a keyword, on fns, methods and trait methods.
    let src = "@no_alloc\npub fn dot(a:Array[F64],b:Array[F64])->F64{a[0]*b[0]}\nfn plain() {}\ntrait Area {\n  @no_alloc\n  fn area(self: Self) -> F64\n  fn name(self: Self) -> String\n}\nstruct Sq { s: F64 }\nimpl Area for Sq {\n  @no_alloc\n  fn area(self: Self) -> F64 { self.s * self.s }\n  fn name(self: Self) -> String { \"square\" }\n}\n";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let (dot, plain) = (&program.functions[0], &program.functions[1]);
    assert!(dot.no_alloc && dot.name.public && !plain.no_alloc);
    let methods = &program.traits[0].methods;
    assert!(methods[0].no_alloc && !methods[1].no_alloc);
    let implemented = &program.impls[0].methods;
    assert!(implemented[0].no_alloc && !implemented[1].no_alloc);
    let formatted = format_source(src).unwrap();
    assert!(
        formatted.starts_with(
            "@no_alloc\npub fn dot(a: Array[F64], b: Array[F64]) -> F64 { a[0] * b[0] }\n"
        ),
        "{formatted}"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    // `no_alloc` remains an ordinary name (Edition 2026 compatibility).
    parse("fn no_alloc(no_alloc: Int) -> Int { let x = no_alloc\n x }").unwrap();
    assert!(!RESERVED.contains(&"no_alloc"));
    for (bad, message) in [
        (
            "@no_alloc\nstruct S {}",
            "@no_alloc expects a fn declaration",
        ),
        (
            "@no_alloc\nasync fn f() effects { Async } {}",
            "@no_alloc expects a fn declaration",
        ),
        (
            "@no_alloc\ngenerator fn f() -> Iterator[Int] {}",
            "@no_alloc expects a fn declaration",
        ),
        (
            "@no_alloc\nghost fn f() -> Int { 1 }",
            "@no_alloc expects a fn declaration",
        ),
        (
            "@no_alloc\n@test\nfn f() {}",
            "@no_alloc expects a fn declaration",
        ),
        ("@no_alloc(fast)\nfn f() {}", "@no_alloc takes no arguments"),
        (
            "trait T {\n  @no_alloc\n  type Item\n}",
            "@no_alloc expects a fn declaration",
        ),
    ] {
        let error = parse(bad).unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            ("SHK-P001", message),
            "{bad}"
        );
    }
    // An editor keeps the declarations around a misplaced attribute.
    let (cst, diagnostics) = parse_recovering("@no_alloc\nstruct S {}\n@no_alloc\nfn ok() {}\n", 0);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        cst.text("@no_alloc\nstruct S {}\n@no_alloc\nfn ok() {}\n")
            .contains("fn ok")
    );
}

#[test]
fn struct_default_field_values_parse_format_and_recover() {
    let src = r#"struct Opts {
  pub tol: F64 = 1e-8,
  pub max_iter: Int = 100,
  pub verbose: Bool,
}
fn main() {
  let a = Opts { verbose: true, .. }
  let b = Opts { tol: 1e-6, verbose: false, .., }
  let c = Opts {
    tol: 1e-4,
    ..b
  }
  let d = Opts {
    verbose: true,
    ..
  }
  let e = Opts { .. }
}
"#;
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    assert_eq!(program.structs[0].defaults.len(), 2);
    assert!(program.structs[0].defaults.contains_key("tol"));
    assert!(program.structs[0].defaults.contains_key("max_iter"));
    assert!(!program.structs[0].defaults.contains_key("verbose"));
    // Synthesized @default$ helpers are excluded from module_info().values.
    let info = module_info(src).unwrap();
    assert!(
        !info.values.iter().any(|n| n.text.contains("@default$")),
        "{:?}",
        info.values
    );

    let formatted = format_source(
        "struct Opts{\npub tol:F64=1e-8,\npub max_iter:Int=-1,\npub verbose:Bool,\n}\nfn f(){\nlet a=Opts{verbose:true,..}\nlet b=Opts{..}\nlet c=Opts{tol:1e-6,..  a}\n}\n",
    )
    .unwrap();
    assert_eq!(
        formatted,
        "struct Opts {\n  pub tol: F64 = 1e-8,\n  pub max_iter: Int = -1,\n  pub verbose: Bool,\n}\nfn f() {\n  let a = Opts { verbose: true, .. }\n  let b = Opts { .. }\n  let c = Opts { tol: 1e-6, ..a }\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);

    // Invalid placement of `..` and recovery.
    for bad in [
        "fn f() { let q = Opts { .., tol: 1e-6 } }",
        "fn f() { let q = Opts {\n  ..\n  tol: 1e-6\n} }",
        "fn f() { let q = Opts { .., ..b } }",
        "fn f() { let q = Opts { ..b, .. } }",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    let broken = "fn f() {\n  let q = Opts { .., tol: 1e-6 }\n}\nfn g() { let r = Opts { .. } }";
    let (tree, errors) = parse_recovering(broken, 0);
    assert_eq!(tree.text(broken), broken);
    assert!(
        errors.iter().any(|d| {
            d.span.start == broken.find("tol: 1e-6").unwrap()
                && d.message == "expected '}' after '..'"
        }),
        "{errors:?}"
    );
}

#[test]
fn serde_attributes_parse_format_and_reject_invalid_syntax() {
    let src = r#"@derive(Eq, Default)
@serde(rename_all = "camelCase", allow_unknown_fields)
struct Config {
  @serde(rename = "cfg-id") id: Int,
  @serde(default) retries: Int,
  @serde(default = -1.5) offset: F64,
  @serde(default = []) tags: Array[String],
  @serde(default = default_name) name: String,
  @serde(skip) internal: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(flatten) meta: Meta,
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(with = "hex") digest: Int,
  @serde(serialize = enc, deserialize = dec) custom: Int,
}

@serde(rename_all = "snake_case", unit = "string")
enum SensorKind {
  Voltage,
  @serde(rename = "temp_c")
  Temperature,
}

@serde(tag = "type", content = "value")
enum Event {
  Ping,
  Data(Int),
  Pair(Int, String),
}

@serde(untagged)
enum AnyVal {
  Num(Int),
  Text(String),
}
"#;
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    assert!(program.structs[0].serde.is_some());
    assert_eq!(program.structs[0].serde_fields.len(), 11);
    assert!(program.enums[0].serde.is_some());
    assert_eq!(program.enums[0].serde_variants.len(), 1);
    // Formatting is clean and idempotent.
    let formatted = format_source(src).unwrap();
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    assert!(formatted.contains("@serde(rename_all = \"camelCase\", allow_unknown_fields)"));
    assert!(formatted.contains("@serde(default = -1.5)"));
    assert!(formatted.contains("@serde(tag = \"type\", content = \"value\")"));
    assert!(formatted.contains("@serde(rename = \"temp_c\")"));
    // Parse-level rejections (SHK-P001).
    for bad in [
        "@serde() struct A { x: Int }",
        "@serde(bogus = \"x\") struct A { x: Int }",
        "@serde(allow_unknown_fields) @serde(deny_unknown_fields) struct A { x: Int }",
        "@serde(rename_all = \"camelCase\") fn f() {}",
        "struct A { @serde() x: Int }",
        "struct A { @serde(bogus) x: Int }",
        "struct A { @serde(skip) @serde(default) x: Int }",
        "enum E { @serde() V }",
        "enum E { @serde(skip) V }",
    ] {
        assert_eq!(parse(bad).unwrap_err().code, "SHK-P001", "{bad}");
    }
}

#[test]
fn serde_case_and_unit_string_parser_cover_all_forms() {
    assert_eq!(SerdeCase::Snake.apply("userId"), "user_id");
    assert_eq!(SerdeCase::Snake.apply("HTTPServer"), "http_server");
    assert_eq!(SerdeCase::Camel.apply("user_id"), "userId");
    assert_eq!(SerdeCase::Camel.apply("SampleRate"), "sampleRate");
    assert_eq!(SerdeCase::Pascal.apply("user_id"), "UserId");
    assert_eq!(SerdeCase::Kebab.apply("user_id"), "user-id");
    assert_eq!(SerdeCase::Kebab.apply("SampleRate"), "sample-rate");
    assert_eq!(SerdeCase::ScreamingSnake.apply("userId"), "USER_ID");

    let km = parse_unit_str("km").unwrap();
    assert_eq!(km.dim, Dimension::named("Meter").unwrap());
    assert_eq!(km.scale, 1000.0);
    assert_eq!(km.offset, 0.0);

    let ms = parse_unit_str("ms").unwrap();
    assert_eq!(ms.dim, Dimension::named("Second").unwrap());
    assert_eq!(ms.scale, 1e-3);

    let c = parse_unit_str("°C").unwrap();
    assert_eq!(c.dim, Dimension::named("Kelvin").unwrap());
    assert!(c.dim.absolute);
    assert_eq!(c.offset, 273.15);

    let coulomb = parse_unit_str("C").unwrap();
    assert_eq!(coulomb.dim, Dimension::named("Coulomb").unwrap());

    let dc = parse_unit_str("Δ°C").unwrap();
    assert_eq!(dc.dim, Dimension::named("DeltaKelvin").unwrap());
    assert!(!dc.dim.absolute);
    assert_eq!(dc.offset, 0.0);

    let vel = parse_unit_str("km/h").unwrap();
    assert_eq!(vel.dim, Dimension::named("MeterPerSecond").unwrap());
    assert!((vel.scale - 1000.0 / 3600.0).abs() < 1e-12);

    let accel = parse_unit_str("m/s^2").unwrap();
    let sym = accel.dim.canonical_symbol();
    let rt = parse_unit_str(&sym).unwrap();
    assert_eq!(rt.dim, accel.dim);
    assert_eq!(rt.scale, 1.0);

    assert!(parse_unit_str("").is_err());
    assert!(parse_unit_str("furlongs").is_err());
    assert!(parse_unit_str("J/°C").is_err());
}

#[test]
fn bounds_serde_default_some_nesting_depth() {
    let depth = 500;
    let src = format!(
        "struct Deep {{ @serde(default = {}1{}) x: Option[Int] }}",
        "Some(".repeat(depth),
        ")".repeat(depth),
    );
    let err = parse(&src).unwrap_err();
    assert_eq!(err.code, "SHK-P001");
}

#[test]
fn formatter_keeps_selected_imports_and_string_slices_tight() {
    let src = "import geo.{ Point ,norm2 }\npub  import geo.{ Dir }\nstruct P(Int,Int)\nfn main(){let s=\"abc\" [0..<2]\nlet p=P(1,2)\n}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "import geo.{Point, norm2}\npub import geo.{Dir}\nstruct P(Int, Int)\nfn main() {\n  let s = \"abc\"[0..<2]\n  let p = P(1, 2)\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}

#[test]
fn selected_imports_span_lines_and_parentheses_end_a_let_chain() {
    // A selection may span lines and end with a comma; the formatter keeps
    // that layout, and a second selection from the same module parses.
    let src = "import geo.{\n  Pt,\n  Dir,\n}\nimport geo.{Other}\nfn main() {\n  let ok = if let false = (true && false) { 1 } else { 2 }\n}\n";
    assert!(parse(src).is_ok());
    assert_eq!(format_source(src).unwrap(), src);
    // Renaming inside the braces is a clear error.
    let renamed = parse("import geo.{Pt as P}\nfn main() {}\n").unwrap_err();
    assert!(
        renamed.message.contains("cannot be renamed"),
        "{}",
        renamed.message
    );
}

#[test]
fn async_closures_nested_async_functions_and_async_methods() {
    let src = "trait Repo {\n  async fn find(self: Self, id: Int) -> Int effects { Async }\n}\n\
        struct S {}\n\
        impl S {\n  async fn open() -> S effects { Async } { S {} }\n  async fn get(self: Self) -> Int effects { Async } { 1 }\n}\n\
        async fn main() effects { Async } {\n  let f = async fn(x: Int) -> Int effects { Async } { x }\n  async fn local() -> Int effects { Async } { 2 }\n}\n";
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let repo = &program.traits[0].methods[0];
    assert!(repo.asynchronous && repo.effects.async_callback);
    // The associated function is hoisted and called like an async fn; the
    // method keeps the async calling convention (ADR 0200).
    let open = program
        .functions
        .iter()
        .find(|f| f.name.text == "S@open")
        .unwrap();
    assert!(open.asynchronous && !open.effects.async_callback);
    let get = &program.impls[0].methods[0];
    assert!(get.asynchronous && get.effects.async_callback);
    let local = program
        .functions
        .iter()
        .find(|f| f.name.text == "main$local")
        .unwrap();
    assert!(local.asynchronous);
    let main = program
        .functions
        .iter()
        .find(|f| f.name.text == "main")
        .unwrap();
    assert!(main.body.any(&mut |e| matches!(
        &e.kind,
        ExprKind::Closure(c) if c.effects.async_callback
    )));
    // An async closure is an expression, not the start of a declaration.
    assert!(parse("fn main() { let g = async fn(x: Int) -> Int { x } }").is_err());
    let call = "async fn main() effects { Async } {\n  let n = await twice(async fn(x: Int) -> Int effects { Async } { x }, 1)\n}\n";
    assert_eq!(parse(call).unwrap().cst.text(call), call);
}

#[test]
fn leading_dots_continue_expressions_and_await_binds_before_try() {
    // A line that starts with `.name` continues the expression (#252),
    // across comments, in every expression position.
    let src = "fn f() {\n  let r = a\n    // note\n    .b(1)\n    .c\n  g(x\n      .y)\n  return z\n    .w()\n}\n";
    assert!(parse(src).is_ok());
    assert_eq!(format_source(src).unwrap(), src);
    // A statement still cannot start with `.`, and `..` is not a link.
    assert!(parse("fn f() {\n  .b()\n}\n").is_err());
    assert!(parse("fn f() {\n  let x = 1\n  ..2\n}\n").is_err());
    // `await f()?` is `(await f())?`; `(await f())?` stays valid.
    let program =
        parse("async fn f() effects { Async } { let a = await g()?.h\n let b = (await g())? }")
            .unwrap();
    let ExprKind::Block(statements, _) = &program.functions[0].body.kind else {
        panic!("block");
    };
    let Statement::Let { value, .. } = &statements[0] else {
        panic!("let");
    };
    let ExprKind::Field(inner, _) = &value.kind else {
        panic!("field");
    };
    let ExprKind::Try(awaited) = &inner.kind else {
        panic!("try");
    };
    assert!(matches!(&awaited.kind, ExprKind::Unary(op, _) if op == "await"));
}

#[test]
fn formatter_indents_brackets_by_line_and_drops_parentheses_around_await() {
    // Several brackets opened on one line indent their contents once (#252).
    let src = "fn f() {\nlet r = g(P {\nx: 1,\n}, [\n2,\n])\nlet s = h(fn(v) {\nv\n})\n}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "fn f() {\n  let r = g(P {\n    x: 1,\n  }, [\n    2,\n  ])\n  let s = h(fn(v) {\n    v\n  })\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    // `(await f())?` becomes `await f()?`; other parentheses stay.
    let src = "async fn f() effects { Async } {\nlet a = (await g(1).h())?\nlet b = (await g(1) + 1)?\nlet c = (await g(1))[0]\nlet d = h((await g(1))?, -(await g(2))?)\n}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "async fn f() effects { Async } {\n  let a = await g(1).h()?\n  let b = (await g(1) + 1)?\n  let c = (await g(1))[0]\n  let d = h(await g(1)?, -await g(2)?)\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}

#[test]
fn let_chains_and_yield_arms_parse() {
    // `if let ... && let ...` and `while let ... && let ...` (#252).
    for src in [
        "fn f(a: Option[Int], b: Option[Int]) -> Int { if let Some(x) = a && let Some(y) = b { x + y } else { 0 } }",
        "fn f(a: Option[Int], b: Option[Int]) -> Int { if let Some(x) = a && x > 0 && let Some(y) = b && y > x { x + y } else if true { 1 } else { 0 } }",
        "fn f(c: Bool, a: Option[Int]) { if c && let Some(x) = a &&\n  let Some(y) = a { g(x, y) } }",
        "fn f(a: Option[Int]) { while let Some(x) = a && let Some(y) = a { g(x, y) } }",
        "generator fn f(a: Array[Option[Int]]) -> Iterator[Int] { for x in a { match x { Some(v) => yield v, None => {} } } }",
    ] {
        let program = parse(src).unwrap_or_else(|d| panic!("{src}: {}", d.message));
        assert_eq!(program.cst.text(src), src);
    }
    assert!(parse("fn f(a: Option[Int]) { let x = 1 && let Some(y) = a }").is_err());
}

#[test]
fn formatter_handles_implies_unit_structs_raw_slice_await_and_bitor() {
    // #398: `==>` in unary() and continues()
    let implies = "fn f(a: Bool, b: Bool, x: Int) -> Int\n  requires a ==> !b\n  requires x > 0 ==> -x < 0\n  requires a ==>\n  b\n{\n  x\n}\n";
    assert_eq!(format_source(implies).unwrap(), implies);

    // #399: unit & tuple structs must not leak `record = true` into following functions
    let unit_struct = "struct Marker\nstruct Wrap(Int)\n\nfn f(n: Int) -> Int {\n  let mut i = 0\n  while i < n\n    invariant i >= 0\n  {\n    i += 1\n  }\n  i\n}\n";
    assert_eq!(format_source(unit_struct).unwrap(), unit_struct);

    // #409: raw string slice, `await (expr)`, and `|` continuation indent
    let raw_and_ops = "async fn g() -> Int effects { Async } {\n  1\n}\n\nasync fn f(a: Int, b: Int) -> Int effects { Async } {\n  let s = r#\"hello\"#[0..<2]\n  let _ = s\n  let x = await (g())\n  let y = a |\n    b\n  x + y\n}\n";
    assert_eq!(format_source(raw_and_ops).unwrap(), raw_and_ops);
}

#[test]
fn formatter_multiline_binary_minus_and_or_pattern_mut_consistency_303_400() {
    // #400: binary subtraction across lines inside parentheses keeps spaces around `-`
    let bin_sub = "fn f(a: Int, b: Int) -> Int {\n  (a\n    - b)\n}\n";
    assert_eq!(format_source(bin_sub).unwrap(), bin_sub);
    // Unary minus after comma or at start of block stays unary
    let unary_cases = "fn g(a: Int, b: Int) -> (Int, Int) {\n  let _ = (\n    a,\n    -b,\n  )\n  -a\n  (a, -b)\n}\n";
    assert_eq!(format_source(unary_cases).unwrap(), unary_cases);

    // #303: OR patterns with mismatched `mut` bindings are rejected with SHK-M004
    for bad in [
        "fn f(p: (Int, Int)) -> Int { match p { (mut x, 1) | (1, x) => x, _ => 0 } }",
        "fn f(p: (Int, Int)) -> Int { match p { (x, 1) | (1, mut x) => x, _ => 0 } }",
    ] {
        assert_eq!(parse(bad).unwrap_err().code, "SHK-M004", "{bad}");
    }
    // Matching mutability across alternatives parses cleanly
    assert!(
        parse("fn f(p: (Int, Int)) -> Int { match p { (mut x, 1) | (1, mut x) => { x += 1; x }, _ => 0 } }")
            .is_ok()
    );
}
