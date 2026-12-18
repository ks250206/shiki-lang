//! Batched differential checks for ADR 0278.
#[path = "selfhost/literal.rs"]
mod literal;
#[path = "selfhost/program.rs"]
mod program;
use program::*;
use shiki_syntax::{format_source, parse_syntax};

#[test]
fn program_and_formatting_corpus() {
    let mut paths = vec![];
    for folder in ["examples", "tests/conformance", "compiler"] {
        shiki_files(&root().join(folder), &mut paths);
    }
    paths.sort();
    let mut cases = paths
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>();
    cases.extend(
        [
            "",
            "\u{feff}// 日本語\r\nfn 足す(x:Int)->Int{x+1}\r\n",
            "fn f(){let x=1; x**2+3*4}",
            "fn f() -> Int { const X: Int = comptime { 2 }; comptime { 1 } + X }",
            "macro m(x: Int) -> Int {x}\nfn f(){fn g(){m!(1)};g()}",
            "pub(pkg) fn f() -> Int { 1i64 }",
            "pub(pkg) struct S { pub(pkg) x: Int }\npub(pkg) type X = Int\npub(pkg) const V: Int = 1",
            "pub(pkg) trait T { @no_alloc fn f(self: Self) -> Int }",
            "lemma fn reflexive(x: Int) ensures x == x { }",
            "pub import geo.{Point}\npub type T = Int\npub trait A {}\npub const K: Int = 1",
            "extern \"C\" fn f(x: Int) -> Int effects { Unsafe }",
            "fn f(){\n// ---492---\n// ===source===\n1\n}",
            "trait X { const Y: Int }\nimpl S { const Y: Int = 1 }",
            "fn f(){match x{Some(y) if y>0=>y,_=>-1,}}",
            "fn f(){r#\"test\"#[0..<2]}",
        ]
        .map(String::from),
    );
    let actual = std::thread::scope(|scope| {
        let jobs = cases
            .chunks(cases.len().div_ceil(8))
            .map(|chunk| {
                scope.spawn(move || {
                    run(
                        chunk,
                        r#"let program = parser.parse_syntax(s).unwrap()
let tree = program.cst
let report = ast.describe_program(program).concat(ast.describe_tree(tree)).join("\n") + "\n"
println(report.len())
print(report)
match fmt.format_tree(s,tree) {
 Ok(output) => {
   if output != s { assert fmt.format_source(output).unwrap() == output }
   println(output.len())
   print(output)
 },
 Err(d) => panic(ast.diagnostic(d)),
}"#,
                    )
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<String>()
    });
    let mut parts = actual.as_str();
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
    let mut failures = vec![];
    for (i, s) in cases.iter().enumerate() {
        let name = paths.get(i);
        let expected = format_source(s).unwrap_or_else(|d| panic!("{name:?} {d:?}"));
        let program = parse_syntax(s).unwrap();
        assert_eq!(format_source(&expected).unwrap(), expected, "{name:?}");
        let before = describe_program_without_spans(&program);
        let after = describe_program_without_spans(&parse_syntax(&expected).unwrap());
        if before != after {
            let n = before
                .lines()
                .zip(after.lines())
                .take_while(|(a, b)| a == b)
                .count();
            failures.push(format!(
                "{name:?} AST at {n}: {:?} vs {:?}",
                before.lines().nth(n),
                after.lines().nth(n)
            ));
        }
        let decls = frame(&mut parts);
        let got = frame(&mut parts);
        let mut reference = describe_program(&program, s);
        dump(&program.cst, &mut 0, &mut reference);
        if decls != reference {
            let first = decls
                .lines()
                .zip(reference.lines())
                .take_while(|(a, b)| a == b)
                .count();
            failures.push(format!(
                "{name:?} wanted {:?}, got {:?}",
                reference.lines().nth(first),
                decls.lines().nth(first)
            ));
        }
        if got != expected {
            failures.push(format!(
                "{name:?}: {}",
                got.chars().take(170).collect::<String>()
            ));
        }
    }
    assert!(parts.is_empty());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn syntax_and_recovery() {
    let mut cases = [
        "fn f(){let x = -9223372036854775809}",
        "fn f(){let x = 1.0e999}",
        r#"fn f(){match x { "\q" => 0 }}"#,
        "fn f(){foo(1,}",
        "fn f(){let x = (1 + ; let y = ; 2}",
        "fn f(){let x = foo(1, ; let y = ; 2}",
        "fn f(){foo(1 ; let y = ; 2}",
        "fn f(){let x = [}",
        "fn f(){let x = (}",
        "fn f(){let x = fn(x) }",
        "fn f(){fn(x: Int) -> {}}",
        "fn f(){fn(x y) {x}}",
        "fn f(){async fn(a: Int) {a}}",
        "fn f(){for i xs {}}",
        "fn f(){for i in xs }",
        "fn f(){a[]}",
        "fn f(){ (1 2) }",
        "fn f(){else}",
        "fn f(){let x = (1}",
        "fn f(){let x = [1, 2}",
        "fn f(){if x {} else 1}",
        "fn f(){1 = 2}",
        "fn f(){a.}",
        "fn f(){S {x:}}",
        "fn f(){match x { A => 1 B => 2 }}",
        "fn f(){let x: Int foo = 1}",
        "fn f(x: Int",
        "fn f[]() {}",
        "struct S[] {}",
        "enum E[X: Ord] { X }",
        "enum E { A B }",
        "struct S { x: Int y: Int }",
        "pub import geo",
        "import a.{}",
        r#"struct S { @json(rename = "\q") x: Int }"#,
        "struct 123 {}",
        "struct S { x: }",
        "enum E { 123 }",
        "const X: Int =",
        "const X = 1",
        "impl X { fn f() { let x = ; } }",
        "impl X { fn a() {} garbage fn b() {} }",
        "fn f(x: Int, y) {}",
        "fn f() -> Array[] {}",
        "fn f() { x = ; }",
        "fn f() { 1 2 }",
        "fn f() { (1 + ) }",
        "fn f() { a + b + }",
        "fn f() { 1 + / 2 }",
        "fn f() { foo(1, , 2) }",
        "fn f() { match x { A => 1 + } }",
        "fn f() { if { 1 } }",
        "fn f() { \"\\q\" }",
        "fn f() { \"\\|\" }",
        "fn f() { let x = foo([1, (2, 3\n}\nfn g() { let y = ; }",
        "fn f() { let a = ; let b = 1 + / 2; let c = (1 + ); 3 }",
        "async fn f() {}",
        "fn f() {}\nimport a",
        "@doc(\"a\") fn f() {}",
        "macro id[T](x: T) {x}",
        "fn f() where T: X {}",
        "fn f(){foo([1,2",
        "fn f(){if x {let y = foo([1",
        "fn f(){let x = ; let y = ; 2}\nfn g(){let z = ; 3}",
        "fn f(x:) {}\nfn g(y:) {}\nfn ok(){}",
        "fn f(){if x {let y = ; 2} else {let z = ; 3}}",
        "fn f(){match x {A if => 1, B => 2}}",
        "fn f(){match x {A 1, B => 2}}",
        "impl X { fn f(x:) {} }\nfn ok(){}",
        "trait T { fn f(x:) }\nfn ok(){}",
        "impl X { bogus }\nfn ok(){}",
        "trait T { bogus }\nfn ok(){}",
        "fn f(x: Array[]) {}\nfn ok(){}",
        "fn f(){let x: Array[Option[]] = y; 1}",
        "fn f(){let x = fn(a:) {a}; 1}",
        "fn f(){let Some(,) = x; 1}",
        "fn f(){match x { Some(,) => 1 }}",
        "fn f() requires x + {1}",
        "fn f() ensures",
        "fn f(){let x = [1, (2",
        "fn f(){let x = ; 1}\nfn g(){foo([",
        "fn f(){comptime {x}}",
        "fn f(){x+=1; y}",
        "fn f(){a.b[0]=v}",
        "fn f(){for x in xs {f(x)}}",
        "fn f(){loop {break}}",
        "fn f(){let Some(x)=a else {return};x}",
        "fn f(){P{x:1,y}}",
        "fn f(){foo[Int](x)}",
        "fn f(){if a {let x = ;x} else {b}}",
        "fn f(){fn(x:) {x}}",
        "fn f(){if a {let x = ; 2};3}",
        "fn f(){let x = ((1",
        "fn f(){if a { f(1",
        "fn f(){let x: Array[] = a}",
        "fn f() requires {1}",
        "fn f(){match x {A => 1, B => }}",
        "fn f(){a+b*c}",
        "fn f(x: Int) -> Int { x ** 2 ** 3 }",
        "fn f(){(a+b)*c}",
        "fn f(){foo(x, y)[0]?}",
        "fn f(){let x=1; x+2}",
        "fn f(){-a + !b}",
        "fn f(){a ?? b}",
        "fn f(){a..<b}",
        "fn f(){a && b || c}",
        "fn f(){a==>b==>c}",
        "fn f(){let x = ; let y = ; 1}",
        "fn let() {}\nfn ok() {}",
        "fn f(){",
        "fn f(x:) {}\nfn ok(){}",
        "garbage\nfn ok(){}",
        "fn 日本(){let x = }",
        "fn f(){=; let y = ; 1}",
        "fn f(){let x: = 1; 2}",
        "fn f(x) {}",
        "fn f(){let x; 2}",
        "fn f(){*; 2}",
        "fn f(){match x { A => , B => 2 }}",
        "fn f(){let = 1; let y = ; 2}",
        "fn f(){let if = 1; 2}",
        "fn f(){1} // λ\nfn g(){let x = }",
        "fn f(){x.b(c).d}",
        "fn f(x: Array[Option[Int]]) -> Option[Int] { x[0] }",
        "fn f(){if a { b } else { c }}",
        "fn f(){match x { Some(y) if y>0 => y, _ => 0 }}",
        "fn f(){match x { A | B => 1, _ => 0 }}",
        "fn f(){x is Some(y)}",
        "fn f(){1 +* 2; 3}",
        "fn f(){1 + }",
        "fn f()",
        "fn f() -> {}",
        "fn f(){let x = 1 + ; 2}",
        "fn f(){3} /*",
        "fn f(){let x: Int = 1; x}",
        "fn f(){let (a,b) = pair; b}",
        "fn f(){fn(x: Int) -> Int { x + 1 }}",
        "fn f(x: Int) -> Int requires x > 0 ensures result > x {x+1}",
        "fn f(){defer { clean() }; 2}",
        "fn f(){errdefer { clean() }; 2}",
    ]
    .map(String::from)
    .to_vec();
    cases.push(format!("fn f(){{{}0{}}}", "(".repeat(100), ")".repeat(100)));
    let actual = run(
        &cases,
        r#"println("---492---")
let tree = parser.parse_recovering(s)
for line in ast.describe_tree(tree) { println(line) }
match fmt.format_source(s) {
  Ok(_) => println("ok"),
  Err(d) => println(ast.diagnostic(d)),
}"#,
    );
    let mut failures = vec![];
    assert_eq!(actual.matches("---492---\n").count(), cases.len());
    for (s, got) in cases.iter().zip(actual.split("---492---\n").skip(1)) {
        let (tree, ds) = shiki_syntax::parse_syntax_recovering(s, 0);
        assert_eq!(tree.text(s), *s);
        let mut want = String::new();
        dump(&tree, &mut 0, &mut want);
        for d in ds {
            want.push_str(&format!(
                "! {} {} {} {}\n",
                d.code,
                d.span.start,
                d.span.end,
                literal::escape(&d.message)
            ));
        }
        match format_source(s) {
            Ok(_) => want.push_str("ok\n"),
            Err(d) => want.push_str(&format!(
                "! {} {} {} {}\n",
                d.code,
                d.span.start,
                d.span.end,
                literal::escape(&d.message)
            )),
        }
        if got != want {
            failures.push(format!("{s:?}\nwant {want}got {got}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn normalized_pratt_ast() {
    let mut sources = vec![];
    for term in [
        "S { x: 1 }",
        "S { x: 1, .. }",
        "B[Int] { v: 1 }",
        "fn(a: Int, b) { a }",
        "fn(a, b: Int) { a }",
        "fn(a, b) -> Int { a }",
        "match s { [a, ..rest, b] => 1, [..a,b,c] => 2, [a,b,c] => 3 }",
        r#"match s { "a" .. ("b" .. rest) => 1, _ => 0 }"#,
        r#"format("\u{1f600}{x}")"#,
        "let x = 1; x + 2",
        "if ready { a } else { b }",
        "match x { Some(y) if y > 0 => y, _ => 0 }",
        "for x in xs { f(x) }",
        "while x { break }",
        "fn(x: Int) -> Int { x + 1 }",
        "[1, 2, 3]",
        "foo[Int](x)",
        "a+b*c",
        "a-b-c",
        "a**b**c",
        "!x||y&&z",
        "a??b",
        "a ?? b",
        "a..<b",
        "-a + !b",
        "f(x,y)[0]?",
        "a.b(c).d",
        "a+b<<c&d^e|f",
        "a<b && c!=d",
        "日本+α*β",
        "true && false",
        "f(-42, 17u8, 0.25, 'λ', \"日本\")",
    ] {
        let source = format!("fn f(){{{term}}}");
        sources.push(source.clone());
        sources.push(format_source(&source).unwrap());
    }
    let actual = run(
        &sources,
        r#"println("---492---")
for line in ast.expressions(parser.parse_syntax(s).unwrap()) { println(line) }"#,
    );
    let mut parts = actual.split("---492---\n").skip(1);
    for source in sources {
        let p = parse_syntax(&source).unwrap();
        let mut expected = String::new();
        expression(&p.functions[0].body, &mut expected);
        assert_eq!(parts.next(), Some(expected.as_str()), "{source}");
    }
    assert!(parts.next().is_none());
}

// Compare the entire syntax AST, including default and generated bodies,
// pre-comptime inputs, attributes, and proofs. CST trivia and source maps
// deliberately change when formatting. Pretty Debug puts Span fields on
// separate lines, so replacing them never rewrites string literal contents.
fn describe_program_without_spans(p: &shiki_syntax::Program) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for section in [
        &p.module as &dyn std::fmt::Debug,
        &p.imports,
        &p.aliases,
        &p.structs,
        &p.enums,
        &p.traits,
        &p.templates,
        &p.impls,
        &p.functions,
        &p.operations,
        &p.proofs,
        &p.consts,
        &p.syntax,
    ] {
        let raw = format!("{section:#?}");
        let mut lines = raw.lines();
        while let Some(line) = lines.next() {
            let line = line.trim_start();
            writeln!(out, "{line}").unwrap();
            if line.ends_with("Span {") {
                for field in ["file: ", "start: ", "end: "] {
                    assert!(lines.next().unwrap().trim_start().starts_with(field));
                }
            }
        }
    }
    out
}

// The production formatter checks local macro resolution via module_info.
// Inspect mode deliberately accepts an unresolved invocation.
#[test]
fn unexpanded_macro() {
    let source = "fn f(){x!(1)}";
    let actual = run(
        &[source.to_owned()],
        "for line in ast.describe_tree(parser.parse_recovering(s)) { println(line) }",
    );
    let (tree, diagnostics) = shiki_syntax::parse_syntax_recovering(source, 0);
    assert!(diagnostics.is_empty());
    let mut expected = String::new();
    dump(&tree, &mut 0, &mut expected);
    assert_eq!(actual, expected);
}
