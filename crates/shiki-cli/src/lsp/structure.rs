//! Source-oriented requests shared by both backends. Binding identity comes
//! from navigation, never from matching the spelling of a token.
use super::*;

pub(super) fn highlights(
    text: &str,
    assignable: bool,
    sites: impl Iterator<Item = (Span, bool)>,
) -> Value {
    let lines = Positions::new(text);
    let tokens = tokens(text);
    let mut found = BTreeMap::new();
    for (site, declaration) in sites.filter(|(s, _)| s.file == 0) {
        let next = tokens.partition_point(|t| t.span.start < site.end);
        let write = declaration
            || assignable
                && tokens.get(next).is_some_and(|t| {
                    matches!(
                        t.text(text),
                        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>="
                    )
                });
        found.insert(
            site,
            json!({"range":lines.range(site),"kind":if write {3} else {2}}),
        );
    }
    Value::Array(found.into_values().collect())
}

pub(super) fn tokens(text: &str) -> Vec<shiki_syntax::Token> {
    shiki_syntax::lex_recovering(&crate::imports::scrub_f_strings(text))
        .0
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .collect()
}

pub(super) fn folds(text: &str) -> Value {
    let lines = crate::Lines::new(text);
    let line = |at| lines.prefix(at).0;
    let mut ranges = BTreeSet::new();
    let mut add = |start, end, kind| {
        if start < end {
            ranges.insert((start, end, kind));
        }
    };
    let mut braces = vec![];
    let mut imports = None;
    let mut comments = None;
    let mut importing = false;
    let tokens = shiki_syntax::lex_recovering(&crate::imports::scrub_f_strings(text)).0;
    for (i, t) in tokens.iter().enumerate() {
        let word = t.text(text);
        let start = line(t.span.start);
        if t.kind == Kind::Newline || (t.kind == Kind::Trivia && word.trim().is_empty()) {
            continue;
        }
        if let Some((first, last)) = comments
            && (!word.starts_with("//") || start > last + 1)
        {
            add(first, last, "comment");
            comments = None;
        }
        if t.kind == Kind::Trivia {
            if word.starts_with("//") {
                comments = Some((comments.map_or(start, |(first, _)| first), start));
            } else {
                add(start, line(t.span.end), "comment");
            }
            continue;
        }
        if braces.is_empty() {
            if let Some((first, last)) = imports
                && (start > last || t.kind == Kind::Eof)
            {
                importing = false;
                if !matches!(word, "pub" | "import") || start > last + 1 {
                    add(first, last, "imports");
                    imports = None;
                }
            }
            if word == "import" {
                importing = true;
            }
        }
        if importing {
            imports = Some((imports.map_or(start, |(first, _)| first), start));
        }
        match word {
            "{" => braces.push(start),
            "}" => {
                if let Some(first) = braces.pop()
                    && !importing
                {
                    // Keep a following `else` visible in line-only clients.
                    let trailing = tokens[i + 1..]
                        .iter()
                        .find(|t| t.kind != Kind::Trivia)
                        .is_some_and(|t| {
                            !matches!(t.kind, Kind::Newline | Kind::Eof)
                                && line(t.span.start) == start
                        });
                    add(first, start.saturating_sub(usize::from(trailing)), "region");
                }
            }
            _ => {}
        }
    }
    Value::Array(
        ranges
            .into_iter()
            .map(|(start, end, kind)| json!({"startLine":start,"endLine":end,"kind":kind}))
            .collect(),
    )
}

impl Server {
    pub(super) fn copy_lenses(&self, params: &Value) -> Option<Value> {
        if !self.cow_lenses {
            return None;
        }
        let path = file(params)?;
        let text = &self.docs.get(&path)?.text;
        let mut loaded = Loaded::default();
        let program = self.program(&path, &mut loaded).ok()?;
        let checked = shiki_interpreter::check(&program).ok()?;
        let lines = Positions::new(text);
        let place = |s: Span| {
            let Some(at) = loaded.written(s) else {
                return "generated code".into();
            };
            let line = crate::line_prefix(loaded.text(at.file), at.start).0 + 1;
            if at.file == 0 {
                format!("line {line}")
            } else {
                format!("{}:{line}", loaded.files[at.file].0)
            }
        };
        let mut lenses = Vec::new();
        for note in checked.copy_report(&|file| file == 0) {
            let Some(at) = loaded.written(note.span).filter(|s| s.file == 0) else {
                continue;
            };
            let reason = note.reason.describe_at(&note.variable, &place);
            let title = format!(
                "SHK-B005 · {} copies '{}': {reason}",
                note.update, note.variable
            );
            // LSP CodeLens ranges must span a single line.
            let end = text[at.start..at.end]
                .find(['\r', '\n'])
                .map_or(at.end, |n| at.start + n);
            lenses.push(json!({
                "range": lines.range(Span { end, ..at }),
                "command": {"title": title, "command":"shiki.explainCopy", "arguments":[title]},
                "data": {"reason": note.reason.kind()}
            }));
        }
        Some(Value::Array(lenses))
    }
}

pub(super) fn seed_implementations(index: &navigate::Index<'_>, decl: Span) -> Vec<Span> {
    let mut found = vec![];
    let method = index
        .decl(decl)
        .filter(|d| d.item == navigate::Item::TraitMethod);
    let owner = method
        .and_then(|d| d.owner.as_deref())
        .and_then(|name| {
            index
                .program
                .declared_traits()
                .find(|t| t.name.span.file == decl.file && t.name.text == name)
        })
        .map_or(decl, |t| t.name.span);
    for i in &index.program.impls {
        let Some(interface) = &i.interface else {
            continue;
        };
        let matches = |s: Span| {
            index
                .resolve(s.file, s.end.saturating_sub(1))
                .is_some_and(|(_, d)| d == owner)
        };
        if !matches(interface.span) && !matches(i.target.span) {
            continue;
        }
        if method.is_some() && !i.derived {
            found.extend(
                i.methods
                    .iter()
                    .filter(|m| index.loaded.slice(m.name.span) == index.loaded.slice(decl))
                    .map(|m| m.name.span),
            );
        } else {
            found.push(interface.span);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_keeps_else_visible_but_includes_trailing_comments() {
        let text = "if ready {\n  run()\n} /* otherwise */ else {\n  wait()\n} // done\n";
        assert_eq!(
            folds(text),
            json!([
                {"startLine":0,"endLine":1,"kind":"region"},
                {"startLine":2,"endLine":4,"kind":"region"}
            ])
        );
    }

    #[test]
    fn folding_separates_imports_and_comments_from_nested_regions() {
        let text = "import a\r\npub import b.{\r\n  T, U\r\n}\r\n/* {\r\n} */\r\nenum E {\r\n A\r\n}\r\nfn f(e: E) {\r\n match e {\r\n  A => \"}\",\r\n }\r\n}\r\n";
        assert_eq!(
            folds(text),
            json!([
                {"startLine":0,"endLine":3,"kind":"imports"},
                {"startLine":4,"endLine":5,"kind":"comment"},
                {"startLine":6,"endLine":8,"kind":"region"},
                {"startLine":9,"endLine":13,"kind":"region"},
                {"startLine":10,"endLine":12,"kind":"region"}
            ])
        );
    }
}
