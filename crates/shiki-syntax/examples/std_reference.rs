//! The guide reads public declarations from the same Shiki sources the linker uses.
use serde_json::{Value, json};
use shiki_syntax::{Function, Kind, Name, lex, parse, standard_module};
use std::{collections::BTreeMap, fs};

fn is_banner(text: &str) -> bool {
    !text.is_empty()
        && (text.starts_with("---")
            || text.starts_with("===")
            || text.chars().all(|c| c == '-' || c == '='))
}

/// Collect contiguous `//` doc comment lines directly preceding a 1-indexed declaration line.
fn doc_above(lines: &[&str], decl_line: usize) -> String {
    if decl_line <= 1 {
        return String::new();
    }
    let mut collected = vec![];
    let mut i = decl_line - 1;
    while i > 0 {
        i -= 1;
        let trimmed = lines[i].trim();
        if collected.is_empty() && trimmed.starts_with('@') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("//") else {
            break;
        };
        let text = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
        if is_banner(text) {
            break;
        }
        collected.push(text);
    }
    collected.reverse();
    collected.join("\n").trim().to_owned()
}

/// Collect the optional top-of-file overview comment directly after `module std.<name>`.
fn module_doc(lines: &[&str]) -> String {
    let Some(mod_idx) = lines
        .iter()
        .position(|l| l.trim_start().starts_with("module "))
    else {
        return String::new();
    };
    let mut i = mod_idx + 1;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    let mut out = vec![];
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let Some(rest) = trimmed.strip_prefix("//") else {
            break;
        };
        let text = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
        if is_banner(text) {
            break;
        }
        out.push(text);
        i += 1;
    }
    // Only treat the comment as module-level if followed by a blank line or `import`,
    // otherwise it belongs to the first declaration.
    if i < lines.len() {
        let next = lines[i].trim();
        if !next.is_empty() && !next.starts_with("import ") && !next.starts_with("// ---") {
            return String::new();
        }
    }
    out.join("\n").trim().to_owned()
}

fn describe(module: &str, src: &str) -> Value {
    let p = parse(src).unwrap();
    assert_eq!(p.module.as_deref(), Some(module));
    let tokens = lex(src).unwrap();
    let lines: Vec<&str> = src.lines().collect();
    let mut entries = vec![];
    let decl_line =
        |span_start: usize| src[..span_start].bytes().filter(|&b| b == b'\n').count() + 1;
    let entry = |name: &Name,
                 key: String,
                 kind: &str,
                 owner: Option<&str>,
                 signature: String,
                 members: Vec<String>,
                 effects: Vec<String>| {
        let line = decl_line(name.span.start);
        let doc = doc_above(&lines, line);
        let mut obj = json!({
            "name": key,
            "kind": kind,
            "signature": signature,
            "line": line,
            "doc": doc,
        });
        if let Some(o) = owner {
            obj["owner"] = json!(o);
        }
        if !members.is_empty() {
            obj["members"] = json!(members);
        }
        if !effects.is_empty() {
            obj["effects"] = json!(effects);
        }
        obj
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
        entry(
            name,
            name.text.clone(),
            kind,
            None,
            signature,
            fields,
            vec![],
        )
    };
    let mut public_struct_sigs: BTreeMap<String, (String, Vec<String>, bool)> = BTreeMap::new();
    for s in p.structs.iter().filter(|s| s.name.public) {
        let mut fields = s
            .fields
            .iter()
            .filter(|(n, _)| n.public)
            .map(|(n, _)| member(n))
            .collect::<Vec<_>>();
        let all_public = s.fields.len() == fields.len();
        if !all_public {
            fields.push("…".into());
        }
        let header = src[s.name.span.start..]
            .split_once('{')
            .unwrap()
            .0
            .trim_end()
            .to_owned();
        public_struct_sigs.insert(s.name.text.clone(), (header, fields.clone(), all_public));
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
            "macro",
            None,
            format!("macro {header}"),
            vec![],
            vec![],
        ));
    }
    let mut function = |owner: Option<&Name>, f: &Function| {
        if !f.name.public || f.test {
            return;
        }
        let name = &f.name;
        if let Some(type_name) = name.text.strip_suffix("@try_from") {
            // Synthesized checked-record constructor from a struct `invariant`.
            if let Some((header, fields, all_public)) = public_struct_sigs.get(type_name)
                && *all_public
            {
                let signature = format!(
                    "fn try_from({}) -> Result[{header}, String]",
                    fields.join(", ")
                );
                let line = decl_line(name.span.start);
                let obj = json!({
                    "name": format!("{type_name}.try_from"),
                    "kind": "method",
                    "owner": type_name,
                    "signature": signature,
                    "line": line,
                    "doc": "不変条件（invariant）を検査して値を構築します。",
                });
                entries.push(obj);
            }
            return;
        }
        let signature = src[name.span.start..f.body.span.start].trim_end();
        let prefix = if f.lemma {
            "lemma fn"
        } else if f.ghost {
            "ghost fn"
        } else if f.asynchronous {
            "async fn"
        } else {
            "fn"
        };
        let kind = match (owner.is_some(), f.asynchronous) {
            (true, true) => "async_method",
            (true, false) => "method",
            (false, true) => "async_fn",
            (false, false) => "fn",
        };
        let key = match owner {
            Some(t) => format!("{}.{}", t.text, name.text),
            None => name.text.clone(),
        };
        let effects: Vec<String> = f.effects.labels.iter().cloned().collect();
        entries.push(entry(
            name,
            key,
            kind,
            owner.map(|t| t.text.as_str()),
            // Allocation-free kernels keep their attribute (ADR 0106).
            format!(
                "{}{prefix} {signature}",
                if f.no_alloc { "@no_alloc " } else { "" }
            ),
            vec![],
            effects,
        ));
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
    json!({"entries": entries, "imports": imports, "doc": module_doc(&lines)})
}

/// Every bundled source with its module name: `std/math.shiki` is `std.math`
/// and `std/proof/int.shiki` is `std.proof.int`.
fn standard_files() -> Vec<String> {
    fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
        for file in fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
            if path.is_dir() {
                walk(&path, &format!("{prefix}.{stem}"), out);
            } else if path.extension().is_some_and(|ext| ext == "shiki") {
                out.push(format!("{prefix}.{stem}"));
            }
        }
    }
    let mut names = vec![];
    walk(
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/std")),
        "std",
        &mut names,
    );
    names.sort();
    names
}

fn main() {
    let mut modules = BTreeMap::new();
    for name in standard_files() {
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
    let names = standard_files();
    assert_eq!(names.len(), shiki_syntax::STANDARD_MODULES.len());
    let lemmas = module("std.proof.int");
    let lemma = lemmas
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "abs_nonneg")
        .unwrap();
    // A lemma's facts are its contract, shown with the signature.
    let signature = lemma["signature"].as_str().unwrap();
    assert!(signature.starts_with("lemma fn abs_nonneg(x: Int)\n  ensures abs(x) >= 0"));
    // Allocation-free kernels keep their attribute (ADR 0106).
    let linalg = module("std.linalg");
    let norm = linalg
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Matrix.frobenius_norm")
        .unwrap();
    assert!(
        norm["signature"]
            .as_str()
            .unwrap()
            .starts_with("@no_alloc fn frobenius_norm(")
    );
    for name in names {
        let src = standard_module(&name).unwrap();
        let desc = describe(&name, src);
        for item in desc["entries"].as_array().unwrap() {
            let item_name = item["name"].as_str().unwrap();
            let sig = item["signature"].as_str().unwrap().trim();
            assert!(
                !item_name.contains('@'),
                "{name}: leaked internal {item_name}"
            );
            assert!(
                sig != "fn" && sig != "async fn" && !sig.is_empty(),
                "{name}.{item_name}: empty signature"
            );
        }
    }
}
