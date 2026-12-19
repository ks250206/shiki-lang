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
            "fn f(x: Option[Int]) -> Int { if x is Some(y) { 1 } else { 0 } }",
            "fn f(x: Option[Int]) { while x is Some(y) {} }\nfn g(x: Option[Int]) -> Int { if x is None { 1 } else { 0 } }",
            "import m\nfn f() { m.Box[Int] { v: 1 } }",
            "trait Show { fn show(self: Self) -> String }\nimpl[A, B] Show for (A, B) { fn show(self: Self) -> String { \"p\" } }",
            "trait A {}\ntrait C: A + Eq { fn f(self: Self) }",
            "fn f(g: fn(Int) -> Int effects { Console }) effects { Console } { g(1) }",
            "fn f(x: dyn Show + Eq, y: Tensor[F64, 2, 3], z: Quantity[F64, Meter]) {}",
            "fn f() { let g = fn(x: Int) -> Int effects { Console } { x }; g(1) }",
            "theorem t(n: Nat, a: Matrix[Nat, 2, n]): n + 0 == n by { simp; exact h(n) }\naxiom ax(n: Nat): n == n",
            "fn f(x: Int) -> Int { x |> g(1) }",
            "fn f(){format(\"{x:>w$} {0:0w$} {{a}} {y:?} {y} {z+1}\")}",
            "fn f(){format(r#\"\\u{1f600}{x}\"#)}",
            "pub(pkg) fn f() {}\n@no_alloc\nfn g() {}\nimpl X { @no_alloc fn h(self: Self) {} }",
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

fn effects(row: &shiki_syntax::EffectRow) -> String {
    format!(
        "{}|{}",
        row.labels.iter().cloned().collect::<Vec<_>>().join(","),
        row.tail.as_deref().unwrap_or("")
    )
}
fn type_list(types: &[shiki_syntax::Type]) -> String {
    format!(
        "[{}]",
        types.iter().map(type_text).collect::<Vec<_>>().join(",")
    )
}
fn type_text(t: &shiki_syntax::Type) -> String {
    use shiki_syntax::Type::*;
    let named = |kind: &str, n: &shiki_syntax::Name| {
        format!("{kind} {} {} {}", n.text, n.span.start, n.span.end)
    };
    match t {
        Named(n, args) => format!("{}{}", named("type", n), type_list(args)),
        Projection(n) => named("projection", n),
        Const(v, s) => format!("nat {v} {} {}", s.start, s.end),
        Tensor(dtype, dims, s) => format!(
            "Tensor {dtype:?} Tensor {} {}{}",
            s.start,
            s.end,
            type_list(dims)
        ),
        Numeric(n) => n.to_string(),
        Function(params, result, row) => format!(
            "fn {}{}->{}!{}",
            row.async_callback,
            type_list(params),
            type_text(result),
            effects(row)
        ),
        Dyn(bounds, _) => format!(
            "dyn {}",
            bounds
                .iter()
                .map(|n| named("bound", n))
                .collect::<Vec<_>>()
                .join("+")
        ),
    }
}

fn theorem_text(t: &shiki_syntax::Theorem) -> String {
    use shiki_syntax::{Atom, Equality, ProofType};
    fn sum(terms: &[Atom]) -> String {
        terms
            .iter()
            .map(|term| match term {
                Atom::Nat(n) => n.to_string(),
                Atom::Var(n) => n.text.clone(),
                Atom::Length(n) => format!("{} . len ( )", n.text),
                Atom::Dimension(n, rows) => {
                    format!("{} . {} ( )", n.text, if *rows { "rows" } else { "cols" })
                }
                Atom::Element(n, i) => format!("{} [ {} ]", n.text, i.text),
                Atom::Cell(n, i, j) => format!("{} [ {} {} ]", n.text, i.text, j.text),
            })
            .collect::<Vec<_>>()
            .join(" + ")
    }
    fn equality(eq: &Equality) -> String {
        format!("{} == {}", sum(&eq.0), sum(&eq.1))
    }
    let mut words = vec![];
    if !t.binders.is_empty() {
        words.push("(".to_owned());
        for (name, ty) in &t.binders {
            words.push(format!("{} :", name.text));
            words.push(match ty {
                ProofType::Nat => "Nat".to_owned(),
                ProofType::Matrix(r, c) => format!("Matrix [ Nat {} {} ]", sum(r), sum(c)),
                ProofType::Vector(n) => format!("Vector [ Nat {} ]", sum(n)),
                ProofType::Fin(n) => format!("Fin [ {} ]", sum(n)),
                ProofType::Evidence(eq) => equality(eq),
            });
        }
        words.push(")".to_owned());
    }
    words.push(format!(": {}", equality(&t.goal)));
    if let Some(script) = &t.script {
        words.push("by".to_owned());
        for tactic in script {
            words.push(tactic.op.text.clone());
            if let Some(target) = &tactic.target {
                words.push(target.text.clone());
            }
            if !tactic.args.is_empty() {
                words.push("(".to_owned());
                words.extend(tactic.args.iter().map(|a| a.text.clone()));
                words.push(")".to_owned());
            }
        }
    }
    words.join(" ")
}

fn bound_lines(bounds: &[(shiki_syntax::Name, shiki_syntax::Name)]) -> String {
    let mut out = String::new();
    for (g, t) in bounds {
        out.push_str(&format!(
            "bound {} {} {} trait {} {} {}\n",
            g.text, g.span.start, g.span.end, t.text, t.span.start, t.span.end
        ));
    }
    out
}

fn generic_lines(params: &[shiki_syntax::TypeParam]) -> String {
    let mut out = String::new();
    for g in params {
        let kind = if g.constant { "const" } else { "generic" };
        out.push_str(&format!(
            "{kind} {} {} {}\n",
            g.name.text, g.name.span.start, g.name.span.end
        ));
    }
    out
}

macro_rules! signature {
    ($f:expr) => {{
        let f = $f;
        let mut reference = generic_lines(&f.generics);
        for (i, (n, ty)) in f.params.iter().enumerate() {
            reference.push_str(&format!(
                "param {} {} {} {}\n",
                n.text,
                n.span.start,
                n.span.end,
                type_text(ty)
            ));
            if f.is_local_param(i) {
                reference.push_str(&format!("local {i}\n"));
            }
        }
        reference.push_str(&format!(
            "params {} async {} -> {} !{}\n",
            f.params.len(),
            f.asynchronous,
            f.result
                .as_ref()
                .map(type_text)
                .unwrap_or_else(|| "-".into()),
            effects(&f.effects)
        ));
        reference
    }};
}

// Rust keeps the interpreted attributes in several different tables. Use
// the lossless CST for spelling, argument order and spans. Pattern @ is
// represented by PatKind::At rather than an attribute.
fn attributes(program: &shiki_syntax::Program, source: &str, out: &mut String) {
    let cst = &program.cst;
    let owners = program
        .structs
        .iter()
        .flat_map(|s| std::iter::once(&s.name).chain(s.fields.iter().map(|(n, _)| n)))
        .chain(
            program
                .enums
                .iter()
                .flat_map(|e| std::iter::once(&e.name).chain(e.variants.iter().map(|(n, _)| n))),
        )
        .chain(
            program
                .traits
                .iter()
                .flat_map(|t| t.methods.iter().map(|m| &m.name)),
        )
        .chain(program.functions.iter().map(|f| &f.name))
        .chain(
            program
                .impls
                .iter()
                .flat_map(|i| i.methods.iter().map(|m| &m.name)),
        )
        // Synthesized methods can have a derive argument as their span.
        // Only source declarations and fields can own source attributes.
        .filter(|n| {
            source
                .get(n.span.start..n.span.end)
                .is_some_and(|spelling| !spelling.is_empty() && n.text.ends_with(spelling))
        })
        .map(|n| n.span.start)
        .collect::<std::collections::BTreeSet<_>>();
    use shiki_syntax::{Element, Kind};
    fn collect(node: &shiki_syntax::Cst, out: &mut Vec<shiki_syntax::Token>) {
        for child in &node.children {
            match child {
                Element::Node(n) if !matches!(n.kind, "Pattern" | "OrPattern") => collect(n, out),
                Element::Token(t) if !matches!(t.kind, Kind::Trivia | Kind::Newline) => {
                    out.push(*t)
                }
                _ => (),
            }
        }
    }
    let mut tokens = vec![];
    collect(cst, &mut tokens);
    let mut iter = tokens.into_iter().peekable();
    while let Some(token) = iter.next() {
        if token.text(source) != "@" {
            continue;
        }
        let key = iter.next().unwrap();
        let owner = owners
            .range(key.span.end..)
            .next()
            .expect("attribute owner");
        out.push_str(&format!("owner {owner}\n"));
        out.push_str(&format!(
            "attribute {} {} {}\n",
            key.text(source),
            key.span.start,
            key.span.end
        ));
        if iter.next_if(|t| t.text(source) == "(").is_none() {
            continue;
        }
        let mut level = 1;
        for arg in iter.by_ref() {
            let text = arg.text(source);
            match text {
                "(" => level += 1,
                ")" => level -= 1,
                "," => continue,
                _ => (),
            }
            if level == 0 {
                break;
            }
            out.push_str(&format!(
                "argument {} {} {}\n",
                literal::escape(text),
                arg.span.start,
                arg.span.end
            ));
        }
    }
}

fn describe_program(program: &shiki_syntax::Program, source: &str) -> String {
    let mut reference = String::new();
    if let Some(path) = &program.module {
        reference.push_str(&format!("module {path}\n"));
    }
    for (s, origin) in &program.synthetic {
        reference.push_str(&format!(
            "synthetic {} {} {} {}\n",
            s.start, s.end, origin.start, origin.end
        ));
    }
    fn named(reference: &mut String, kind: &str, n: &shiki_syntax::Name) {
        reference.push_str(&format!(
            "{kind} {} {} {}\n",
            n.text, n.span.start, n.span.end
        ));
    }
    for span in &program.suffixed {
        reference.push_str(&format!("i64 {} {}\n", span.start, span.end));
    }
    attributes(program, source, &mut reference);
    for item in &program.imports {
        reference.push_str(&format!(
            "reexport {}\n",
            item.names.iter().any(|n| n.public)
        ));
        named(
            &mut reference,
            &format!("import {}", item.path),
            &item.alias,
        );
        for n in &item.names {
            named(&mut reference, "symbol", n);
        }
    }
    for item in &program.aliases {
        reference.push_str(&format!(
            "visibility {} {}\n",
            item.name.public,
            program.package_visible.contains(&item.name.span)
        ));
        named(
            &mut reference,
            &format!("alias {}", type_text(&item.target)),
            &item.name,
        );
        reference.push_str(&generic_lines(&item.generics));
    }
    for item in &program.structs {
        reference.push_str(&format!(
            "visibility {} {}\n",
            item.name.public,
            program.package_visible.contains(&item.name.span)
        ));
        named(&mut reference, "struct", &item.name);
        reference.push_str(&generic_lines(&item.generics));
        reference.push_str(&format!(
            "struct-flags {} {}\n",
            item.name.public, item.affine
        ));
        reference.push_str(&bound_lines(&item.bounds));
        if let Some(layout) = &item.bitfield {
            let endian = match layout.big_endian {
                Some(true) => "Be",
                Some(false) => "Le",
                None => "",
            };
            reference.push_str(&format!(
                "bitfield {:?}{endian} {}\n",
                layout.backing, layout.msb0
            ));
            for slot in &layout.fields {
                reference.push_str(&format!(
                    "slot {} {} {}\n",
                    slot.name, slot.width, slot.shift
                ));
            }
        }
        for (field, ty) in &item.fields {
            named(
                &mut reference,
                &format!(
                    "field {} {} {}",
                    field.public,
                    program.package_visible.contains(&field.span),
                    type_text(ty)
                ),
                field,
            );
        }
    }
    for item in &program.enums {
        reference.push_str(&format!(
            "visibility {} {}\n",
            item.name.public,
            program.package_visible.contains(&item.name.span)
        ));
        named(&mut reference, "enum", &item.name);
        reference.push_str(&generic_lines(&item.generics));
        reference.push_str(&format!("enum-public {}\n", item.name.public));
        for (v, args) in &item.variants {
            named(&mut reference, &format!("variant {}", type_list(args)), v);
        }
    }
    for item in &program.traits {
        reference.push_str(&format!(
            "visibility {} {}\n",
            item.name.public,
            program.package_visible.contains(&item.name.span)
        ));
        named(&mut reference, "trait", &item.name);
        reference.push_str(&generic_lines(&item.generics));
        for n in &item.supertraits {
            named(&mut reference, "super", n);
        }
        for n in &item.associated {
            named(&mut reference, "associated", n);
        }
        for m in &item.methods {
            named(
                &mut reference,
                &format!("prototype {}", m.no_alloc),
                &m.name,
            );
            reference.push_str(&signature!(m));
        }
        for m in &item.defaults {
            named(&mut reference, "default", &m.name);
            reference.push_str(&signature!(m));
        }
    }
    for item in &program.operations {
        named(&mut reference, "effect", &item.name);
        reference.push_str(&signature!(item));
    }
    for item in &program.consts {
        reference.push_str(&format!(
            "visibility {} {}\n",
            item.name.public,
            program.package_visible.contains(&item.name.span)
        ));
        named(
            &mut reference,
            &format!("const {}", type_text(&item.ty)),
            &item.name,
        );
    }
    for item in &program.proofs {
        named(
            &mut reference,
            &format!("proof {}", theorem_text(item)),
            &item.name,
        );
    }
    for (item, _) in &program.syntax.as_ref().unwrap().macros {
        named(&mut reference, "macro", &item.name);
        reference.push_str(&signature!(item));
    }
    for f in &program.functions {
        named(&mut reference, "fn", &f.name);
        reference.push_str(&signature!(f));
    }
    for item in &program.impls {
        reference.push_str(&generic_lines(&item.generics));
        named(&mut reference, "impl", &item.target);
        if let Some(n) = &item.interface {
            named(
                &mut reference,
                if item.derived { "derive" } else { "interface" },
                n,
            );
        }
        reference.push_str(&format!(
            "interface-args {}\n",
            type_list(&item.interface_args)
        ));
        reference.push_str(&bound_lines(&item.bounds));
        for (key, ty) in &item.associated {
            named(
                &mut reference,
                &format!("associated {}", type_text(ty)),
                key,
            );
        }
        for m in &item.methods {
            reference.push_str(&format!(
                "method {} {} {}\n",
                m.name.text, m.name.span.start, m.name.span.end
            ));
            reference.push_str(&signature!(m));
        }
    }
    let syntax = program.syntax.as_ref().unwrap();
    for f in program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .chain(program.traits.iter().flat_map(|t| &t.defaults))
    {
        reference.push_str(&format!(
            "flags {} {} {} {} {}\n",
            program.package_visible.contains(&f.name.span),
            f.no_alloc,
            f.lemma,
            f.extern_c,
            f.test
        ));
        reference.push_str(&format!(
            "body {} public {} ghost {} generator {} requires {} ensures {} decreases {}\n",
            f.name.text,
            f.name.public,
            f.ghost,
            f.generator,
            f.requires.len(),
            f.ensures.len(),
            f.decreases.is_some()
        ));
        reference.push_str(&bound_lines(&f.bounds));
        for eq in &f.equations {
            let (g, t, k) = (&eq.param, &eq.interface, &eq.item);
            reference.push_str(&format!(
                "equation {} {} {} trait {} {} {} item {} {} {} {}\n",
                g.text,
                g.span.start,
                g.span.end,
                t.text,
                t.span.start,
                t.span.end,
                k.text,
                k.span.start,
                k.span.end,
                type_text(&eq.ty)
            ));
        }
        for c in f.requires.iter().chain(&f.ensures).chain(&f.decreases) {
            expression(c, &mut reference);
        }
        expression(&f.body, &mut reference);
    }
    let mut hooks = syntax
        .macro_calls
        .iter()
        .map(|s| ("macro-call", s))
        .chain(syntax.comptime_blocks.iter().map(|s| ("comptime", s)))
        .collect::<Vec<_>>();
    hooks.sort_by_key(|(_, s)| s.end);
    for (kind, s) in hooks {
        reference.push_str(&format!("{kind} {} {}\n", s.start, s.end));
    }
    for (m, e) in &syntax.macros {
        reference.push_str(&format!("macro-body {}\n", m.name.text));
        expression(e, &mut reference);
    }
    for (n, e) in &syntax.initializers {
        reference.push_str(&format!("init {}\n", n.text));
        expression(e, &mut reference);
    }
    reference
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
        "impl X for 123 {}",
        "impl X for Y[] {}",
        "impl X for Y[1 + ] {}",
        "impl (123 +) {}",
        "impl Foo.123 {}",
        "impl[T] Foo.Bar[T] for (Int, T) {}",
        "trait T: 123 { fn f(self: Self) }",
        "trait T: A + { fn f(self: Self) }",
        "trait T: A + B[Int] { fn f(self: Self) }",
        "fn f() effects { 123 } {}",
        "fn f() effects { Unknown } {}",
        "fn f() effects { Console, Console } {}",
        "trait T { fn f(self: Self) effects { 123 } }",
        "trait T { fn f(self: Self) effects { Unknown } }",
        "trait T { fn f(self: Self) effects { Console, Console } }",
        "fn f(g: fn() -> Int effects { 123 }) {}",
        "fn f(g: fn() -> Int effects { Unknown }) {}",
        "fn f(g: fn() -> Int effects { Console, Console }) {}",
        "fn f() { fn() effects { 123 } { 1 } }",
        "fn f() { fn() effects { Unknown } { 1 } }",
        "fn f() { fn() effects { Console, Console } { 1 } }",
        "fn f(x: dyn Foo + 123) {}",
        "fn f(x: A.123) {}",
        "fn f(x: Quantity[garbage]) {}",
        "fn f(x: Tensor[]) {}",
        "fn f() { foo(a:) }",
        "fn f() { foo(1: 2) }",
        "fn f() { foo(a: b: c) }",
        "fn f(x: Int = comptime { 1 }) -> Int { x }",
        "fn f() { comptime { 1 } |> m!(2) }",
        "theorem 123 : x == x",
        "describe 123 { }",
        "fn f(x: Option[Int]) -> Int { if x is Some(y) { 1 } else { 0 } }",
        "fn f() { while x is Some(y) {} }",
        "fn f() requires \"\\q\" == \"\" { 1 }",
        "fn f() { S { x: \"\\q\" + 1 } }",
        "struct S { x: Int = \"\\q\" + 1 }",
        "struct S { x: Int = ; y: String = }",
        "struct S { x: Int",
        "struct S(Int",
        "enum E { A",
        "const X: Int = (1 + 2",
        "type T = (Int,",
        "import a.{b",
        "trait T { fn f(self: Self)",
        "impl X { fn f(self: Self) { 1 }",
        "trait T { fn a(x:)\nfn b(y:) }",
        "fn f() { async fn g() {} }",
        "fn f() { fn g(x:) {} 1 }",
        "pub(foo) fn f() {}",
        "pub() fn f() {}",
        "@no_alloc(1) fn f() {}",
        "@no_alloc struct S {}",
        "struct S { @no_alloc x: Int }",
        "enum E { @doc(\"a\") A }",
        "enum E { @json(rename = \"\\q\") A }",
        "trait T { @test fn f(self: Self) }",
        "impl X { @test fn f(self: Self) {} }",
        "impl X { @doc(\"a\") fn f(self: Self) {} }",
        "impl X { @json(rename = \"\\q\") fn f(self: Self) {} }",
        "fn f() { format(r#\"\\u{1f600}{x}\"#) }",
        "fn f() { m.Box[Int] { v: 1 } }",
        "import m\nfn f() { m.Box[Int] { v: 1 } }",
        "fn f() { S { x 1 } }",
        "import a.{b as c}",
        "pub import a.*",
        "import a b",
        "fn f() effects { Consle } {}",
        "fn f() effects { Console Clock } {}",
        "fn f(g: fn() -> Int effects { Console | e }) effects { Console | e } {}",
        "fn f() -> Int effects { | e } { 1 }",
        "fn f(g: fn() -> Int effects { | e }) {}",
        "theorem t(n: Nat): n == n by { bogus }",
        "theorem t(n: Nat): n == n by { exact }",
        "fn f(x: (Int,)) {}",
        "fn f(x: (Int Int)) {}",
        "struct S[const N: Nat] {}\nfn f(x: S[4294967296]) {}",
        "fn f(x: async fn() -> Int) {}",
        "fn f(x: Tensor[I32, 2]) {}",
        "fn f(x: Quantity[F32, Meter]) {}",
        "fn f(x: Quantity[F64, Meter^]) {}",
        "fn f(x: dyn Show[Int]) {}",
        "import a.{b,\n c}\nfn f() {}",
        "pub(pkg x) fn f() {}",
        "trait T[U: Eq] {}",
        "fn f(){ if x is Some(y) && y > 0 { 1 } else { 2 } }",
        "@tset fn f() {}",
        "fn f(){ match x { Some(\"\\q\", y z) => 1 } }",
        "impl[T] Box[T] { fn f[T](self: Self) {} }",
        "impl Show for Box[Int] {}",
        "impl[T] Show for T[Int] {}",
        "trait T[const N: Nat] {}",
        "trait T[Self] {}",
        "trait T[U] { fn f[U](self: Self) }",
        "trait T { fn f[V: Eq](self: Self, x:) }",
        "impl[T] Show for Box[T] { fn f[U: Eq](self: Self) {} }",
        "impl[T] Show for Box[T] { fn f[T](self: Self) {} }",
        "fn f(g: fn() -> Int effects { Console | e }) effects { Console | r } {}",
        "fn f(g: fn() -> Int effects { Console | e }) {}",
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

fn ident(n: &shiki_syntax::Name) -> String {
    if n.text == "@tuple" {
        return n.text.clone();
    }
    format!("{} {} {}", n.text, n.span.start, n.span.end)
}

fn pattern(p: &shiki_syntax::Pattern, out: &mut String) {
    use shiki_syntax::PatKind::*;
    let tag = match &p.kind {
        Wild => "Wild".into(),
        Bind(n) => format!("Bind {}", ident(n)),
        Lit(v) => format!("Lit {}", describe_literal(Ok(v.clone()))),
        Variant(n, parts) => {
            for part in parts {
                pattern(part, out)
            }
            format!("Variant {} {}", ident(n), parts.len())
        }
        Struct(n, fields, rest) => {
            for (_, part) in fields {
                pattern(part, out)
            }
            format!(
                "Record {} {rest} [{}]",
                ident(n),
                fields
                    .iter()
                    .map(|(k, _)| k.text.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        At(n, part) => {
            pattern(part, out);
            format!("At {}", ident(n))
        }
        Or(parts) => {
            for part in parts {
                pattern(part, out)
            }
            format!("Or {}", parts.len())
        }
        Range(lo, hi, inclusive) => {
            pattern(lo, out);
            pattern(hi, out);
            format!("Range {inclusive}")
        }
        Slice(before, mid, after) => {
            for part in before {
                pattern(part, out)
            }
            if let Some(mid) = mid {
                pattern(mid, out)
            }
            for part in after {
                pattern(part, out)
            }
            format!("Slice {} {} {}", before.len(), mid.is_some(), after.len())
        }
        StrPrefix(text, part) => {
            pattern(part, out);
            format!("StrPrefix {}", literal::escape(text))
        }
    };
    out.push_str(&format!("Pat {tag} {} {}\n", p.span.start, p.span.end));
}

fn statement(stmt: &shiki_syntax::Statement, out: &mut String) {
    use shiki_syntax::{Place, Statement::*};
    let tag = match stmt {
        Let {
            name,
            mutable,
            local,
            annotation,
            value,
        } => {
            if let Some(ty) = annotation {
                out.push_str(&format!("annotation {}\n", type_text(ty)))
            }
            expression(value, out);
            format!("Let {} {local} {mutable}", ident(name))
        }
        Bind(p, annotation, value) => {
            pattern(p, out);
            if let Some(ty) = annotation {
                out.push_str(&format!("annotation {}\n", type_text(ty)))
            }
            expression(value, out);
            "Bind".into()
        }
        Assign(n, path, op, value) => {
            out.push_str(&format!("Var {} {} {}\n", n.text, n.span.start, n.span.end));
            for place in path {
                match place {
                    Place::Index(i) => {
                        expression(i, out);
                        out.push_str("place index\n")
                    }
                    Place::Field(n) => out.push_str(&format!("place field {}\n", n.text)),
                }
            }
            expression(value, out);
            format!("Assign {op}")
        }
        Assert(v) => {
            expression(v, out);
            "Assert".into()
        }
        Discard(v) => {
            expression(v, out);
            "Discard".into()
        }
    };
    out.push_str(&format!("Stmt {tag}\n"));
}

fn expression(e: &shiki_syntax::Expr, out: &mut String) {
    use shiki_syntax::ExprKind::*;
    let tag = match &e.kind {
        Var(n) => format!("Var {}", n.text),
        Lit(shiki_syntax::Literal::Unit) => "Lit unit".into(),
        Lit(v) => format!("Lit {}", describe_literal(Ok(v.clone()))),
        Block(stmts, tail) => {
            for stmt in stmts {
                statement(stmt, out)
            }
            if let Some(t) = tail {
                expression(t, out)
            }
            format!("Block {}", stmts.len() + usize::from(tail.is_some()))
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
            for t in &n.type_args {
                out.push_str(&format!("annotation {}\n", type_text(t)))
            }
            for arg in args {
                expression(arg, out)
            }
            format!("Call {} {}", ident(n), n.type_args.len() + args.len())
        }
        Method(a, n, args) => {
            expression(a, out);
            for arg in args {
                expression(arg, out)
            }
            format!("Method {} {}", ident(n), 1 + args.len())
        }
        Field(a, n) => {
            expression(a, out);
            format!("Field {}", ident(n))
        }
        Apply(a, args) => {
            expression(a, out);
            for arg in args {
                expression(arg, out)
            }
            format!("Apply {}", 1 + args.len())
        }
        Array(items) => {
            for item in items {
                expression(item, out)
            }
            format!("Array {}", items.len())
        }
        If(c, y, n) => {
            expression(c, out);
            expression(y, out);
            if let Some(n) = n {
                expression(n, out)
            }
            format!("If {}", 2 + usize::from(n.is_some()))
        }
        Match(subject, arms) => {
            expression(subject, out);
            for arm in arms {
                pattern(&arm.pattern, out);
                if let Some(g) = &arm.guard {
                    expression(g, out)
                }
                expression(&arm.body, out)
            }
            for arm in arms {
                out.push_str(&format!(
                    "arm {} {} {}\n",
                    arm.guard.is_some(),
                    arm.implicit,
                    arm.let_else
                ));
            }
            "Match".into()
        }
        While(c, spec, body) | For(_, c, spec, body) => {
            if let For(p, ..) = &e.kind {
                pattern(p, out)
            }
            expression(c, out);
            for inv in &spec.invariants {
                expression(inv, out)
            }
            if let Some(m) = &spec.decreases {
                expression(m, out)
            }
            expression(body, out);
            let kind = if matches!(e.kind, For(..)) {
                "For"
            } else {
                "While"
            };
            format!(
                "{kind} {:?} [{}] {} {}",
                spec.form,
                spec.label.as_ref().map_or("", |n| n.text.as_str()),
                spec.invariants.len(),
                spec.decreases.is_some()
            )
        }
        Break(label, v) => {
            if let Some(v) = v {
                expression(v, out)
            }
            label
                .as_ref()
                .map_or_else(|| "Break".into(), |n| format!("Break {}", n.text))
        }
        Continue(label) => label
            .as_ref()
            .map_or_else(|| "Continue".into(), |n| format!("Continue {}", n.text)),
        Return(v) => {
            if let Some(v) = v {
                expression(v, out)
            }
            format!("Return {}", usize::from(v.is_some()))
        }
        Closure(c) => {
            for (_, t) in &c.params {
                if let Some(t) = t {
                    out.push_str(&format!("annotation {}\n", type_text(t)))
                }
            }
            if let Some(t) = &c.result {
                out.push_str(&format!("annotation {}\n", type_text(t)))
            }
            expression(&c.body, out);
            for (n, ty) in &c.params {
                out.push_str(&format!(
                    "closure-param {} {} {} {}\n",
                    n.text,
                    n.span.start,
                    n.span.end,
                    ty.as_ref().map(type_text).unwrap_or_else(|| "-".into())
                ));
            }
            out.push_str(&format!(
                "closure-result {}\n",
                c.result
                    .as_ref()
                    .map(type_text)
                    .unwrap_or_else(|| "-".into())
            ));
            format!(
                "Closure {} {} !{}",
                c.effects.async_callback,
                c.from_use,
                effects(&c.effects)
            )
        }
        Struct(n, fields)
        | Validated(n, fields)
        | DefaultStruct(n, fields)
        | Update(n, fields, _) => {
            for (_, v) in fields {
                expression(v, out)
            }
            if let Update(_, _, base) = &e.kind {
                expression(base, out)
            }
            format!(
                "{} {}{} [{}]",
                match e.kind {
                    Struct(..) => "Struct",
                    Validated(..) => "Validated",
                    DefaultStruct(..) => "DefaultStruct",
                    _ => "Update",
                },
                ident(n),
                type_list(&n.type_args),
                fields
                    .iter()
                    .map(|(k, _)| k.text.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            )
        }
        Construct(ty, v, checked) => {
            expression(v, out);
            format!("Construct {ty} {checked}")
        }
        Quantifier(all, n, t, v) => {
            expression(v, out);
            format!("Quantifier {all} {} {}", n.text, type_text(t))
        }
    };
    out.push_str(&format!("{tag} {} {}\n", e.span.start, e.span.end));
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
        r##"format(r#"\u{1f600}{x}"#)"##,
        r#"format("{x:>w$} {0:0w$} {{a}} {y:?} {y}")"#,
        "if x is Some(y) { 1 } else { 0 }",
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
