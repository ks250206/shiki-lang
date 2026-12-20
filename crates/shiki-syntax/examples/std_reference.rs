//! The guide reads public declarations from the same Shiki sources the linker uses.
use serde_json::{Value, json};
use shiki_syntax::{Function, Kind, Name, lex, parse};
#[path = "../../shiki-interpreter/src/extra_std.rs"]
pub mod extra_std;
use extra_std::standard_module;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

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
        let Some(rest) = trimmed
            .strip_prefix("///")
            .or_else(|| trimmed.strip_prefix("//"))
        else {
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

/// Collect a trailing inline `// ...` comment on the same 1-indexed line (outside string/char literals).
fn inline_comment(lines: &[&str], line_num: usize) -> String {
    let Some(line) = line_num.checked_sub(1).and_then(|i| lines.get(i)) else {
        return String::new();
    };
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escape = false;
    let mut i = 0;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'/' && bytes[i + 1] == b'/' {
            let rest = &line[i + 2..];
            return rest.strip_prefix(' ').unwrap_or(rest).trim().to_owned();
        }
        i += 1;
    }
    String::new()
}

/// Prefer doc comments above the declaration, falling back to an inline trailing comment.
fn member_doc(lines: &[&str], decl_line: usize) -> String {
    let above = doc_above(lines, decl_line);
    if !above.is_empty() {
        return above;
    }
    inline_comment(lines, decl_line)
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
        let Some(rest) = trimmed
            .strip_prefix("///")
            .or_else(|| trimmed.strip_prefix("//"))
        else {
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

/// Split a parameter list `"a: Int, b: Array[F64]"` respecting brackets/parens/braces.
fn split_top_level(input: &str, sep: char) -> Vec<&str> {
    let mut out = vec![];
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in input.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                let piece = input[start..i].trim();
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Parse parameter list and return type from a function signature header
/// such as `foo[T: Ord](self: Self, x: T) -> Result[Int, String] effects { Async }`.
fn parse_sig_parts(header: &str) -> (Vec<Value>, Option<String>) {
    // Find the first `(` at bracket depth 0 (after optional `[generics]`).
    let mut depth = 0usize;
    let mut open = None;
    let mut close = None;
    for (i, ch) in header.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '(' if open.is_none() && depth == 0 => {
                open = Some(i);
                depth = 1;
            }
            '(' if open.is_some() => depth += 1,
            ')' if open.is_some() => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let (Some(open), Some(close)) = (open, close) else {
        return (vec![], None);
    };
    let params_str = header[open + 1..close].trim();
    let params = split_top_level(params_str, ',')
        .into_iter()
        .map(|part| {
            // Split on the first top-level `:`.
            let mut d = 0usize;
            let mut colon = None;
            for (i, ch) in part.char_indices() {
                match ch {
                    '(' | '[' | '{' => d += 1,
                    ')' | ']' | '}' => d = d.saturating_sub(1),
                    ':' if d == 0 => {
                        colon = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            if let Some(c) = colon {
                let pname = part[..c].trim();
                let pty = part[c + 1..].trim();
                json!({ "name": pname, "type": pty })
            } else {
                json!({ "name": part, "type": "" })
            }
        })
        .collect();

    let after = header[close + 1..].trim();
    let return_type = after.strip_prefix("->").map(|rest| {
        let rest = rest.trim();
        // Trim trailing `effects { ... }`, `requires ...`, `ensures ...`, `decreases ...`, `where ...`
        // at top-level bracket depth 0.
        let mut d = 0usize;
        let bytes = rest.as_bytes();
        let mut end = rest.len();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' | b'{' => d += 1,
                b')' | b']' | b'}' => d = d.saturating_sub(1),
                b'\n' if d == 0 => {
                    end = i;
                    break;
                }
                _ if d == 0 => {
                    let tail = &rest[i..];
                    if (i == 0 || bytes[i - 1].is_ascii_whitespace())
                        && (tail.starts_with("effects ")
                            || tail.starts_with("effects{")
                            || tail.starts_with("requires ")
                            || tail.starts_with("ensures ")
                            || tail.starts_with("decreases ")
                            || tail.starts_with("where "))
                    {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        rest[..end].trim().to_owned()
    });
    (params, return_type)
}

fn describe(module: &str, src: &str) -> Value {
    let p = parse(src).unwrap();
    assert_eq!(p.module.as_deref(), Some(module));
    let tokens = lex(src).unwrap();
    let lines: Vec<&str> = src.lines().collect();
    let mut entries = vec![];
    let decl_line =
        |span_start: usize| src[..span_start].bytes().filter(|&b| b == b'\n').count() + 1;

    // Collect trait implementations per target type and implementers per trait.
    let mut type_traits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut trait_implementers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let public_types: BTreeSet<String> = p
        .structs
        .iter()
        .filter(|s| s.name.public)
        .map(|s| s.name.text.clone())
        .chain(
            p.enums
                .iter()
                .filter(|e| e.name.public)
                .map(|e| e.name.text.clone()),
        )
        .collect();
    for imp in &p.impls {
        if let Some(iface) = &imp.interface {
            let (trait_key, trait_label) = if let Some((base, arg)) = iface.text.split_once('#') {
                (base.to_owned(), format!("{base}[{arg}]"))
            } else if !imp.interface_args.is_empty() {
                let args: Vec<&str> = imp
                    .interface_args
                    .iter()
                    .filter_map(|a| a.span().map(|sp| src[sp.start..sp.end].trim()))
                    .collect();
                let label = if args.is_empty() {
                    iface.text.clone()
                } else {
                    format!("{}[{}]", iface.text, args.join(", "))
                };
                (iface.text.clone(), label)
            } else {
                (iface.text.clone(), iface.text.clone())
            };
            type_traits
                .entry(imp.target.text.clone())
                .or_default()
                .insert(trait_label);
            if public_types.contains(&imp.target.text) {
                trait_implementers
                    .entry(trait_key)
                    .or_default()
                    .insert(imp.target.text.clone());
            }
        }
    }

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
        let mut fields = vec![];
        let mut field_details = vec![];
        for (n, _) in s.fields.iter().filter(|(n, _)| n.public) {
            let raw = member(n);
            let f_line = decl_line(n.span.start);
            let f_doc = member_doc(&lines, f_line);
            let (f_type, f_default) = if let Some((_, rhs)) = raw.split_once(':') {
                let rhs = rhs.trim();
                // Check if there is a top-level `=` for default value.
                let mut d = 0usize;
                let mut eq = None;
                for (idx, ch) in rhs.char_indices() {
                    match ch {
                        '(' | '[' | '{' => d += 1,
                        ')' | ']' | '}' => d = d.saturating_sub(1),
                        '=' if d == 0 => {
                            eq = Some(idx);
                            break;
                        }
                        _ => {}
                    }
                }
                if let Some(pos) = eq {
                    (
                        rhs[..pos].trim().to_owned(),
                        Some(rhs[pos + 1..].trim().to_owned()),
                    )
                } else {
                    (rhs.to_owned(), None)
                }
            } else {
                (String::new(), None)
            };
            let mut fobj = json!({
                "name": n.text,
                "type": f_type,
                "doc": f_doc,
            });
            if let Some(def) = f_default {
                fobj["default"] = json!(def);
            }
            field_details.push(fobj);
            fields.push(raw);
        }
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
        let mut obj = declaration("struct", &s.name, fields);
        obj["fields"] = json!(field_details);
        if !all_public {
            obj["hasPrivateFields"] = json!(true);
        }
        if s.affine {
            obj["affine"] = json!(true);
        }
        if let Some(ts) = type_traits.get(&s.name.text) {
            obj["traits"] = json!(ts.iter().collect::<Vec<_>>());
        }
        entries.push(obj);
    }
    for e in p.enums.iter().filter(|e| e.name.public) {
        let mut variant_strings = vec![];
        let mut variant_details = vec![];
        for (n, _) in &e.variants {
            let raw = member(n);
            let v_line = decl_line(n.span.start);
            let v_doc = member_doc(&lines, v_line);
            let payload = raw
                .strip_prefix(&n.text)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut vobj = json!({
                "name": n.text,
                "doc": v_doc,
            });
            if let Some(pay) = payload {
                vobj["payload"] = json!(pay);
            }
            variant_details.push(vobj);
            variant_strings.push(raw);
        }
        let mut obj = declaration("enum", &e.name, variant_strings);
        obj["variants"] = json!(variant_details);
        if e.affine {
            obj["affine"] = json!(true);
        }
        if let Some(ts) = type_traits.get(&e.name.text) {
            obj["traits"] = json!(ts.iter().collect::<Vec<_>>());
        }
        entries.push(obj);
    }
    for t in p.declared_traits().filter(|t| t.name.public) {
        let header = src[t.name.span.start..]
            .split_once('{')
            .unwrap()
            .0
            .trim_end();
        let line = decl_line(t.name.span.start);
        let doc = doc_above(&lines, line);
        let mut trait_methods = vec![];
        for m in &t.methods {
            let m_line = decl_line(m.name.span.start);
            let m_doc = doc_above(&lines, m_line);
            // Collect full signature starting from `async fn` / `fn` across lines,
            // preserving `effects { ... }` while stopping before a default method body `{`
            // or the next trait member / closing `}`.
            let start_tok = tokens.partition_point(|tok| tok.span.start < m.name.span.start);
            let fn_tok = tokens[..start_tok]
                .iter()
                .rposition(|tok| tok.text(src) == "fn")
                .unwrap_or(start_tok);
            let sig_start = if fn_tok > 0 && tokens[fn_tok - 1].text(src) == "async" {
                tokens[fn_tok - 1].span.start
            } else {
                tokens[fn_tok].span.start
            };
            let mut paren = 0usize;
            let mut bracket = 0usize;
            let mut seen_params = false;
            let mut in_effects = false;
            let mut sig_end = m.name.span.end;
            let mut idx = fn_tok;
            while idx < tokens.len() {
                let tok = &tokens[idx];
                match tok.text(src) {
                    "(" => {
                        paren += 1;
                        seen_params = true;
                    }
                    ")" => paren = paren.saturating_sub(1),
                    "[" => bracket += 1,
                    "]" => bracket = bracket.saturating_sub(1),
                    "effects" if paren == 0 && bracket == 0 && seen_params => {
                        in_effects = true;
                    }
                    "{" if paren == 0 && bracket == 0 && seen_params => {
                        if in_effects {
                            // Consume the entire `effects { ... }` clause as part of the signature.
                            while idx < tokens.len() && tokens[idx].text(src) != "}" {
                                sig_end = tokens[idx].span.end;
                                idx += 1;
                            }
                            if idx < tokens.len() {
                                sig_end = tokens[idx].span.end;
                            }
                            in_effects = false;
                            idx += 1;
                            continue;
                        }
                        break;
                    }
                    "fn" | "async" | "const" | "type" | "}"
                        if idx > fn_tok && paren == 0 && bracket == 0 && seen_params =>
                    {
                        break;
                    }
                    _ => {}
                }
                sig_end = tok.span.end;
                idx += 1;
            }
            let sig = src[sig_start..sig_end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let effects: Vec<String> = m.effects.labels.iter().cloned().collect();
            let (params, return_type) = parse_sig_parts(&sig);
            let mut mobj = json!({
                "name": m.name.text,
                "signature": sig,
                "line": m_line,
                "doc": m_doc,
                "params": params,
            });
            if let Some(rt) = return_type {
                mobj["returnType"] = json!(rt);
            }
            if !effects.is_empty() {
                mobj["effects"] = json!(effects);
            }
            if m.asynchronous {
                mobj["isAsync"] = json!(true);
            }
            if m.no_alloc {
                mobj["noAlloc"] = json!(true);
            }
            trait_methods.push(mobj);
        }
        let mut obj = json!({
            "name": t.name.text,
            "kind": "trait",
            "signature": format!("trait {header}"),
            "line": line,
            "doc": doc,
            "methods": trait_methods,
        });
        if !t.supertraits.is_empty() {
            obj["supertraits"] = json!(
                t.supertraits
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
            );
        }
        if !t.associated.is_empty() {
            obj["associated"] = json!(
                t.associated
                    .iter()
                    .map(|a| a.text.as_str())
                    .collect::<Vec<_>>()
            );
        }
        if let Some(imps) = trait_implementers.get(&t.name.text) {
            obj["implementers"] = json!(imps.iter().collect::<Vec<_>>());
        }
        entries.push(obj);
    }
    for c in p.consts.iter().filter(|c| c.name.public) {
        let line = decl_line(c.name.span.start);
        let doc = doc_above(&lines, line);
        let raw_line = lines.get(line - 1).copied().unwrap_or("").trim();
        let sig = raw_line.strip_prefix("pub ").unwrap_or(raw_line).to_owned();
        entries.push(json!({
            "name": c.name.text,
            "kind": "const",
            "signature": sig,
            "line": line,
            "doc": doc,
        }));
    }
    for a in p.aliases.iter().filter(|a| a.name.public) {
        let line = decl_line(a.name.span.start);
        let doc = doc_above(&lines, line);
        let raw_line = lines.get(line - 1).copied().unwrap_or("").trim();
        let sig = raw_line.strip_prefix("pub ").unwrap_or(raw_line).to_owned();
        entries.push(json!({
            "name": a.name.text,
            "kind": "type",
            "signature": sig,
            "line": line,
            "doc": doc,
        }));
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
    let mut function = |owner: Option<&Name>, trait_name: Option<&str>, f: &Function| {
        if (!f.name.public && trait_name.is_none()) || f.test {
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
                let (params, return_type) = parse_sig_parts(&signature);
                let line = decl_line(name.span.start);
                let mut obj = json!({
                    "name": format!("{type_name}.try_from"),
                    "kind": "method",
                    "owner": type_name,
                    "isStatic": true,
                    "signature": signature,
                    "params": params,
                    "line": line,
                    "doc": "不変条件（invariant）を検査して値を構築します。",
                    "docEn": "Validates the struct invariant and constructs a value.",
                });
                if let Some(rt) = return_type {
                    obj["returnType"] = json!(rt);
                }
                entries.push(obj);
            }
            return;
        }
        if name.text.contains("@default$") {
            return;
        }
        // Hoisted associated function (`Type@func`) or associated constant (`Type@@const#NAME`).
        if owner.is_none()
            && let Some((hoisted_owner, rest)) = name.text.split_once('@')
        {
            if !public_types.contains(hoisted_owner) {
                return;
            }
            if let Some(cname) = rest.strip_prefix("@const#") {
                let line = decl_line(name.span.start);
                let doc = doc_above(&lines, line);
                let header = src[name.span.start..f.body.span.start].trim_end();
                let header = header.strip_suffix('=').unwrap_or(header).trim_end();
                entries.push(json!({
                    "name": format!("{hoisted_owner}.{cname}"),
                    "kind": "const",
                    "owner": hoisted_owner,
                    "signature": format!("const {header}"),
                    "line": line,
                    "doc": doc,
                }));
                return;
            }
            let signature_body = src[name.span.start..f.body.span.start].trim_end();
            let prefix = if f.asynchronous { "async fn" } else { "fn" };
            let full_sig = format!(
                "{}{prefix} {signature_body}",
                if f.no_alloc { "@no_alloc " } else { "" }
            );
            let (params, return_type) = parse_sig_parts(&full_sig);
            let effects: Vec<String> = f.effects.labels.iter().cloned().collect();
            let mut obj = entry(
                name,
                format!("{hoisted_owner}.{rest}"),
                if f.asynchronous {
                    "async_method"
                } else {
                    "method"
                },
                Some(hoisted_owner),
                full_sig,
                vec![],
                effects,
            );
            obj["isStatic"] = json!(true);
            obj["params"] = json!(params);
            if let Some(rt) = return_type {
                obj["returnType"] = json!(rt);
            }
            entries.push(obj);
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
        let full_sig = format!(
            "{}{prefix} {signature}",
            if f.no_alloc { "@no_alloc " } else { "" }
        );
        let (params, return_type) = parse_sig_parts(&full_sig);
        let effects: Vec<String> = f.effects.labels.iter().cloned().collect();
        let mut obj = entry(
            name,
            key,
            kind,
            owner.map(|t| t.text.as_str()),
            // Allocation-free kernels keep their attribute (ADR 0106).
            full_sig,
            vec![],
            effects,
        );
        obj["params"] = json!(params);
        if let Some(rt) = return_type {
            obj["returnType"] = json!(rt);
        }
        if owner.is_some() && f.params.first().is_none_or(|(p, _)| p.text != "self") {
            obj["isStatic"] = json!(true);
        }
        if let Some(tn) = trait_name {
            obj["traitImpl"] = json!(tn);
        }
        if !f.requires.is_empty() {
            obj["requires"] = json!(
                f.requires
                    .iter()
                    .map(|e| src[e.span.start..e.span.end].trim())
                    .collect::<Vec<_>>()
            );
        }
        if !f.ensures.is_empty() {
            obj["ensures"] = json!(
                f.ensures
                    .iter()
                    .map(|e| src[e.span.start..e.span.end].trim())
                    .collect::<Vec<_>>()
            );
        }
        if let Some(dec) = &f.decreases {
            obj["decreases"] = json!(src[dec.span.start..dec.span.end].trim());
        }
        entries.push(obj);
    };
    for f in &p.functions {
        function(None, None, f);
    }
    let public_traits: BTreeSet<String> = p
        .declared_traits()
        .filter(|t| t.name.public)
        .map(|t| t.name.text.clone())
        .collect();
    for imp in &p.impls {
        if imp.derived {
            continue;
        }
        if p.type_names()
            .any(|n| n.public && n.text == imp.target.text)
        {
            let trait_name = imp
                .interface
                .as_ref()
                .filter(|iface| {
                    public_traits.contains(&iface.text)
                        || matches!(
                            iface.text.as_str(),
                            "Eq" | "Ord"
                                | "Hash"
                                | "Display"
                                | "Default"
                                | "Parse"
                                | "From"
                                | "TryFrom"
                                | "Add"
                                | "Sub"
                                | "Mul"
                                | "Div"
                                | "Rem"
                                | "Neg"
                                | "Index"
                                | "Iterator"
                        )
                })
                .map(|iface| iface.text.as_str());
            // Skip impl methods for private traits.
            if imp.interface.is_some() && trait_name.is_none() {
                continue;
            }
            for f in &imp.methods {
                function(Some(&imp.target), trait_name, f);
            }
        }
    }
    let imports = p
        .imports
        .iter()
        .filter(|i| public_module(&i.path))
        .map(|i| (&i.alias.text, &i.path))
        .collect::<BTreeMap<_, _>>();
    json!({"entries": entries, "imports": imports, "doc": module_doc(&lines)})
}

// Export codecs and font tables are implementation details. Keep them
// out of module navigation and the cross-links on the public exporter.
fn public_module(name: &str) -> bool {
    !name.starts_with("std.plot.export.")
}

/// Every bundled source with its module name: `std/math.shiki` is `std.math`
/// and `std/proof/int.shiki` is `std.proof.int`.
fn standard_files() -> Vec<String> {
    fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<String>) {
        for file in fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let name = format!("{prefix}.{stem}");
            if path.is_dir() {
                walk(&path, &name, out);
            } else if path.extension().is_some_and(|ext| ext == "shiki")
                && name != "std.sync_extensions"
                && public_module(&name)
            {
                out.push(name);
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
    let stats = module("std.stats");
    assert!(
        stats
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "Distribution" && e["kind"] == "trait"),
        "expected public trait Distribution in std.stats"
    );
    let autodiff = describe("std.autodiff", standard_module("std.autodiff").unwrap());
    assert!(autodiff["doc"].as_str().unwrap().contains("reverse-mode"));
    assert!(autodiff["entries"].as_array().unwrap().iter().any(|entry| {
        entry["name"] == "forward_diff" && entry["doc"].as_str().unwrap().starts_with("Return f(x)")
    }));
    let names = standard_files();
    let mut public: Vec<_> = extra_std::all_standard_modules()
        .map(|(name, _)| name)
        .filter(|name| public_module(name))
        .collect();
    public.sort_unstable();
    assert_eq!(names, public);
    assert!(
        module("std.plot.export")
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "encode")
    );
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
