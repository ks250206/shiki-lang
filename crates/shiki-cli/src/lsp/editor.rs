//! All queries use the same project loader and open-buffer overlays as
//! diagnostics. Only an explicit shiki/proof request may invoke the solver.
use super::*;
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::{Function, RESERVED, Token};

fn tokens(text: &str) -> Option<Vec<Token>> {
    Some(
        lex(text)
            .ok()?
            .into_iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
            .collect(),
    )
}

fn functions(program: &Program) -> impl Iterator<Item = &Function> {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        // Generated layout code (ADR 0108) has no source to edit or prove.
        .filter(|f| !f.name.span.is_synthetic() && f.body.span.end > f.name.span.end)
}

fn valid_identifier(name: &str) -> bool {
    let Ok(tokens) = lex(name) else { return false };
    let [ident, _] = tokens.as_slice() else {
        return false;
    };
    ident.kind == Kind::Ident
        && ident.text(name) == name
        && !matches!(name, "_" | "self" | "Self" | "result")
        && !RESERVED.contains(&name)
}

impl Server {
    /// `textDocument/prepareRename` and `textDocument/rename`. A rename
    /// that cannot be done safely is an error with the reason, not null.
    pub(super) fn rename_request(&self, method: &str, params: &Value) -> Result<Value, String> {
        let path = file(params).ok_or("expected a file URI")?;
        let doc = self.docs.get(&path).ok_or("the document is not open")?;
        let cursor = offset(&doc.text, &params["position"]).ok_or("invalid position")?;
        let cursor = super::navigate::normalize(&doc.text, cursor);
        let mut loaded = Loaded::default();
        let blocked =
            |d: Diagnostic| format!("cannot rename while the file has errors: {}", d.message);
        let program = self.program(&path, &mut loaded).map_err(blocked)?;
        let checked = shiki_interpreter::check(&program).map_err(blocked)?;
        self.rename(&path, (&loaded, &program, &checked), cursor, method, params)
    }

    fn rename(
        &self,
        path: &Path,
        (loaded, program, checked): (&Loaded, &Program, &Checked<'_>),
        cursor: usize,
        method: &str,
        params: &Value,
    ) -> Result<Value, String> {
        let doc = &self.docs[path];
        let text = &doc.text;
        let nothing =
            || "there is no local variable, function, type or constant here to rename".to_owned();
        // Types and constants have no resolved uses (constants are folded
        // while parsing), so their uses are the identifier tokens that spell
        // them; the recheck below rejects a rename that changes meaning.
        let spelled = tokens(text).and_then(|tokens| {
            let token = *tokens
                .iter()
                .find(|t| t.kind == Kind::Ident && t.span.start <= cursor && cursor < t.span.end)?;
            let word = token.text(text);
            // These spans are of the program. The tokens are of the document.
            let written = |s: Span| loaded.written(s).filter(|s| s.file == 0);
            let decl = program
                .structs
                .iter()
                .map(|s| &s.name)
                .chain(program.enums.iter().map(|e| &e.name))
                .chain(program.declared_traits().map(|t| &t.name))
                .chain(program.aliases.iter().map(|a| &a.name))
                .chain(program.consts.iter().map(|c| &c.name))
                .filter(|n| n.span.file == 0 && !n.span.is_synthetic())
                .find(|n| loaded.slice(n.span) == Some(word))?
                .span;
            let declared = written(decl)?;
            // Fields, variants and members share the spelling but not the
            // name: `w.Circle`, `Shape.Circle`, `W { Circle: 1 }` and the
            // declarations of fields and variants are left alone.
            let members: Vec<Span> = program
                .structs
                .iter()
                .flat_map(|s| s.fields.iter().map(|(f, _)| f.span))
                .chain(
                    program
                        .enums
                        .iter()
                        .flat_map(|e| e.variants.iter().map(|(v, _)| v.span)),
                )
                .filter(|s| !s.is_synthetic())
                .filter_map(written)
                .collect();
            let symbol = |i: Option<usize>| {
                i.and_then(|i| tokens.get(i))
                    .filter(|t| t.kind == Kind::Symbol)
                    .map(|t| t.text(text))
            };
            let names_item = |i: usize| {
                let t = tokens[i];
                t.kind == Kind::Ident
                    && t.text(text) == word
                    && !members.contains(&t.span)
                    && symbol(i.checked_sub(1)) != Some(".")
                    && !(symbol(Some(i + 1)) == Some(":")
                        && matches!(symbol(i.checked_sub(1)), Some("{" | "," | "(")))
            };
            let at = tokens.iter().position(|t| t.span == token.span)?;
            if token.span != declared && !names_item(at) {
                return None;
            }
            let uses = (0..tokens.len())
                .filter(|&i| names_item(i) && tokens[i].span != declared)
                .map(|i| tokens[i].span)
                .collect::<Vec<_>>();
            Some((token.span, decl, uses))
        });
        // An edit of text that only the frozen parser reads is impossible.
        let written = |s: Span| loaded.written(s).ok_or_else(nothing);
        let symbol = checked
            .symbol_at(0, loaded.checked_offset(cursor))
            .and_then(|(site, decl, _)| Some((site, decl?)));
        let (site, decl, uses) = match (symbol, spelled) {
            (Some((site, decl)), _) => {
                let uses = checked.references(decl).into_iter().map(written);
                (written(site)?, decl, uses.collect::<Result<_, _>>()?)
            }
            (None, Some(spelled)) => spelled,
            (None, None) => return Err(nothing()),
        };
        if decl.file != 0 {
            return Err("only names declared in this file can be renamed".into());
        }
        let name = loaded.slice(decl).ok_or_else(nothing)?;
        let local = functions(program).any(|f| {
            f.name.span.file == 0 && f.name.span.end <= decl.start && decl.end <= f.body.span.end
        });
        // Top-level items of this file (ADR 0099 consts included). A pub
        // item of a package or of a directory with other modules may be
        // used by another file, which this rename cannot see.
        let item = program
            .functions
            .iter()
            .filter(|f| !f.test)
            .map(|f| &f.name)
            .chain(program.structs.iter().map(|s| &s.name))
            .chain(program.enums.iter().map(|e| &e.name))
            .chain(program.declared_traits().map(|t| &t.name))
            .chain(program.aliases.iter().map(|a| &a.name))
            .chain(program.consts.iter().map(|c| &c.name))
            .find(|n| n.span == decl && !n.span.is_synthetic());
        if !local && item.is_none() {
            return Err(format!(
                "'{name}' cannot be renamed: only local variables and top-level functions, types and constants can"
            ));
        }
        if let Some(item) = item {
            if matches!(item.text.as_str(), "main" | "@::main") {
                return Err("main is the entry point and cannot be renamed".into());
            }
            if item.public && self.shared(path) {
                return Err(format!(
                    "'{name}' is pub and other files may use it; renaming across files is not supported"
                ));
            }
        }
        if !valid_identifier(name) {
            return Err(format!("'{name}' cannot be renamed"));
        }
        if method == "textDocument/prepareRename" {
            return Ok(json!({"range":range(text,site),"placeholder":&text[site.start..site.end]}));
        }
        let replacement = params["newName"].as_str().ok_or("expected newName")?;
        if !valid_identifier(replacement) {
            return Err(format!("'{replacement}' is not a valid identifier"));
        }
        let url = params["textDocument"]["uri"]
            .as_str()
            .ok_or("expected a file URI")?;
        if replacement == name {
            return Ok(if self.versioned_edits {
                json!({"documentChanges":[{"textDocument":{"uri":url,"version":doc.version},"edits":[]}]})
            } else {
                json!({"changes":{(url):[]}})
            });
        }

        // Collect struct-literal and struct-pattern shorthand spans (`Point { x }`)
        // so renaming `x` to `val` expands them to `Point { x: val }` (#411).
        let mut shorthands = std::collections::HashSet::new();
        fn collect_pat_shorthands(
            p: &shiki_syntax::Pattern,
            out: &mut std::collections::HashSet<Span>,
        ) {
            if let shiki_syntax::PatKind::Struct(_, fields, _) = &p.kind {
                for (field, inner) in fields {
                    if let shiki_syntax::PatKind::Bind(n) = &inner.kind
                        && n.span == field.span
                    {
                        out.insert(n.span);
                    }
                }
            }
            for child in p.children() {
                collect_pat_shorthands(child, out);
            }
            if let shiki_syntax::PatKind::Or(alts) = &p.kind {
                for a in alts {
                    collect_pat_shorthands(a, out);
                }
            }
        }
        for f in program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .filter(|f| f.name.span.file == 0)
        {
            f.body.any(&mut |e| {
                use shiki_syntax::{ExprKind, Statement};
                match &e.kind {
                    ExprKind::Struct(_, fields)
                    | ExprKind::Validated(_, fields)
                    | ExprKind::DefaultStruct(_, fields)
                    | ExprKind::Update(_, fields, _) => {
                        for (field, val) in fields {
                            if matches!(&val.kind, ExprKind::Var(n) if n.span == field.span) {
                                shorthands.insert(val.span);
                            }
                        }
                    }
                    ExprKind::Block(stmts, _) => {
                        for st in stmts {
                            if let Statement::Bind(pat, ..) = st {
                                collect_pat_shorthands(pat, &mut shorthands);
                            }
                        }
                    }
                    ExprKind::Match(_, arms) => {
                        for arm in arms.iter().filter(|a| !a.implicit) {
                            collect_pat_shorthands(&arm.pattern, &mut shorthands);
                        }
                    }
                    ExprKind::For(pat, ..) => collect_pat_shorthands(pat, &mut shorthands),
                    _ => {}
                }
                false
            });
        }

        // Map byte endpoints into the new source. Rechecking only the type
        // would miss a capture by an unrelated binding of the very same type.
        let shorthands: std::collections::HashSet<Span> = shorthands
            .into_iter()
            .filter_map(|s| loaded.written(s))
            .collect();
        let decl = written(decl)?;
        let mut sites = uses;
        sites.push(decl);
        sites.sort_unstable();
        sites.dedup();
        let mut edits = vec![];
        let mut new = String::new();
        let mut previous = 0;
        let mut shifts = vec![(0, 0)];
        let mut expanded_fields = std::collections::HashSet::new();
        let lines = Positions::new(text);
        for site in &sites {
            if site.file != 0 {
                return Err(format!("'{name}' is used in another file"));
            }
            new.push_str(text.get(previous..site.start).ok_or_else(nothing)?);
            let edit_text = if shorthands.contains(site) {
                let field_start = new.len();
                new.push_str(name);
                expanded_fields.insert(Span {
                    file: 0,
                    start: field_start,
                    end: new.len(),
                });
                new.push_str(": ");
                shifts.push((site.start, new.len()));
                new.push_str(replacement);
                format!("{name}: {replacement}")
            } else {
                new.push_str(replacement);
                replacement.to_owned()
            };
            previous = site.end;
            shifts.push((previous, new.len()));
            edits.push(json!({"range":lines.range(*site),"newText":edit_text}));
        }
        new.push_str(&text[previous..]);
        let map = |pos| {
            let i = shifts.partition_point(|&(old, _)| old <= pos);
            let (old, updated) = shifts[i - 1];
            updated + (pos - old)
        };
        let shift = |mut s: Span| {
            if s.file == 0 && !s.is_synthetic() {
                s.start = map(s.start);
                s.end = map(s.end);
            }
            s
        };
        let conflict =
            || format!("renaming '{name}' to '{replacement}' would change what names refer to");
        let mut renamed = Loaded::default();
        let candidate = self
            .program_source(path, &new, &mut renamed)
            .map_err(|_| conflict())?;
        let after = shiki_interpreter::check(&candidate).map_err(|_| conflict())?;
        // Compare in the text of the client, because the host may rewrite the
        // new text in another way.
        let pair = |loaded: &Loaded, (s, d)| Some((loaded.written(s)?, loaded.written(d)?));
        let original = checked
            .resolved_bindings()
            .filter_map(|p| pair(loaded, p))
            .map(|(s, d)| (shift(s), shift(d)))
            .collect::<BTreeMap<_, _>>();
        let shifted_decl = shift(decl);
        let after_bindings: BTreeMap<_, _> = after
            .resolved_bindings()
            .filter_map(|p| pair(&renamed, p))
            .filter(|(s, d)| !(expanded_fields.contains(s) && *d != shifted_decl))
            .collect();
        if original != after_bindings {
            return Err(conflict());
        }
        Ok(if self.versioned_edits {
            json!({"documentChanges":[{"textDocument":{"uri":url,"version":doc.version},"edits":edits}]})
        } else {
            json!({"changes":{(url):edits}})
        })
    }

    /// Whether other files may import the items of `path`: it belongs to a
    /// package or shares its directory with other modules.
    fn shared(&self, path: &Path) -> bool {
        if path
            .ancestors()
            .skip(1)
            .any(|dir| dir.join("shiki.toml").is_file())
        {
            return true;
        }
        let Some(dir) = path.parent() else {
            return false;
        };
        fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                let other = e.path();
                other != path && other.extension().is_some_and(|x| x == "shiki")
            })
        }) || self
            .docs
            .keys()
            .any(|other| other != path && other.parent() == Some(dir))
    }
}

pub(super) fn hints(loaded: &Loaded, checked: &Checked<'_>, requested: &Value) -> Option<Value> {
    let text = loaded.text(0);
    let start = offset(text, &requested["start"])?;
    let end = offset(text, &requested["end"])?;
    let tokens = tokens(text)?;
    let mut hints = vec![];
    let lines = Positions::new(text);
    let mut hint = |name: Token| {
        if let Some(ty) = checked.type_at(loaded.checked_span(name.span)) {
            hints.push(
                json!({"kind":1,"position":lines.position(name.span.end),"label":format!(": {ty}")}),
            );
        }
    };
    for (i, token) in tokens.iter().enumerate() {
        // `fn(x, y) { ... }`: the types inferred for unannotated closure
        // parameters (ADR 0099).
        if token.text(text) == "fn" && tokens.get(i + 1).is_some_and(|t| t.text(text) == "(") {
            let mut index = i + 2;
            while let Some(name) = tokens.get(index) {
                let next = tokens.get(index + 1).map_or("", |t| t.text(text));
                if name.kind != Kind::Ident || !matches!(next, "," | ")" | ":") {
                    break;
                }
                if next != ":" && (start..end).contains(&name.span.end) {
                    hint(*name);
                }
                // Skip an annotation up to the next top-level separator.
                let mut depth = 0usize;
                index += 1;
                while let Some(t) = tokens.get(index) {
                    match t.text(text) {
                        // `fn(f: fn() -> Unit effects { A, B }, x)`
                        "(" | "[" | "{" => depth += 1,
                        ")" if depth == 0 => break,
                        ")" | "]" | "}" => depth = depth.saturating_sub(1),
                        "," if depth == 0 => break,
                        _ => {}
                    }
                    index += 1;
                }
                if tokens.get(index).is_none_or(|t| t.text(text) != ",") {
                    break;
                }
                index += 1;
            }
            continue;
        }
        if token.text(text) != "let" {
            continue;
        }
        let mut index = i + 1;
        if tokens.get(index)?.text(text) == "mut" {
            index += 1;
        }
        let name = *tokens.get(index)?;
        if name.kind != Kind::Ident
            || !(start..end).contains(&name.span.end)
            || tokens.get(index + 1)?.text(text) != "="
        {
            continue;
        }
        hint(name);
    }
    Some(Value::Array(hints))
}

// A stack of lexical delimiters distinguishes the outer argument separator
// from commas in strings, comments, records, arrays and nested calls.
fn active_call(prefix: &str) -> Option<(Token, usize)> {
    let words = tokens(prefix)?;
    let mut stack = Vec::new();
    for (i, token) in words.iter().enumerate() {
        match token.text(prefix) {
            "(" | "[" | "{" => stack.push((i, 0usize)),
            ")" | "]" | "}" => {
                stack.pop()?;
            }
            "," => {
                if let Some((_, arg)) = stack.last_mut() {
                    *arg += 1;
                }
            }
            _ => {}
        }
    }
    for (open, arg) in stack.into_iter().rev() {
        if words[open].text(prefix) != "(" || open == 0 {
            continue;
        }
        let mut j = open - 1;
        if words[j].text(prefix) == "]" {
            let mut depth = 1;
            while depth > 0 {
                j = j.checked_sub(1)?;
                match words[j].text(prefix) {
                    "]" => depth += 1,
                    "[" => depth -= 1,
                    _ => {}
                }
            }
            j = j.checked_sub(1)?;
        }
        if words[j].kind == Kind::Ident
            && !RESERVED.contains(&words[j].text(prefix))
            && (j == 0 || words[j - 1].text(prefix) != "fn")
        {
            return Some((words[j], arg));
        }
    }
    None
}

fn help(
    f: &Function,
    checked: &Checked<'_>,
    loaded: &Loaded,
    index: usize,
    method: bool,
) -> Option<Value> {
    let Ty::Function(params, ret, _) = checked.type_at(f.name.span)? else {
        return None;
    };
    let head = if f.name.span.is_synthetic() {
        // Generated layout code (ADR 0108): `Header@from_bytes` is called
        // as `Header.from_bytes`.
        let name = f.name.text.rsplit("::").next().unwrap_or(&f.name.text);
        format!("fn {}", name.replace('@', "."))
    } else {
        let head = Span {
            end: f.body.span.start,
            ..f.name.span
        };
        loaded.slice(head)?.split_once('(')?.0.trim().to_owned()
    };
    let labels: Vec<_> = f
        .params
        .iter()
        .zip(params)
        .skip(usize::from(method))
        // Generated parameters (ADR 0108) carry a `%` that keeps them apart
        // from user names; the label shows the plain name.
        .map(|((n, _), ty)| {
            let name = match loaded.slice(n.span) {
                Some("_") => "_",
                _ => n.text.trim_start_matches('%'),
            };
            format!("{name}: {ty}")
        })
        .collect();
    let label = format!("{head}({}) -> {ret}{}", labels.join(", "), f.effects);
    let parameters = labels
        .iter()
        .map(|label| json!({"label":label}))
        .collect::<Vec<_>>();
    let mut result =
        json!({"signatures":[{"label":label,"parameters":parameters}],"activeSignature":0});
    if !labels.is_empty() {
        result["activeParameter"] = json!(index.min(labels.len() - 1));
    }
    Some(result)
}

impl Server {
    pub(super) fn signature_help(&self, path: &Path, text: &str, cursor: usize) -> Option<Value> {
        let prefix = &text[..cursor];
        let (name, index) = active_call(prefix)?;
        let mut loaded = Loaded::default();
        if let Ok(program) = self.program(path, &mut loaded)
            && let Ok(checked) = shiki_interpreter::check(&program)
        {
            let (_, decl, _) = checked.symbol_at(0, loaded.checked_offset(name.span.start))?;
            let target = decl?;
            let f = program
                .functions
                .iter()
                .chain(program.impls.iter().flat_map(|i| &i.methods))
                .find(|f| f.name.span == target)?;
            let method = program
                .impls
                .iter()
                .flat_map(|i| &i.methods)
                .any(|m| m.name.span == target);
            return help(f, &checked, &loaded, index, method);
        }

        // A trailing comma and missing delimiters are normal while typing.
        // Resolve earlier declarations only, without guessing the types of
        // an incomplete receiver or a closure with the same local name.
        let words = tokens(prefix)?;
        let mut depth = 0;
        let mut start = None;
        // Open `@describe("...") { ... }` groups (ADR 0087): the index of
        // their `@` and the depth of their items.
        let mut groups: Vec<(usize, i32)> = vec![];
        let mut pending = None;
        for (i, t) in words.iter().enumerate() {
            let items = groups.last().map_or(0, |g| g.1);
            match t.text(prefix) {
                "{" => {
                    depth += 1;
                    if let Some(at) = pending.take() {
                        groups.push((at, depth));
                    }
                }
                "}" => {
                    if groups.last().is_some_and(|g| g.1 == depth) {
                        groups.pop();
                        start = None;
                    }
                    depth -= 1;
                }
                "fn" if depth == items => start = Some(i),
                "describe" if depth == items && i > 0 && words[i - 1].text(prefix) == "@" => {
                    pending = Some(i - 1);
                }
                _ => {}
            }
        }
        // Include the attributes: `pub`, `async`, `@test`, `@test(...)`,
        // `@before_each`, `@after_each` and `@no_alloc` (ADR 0106).
        let mut start = start?;
        while start > 0 {
            match words[start - 1].text(prefix) {
                "pub" | "async" | "@" | "test" | "before_each" | "after_each" | "no_alloc" => {
                    start -= 1
                }
                ")" => {
                    let mut level = 0;
                    let mut open = start - 1;
                    loop {
                        match words[open].text(prefix) {
                            ")" => level += 1,
                            "(" => level -= 1,
                            _ => {}
                        }
                        if level == 0 || open == 0 {
                            break;
                        }
                        open -= 1;
                    }
                    if level != 0 || open == 0 || words[open - 1].text(prefix) != "test" {
                        break;
                    }
                    start = open;
                }
                _ => break,
            }
        }
        // Inside a group the earlier declarations end where the outermost
        // group begins, since a group holds only test-runner items.
        let cut = groups.first().map_or(start, |g| g.0);
        let spelling = name.identifier(prefix)?;
        let at = words.iter().position(|w| w.span == name.span)?;
        if (at > 0 && words[at - 1].text(prefix) == ".")
            || words
                .get(start..at)?
                .iter()
                .any(|w| w.identifier(prefix).as_ref() == Some(&spelling))
        {
            return None;
        }
        let program = self
            .program_source(path, &prefix[..words[cut].span.start], &mut loaded)
            .ok()?;
        let checked = shiki_interpreter::check(&program).ok()?;
        let f = program
            .functions
            .iter()
            .find(|f| f.name.span.file == 0 && f.name.text.trim_start_matches("@::") == spelling)?;
        help(f, &checked, &loaded, index, false)
    }
}

pub(super) fn proof(
    loaded: &Loaded,
    program: &Program,
    checked: &Checked<'_>,
    cursor: usize,
) -> Option<Value> {
    let files = &loaded.files;
    let text = &files[0].1;
    let words = tokens(text)?;
    let f = functions(program).find(|f| {
        if f.name.span.file != 0 || cursor > f.body.span.end {
            return false;
        }
        let before = words.partition_point(|t| t.span.start < f.name.span.start);
        let Some(keyword) = before.checked_sub(1).and_then(|i| words.get(i)) else {
            return false;
        };
        keyword.text(text) == "fn" && keyword.span.start <= cursor
    })?;
    let mut goals = vec![];
    for (kind, expressions) in [
        ("requires", f.requires.as_slice()),
        ("ensures", f.ensures.as_slice()),
        ("decreases", f.decreases.as_slice()),
    ] {
        for e in expressions {
            goals.push(json!({
                "kind": kind,
                "expression": loaded.slice(e.span)?,
                "range": range(loaded.text(0), loaded.written(e.span)?)
            }));
        }
    }
    let mut report = crate::prove::function(f, program, checked, 1000);
    report["function"] = json!(&text[f.name.span.start..f.name.span.end]);
    report["goals"] = Value::Array(goals);
    if let Some(violations) = report.get_mut("violations").and_then(Value::as_array_mut) {
        for failure in violations {
            let file = usize::try_from(failure["file"].as_u64()?).ok()?;
            let at = usize::try_from(failure["startByte"].as_u64()?).ok()?;
            let uri = &files.get(file)?.0;
            let at = Span {
                file,
                start: at,
                end: at,
            };
            failure["uri"] = json!(uri);
            if let Some(at) = loaded.written(at) {
                failure["startByte"] = json!(at.start);
                failure["position"] = position(loaded.text(file), at.start);
            }
        }
    }
    Some(report)
}
