//! Editor projections of one immutable Stage 2 result (ADR 0397).
//! The pipe thread indexes the entry once. File numbers are local to a
//! request, so joins between roots always use URI and original byte range.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::{AnalysisSymbol, EditorFact, SourceLoc as Loc};
use std::collections::HashMap;

fn entry(start: usize, end: usize) -> Loc {
    Loc {
        file: 0,
        start,
        end,
    }
}

fn base(ty: &str) -> &str {
    ty.trim()
        .trim_start_matches("dyn ")
        .split('[')
        .next()
        .unwrap_or_default()
        .trim()
}

fn plain(ty: &str) -> &str {
    base(ty).rsplit([':', '.']).next().unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Index {
    targets: BTreeMap<Loc, Loc>,
    kinds: HashMap<Loc, String>,
    types: HashMap<Loc, usize>,
    modules: HashMap<String, usize>,
    selected: HashMap<String, Loc>,
    annotations: HashMap<Loc, Loc>,
    parameters: HashMap<Loc, Vec<Loc>>,
    owners: HashMap<Loc, String>,
    symbols: HashMap<Loc, usize>,
}

impl Analysis {
    fn text(&self, span: Loc) -> Option<&str> {
        self.request
            .modules
            .get(span.file)?
            .source
            .get(span.start..span.end)
    }

    fn facts(&self) -> &[EditorFact] {
        self.response
            .editor
            .as_ref()
            .map_or(&[], |e| e.facts.as_slice())
    }

    fn tokens(&self) -> &[(usize, usize, String)] {
        self.response
            .editor
            .as_ref()
            .map_or(&[], |e| e.tokens.as_slice())
    }

    fn symbol(&self, decl: Loc) -> Option<&AnalysisSymbol> {
        self.response.symbols.get(*self.index.symbols.get(&decl)?)
    }

    fn kind(&self, decl: Loc) -> &str {
        self.index.kinds.get(&decl).map_or("local", String::as_str)
    }

    fn ty(&self, loc: Loc) -> Option<&str> {
        self.index
            .types
            .get(&loc)
            .map(|&i| self.response.types[i].ty.as_str())
            .or_else(|| self.text(*self.index.annotations.get(&loc)?))
    }

    // Qualified calls can cover the entire path. Keep just the selected
    // name for reference locations and leave the qualifier navigable.
    fn name_site(&self, site: Loc) -> Loc {
        let Some(text) = self.text(site) else {
            return site;
        };
        match text.rsplit_once('.') {
            Some((_, name)) if name.chars().all(|c| c.is_alphanumeric() || c == '_') => Loc {
                start: site.end - name.len(),
                ..site
            },
            _ => site,
        }
    }

    pub(super) fn build_index(&self) -> Index {
        let mut index = Index::default();
        let mut names = HashMap::new();
        let mut members = HashMap::new();
        for (i, s) in self.response.symbols.iter().enumerate() {
            let decl = s.selection_range;
            if self.text(decl).is_none() {
                continue;
            }
            index.symbols.insert(decl, i);
            index.kinds.insert(decl, s.kind.clone());
            index.targets.insert(decl, decl);
            if !matches!(s.kind.as_str(), "variant" | "method") {
                names.insert((decl.file, s.name.as_str()), decl);
            }
        }
        for f in self.facts() {
            let Some(name) = self.text(f.span) else {
                continue;
            };
            let Some(parent) = self.text(f.parent) else {
                continue;
            };
            match f.kind.as_str() {
                "annotation" => {
                    index.annotations.insert(f.parent, f.span);
                    continue;
                }
                "parameter" => index.parameters.entry(f.parent).or_default().push(f.span),
                "field" | "method" | "variant" | "traitMethod" | "associated" => {
                    let owner = if f.kind == "associated" {
                        &f.detail
                    } else {
                        parent
                    };
                    // Specialization can also emit a synthetic trait with
                    // the same method and an empty mapped owner.
                    if owner.is_empty() {
                        continue;
                    }
                    index.owners.insert(f.span, plain(owner).to_string());
                    members.insert((f.span.file, plain(owner), name), f.span);
                }
                "macro" => {
                    names.insert((f.span.file, name), f.span);
                }
                "local" | "closure" | "inferredClosure" => (),
                _ => continue,
            }
            index.targets.insert(f.span, f.span);
            index.kinds.insert(f.span, f.kind.clone());
        }
        for (i, t) in self.response.types.iter().enumerate() {
            index.types.insert(t.span, i);
        }
        for g in &self.response.references {
            if self.text(g.definition).is_none() {
                continue;
            }
            index.targets.insert(g.definition, g.definition);
            for &site in &g.references {
                if site.start < site.end && self.text(site).is_some() {
                    index.targets.insert(self.name_site(site), g.definition);
                }
            }
        }
        let text = &self.request.modules[0].source;
        let mut exports = HashMap::new();
        let module = |path: &str| {
            self.request.modules.iter().position(|m| {
                m.key
                    .split('\0')
                    .any(|k| k.strip_prefix("alias=").unwrap_or(k) == path)
            })
        };
        for (i, m) in self.request.modules.iter().enumerate() {
            if !m.source.contains("import") {
                continue;
            }
            for import in crate::imports::parse_imports(&m.source).unwrap_or_default() {
                let Some(file) = module(&import.path) else {
                    continue;
                };
                if i == 0 && import.names.is_empty() {
                    index.modules.insert(import.alias.text, file);
                }
                for n in import.names {
                    if i == 0 || n.public {
                        exports.insert((i, n.text), file);
                    }
                }
            }
        }
        let exported = |mut file, word: &str| {
            for _ in 0..=self.request.modules.len() {
                if let Some(&d) = names.get(&(file, word)) {
                    return Some(d);
                }
                file = *exports.get(&(file, word.to_owned()))?;
            }
            None
        };
        for (file, name) in exports.keys() {
            if *file == 0
                && let Some(d) = exported(0, name)
            {
                index.selected.insert(name.clone(), d);
            }
        }
        // Types, folded constants and enum constructors do not necessarily
        // enter infer.defs. Resolve them from the worker's declaration table,
        // respecting explicit imports and already resolved shadowing locals.
        let mut prev = "";
        let mut previous_site = entry(0, 0);
        let mut qualifier = entry(0, 0);
        for (start, end, kind) in self.tokens() {
            if kind == "comment" {
                continue;
            }
            let site = entry(*start, *end);
            let Some(word) = text.get(*start..*end) else {
                continue;
            };
            if kind == "identifier" && !index.targets.contains_key(&site) {
                let decl = if prev == "." {
                    let target = index.targets.get(&qualifier);
                    if let Some(d) = target.filter(|d| d.start == d.end) {
                        exported(d.file, word)
                    } else {
                        // Dynamic dispatch has no concrete implementation
                        // target in infer.defs. Follow the receiver's trait.
                        let receiver = index.types.get(&qualifier).map_or_else(
                            || self.text(qualifier).unwrap_or_default(),
                            |&i| plain(&self.response.types[i].ty),
                        );
                        let file = exported(0, receiver)
                            .or(target.copied())
                            .map_or(0, |d| d.file);
                        members.get(&(file, receiver, word)).copied()
                    }
                } else if let Some(&file) = index.modules.get(word) {
                    Some(Loc {
                        file,
                        start: 0,
                        end: 0,
                    })
                } else {
                    exported(0, word)
                };
                if let Some(d) = decl {
                    index.targets.insert(site, d);
                }
            }
            if word == "." {
                qualifier = previous_site;
            }
            previous_site = site;
            prev = word;
        }
        index
    }

    fn resolve(&self, at: usize) -> Option<(Loc, Loc)> {
        let (&site, &decl) = self
            .index
            .targets
            .range(..=entry(at, usize::MAX))
            .next_back()?;
        (site.end >= at && site.start < site.end).then_some((site, decl))
    }

    fn definition(&self, decl: Loc) -> Option<Value> {
        let (uri, range) = self.location(&decl)?;
        Some(json!({"uri":uri,"range":range}))
    }

    fn references(
        &self,
        decl: Loc,
        include: bool,
        roots: &BTreeMap<PathBuf, Box<Analysis>>,
    ) -> Option<Value> {
        let uri = &self.request.modules.get(decl.file)?.path;
        let mut found = vec![];
        if include {
            found.push(self.definition(decl)?);
        }
        for root in roots.values() {
            let Some(file) = root.request.modules.iter().position(|m| &m.path == uri) else {
                continue;
            };
            let target = Loc { file, ..decl };
            let mut targets = BTreeSet::from([target]);
            if root.kind(target) == "traitMethod" {
                for f in root.facts().iter().filter(|f| f.kind == "method") {
                    if root.index.owners.get(&target) == Some(&f.detail)
                        && root.text(f.span) == root.text(target)
                    {
                        targets.insert(f.span);
                    }
                }
            }
            let lines = Positions::new(&root.request.modules[0].source);
            for (&site, d) in root.index.targets.iter().take_while(|(s, _)| s.file == 0) {
                if site != target && targets.contains(d) && root.text(site).is_some() {
                    let range = lines.range(Span {
                        file: 0,
                        start: site.start,
                        end: site.end,
                    });
                    found.push(json!({"uri":root.request.modules[0].path,"range":range}));
                }
            }
        }
        Some(Value::Array(found))
    }

    pub(super) fn binding_lints(&self) -> Vec<crate::development::Finding> {
        use crate::development::{Finding, apply_suppressions};
        let span = |s: Loc| Span {
            file: s.file,
            start: s.start,
            end: s.end,
        };
        let text = &self.request.modules[0].source;
        let mut found = vec![];
        for group in &self.response.references {
            let decl = group.definition;
            if decl.file != 0 || !group.references.is_empty() {
                continue;
            }
            let Some(name) = self.text(decl) else {
                continue;
            };
            if name == "self" || name.starts_with('_') || name.is_empty() {
                continue;
            }
            let (code, what, anchor) = match self.kind(decl) {
                "parameter" => {
                    let Some(f) = self
                        .facts()
                        .iter()
                        .find(|f| f.span == decl && f.kind == "parameter")
                    else {
                        continue;
                    };
                    ("SHK-W001", "parameter", f.parent)
                }
                "local" if self.index.kinds.contains_key(&decl) => ("SHK-W003", "variable", decl),
                _ => continue,
            };
            found.push(Finding {
                anchor: span(anchor),
                span: span(decl),
                code,
                message: format!("unused {what} {name}"),
                fix: vec![],
                suppressed: None,
            });
        }
        apply_suppressions(text, found)
    }

    fn hover_at(&self, at: usize, markdown: bool) -> Option<Value> {
        let (site, label, docs) = if let Some((site, decl)) = self.resolve(at) {
            let name = self.text(decl)?;
            let source = &self.request.modules[decl.file].source;
            let kind = self.kind(decl);
            let symbol = self.symbol(decl);
            let written = || {
                let start = symbol.map_or(decl.start, |s| s.range.start.min(decl.start));
                let line = source[..start].rfind('\n').map_or(0, |p| p + 1);
                let header = source[line..]
                    .split(['\n', '{'])
                    .next()
                    .unwrap_or("")
                    .trim();
                if header.contains(name) {
                    header.to_string()
                } else {
                    name.to_string()
                }
            };
            let label = match kind {
                "struct" | "enum" | "trait" | "type" | "const" | "newtype" => written(),
                "variant" => format!("{}.{name}", self.index.owners.get(&decl)?),
                "traitMethod" => {
                    let start = source[..decl.start].rfind("fn ").unwrap_or(decl.start);
                    source[start..]
                        .split(['\n', '{', '}'])
                        .next()?
                        .trim()
                        .to_owned()
                }
                _ if name.is_empty() => format!(
                    "module {}",
                    self.request.modules[decl.file].key.split('\0').next()?
                ),
                _ => {
                    let ty = symbol
                        .and_then(|s| s.signature.as_deref())
                        .or_else(|| self.ty(decl))
                        .or_else(|| self.ty(site));
                    ty.map_or_else(written, |ty| format!("{name}: {ty}"))
                }
            };
            let mut docs = if matches!(kind, "parameter" | "local" | "closure" | "inferredClosure")
            {
                vec![]
            } else {
                navigate::comments(source, decl.start, matches!(kind, "field" | "variant"))
            };
            let contracts: Vec<_> = self
                .facts()
                .iter()
                .filter(|f| {
                    f.parent == decl
                        && matches!(f.kind.as_str(), "requires" | "ensures" | "decreases")
                })
                .filter_map(|f| Some(format!("{} {}", f.kind, self.text(f.span)?)))
                .collect();
            if !contracts.is_empty() {
                docs.push(contracts.join("\n"));
            }
            (site, label, docs)
        } else {
            let t = self
                .response
                .types
                .iter()
                .filter(|t| t.span.file == 0 && (t.span.start..t.span.end).contains(&at))
                .min_by_key(|t| t.span.end - t.span.start)?;
            (t.span, t.ty.clone(), vec![])
        };
        let (_, range) = self.location(&site)?;
        let mut value = if markdown {
            format!("```shiki\n{label}\n```")
        } else {
            label
        };
        for part in docs {
            value.push_str("\n\n");
            value.push_str(&part);
        }
        Some(
            json!({"range":range,"contents":{"kind":if markdown {"markdown"} else {"plaintext"},"value":value}}),
        )
    }

    fn inlay(&self, requested: &Value) -> Option<Value> {
        let text = &self.request.modules[0].source;
        let start = offset(text, &requested["start"])?;
        let end = offset(text, &requested["end"]).unwrap_or(text.len());
        let lines = Positions::new(text);
        let mut hints = BTreeSet::new();
        let mut arguments = HashMap::<Loc, usize>::new();
        for f in self
            .facts()
            .iter()
            .filter(|f| f.span.file == 0 && self.text(f.span).is_some())
        {
            let at = f.span.end;
            match f.kind.as_str() {
                "local" | "inferredClosure" if (start..end).contains(&at) => {
                    if f.kind == "local" && !text[at..].trim_start().starts_with('=') {
                        continue;
                    }
                    if let Some(ty) = self.ty(f.span) {
                        hints.insert((at, 1, format!(": {ty}")));
                    }
                }
                "argument" => {
                    let key = self.name_site(f.parent);
                    let Some(decl) = self.index.targets.get(&key) else {
                        continue;
                    };
                    let Some(params) = self.index.parameters.get(decl) else {
                        continue;
                    };
                    let index = arguments.entry(key).or_default();
                    let param = params
                        .iter()
                        .filter_map(|&s| self.text(s))
                        .filter(|n| *n != "self")
                        .nth(*index);
                    *index += 1;
                    if let Some(name) = param
                        && !name.starts_with('_')
                        && self.text(f.span) != Some(name)
                        && (start..end).contains(&f.span.start)
                    {
                        hints.insert((f.span.start, 2, format!("{name}:")));
                    }
                }
                _ => (),
            }
        }
        Some(Value::Array(
            hints
                .into_iter()
                .map(|(at, kind, label)| {
                    let mut hint = json!({"position":lines.position(at),"kind":kind,"label":label});
                    if kind == 2 {
                        hint["paddingRight"] = json!(true);
                    }
                    hint
                })
                .collect(),
        ))
    }

    fn semantic_tokens(&self) -> Value {
        let text = &self.request.modules[0].source;
        let mut encoder = symbols::Encoder::new(text);
        let tokens = self.tokens();
        for (i, &(start, end, ref lexical)) in tokens.iter().enumerate() {
            let site = entry(start, end);
            let Some(word) = self.text(site) else {
                continue;
            };
            let mut modifiers = 0;
            let kind = match lexical.as_str() {
                "symbol" => continue,
                "identifier" if let Some(&decl) = self.index.targets.get(&site) => {
                    modifiers = u32::from(site == decl);
                    match self.kind(decl) {
                        "const" => {
                            modifiers |= 2;
                            "variable"
                        }
                        "variant" => "enumMember",
                        "field" => "property",
                        "trait" => "interface",
                        "traitMethod" | "method" | "associated" => "method",
                        "struct" | "newtype" => "struct",
                        "parameter" | "inferredClosure" | "closure" => "parameter",
                        "function" | "operation" => "function",
                        k @ ("macro" | "enum" | "type") => k,
                        _ if decl.start == decl.end => "namespace",
                        _ => "variable",
                    }
                }
                "identifier" => {
                    let token = |i| tokens.get(i).and_then(|&(s, e, _)| text.get(s..e));
                    let member = i > 0 && token(i - 1) == Some(".");
                    match token(i + 1) {
                        Some("!") => "macro",
                        Some("(") if member => "method",
                        Some("(") => "function",
                        _ if member => "property",
                        _ if matches!(word, "dyn" | "true" | "false") => "keyword",
                        _ if word.starts_with(char::is_uppercase) => "type",
                        _ => "variable",
                    }
                }
                k => k,
            };
            encoder.emit(
                Span {
                    file: 0,
                    start,
                    end,
                },
                kind,
                modifiers,
            );
        }
        encoder.finish()
    }

    pub(super) fn answer(
        &self,
        req: &lsp_server::Request,
        state: &Server,
        roots: &BTreeMap<PathBuf, Box<Analysis>>,
    ) -> Option<Value> {
        let p = &req.params;
        let at = || offset(&self.request.modules[0].source, &p["position"]);
        match req.method.as_str() {
            "textDocument/inlayHint" => self.inlay(&p["range"]),
            "textDocument/semanticTokens/full" => Some(self.semantic_tokens()),
            "textDocument/completion" => {
                Some(self.completions(&self.request.modules[0].source, at()?, state.snippets))
            }
            "textDocument/hover" => self.hover_at(at()?, state.markdown),
            "textDocument/definition" => self.definition(self.resolve(at()?)?.1),
            "textDocument/references" => self.references(
                self.resolve(at()?)?.1,
                p["context"]["includeDeclaration"] == true,
                roots,
            ),
            _ => None,
        }
    }

    // Syntax recovery intentionally does not typecheck a broken graph.
    // For completion alone, blank the unfinished selector without moving
    // any existing offsets and close outstanding delimiters at EOF.
    pub(super) fn repair(&self, params: &Value) -> Option<String> {
        if self.response.diagnostics.is_empty() {
            return None;
        }
        let text = &self.request.modules[0].source;
        let at = offset(text, &params["position"])?;
        let mut source = text.clone();
        let prefix = text[..at].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        if let Some(left) = prefix.strip_suffix('.') {
            let end = text.len()
                - text[at..]
                    .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
                    .len();
            let start = left.strip_suffix('?').unwrap_or(left).len();
            source.replace_range(start..end, &" ".repeat(end - start));
        }
        let mut close = vec![];
        for &(s, e, ref kind) in self.tokens() {
            if kind != "symbol" {
                continue;
            }
            match text.get(s..e)? {
                "(" => close.push(')'),
                "[" => close.push(']'),
                "{" => close.push('}'),
                ")" | "]" | "}" => {
                    close.pop();
                }
                _ => (),
            }
        }
        if !close.is_empty() {
            source.push('\n');
            source.extend(close.into_iter().rev());
        }
        (source != *text).then_some(source)
    }

    pub(super) fn completions(&self, text: &str, at: usize, snippets: bool) -> Value {
        let prefix = text[..at].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        let mut items = BTreeMap::new();
        let mut add = |label: &str, kind: u8| {
            items.insert(label.to_string(), json!({"label":label,"kind":kind}));
        };
        let mut module = |file: usize| {
            for s in &self.response.symbols {
                if s.file != file || (file != 0 && s.visibility != "public") {
                    continue;
                }
                let kind = match s.kind.as_str() {
                    "function" | "operation" => 3,
                    "method" | "variant" => continue,
                    "const" => 21,
                    _ => 7,
                };
                add(&s.name, kind);
            }
            for f in self
                .facts()
                .iter()
                .filter(|f| f.kind == "macro" && f.span.file == file)
            {
                if (file == 0 && f.span.start < at || file != 0 && f.detail == "public")
                    && let Some(name) = self.text(f.span)
                {
                    add(&format!("{name}!"), 3);
                }
            }
        };
        if let Some(left) = prefix.strip_suffix('.') {
            let receiver = left.trim_end();
            let optional = receiver.ends_with('?');
            let end = receiver.trim_end_matches('?').trim_end().len();
            let name = text[..end]
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default();
            let site = entry(end - name.len(), end);
            let decl = self.index.targets.get(&site).copied();
            if let Some(&file) = self.index.modules.get(name)
                && decl.is_none_or(|d| d.start == d.end)
            {
                module(file);
            } else {
                self.members(end, name, decl, optional, &mut items);
            }
        } else {
            module(0);
            complete::vocabulary(&mut add);
            add("dyn", 14);
            add("Nat", 7);
            for name in self.index.modules.keys() {
                add(name, 9);
            }
            for (name, &decl) in &self.index.selected {
                add(name, if self.kind(decl) == "function" { 3 } else { 7 });
            }
            for f in self
                .facts()
                .iter()
                .filter(|f| f.span.file == 0 && f.span.end <= at)
            {
                let scope = match f.kind.as_str() {
                    "parameter" => self.symbol(f.parent).map(|s| s.range),
                    "local" | "closure" | "inferredClosure" => Some(f.parent),
                    _ => None,
                };
                if scope.is_some_and(|s| s.start <= at && at < s.end)
                    && let Some(name) = self.text(f.span)
                    && name != "_"
                {
                    add(name, 6);
                }
            }
            if snippets {
                for (label, body) in [
                    ("fn", "fn ${1:name}($2) {\n  $0\n}"),
                    ("let", "let ${1:name} = $0"),
                    ("if", "if ${1:condition} {\n  $0\n}"),
                ] {
                    if let Some(item) = items.get_mut(label) {
                        item["insertTextFormat"] = json!(2);
                        item["insertText"] = json!(body);
                    }
                }
            }
        }
        Value::Array(items.into_values().collect())
    }

    fn members(
        &self,
        end: usize,
        name: &str,
        decl: Option<Loc>,
        optional: bool,
        items: &mut BTreeMap<String, Value>,
    ) {
        let mut add = |name: &str, kind: u8, detail: Option<&str>| {
            let mut item = json!({"label":name,"kind":kind});
            if let Some(d) = detail {
                item["detail"] = json!(d);
            }
            items.insert(name.to_string(), item);
        };
        let mut ty = self
            .response
            .types
            .iter()
            .filter(|t| t.span.file == 0 && t.span.end == end)
            .min_by_key(|t| t.span.start)
            .map(|t| t.ty.as_str())
            .or_else(|| decl.and_then(|d| self.ty(d)));
        if optional
            && let Some(inner) = ty.and_then(|t| t.strip_prefix("Option[")?.strip_suffix(']'))
        {
            ty = Some(inner);
        }
        let static_access = decl
            .is_some_and(|d| matches!(self.kind(d), "struct" | "enum" | "newtype" | "type"))
            || ty.is_none() && name.starts_with(char::is_uppercase);
        let owner = if static_access {
            name
        } else {
            plain(ty.unwrap_or_default())
        };
        let file = if static_access {
            decl.map(|d| d.file)
        } else {
            ty.and_then(|t| {
                base(t)
                    .rsplit_once("::")
                    .or_else(|| base(t).rsplit_once('.'))
            })
            .and_then(|(m, _)| {
                self.request
                    .modules
                    .iter()
                    .position(|f| f.key.split('\0').next() == Some(m))
            })
            .or_else(|| self.index.selected.get(owner).map(|d| d.file))
            .or_else(|| {
                self.response
                    .symbols
                    .iter()
                    .find(|s| s.file == 0 && s.name == owner)
                    .map(|_| 0)
            })
        };
        for (&span, parent) in &self.index.owners {
            let kind = self.kind(span);
            let implicit = name.is_empty() && ty.is_none() && kind == "variant";
            if !implicit && (owner != parent || file.is_some_and(|i| i != span.file)) {
                continue;
            }
            if span.file != 0
                && (self.symbol(span).is_some_and(|s| s.visibility != "public")
                    || self
                        .facts()
                        .iter()
                        .any(|f| f.span == span && f.kind == "field" && f.detail != "public"))
            {
                continue;
            }
            let item = match kind {
                "variant" if implicit || static_access => 20,
                "associated" if static_access => 3,
                "field" if !static_access => 5,
                "method" | "traitMethod" if !static_access => 2,
                _ => continue,
            };
            if let Some(word) = self.text(span) {
                add(word, item, self.ty(span));
            }
        }
        if ty.is_none() && file.is_none() && !name.is_empty() {
            let effect = self.tokens().windows(2).any(|pair| {
                self.text(entry(pair[0].0, pair[0].1)) == Some("effect")
                    && self.text(entry(pair[1].0, pair[1].1)) == Some(name)
            });
            complete::namespace(name, effect, &mut |method, kind| add(method, kind, None));
        } else if !static_access && ty.is_some() && file.is_none() {
            static BUILTINS: std::sync::OnceLock<BTreeMap<String, String>> =
                std::sync::OnceLock::new();
            let sigs = BUILTINS.get_or_init(shiki_interpreter::prelude::signatures);
            for (key, detail) in sigs {
                if let Some((receiver, method)) = key.rsplit_once('.')
                    && base(receiver) == owner
                    && shiki_interpreter::prelude::METHODS.contains(&method)
                {
                    add(method, 2, Some(detail));
                }
            }
            // View methods are intentionally outside the Edition 2026
            // signature snapshot. Keep constructors on the source types.
            for &method in shiki_interpreter::prelude::VIEW_METHODS {
                let supported = match owner {
                    "Array" => matches!(method, "as_view" | "as_slice" | "view"),
                    "String" => matches!(method, "as_view" | "view"),
                    "StrView" => !matches!(
                        method,
                        "as_slice"
                            | "first"
                            | "last"
                            | "index_of"
                            | "iter"
                            | "split_at"
                            | "to_array"
                    ),
                    "Slice" => matches!(
                        method,
                        "as_slice"
                            | "view"
                            | "len"
                            | "is_empty"
                            | "get"
                            | "first"
                            | "last"
                            | "slice"
                            | "split_at"
                            | "contains"
                            | "index_of"
                            | "starts_with"
                            | "ends_with"
                            | "iter"
                            | "to_array"
                    ),
                    _ => false,
                };
                if supported {
                    add(method, 2, None);
                }
            }
        }
    }
}
