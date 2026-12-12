//! The guide reads public declarations from the same Shiki sources the linker uses.
use serde_json::{Value, json};
use shiki_syntax::{Function, Kind, Name, lex, parse, standard_module};
use std::{collections::BTreeMap, fs};

fn describe(module: &str, src: &str) -> Value {
    let p = parse(src).unwrap();
    assert_eq!(p.module.as_deref(), Some(module));
    let tokens = lex(src).unwrap();
    let mut entries = vec![];
    let entry = |name: &Name, key: String, signature: String| {
        let line = src[..name.span.start].lines().count();
        json!({"name": key, "signature":signature, "line":line})
    };
    // A variant or field can itself contain tuples, functions and type parameters.
    let member = |n: &Name| {
        let mut depth = 0;
        let start = tokens.partition_point(|t| t.span.start < n.span.start);
        let mut end = n.span.start;
        let mut text = String::new();
        for t in &tokens[start..] {
            if matches!(t.kind, Kind::Trivia | Kind::Newline) {
                continue;
            }
            let word = t.text(src);
            match word {
                "," | "}" if depth == 0 => break,
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                _ => (),
            }
            if t.span.start > end {
                text.push(' ');
            }
            text.push_str(word);
            end = t.span.end;
        }
        text
    };
    let declaration = |kind: &str, name: &Name, fields: Vec<String>| {
        let header = src[name.span.start..].split_once('{').unwrap().0.trim_end();
        let signature = format!("{kind} {header} {{ {} }}", fields.join(", "));
        entry(name, name.text.clone(), signature)
    };
    for s in p.structs.iter().filter(|s| s.name.public) {
        let mut fields = s
            .fields
            .iter()
            .filter(|(n, _)| n.public)
            .map(|(n, _)| member(n))
            .collect::<Vec<_>>();
        if s.fields.len() != fields.len() {
            fields.push("…".into());
        }
        entries.push(declaration("struct", &s.name, fields));
    }
    for e in p.enums.iter().filter(|e| e.name.public) {
        entries.push(declaration(
            "enum",
            &e.name,
            e.variants.iter().map(|(n, _)| member(n)).collect(),
        ));
    }
    let info = shiki_syntax::module_info(src).unwrap();
    for name in info.macros.iter().filter(|n| n.public) {
        let header = src[name.span.start..].split_once('{').unwrap().0.trim_end();
        entries.push(entry(
            name,
            format!("{}!", name.text),
            format!("macro {header}"),
        ));
    }
    let mut function = |owner: Option<&Name>, f: &Function| {
        if !f.name.public || f.test {
            return;
        }
        let name = &f.name;
        let signature = src[name.span.start..f.body.span.start].trim_end();
        let prefix = if f.asynchronous { "async fn" } else { "fn" };
        let key = match owner {
            Some(t) => format!("{}.{}", t.text, name.text),
            None => name.text.clone(),
        };
        entries.push(entry(name, key, format!("{prefix} {signature}")));
    };
    for f in &p.functions {
        function(None, f);
    }
    for imp in &p.impls {
        if p.type_names()
            .any(|n| n.public && n.text == imp.target.text)
        {
            for f in &imp.methods {
                function(Some(&imp.target), f);
            }
        }
    }
    let imports = p
        .imports
        .iter()
        .map(|i| (&i.alias.text, &i.path))
        .collect::<BTreeMap<_, _>>();
    json!({"entries":entries,"imports":imports})
}

fn main() {
    let mut modules = BTreeMap::new();
    for file in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/std")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "shiki") {
            continue;
        }
        let name = format!("std.{}", path.file_stem().unwrap().to_str().unwrap());
        let src = standard_module(&name).expect("standard module must be registered");
        modules.insert(name.clone(), describe(&name, src));
    }
    println!("{}", json!(modules));
}

#[test]
fn keeps_overloads_effects_and_public_fields() {
    let module = |name| describe(name, standard_module(name).unwrap())["entries"].take();
    let frame = module("std.data");
    let entries = frame.as_array().unwrap();
    let table = entries.iter().find(|e| e["name"] == "DataFrame").unwrap();
    assert_eq!(
        table["signature"],
        "struct DataFrame { schema: Array[Field], rows: Int, … }"
    );
    assert!(!entries.iter().any(|e| e["name"] == "field"));
    assert!(
        module("std.env")[0]["signature"]
            .as_str()
            .unwrap()
            .contains("effects { Async, Environment }")
    );
    let exact = module("std.exact");
    for method in ["Rational.add", "BigFloat.add"] {
        assert!(
            exact
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == method)
        );
    }
}
