//! Document outline, workspace symbols and semantic tokens (ADR 0130).
use super::navigate::{Index, Item};
use super::*;
use shiki_syntax::{Name, RESERVED, Token};
use std::collections::HashSet;

const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "enum",
    "struct",
    "interface",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "function",
    "method",
    "macro",
    "keyword",
    "comment",
    "string",
    "number",
];
const TOKEN_MODIFIERS: &[&str] = &["declaration", "readonly"];

pub(super) fn legend() -> Value {
    json!({"tokenTypes":TOKEN_TYPES,"tokenModifiers":TOKEN_MODIFIERS})
}

fn token_type(name: &str) -> u32 {
    TOKEN_TYPES.iter().position(|t| *t == name).unwrap_or(0) as u32
}

/// The declarations of one file. Its imports are not read.
fn parse(text: &str) -> Option<Program> {
    let declared = crate::bindings::declare_effects(text);
    let mut program = shiki_syntax::parse(declared.as_deref().unwrap_or(text)).ok()?;
    program
        .operations
        .retain(|op| op.name.span.start < text.len());
    Some(program)
}

/// The end of the item declared at `name`: the brace that closes its
/// first block, else the end of its line.
fn item_end(tokens: &[Token], text: &str, name: Span) -> usize {
    let mut depth = 0usize;
    let mut opened = false;
    // The tokens are in source order.
    let first = tokens.partition_point(|t| t.span.start < name.end);
    for t in &tokens[first..] {
        match t.text(text) {
            "{" => {
                opened |= depth == 0;
                depth += 1;
            }
            "(" | "[" => depth += 1,
            "}" | ")" | "]" => {
                depth = depth.saturating_sub(1);
                if depth == 0 && opened {
                    return t.span.end;
                }
            }
            _ if t.kind == Kind::Newline && depth == 0 && !opened => return t.span.start,
            _ => {}
        }
    }
    text.len()
}

/// The start of the line that declares `name`, after its indentation.
fn item_start(text: &str, name: Span) -> usize {
    let line = text[..name.start].rfind('\n').map_or(0, |i| i + 1);
    line + (text[line..].len() - text[line..].trim_start().len()).min(name.start - line)
}

fn spelled<'t>(text: &'t str, n: &Name) -> Option<&'t str> {
    (n.span.file == 0 && !n.span.is_synthetic())
        .then(|| text.get(n.span.start..n.span.end))
        .flatten()
        .filter(|s| !s.is_empty())
}

/// The `.shiki` files below `dir`, without hidden directories, visiting at
/// most a few thousand directory entries so a large folder stays fast.
fn source_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = vec![];
    let mut pending = vec![dir.to_owned()];
    let mut budget = 20_000usize;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            budget = budget.saturating_sub(1);
            if budget == 0 {
                return files;
            }
            let path = entry.path();
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && !hidden && entry.file_name() != "target" => {
                    pending.push(path)
                }
                Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "shiki") => {
                    files.push(path)
                }
                _ => {}
            }
        }
    }
    files.sort();
    files
}

impl Server {
    pub(super) fn document_symbols(&self, params: &Value) -> Option<Value> {
        let path = file(params)?;
        let text = &self.docs.get(&path)?.text;
        let lines = Positions::new(text);
        // Stage 2 keeps the lines of syntax that it rewrites for the host.
        let rewritten;
        let (text, lines, program) = match parse(text) {
            Some(program) => (text, lines, program),
            None => {
                let file = [("@".to_owned(), text.clone())];
                crate::frontend::prepare_host(&file, &[]).ok()?;
                rewritten = shiki_compiler::compiler_host::host_source(text.clone());
                let program = parse(&rewritten)?;
                (&rewritten, Positions::new(&rewritten), program)
            }
        };
        let tokens: Vec<Token> = lex(text)
            .ok()?
            .into_iter()
            .filter(|t| t.kind != Kind::Trivia)
            .collect();
        // A function ends with its body, after any `effects { .. }` and
        // contract clauses.
        let function_end = |f: &shiki_syntax::Function| {
            if f.body.span.start >= f.name.span.end && !f.body.span.is_synthetic() {
                f.body.span.end
            } else {
                item_end(&tokens, text, f.name.span)
            }
        };
        let symbol_to =
            |name: &str, kind: u8, n: Span, end: usize, children: Vec<Value>, detail: &str| {
                let full = Span {
                    file: 0,
                    start: item_start(text, n),
                    end: end.max(n.end),
                };
                let mut value = json!({"name":name,"kind":kind,"range":lines.range(full),
                "selectionRange":lines.range(n),"children":children});
                if !detail.is_empty() {
                    value["detail"] = json!(detail);
                }
                (n.start, value)
            };
        let symbol = |name: &str, kind: u8, n: Span, children: Vec<Value>, detail: &str| {
            symbol_to(name, kind, n, item_end(&tokens, text, n), children, detail)
        };
        // An associated function is hoisted as the module function
        // `Type@name`; it belongs under its impl.
        let owner_of = |f: &shiki_syntax::Function| {
            let local = f.name.text.rsplit("::").next().unwrap_or(&f.name.text);
            local.split_once('@').map(|(owner, _)| owner.to_owned())
        };
        let leaf = |name: &str, kind: u8, n: Span| json!({"name":name,"kind":kind,"range":lines.range(n),"selectionRange":lines.range(n)});
        let mut out = vec![];
        for s in &program.structs {
            let Some(name) = spelled(text, &s.name) else {
                continue;
            };
            let fields = s
                .fields
                .iter()
                .filter_map(|(f, _)| Some(leaf(spelled(text, f)?, 8, f.span)))
                .collect();
            out.push(symbol(name, 23, s.name.span, fields, ""));
        }
        for e in &program.enums {
            let Some(name) = spelled(text, &e.name) else {
                continue;
            };
            let variants = e
                .variants
                .iter()
                .filter_map(|(v, _)| Some(leaf(spelled(text, v)?, 22, v.span)))
                .collect();
            out.push(symbol(name, 10, e.name.span, variants, ""));
        }
        for t in program.declared_traits() {
            let Some(name) = spelled(text, &t.name) else {
                continue;
            };
            let methods = t
                .methods
                .iter()
                .filter_map(|m| Some(leaf(spelled(text, &m.name)?, 6, m.name.span)))
                .collect();
            out.push(symbol(name, 11, t.name.span, methods, ""));
        }
        for a in &program.aliases {
            if let Some(name) = spelled(text, &a.name) {
                out.push(symbol(name, 26, a.name.span, vec![], "type"));
            }
        }
        for c in &program.consts {
            if let Some(name) = spelled(text, &c.name) {
                out.push(symbol(name, 14, c.name.span, vec![], ""));
            }
        }
        for f in &program.functions {
            if let Some(name) = spelled(text, &f.name)
                && f.body.span.start >= f.name.span.end
                && owner_of(f).is_none()
            {
                let detail = if f.test { "test" } else { "" };
                out.push(symbol_to(
                    name,
                    12,
                    f.name.span,
                    function_end(f),
                    vec![],
                    detail,
                ));
            }
        }
        for i in program.impls.iter().filter(|i| !i.derived) {
            let Some(target) = spelled(text, &i.target) else {
                continue;
            };
            let name = match i.interface.as_ref().and_then(|t| spelled(text, t)) {
                Some(interface) => format!("impl {interface} for {target}"),
                None => format!("impl {target}"),
            };
            // Methods, and for an inherent impl the associated functions
            // declared inside its braces.
            let start = item_start(text, i.target.span);
            let inside = |f: &shiki_syntax::Function| {
                i.interface.is_none()
                    && owner_of(f).as_deref() == Some(target)
                    && f.name.span.start > start
                    && f.name.span.file == 0
            };
            let mut members: Vec<&shiki_syntax::Function> = i
                .methods
                .iter()
                .chain(program.functions.iter().filter(|f| inside(f)))
                .filter(|m| spelled(text, &m.name).is_some())
                .collect();
            members.sort_by_key(|m| m.name.span.start);
            members.dedup_by_key(|m| m.name.span);
            // Another `impl` block of the same type claims its own.
            let next = program
                .impls
                .iter()
                .map(|j| item_start(text, j.target.span))
                .filter(|s| *s > start)
                .min()
                .unwrap_or(usize::MAX);
            members.retain(|m| m.name.span.start < next);
            let methods: Vec<Value> = members
                .iter()
                .filter_map(|m| {
                    let method = spelled(text, &m.name)?;
                    Some(symbol_to(method, 6, m.name.span, function_end(m), vec![], "").1)
                })
                .collect();
            let Some(first) = members.first() else {
                continue;
            };
            // The block spans from its first to its last member.
            let end = members
                .iter()
                .map(|m| function_end(m))
                .max()
                .unwrap_or(first.name.span.end);
            let full = Span {
                file: 0,
                start,
                end: end.max(i.target.span.end),
            };
            out.push((
                start,
                json!({"name":name,"kind":5,"range":lines.range(full),
                    "selectionRange":lines.range(i.target.span),"children":methods}),
            ));
        }
        out.sort_by_key(|(start, _)| *start);
        Some(Value::Array(out.into_iter().map(|(_, v)| v).collect()))
    }

    /// Items whose name contains the query's characters in order, in the
    /// `.shiki` files of the workspace folders and the open documents.
    pub(super) fn workspace_symbols(&self, params: &Value) -> Value {
        let query: Vec<char> = params["query"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .chars()
            .collect();
        let matches = |name: &str| {
            let mut wanted = query.iter().peekable();
            for c in name.to_lowercase().chars() {
                if wanted.peek() == Some(&&c) {
                    wanted.next();
                }
            }
            wanted.peek().is_none()
        };
        // The open documents first, then the files of the workspace
        // folders or, without folders, of the packages of open documents.
        let mut paths: Vec<PathBuf> = self.docs.keys().cloned().collect();
        let mut dirs = self.roots.clone();
        if dirs.is_empty() {
            dirs.extend(self.docs.keys().filter_map(|p| {
                p.ancestors()
                    .skip(1)
                    .find(|d| d.join("shiki.toml").is_file())
                    .map(Path::to_owned)
            }));
            dirs.sort();
            dirs.dedup();
        }
        for dir in dirs {
            for path in source_files(&dir) {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        let mut out = vec![];
        for path in paths {
            let Ok(text) = self.read(&path) else {
                continue;
            };
            let Some(program) = parse(&text) else {
                continue;
            };
            let location = uri(&path);
            let mut add = |n: &Name, kind: u8, container: Option<&str>| {
                if let Some(name) = spelled(&text, n)
                    && matches(name)
                {
                    let mut value = json!({"name":name,"kind":kind,
                        "location":{"uri":location,"range":range(&text,n.span)}});
                    if let Some(container) = container {
                        value["containerName"] = json!(container);
                    }
                    out.push(value);
                }
            };
            for s in &program.structs {
                add(&s.name, 23, None);
            }
            for e in &program.enums {
                add(&e.name, 10, None);
            }
            for t in program.declared_traits() {
                add(&t.name, 11, None);
            }
            for a in &program.aliases {
                add(&a.name, 26, None);
            }
            for c in &program.consts {
                add(&c.name, 14, None);
            }
            for f in program.functions.iter().filter(|f| !f.test) {
                add(&f.name, 12, None);
            }
            for i in program.impls.iter().filter(|i| !i.derived) {
                let target = spelled(&text, &i.target).map(str::to_owned);
                for m in &i.methods {
                    add(&m.name, 6, target.as_deref());
                }
            }
            if out.len() > 1000 {
                break;
            }
        }
        Value::Array(out)
    }

    /// Every token of the document, classified by what it names where the
    /// declarations resolve it, else by its spelling.
    pub(super) fn semantic_tokens(&self, params: &Value) -> Option<Value> {
        let path = file(params)?;
        let text = &self.docs.get(&path)?.text;
        let tokens = lex(text).ok()?;
        let mut loaded = Loaded::default();
        let program = self.program(&path, &mut loaded).ok();
        let checked = program
            .as_ref()
            .and_then(|p| shiki_interpreter::check(p).ok());
        let index = program
            .as_ref()
            .map(|p| Index::new(&loaded, p, checked.as_ref(), &|_, _| None));
        let params_of: HashSet<Span> = program
            .iter()
            .flat_map(|p| {
                p.functions
                    .iter()
                    .chain(p.impls.iter().flat_map(|i| &i.methods))
            })
            .flat_map(|f| f.params.iter().map(|(n, _)| n.span))
            .collect();
        // The names of structs, enums and traits, to tell their uses apart.
        let mut types: [HashSet<Span>; 3] = Default::default();
        if let Some(p) = &program {
            types[0].extend(p.structs.iter().map(|s| s.name.span));
            types[1].extend(p.enums.iter().map(|e| e.name.span));
            types[2].extend(p.declared_traits().map(|t| t.name.span));
        }
        let significant: Vec<Token> = tokens
            .iter()
            .copied()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
            .collect();
        let mut encoder = Encoder::new(text);
        let mut emit = |span, kind: &str, modifiers| encoder.emit(span, kind, modifiers);
        for (i, t) in significant.iter().enumerate() {
            let word = t.text(text);
            let next = significant.get(i + 1).map_or("", |n| n.text(text));
            let previous = i.checked_sub(1).map_or("", |p| significant[p].text(text));
            match t.kind {
                Kind::String | Kind::Char => emit(t.span, "string", 0),
                Kind::Int | Kind::Float => emit(t.span, "number", 0),
                Kind::Label => emit(t.span, "keyword", 0),
                Kind::Ident if RESERVED.contains(&word) || matches!(word, "true" | "false") => {
                    emit(t.span, "keyword", 0)
                }
                Kind::Ident => {
                    let decl = index
                        .as_ref()
                        .and_then(|index| index.resolve(0, loaded.checked_offset(t.span.start)))
                        .map(|(_, decl)| decl);
                    let item = decl
                        .and_then(|d| index.as_ref()?.decl(d).map(|x| (x.item, x.owner.is_some())));
                    let declaration = u32::from(decl == Some(loaded.checked_span(t.span)));
                    let type_kind = |d: Span| {
                        if types[0].contains(&d) {
                            "struct"
                        } else if types[1].contains(&d) {
                            "enum"
                        } else if types[2].contains(&d) {
                            "interface"
                        } else {
                            "type"
                        }
                    };
                    let kind = match item {
                        Some((Item::Type, _)) => decl.map_or("type", type_kind),
                        Some((Item::Const, _)) => "variable",
                        Some((Item::Variant, _)) => "enumMember",
                        Some((Item::Field, _)) => "property",
                        Some((Item::TraitMethod, _)) | Some((Item::Function, true)) => "method",
                        Some((Item::Function, false)) => "function",
                        None if decl.is_some_and(|d| params_of.contains(&d)) => "parameter",
                        None if decl.is_some() => "variable",
                        None if next == "!" => "macro",
                        None if previous == "." && next == "(" => "method",
                        None if previous == "." => "property",
                        None if next == "(" => "function",
                        None if word.starts_with(char::is_uppercase) => "type",
                        None => "variable",
                    };
                    let readonly = u32::from(matches!(item, Some((Item::Const, _)))) << 1;
                    emit(t.span, kind, declaration | readonly);
                }
                _ => {}
            }
        }
        // Comments are trivia.
        for t in &tokens {
            let w = t.text(text).trim_start();
            if t.kind == Kind::Trivia && (w.starts_with("//") || w.starts_with("/*")) {
                emit(t.span, "comment", 0);
            }
        }
        Some(encoder.finish())
    }
}

pub(super) struct Encoder<'a> {
    text: &'a str,
    lines: Positions<'a>,
    absolute: Vec<(u32, u32, u32, u32, u32)>,
}

impl<'a> Encoder<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            lines: Positions::new(text),
            absolute: vec![],
        }
    }
    pub(super) fn emit(&mut self, span: Span, kind: &str, modifiers: u32) {
        let text = self.text;
        let lines = &self.lines;
        let absolute = &mut self.absolute;
        let mut start = span.start;
        for piece in text[span.start..span.end].split_inclusive('\n') {
            let body = piece.trim_end_matches(['\n', '\r']);
            let lead = body.len() - body.trim_start().len();
            let body = body.trim();
            if !body.is_empty() {
                let at = lines.position(start + lead);
                absolute.push((
                    at["line"].as_u64().unwrap_or(0) as u32,
                    at["character"].as_u64().unwrap_or(0) as u32,
                    body.encode_utf16().count() as u32,
                    token_type(kind),
                    modifiers,
                ));
            }
            start += piece.len();
        }
    }
    pub(super) fn finish(self) -> Value {
        let mut absolute = self.absolute;
        absolute.sort_unstable();
        let mut out = vec![];
        let (mut last_line, mut last_char) = (0u32, 0u32);
        for (line, character, length, kind, modifiers) in absolute {
            let delta = if line == last_line {
                character - last_char
            } else {
                character
            };
            out.extend([line - last_line, delta, length, kind, modifiers]);
            (last_line, last_char) = (line, character);
        }
        json!({"data":out})
    }
}
