//! The normalized `Program` dump shared by the self-hosting differential
//! tests (ADR 0278, ADR 0293) and the batched Shiki driver.
#![allow(dead_code)]
use super::literal::{self, describe_literal};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A Shiki string literal holding exactly `text`.
pub fn shiki_string(text: &str) -> String {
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

pub fn shiki_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            shiki_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "shiki") {
            out.push(path);
        }
    }
}

pub fn run(cases: &[String], body: &str) -> String {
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
import comptime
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

pub fn effects(row: &shiki_syntax::EffectRow) -> String {
    format!(
        "{}|{}",
        row.labels.iter().cloned().collect::<Vec<_>>().join(","),
        row.tail.as_deref().unwrap_or("")
    )
}
pub fn type_list(types: &[shiki_syntax::Type]) -> String {
    format!(
        "[{}]",
        types.iter().map(type_text).collect::<Vec<_>>().join(",")
    )
}
pub fn type_text(t: &shiki_syntax::Type) -> String {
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

pub fn theorem_text(t: &shiki_syntax::Theorem) -> String {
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

pub fn bound_lines(bounds: &[(shiki_syntax::Name, shiki_syntax::Name)]) -> String {
    let mut out = String::new();
    for (g, t) in bounds {
        out.push_str(&format!(
            "bound {} {} {} trait {} {} {}\n",
            g.text, g.span.start, g.span.end, t.text, t.span.start, t.span.end
        ));
    }
    out
}

pub fn generic_lines(params: &[shiki_syntax::TypeParam]) -> String {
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
pub fn attributes(program: &shiki_syntax::Program, source: &str, out: &mut String) {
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

pub fn describe_program(program: &shiki_syntax::Program, source: &str) -> String {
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
    // After comptime (ADR 0293) the macros are expanded and gone.
    for (item, _) in program.syntax.iter().flat_map(|s| &s.macros) {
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
    let Some(syntax) = &program.syntax else {
        return reference;
    };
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

pub fn dump(tree: &shiki_syntax::Cst, pos: &mut usize, out: &mut String) {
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

pub fn ident(n: &shiki_syntax::Name) -> String {
    if n.text == "@tuple" {
        return n.text.clone();
    }
    format!("{} {} {}", n.text, n.span.start, n.span.end)
}

pub fn pattern(p: &shiki_syntax::Pattern, out: &mut String) {
    use shiki_syntax::PatKind::*;
    let tag = match &p.kind {
        Wild => "Wild".into(),
        Bind(n) => format!("Bind {}", ident(n)),
        Lit(shiki_syntax::Literal::Unit) => "Lit unit".into(),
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

pub fn statement(stmt: &shiki_syntax::Statement, out: &mut String) {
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

pub fn expression(e: &shiki_syntax::Expr, out: &mut String) {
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
