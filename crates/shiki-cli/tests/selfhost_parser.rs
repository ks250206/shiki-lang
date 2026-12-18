//! Batched differential checks for ADR 0278.
#[path = "selfhost/literal.rs"]
mod literal;
use literal::describe_literal;
use shiki_syntax::{format_source, parse_syntax};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A Shiki string literal holding exactly `text`.
fn shiki_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        if (' '..='~').contains(&c) && c != '\\' && c != '"' {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        }
    }
    out.push('"');
    out
}

fn shiki_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            shiki_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "shiki") {
            out.push(path);
        }
    }
}

fn run(cases: &[String], body: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(root().join("compiler")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki")
            && path.file_name().unwrap() != "main.shiki"
        {
            std::fs::copy(&path, dir.path().join(path.file_name().unwrap())).unwrap();
        }
    }
    let inputs = cases
        .iter()
        .map(|s| shiki_string(s))
        .collect::<Vec<_>>()
        .join(",\n");
    let path = dir.path().join("main.shiki");
    let driver = format!(
        r#"module main
import format as fmt
import parser
import ast
fn main() effects {{ Console }} {{
  let cases: Array[String] = [{inputs}]
  for s in cases {{
    {body}
  }}
}}"#
    );
    std::fs::write(&path, driver).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn formatting() {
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
                        r#"println("---492---")
let program = parser.parse_syntax(s).unwrap()
let tree = program.cst
for line in ast.signatures(program) { println(line) }
for n in tree.nodes {
  match n.kind {
    "Type" | "TupleType" | "Pattern" | "OrPattern" | "Primary" | "Expression" | "Block" | "Statement" | "Program" => (),
    _ => println(format("{} {} {}", n.kind, n.start, n.end)),
  }
}
println("===source===")
match fmt.format_tree(s,tree) {
 Ok(output) => {
   if output != s { assert fmt.format_source(output).unwrap() == output }
   print(output)
 },
 Err(d) => println(d),
}"#,
                    )
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<String>()
    });
    let mut parts = actual.split("---492---\n").skip(1);
    let mut failures = vec![];
    for (i, s) in cases.iter().enumerate() {
        let name = paths.get(i);
        let expected = format_source(s).unwrap_or_else(|d| panic!("{name:?} {d:?}"));
        let program = parse_syntax(s).unwrap();
        assert_eq!(
            shape(&program),
            shape(&parse_syntax(&expected).unwrap()),
            "{name:?}"
        );
        let (decls, got) = parts.next().unwrap().split_once("===source===\n").unwrap();
        let mut cursor = 0;
        let mut reference = String::new();
        let mut ranges = Vec::new();
        for child in &program.cst.children {
            match child {
                shiki_syntax::Element::Token(t) => cursor = t.span.end,
                shiki_syntax::Element::Node(n) => {
                    let start = cursor;
                    cursor += n.text(s).len();
                    if n.kind == "Function" {
                        ranges.push(start..cursor);
                    }
                }
            }
        }
        for f in &program.functions {
            if !f.name.text.contains('$')
                && (!ranges.iter().any(|r| r.contains(&f.name.span.start))
                    || f.name.text.contains('@'))
            {
                continue;
            }
            let mut named = |kind: &str, n: &shiki_syntax::Name| {
                reference.push_str(&format!(
                    "{kind} {} {} {}\n",
                    n.text, n.span.start, n.span.end
                ));
            };
            named("fn", &f.name);
            for g in &f.generics {
                named(if g.constant { "const" } else { "generic" }, &g.name);
            }
            for i in &f.local_params {
                reference.push_str(&format!("local {i}\n"));
            }
            reference.push_str(&format!(
                "params {} async {}\n",
                f.params.len(),
                f.asynchronous
            ));
        }
        for item in program.impls.iter().filter(|i| i.derived) {
            let interface = item.interface.as_ref().unwrap();
            reference.push_str(&format!(
                "derive {} {} {}\n",
                interface.text, interface.span.start, interface.span.end
            ));
            for m in &item.methods {
                reference.push_str(&format!(
                    "method {} {} {}\n",
                    m.name.text, m.name.span.start, m.name.span.end
                ));
            }
        }
        cursor = 0;
        for child in &program.cst.children {
            match child {
                shiki_syntax::Element::Token(t) => cursor = t.span.end,
                shiki_syntax::Element::Node(n) => {
                    let start = cursor;
                    cursor += n.text(s).len();
                    reference.push_str(&format!("{} {start} {cursor}\n", n.kind));
                }
            }
        }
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
    assert_eq!(parts.next(), None);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn dump(tree: &shiki_syntax::Cst, pos: &mut usize, out: &mut String) {
    use shiki_syntax::Element;
    let start = *pos;
    for child in &tree.children {
        match child {
            Element::Token(t) => {
                assert_eq!(*pos, t.span.start);
                *pos = t.span.end;
            }
            Element::Node(n) => dump(n, pos, out),
        }
    }
    out.push_str(&format!("{} {start} {pos}\n", tree.kind));
}

#[test]
fn syntax_and_recovery() {
    let mut cases = [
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
                d.code, d.span.start, d.span.end, d.message
            ));
        }
        match format_source(s) {
            Ok(_) => want.push_str("ok\n"),
            Err(d) => want.push_str(&format!(
                "! {} {} {} {}\n",
                d.code, d.span.start, d.span.end, d.message
            )),
        }
        if got != want {
            failures.push(format!("{s:?}\nwant {want}got {got}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn expression(e: &shiki_syntax::Expr, out: &mut String) {
    use shiki_syntax::ExprKind::*;
    let tag = match &e.kind {
        Var(n) => format!("Var {}", n.text),
        Lit(v) => format!("Lit {}", describe_literal(Ok(v.clone()))),
        Block(stmts, Some(tail)) if stmts.is_empty() => {
            expression(tail, out);
            "Block".into()
        }
        Binary(op, a, b) => {
            expression(a, out);
            expression(b, out);
            format!("Binary {op}")
        }
        Unary(op, a) => {
            expression(a, out);
            format!("Unary {op}")
        }
        Index(a, b) => {
            expression(a, out);
            expression(b, out);
            "Index".into()
        }
        Try(a) => {
            expression(a, out);
            "Try".into()
        }
        Call(n, args) => {
            for arg in args {
                expression(arg, out);
            }
            format!("Call {}", n.name.text)
        }
        Method(a, n, args) => {
            expression(a, out);
            for arg in args {
                expression(arg, out);
            }
            format!("Method {}", n.text)
        }
        Field(a, n) => {
            expression(a, out);
            format!("Field {}", n.text)
        }
        _ => panic!("unexpected expression {e:?}"),
    };
    out.push_str(&format!("{tag} {} {}\n", e.span.start, e.span.end));
}

#[test]
fn normalized_pratt_ast() {
    let mut sources = vec![];
    for term in [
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

// Compare expression traversal order and operators independently of offsets.
fn shape(program: &shiki_syntax::Program) -> Vec<String> {
    use shiki_syntax::ExprKind;
    let mut out = vec![];
    for f in program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .chain(program.traits.iter().flat_map(|t| &t.defaults))
    {
        f.body.any(&mut |e| {
            out.push(match &e.kind {
                ExprKind::Unary(op, _) => format!("unary {op}"),
                ExprKind::Binary(op, _, _) => format!("binary {op}"),
                ExprKind::Block(stmts, tail) => format!("block {} {}", stmts.len(), tail.is_some()),
                kind => format!("{:?}", std::mem::discriminant(kind)),
            });
            false
        });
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
