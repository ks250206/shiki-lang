use shiki_interpreter::check;
use shiki_syntax::{
    ExprKind, Literal, Type, format_source, load, parse, parse_expression, parse_recovering,
};

fn run(src: &str) -> String {
    let program = parse(src).unwrap();
    assert_eq!(program.cst.text(src), src);
    let mut output = vec![];
    check(&program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

fn reject(src: &str, code: &str) {
    let err = parse(src).and_then(|p| check(&p).map(drop)).unwrap_err();
    assert_eq!(err.code, code, "{src}: {err:?}");
}

#[test]
fn example_formats_and_expands_without_runtime_helpers() {
    let src = include_str!("../../../examples/comptime.shiki");
    assert_eq!(format_source(src).unwrap(), src);
    assert_eq!(run(src), "40\n12\n9\n");
    let program = parse(src).unwrap();
    assert_eq!(program.functions.len(), 1);
    assert_eq!(program.expansions.len(), 2);
    for origin in &program.expansions {
        assert_eq!(origin.definition.name.text, "round_up");
        assert!(matches!(&origin.definition.result, Some(Type::Named(n, _)) if n.text == "Int"));
    }
    let lowered = check(&program).unwrap().lower().unwrap();
    assert!(!lowered.contains("round_up"));
}

#[test]
fn comptime_folds_before_checking_and_preserves_short_circuit() {
    for (body, expected) in [
        (
            "let x: Int = 7; { let x = x - 1; x * x } + x",
            Literal::Int(43),
        ),
        ("let x = -7; x / 3 + x % 3", Literal::Int(-3)),
        (
            "if !false && 2 <= 3 { 42 } else { 1 / 0 }",
            Literal::Int(42),
        ),
        ("false && (1 / 0 == 0)", Literal::Bool(false)),
        ("true || (1 / 0 == 0)", Literal::Bool(true)),
        ("(64 >> 2) | (1 << 3)", Literal::Int(24)),
        ("(false != true) == (4 > 3)", Literal::Bool(true)),
    ] {
        let src = format!("comptime {{ {body} }}");
        let expr = parse_expression(&src).unwrap();
        assert_eq!(&src[expr.span.start..expr.span.end], src);
        assert!(
            matches!(expr.kind, ExprKind::Lit(v) if v == expected),
            "{src}"
        );
    }
}

#[test]
fn contextual_keywords_leave_ordinary_names_and_calls_intact() {
    let src = "
        fn macro(comptime: Bool) -> Int { if comptime { 1 } else { 0 } }
        macro macro(x: Int) -> Int { x + 1 }
        fn main() effects { Console } {
            let macro = macro(true)
            println(macro!(macro))
        }";
    let formatted = format_source(src).unwrap();
    assert_eq!(run(&formatted), "2\n");
    assert!(parse_recovering(src, 0).1.is_empty());
}

#[test]
fn hygienic_slots_shadow_only_inside_the_template() {
    let src = "
        macro add(x: Int, y: Int) -> Int { let x = x * 2; let tmp = x + y; tmp }
        macro both(x: Int) -> Int { add!(x, x) + add!(x, x) }
        macro choose(flag: Bool, x: Int) -> Int { if flag { both!(x) } else { x } }
        fn main() effects { Console } {
            let x = 5
            let tmp = 7
            println(add!(tmp, x))
            println(add!(x, add!(tmp, x)))
            println(choose!(true, x))
            println(comptime { choose!(true, 4) })
            println((x, tmp))
        }";
    assert_eq!(run(src), "19\n29\n30\n24\n(5, 7)\n");
}

#[test]
fn runtime_arguments_are_evaluated_left_to_right_once_even_if_unused() {
    let src = "
        macro twice(x: Int, y: Int) -> Int { x + x }
        fn trace(n: Int) -> Int effects { Console } { println(n); n }
        fn main() effects { Console } { println(twice!(trace(3), trace(7))) }";
    assert_eq!(run(src), "3\n7\n6\n");
    reject(
        &src.replace(
            "main() effects { Console } { println(twice!(trace(3), trace(7))) }",
            "main() { twice!(trace(3), trace(7)); }",
        ),
        "SHK-E001",
    );
    reject(
        &src.replace(
            "twice!(trace(3), trace(7))",
            "comptime { twice!(trace(3), trace(7)) }",
        ),
        "SHK-C001",
    );
}

#[test]
fn reject_implicit_capture_io_and_unchecked_constructs_even_in_dead_code() {
    for body in [
        "x",
        "let _ = 2; _",
        "if true { 1 } else { println(7) }",
        "false && read()",
        "Fs.read_text(\"example.txt\")",
        "for i in 0..<9 { }; 4",
        "let a = fn() { 0 }; a()",
        "return 1",
    ] {
        reject(
            &format!(
                "fn f(x: Int) -> Int effects {{ Console, FileSystem }} {{ comptime {{ {body} }} }}"
            ),
            "SHK-C001",
        );
        reject(&format!("macro bad() -> Int {{ {body} }}"), "SHK-C001");
    }
    for body in ["while true {}", "[4][0]", "let mut n = 0; n += 1; n"] {
        reject(&format!("macro bad() -> Int {{ {body} }}"), "SHK-C001");
    }
    reject("macro m() -> Int effects { Console } { 1 }", "SHK-C001");
    reject("macro m() -> Int { m!() }", "SHK-N001");
    reject(
        "macro m() -> Bool { true } macro m() -> Int { 0 }",
        "SHK-N002",
    );
}

#[test]
fn typing_happens_for_unused_definitions_and_every_argument() {
    for src in [
        "macro m(x: Int) -> Bool { x }",
        "macro m(x: Bool) -> Int { x + 1 }",
        "macro m(x: Int) -> Int { let y: Bool = x; 0 }",
        "macro m(x: Int) -> Int { 0 } fn f() -> Int { m!(false) }",
        "macro m(x: Int) -> Int { 0 } fn f() -> Int { comptime { m!(false) } }",
        "fn f() -> Int { comptime { if true { 0 } else { false } } }",
        "fn f() -> Bool { comptime { false && 1 } }",
    ] {
        reject(src, "SHK-T001");
    }
    reject("macro m(x: Int, x: Int) -> Int { x }", "SHK-N002");
    reject(
        "macro m(x: Int) -> Int { x } fn f() -> Int { m!() }",
        "SHK-T002",
    );
}

#[test]
fn arithmetic_traps_are_diagnostics_with_source_spans() {
    for body in [
        "9223372036854775807 + 1",
        "-9223372036854775808 / -1",
        "-9223372036854775808 % -1",
        "-(-9223372036854775808)",
        "42 / 0",
        "1 << -1",
        "1 >> 64",
    ] {
        let src = format!("fn f() -> Int {{ comptime {{ {body} }} }}");
        let err = parse(&src).unwrap_err();
        assert_eq!(err.code, "SHK-C003", "{err:?}");
        assert_eq!(&src[err.span.start..err.span.end], body);
        let (tree, diagnostics) = parse_recovering(&src, 4);
        assert_eq!(tree.text(&src), src);
        assert_eq!(diagnostics[0].span.file, 4);
    }
}

#[test]
fn linked_origins_keep_definition_application_and_argument_distinct() {
    let src = "import math\nfn main() { math.f(0); }";
    let lib =
        "// 割り算\r\nmacro inv(x: Int) -> Int { 1 / x }\r\npub fn f(n: Int) -> Int { inv!(n) }";
    let program = load(src, |_, _| Ok(lib.into())).unwrap();
    let origin = &program.expansions[0];
    let decl = origin.definition.name.span;
    assert_eq!((origin.call.file, decl.file), (1, 1));
    assert_eq!(&lib[origin.call.start..origin.call.end], "inv!(n)");
    assert_eq!(&lib[decl.start..decl.end], "inv");
    let err = check(&program).unwrap().run(&mut vec![]).unwrap_err();
    assert_eq!(err.code, "SHK-R002");
    assert_eq!(&lib[err.span.start..err.span.end], "1 / x");
    let bad = lib.replace("inv!(n)", "inv!(false)");
    let program = load(src, |_, _| Ok(bad.clone())).unwrap();
    let err = check(&program).err().unwrap();
    assert_eq!((err.code, err.span.file), ("SHK-T001", 1));
    assert_eq!(&bad[err.span.start..err.span.end], "false");
}

#[test]
fn depth_and_size_limits_include_materialized_templates() {
    // Root block, 62 binary expressions and a literal on the longest path.
    let src = format!("comptime {{ {}1 }}", "1 + ".repeat(62));
    assert!(matches!(
        parse_expression(&src).unwrap().kind,
        ExprKind::Lit(Literal::Int(63))
    ));
    reject(
        &format!("fn f() -> Int {{ comptime {{ {}1 }} }}", "1 + ".repeat(65)),
        "SHK-C002",
    );
    reject(
        &format!("macro m() -> Int {{ {}0 }}", "let n = 1; ".repeat(4095)),
        "SHK-C002",
    );
    let mut src = "macro m0() -> Int { 0 }\n".to_string();
    for i in 0..12 {
        src.push_str(&format!(
            "macro m{}() -> Int {{ m{i}!() + m{i}!() }}\n",
            i + 1
        ));
    }
    reject(&src, "SHK-C002");
    // Each call is small enough by itself, but copies consume a file-wide budget.
    let src = format!(
        "macro big() -> Int {{ {}0 }} fn f() {{ {} }}",
        "let n = 1; ".repeat(2048),
        "big!(); ".repeat(33)
    );
    reject(&src, "SHK-C002");
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn nested_comptime_can_start_near_the_parser_stack_limit() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            for count in 0..89 {
                let src = format!(
                    "fn f() -> Int {{ {}comptime {{ {}1 }}{} }}",
                    "(".repeat(count),
                    "1 + ".repeat(62),
                    ")".repeat(count)
                );
                parse(&src).unwrap();
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn bounded_strings_arrays_and_loops_fold_into_portable_literals() {
    let source = r#"
        fn main() effects { Console } {
            let labels: Array[String] = comptime {
                let base = " 東京 ".trim()
                let names = [base, base + "駅"]
                names.push(names[0] + "湾")
            }
            println(labels)
            println(comptime { let s = "東京"; s.len() * 10 + s.byte_len() })
            println(comptime { let flags = [false,true]; flags[1] && !flags[0] })
            println(comptime { let a: Array[Int] = []; a.is_empty() })
            println(comptime { "welcome".starts_with("we") && "welcome".ends_with("me") })
            println(comptime { "東京駅".contains("京") })
            println(comptime {
                let mut values: Array[Int] = []
                let mut i = 0
                while i < 5 {
                    values = values.push(i * i)
                    i += 1
                }
                values
            })
            println(comptime {
                let a = [3, 4, 5]
                let mut n = 0
                let mut sum = 0
                while n < a.len() {
                    sum += a[n]
                    n += 1
                }
                if true { sum } else { a[-1] }
            })
        }"#;
    assert_eq!(
        run(source),
        "[\"東京\", \"東京駅\", \"東京湾\"]\n26\ntrue\ntrue\ntrue\ntrue\n[0, 1, 4, 9, 16]\n12\n"
    );
    let expr = parse_expression(r#"comptime { ["x", "y" + "z"] }"#).unwrap();
    let ExprKind::Array(items) = expr.kind else {
        panic!("expected folded array")
    };
    assert!(matches!(&items[1].kind, ExprKind::Lit(Literal::String(v)) if v=="yz"));
    let p = parse(source).unwrap();
    check(&p).unwrap().lower().unwrap();
}

#[test]
fn evaluation_has_independent_size_work_and_fuel_limits() {
    for body in [
        "while true {}".to_owned(),
        "let mut i = 0; while i >= 0 { i += 1 }; i".to_owned(),
        r#"let mut s = "abc"; while true { s += s }; s"#.to_owned(),
        "let mut a: Array[Int] = []; while true { a = a.push(0) }; a".to_owned(),
        format!("[{}]", "1,".repeat(1025)),
        format!(r#""{}""#, "a".repeat(65537)),
        format!(r#"let a = "{}"; [a,a]"#, "a".repeat(32769)),
        format!(
            r#"let a = "{}"; let mut i=0; while i<100 {{ let n=a.len(); i+=1 }}; i"#,
            "x".repeat(65536)
        ),
    ] {
        let src = format!("comptime {{ {body} }}");
        assert_eq!(parse_expression(&src).unwrap_err().code, "SHK-C002");
    }
    for (body, code) in [
        ("[1, true]", "SHK-T001"),
        ("let a: Array[Bool] = [1]; a", "SHK-T001"),
        ("if true { 0 } else { [1, false][0] }", "SHK-T001"),
        ("[1][-1]", "SHK-C003"),
        ("[1][1]", "SHK-C003"),
        ("let a = 1; a = 0; a", "SHK-C001"),
        ("let mut x = 0; while false { x = read() }; x", "SHK-C001"),
        ("[1].push(false)", "SHK-T001"),
        ("[[1]]", "SHK-C001"),
    ] {
        let src = format!("comptime {{ {body} }}");
        assert_eq!(parse_expression(&src).unwrap_err().code, code, "{body}");
    }
}

fn execute_linked(program: &shiki_syntax::Program) -> String {
    let mut output = vec![];
    check(program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn exported_macro_uses_private_definition_helpers_and_retains_both_locations() {
    let entry = include_str!("../../../examples/imported-macro/main.shiki");
    let library = include_str!("../../../examples/imported-macro/packing.shiki");
    let program = load(entry, |name, file| {
        assert_eq!((name, file), ("packing", 1));
        Ok(library.into())
    })
    .unwrap();
    assert_eq!(execute_linked(&program), "40\n8\n7\n");
    assert_eq!(program.expansions.len(), 3);
    for site in &program.expansions[..2] {
        assert_eq!(site.reference.file, 0);
        assert_eq!(
            &entry[site.reference.start..site.reference.end],
            "box_size.round_up"
        );
        let decl = &site.definition.name;
        assert!(decl.public);
        assert_eq!(decl.span.file, 1);
        assert_eq!(&library[decl.span.start..decl.span.end], "round_up");
    }
    let nested = &program.expansions[2];
    assert_eq!(nested.call.file, 1);
    assert_eq!(nested.definition.name.text, "remainder");
    assert!(!nested.definition.name.public);
    assert_eq!(format_source(entry).unwrap(), entry);
    assert!(parse_recovering(entry, 0).1.is_empty());
    let formatted = format_source(library).unwrap();
    assert_eq!(formatted, library);
    // A standalone parse cannot accidentally turn a qualified macro into
    // an ordinary function call when no module resolver was provided.
    assert_eq!(parse(entry).unwrap_err().code, "SHK-I002");
}

#[test]
fn local_and_imported_macros_and_functions_keep_separate_namespaces() {
    let entry = r#"
        import math as m
        import math as other
        macro twice(x:Int)->Int { x+1 }
        macro private(x:Int)->Int { 0 }
        fn trace(n:Int)->Int effects { Console } { println(n); n }
        fn main() effects { Console } {
            let temp = 5
            println(m.twice!(trace(temp), trace(9)))
            println(twice!(temp))
            println(other.twice(temp))
            println(m.twice!(other.twice!(temp, 0), 0))
            println(temp)
        }"#;
    let library = r#"
        macro private(x:Int)->Int { x+x }
        pub macro twice(n:Int,unused:Int)->Int { let temp=private!(n); temp }
        pub fn twice(x:Int)->Int { x*3 }
    "#;
    let mut reads = 0;
    let p = load(entry, |_, _| {
        reads += 1;
        Ok(library.into())
    })
    .unwrap();
    assert_eq!(reads, 1);
    assert_eq!(execute_linked(&p), "5\n9\n10\n6\n15\n20\n5\n");
}

#[test]
fn imports_do_not_reexport_templates_and_packages_keep_distinct_identities() {
    let entry = r#"import left as a
        import right as b
        fn main() effects { Console } {
            println(comptime { a.next!(10) + b.next!(10) })
        }"#;
    let read = |package: usize, name: &str, _: usize| {
        Ok(match name {
            "lib" => "import helper as h\npub macro next(n:Int)->Int { h.offset!(n) }".to_string(),
            "helper" => format!("pub macro offset(n:Int)->Int {{ n+{package} }}"),
            _ => panic!("{name}"),
        })
    };
    let resolve = |from, name: &str| match name {
        "left" => (1, "lib".to_owned()),
        "right" => (2, "lib".to_owned()),
        _ => (from, name.to_owned()),
    };
    let p = shiki_syntax::load_package(entry, resolve, read).unwrap();
    assert_eq!(execute_linked(&p), "23\n");
    let e = shiki_syntax::load_package(&entry.replace("a.next!", "a.offset!"), resolve, read)
        .unwrap_err();
    assert_eq!((e.code, e.span.file), ("SHK-N001", 0));
}

#[test]
fn imported_macro_errors_and_expansion_cost_are_enforced_before_execution() {
    let source = "import size as s\nfn f()->Int { s.ceil!(1) }";
    for (module, code, file) in [
        ("macro ceil(n:Int)->Int { n }", "SHK-N004", 0),
        ("pub fn ceil(n:Int)->Int { n }", "SHK-N001", 0),
        ("pub macro ceil(n:Int)->Int { outside }", "SHK-C001", 1),
        (
            "pub macro ceil(n:Int)->Int { n } macro ceil(x:Int)->Int{x}",
            "SHK-N002",
            1,
        ),
        ("pub macro ceil()->Int { 0 }", "SHK-T002", 0),
        (
            "import size\npub macro ceil(n:Int)->Int { n }",
            "SHK-I003",
            1,
        ),
    ] {
        let d = load(source, |_, _| Ok(module.into())).unwrap_err();
        assert_eq!((d.code, d.span.file), (code, file), "{module}: {d:?}");
    }
    let typed = "pub macro ceil(n:Int)->Int { n+1 }";
    let bad = source.replace("!(1)", "!(false)");
    let p = load(&bad, |_, _| Ok(typed.into())).unwrap();
    let d = check(&p).err().unwrap();
    assert_eq!((d.code, d.span.file), ("SHK-T001", 0));
    assert_eq!(&bad[d.span.start..d.span.end], "false");
    let collision = format!("import other as s\n{source}");
    assert_eq!(
        load(&collision, |_, _| Ok(typed.into())).unwrap_err().code,
        "SHK-N002"
    );
    let huge = format!(
        "pub macro ceil(n:Int)->Int{{ {}n }}",
        "let x=0; ".repeat(2048)
    );
    let many = format!(
        "import size as s\nfn f() {{ {} }}",
        "s.ceil!(1); ".repeat(33)
    );
    let d = load(&many, |_, _| Ok(huge.clone())).unwrap_err();
    assert_eq!((d.code, d.span.file), ("SHK-C002", 0));
}

#[test]
fn standard_macros_are_available_at_runtime_and_inside_comptime() {
    let entry = r#"import std.numeric as num
        fn main() effects { Console } {
            let x = 11
            println(num.min_int!(x, 7))
            println(comptime { num.min_int!(8, -2) })
        }"#;
    let p = load(entry, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    assert_eq!(execute_linked(&p), "7\n-2\n");
}

#[test]
fn notebook_refreshes_folded_macros_when_library_snapshots_change() {
    let mut book = shiki_interpreter::Notebook::default();
    let source = r#"import lib as m
        macro local(x:Int)->Int { m.up!(x) }
        fn answer()->Int { comptime { local!(40) } }
    "#;
    for (n, status, result) in [
        (1, "computed", "41"),
        (1, "cached", "41"),
        (2, "computed", "42"),
    ] {
        let modules = [
            (
                "lib".to_owned(),
                "import util\npub macro up(x:Int)->Int{ util.add!(x) }".to_owned(),
            ),
            (
                "util".to_owned(),
                format!("pub macro add(x:Int)->Int{{ x+{n} }}"),
            ),
        ]
        .into_iter()
        .collect();
        let cells = book
            .update_with_modules(source, modules, &Default::default())
            .unwrap();
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].state, status);
        assert_eq!(cells[0].value.as_deref(), Some(result));
    }
}

#[test]
fn notebook_effect_runs_are_reused_only_under_the_same_key_and_policy() {
    use shiki_interpreter::{Notebook, NotebookOptions};
    let source = r#"import std.time as time
        async fn t() -> Int effects { Async, Clock } {
          (await time.monotonic_nanos()).unwrap_or(0)
        }
    "#;
    let mut book = Notebook::default();
    let mut step = |approved: bool, reuse: bool, policy: &[u8]| {
        let opts = NotebookOptions {
            approved: approved.then(|| "t".to_owned()).into_iter().collect(),
            reuse_effects: reuse,
            policy_fingerprint: policy.to_vec(),
            ..Default::default()
        };
        let cell = book.run(source, opts).unwrap().remove(0);
        (cell.state, cell.value)
    };
    let (state, first) = step(true, true, b"a");
    assert_eq!(state, "computed");
    assert_eq!(step(true, true, b"a"), ("cached", first.clone()));
    // A forced run replaces the last run instead of leaving it to come back.
    let (state, forced) = step(true, false, b"a");
    assert_eq!(state, "computed");
    assert_ne!(forced, first);
    assert_eq!(step(true, true, b"a"), ("cached", forced.clone()));
    // Another Policy never reuses a run made under the old one.
    let (state, other) = step(true, true, b"b");
    assert_eq!(state, "computed");
    assert_ne!(other, forced);
    assert_eq!(step(true, true, b"a").0, "computed");
    // Revoking approval forgets the run.
    assert_eq!(step(false, true, b"a"), ("approval_required", None));
    assert_eq!(step(true, true, b"a").0, "computed");
}
