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
        .split(['[', '+'])
        .next()
        .unwrap_or_default()
        .trim()
}

fn plain(ty: &str) -> &str {
    base(ty).rsplit([':', '.']).next().unwrap_or_default()
}

// Split only top-level arguments, e.g. Box[Map[K, V], (X, Y)].
fn type_arguments(ty: &str) -> Vec<&str> {
    let Some(inner) = ty.split_once('[').and_then(|(_, t)| t.strip_suffix(']')) else {
        return vec![];
    };
    let mut depth = 0usize;
    let mut start = 0;
    let mut args = vec![];
    for (i, ch) in inner.char_indices() {
        match ch {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => (),
        }
    }
    args.push(inner[start..].trim());
    args
}

fn substitute(ty: &str, params: &HashMap<&str, &str>) -> String {
    let mut out = String::new();
    let mut start = 0;
    for (i, c) in ty
        .char_indices()
        .filter(|(_, c)| !c.is_alphanumeric() && *c != '_')
    {
        let word = &ty[start..i];
        out.push_str(params.get(word).copied().unwrap_or(word));
        out.push(c);
        start = i + c.len_utf8();
    }
    let word = &ty[start..];
    out.push_str(params.get(word).copied().unwrap_or(word));
    out
}

#[derive(Default)]
pub(super) struct Index {
    pub(super) targets: BTreeMap<Loc, Loc>,
    kinds: HashMap<Loc, String>,
    types: HashMap<Loc, usize>,
    modules: HashMap<String, usize>,
    selected: HashMap<String, Loc>,
    annotations: HashMap<Loc, Loc>,
    parameters: HashMap<Loc, BTreeMap<usize, Loc>>,
    bodies: HashMap<Loc, Loc>,
    owners: HashMap<Loc, String>,
    symbols: HashMap<Loc, usize>,
}

impl Analysis {
    pub(super) fn text(&self, span: Loc) -> Option<&str> {
        self.request
            .modules
            .get(span.file)?
            .source
            .get(span.start..span.end)
    }

    pub(super) fn facts(&self) -> &[EditorFact] {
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

    pub(super) fn symbol(&self, decl: Loc) -> Option<&AnalysisSymbol> {
        self.response.symbols.get(*self.index.symbols.get(&decl)?)
    }

    pub(super) fn kind(&self, decl: Loc) -> &str {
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
        let mut macros = HashMap::new();
        let mut macro_uses = BTreeSet::new();
        let mut effect = "";
        for (i, s) in self.response.symbols.iter().enumerate() {
            let decl = s.selection_range;
            // The operations of an effect with several members (ADR 0398)
            // follow it. They are only named through it, `Store.get`.
            if s.kind == "effect" {
                effect = &s.name;
            }
            let member = s.kind == "operation" && !s.name.starts_with(char::is_uppercase);
            // A generated layout method can map to the record's name.
            if self.text(decl).is_none() || (s.kind == "method" && self.text(decl) != Some(&s.name))
            {
                continue;
            }
            index.symbols.entry(decl).or_insert(i);
            index.kinds.entry(decl).or_insert_with(|| s.kind.clone());
            index.targets.insert(decl, decl);
            if member {
                index.owners.insert(decl, effect.to_string());
                members.insert((decl.file, effect, s.name.as_str()), decl);
            } else if !matches!(s.kind.as_str(), "variant" | "method") {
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
                "body" => {
                    index.bodies.insert(f.parent, f.span);
                    continue;
                }
                "macroUse" => {
                    macro_uses.insert(self.name_site(f.span));
                    continue;
                }
                "parameter" => {
                    if name != "self" && !index.symbols.contains_key(&f.span) {
                        let params = index.parameters.entry(f.parent).or_default();
                        let slot = f.detail.parse().unwrap_or(params.len());
                        params.insert(slot, f.span);
                    }
                }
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
                "generatedMethod" | "generatedAssociated" => {
                    members.insert((f.span.file, parent, f.detail.as_str()), f.parent);
                    continue;
                }
                "macro" => {
                    macros.insert((f.span.file, name), f.span);
                }
                "local" | "pattern" | "closure" | "inferredClosure" => (),
                _ => continue,
            }
            index.targets.insert(f.span, f.span);
            index.kinds.entry(f.span).or_insert_with(|| f.kind.clone());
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
        let mut aliases = HashMap::new();
        let mut exports = HashMap::new();
        for (i, m) in self.request.modules.iter().enumerate() {
            if !m.source.contains("import") {
                continue;
            }
            for import in crate::imports::parse_imports(&m.source).unwrap_or_default() {
                let Some(file) = scoped_imports::resolve(&self.request.modules, i, &import.path)
                else {
                    continue;
                };
                if import.names.is_empty() {
                    if i == 0 {
                        index.modules.insert(import.alias.text.clone(), file);
                    }
                    aliases.insert((i, import.alias.text), file);
                }
                for n in import.names {
                    exports.insert((i, n.text), (file, n.public));
                }
            }
        }
        let exported = |mut file, word: &str, is_macro: bool| {
            let table = if is_macro { &macros } else { &names };
            for depth in 0..=self.request.modules.len() {
                if let Some(&d) = table.get(&(file, word)) {
                    return Some(d);
                }
                let &(next, public) = exports.get(&(file, word.to_owned()))?;
                if depth > 0 && !public {
                    return None;
                }
                file = next;
            }
            None
        };
        for (file, name) in exports.keys() {
            if *file == 0
                && let Some(d) = exported(0, name, false)
            {
                index.selected.insert(name.clone(), d);
            }
        }
        // Types, folded constants and enum constructors do not necessarily
        // enter infer.defs. Resolve them from the worker's declaration table,
        // respecting explicit imports and already resolved shadowing locals.
        for (current, m) in self.request.modules.iter().enumerate() {
            let tokens = if current == 0 {
                self.tokens()
            } else if let Some(tokens) = self
                .response
                .editor
                .as_ref()
                .and_then(|e| e.dependencies.get(current - 1))
            {
                tokens
            } else {
                continue;
            };
            let text = &m.source;
            let mut prev = "";
            let mut previous_site = entry(0, 0);
            let mut qualifier = entry(0, 0);
            let mut opened = vec![];
            let mut stream = tokens.iter().filter(|t| t.2 != "comment").peekable();
            while let Some(&(start, end, ref kind)) = stream.next() {
                let site = Loc {
                    file: current,
                    start,
                    end,
                };
                let Some(word) = text.get(start..end) else {
                    continue;
                };
                let next = stream.peek().and_then(|t| text.get(t.0..t.1));
                let label = next == Some(":") && matches!(prev, "{" | "," | "(");
                let is_macro = text[end..].starts_with('!')
                    && (macro_uses.contains(&site) || next == Some("!"));
                if kind == "identifier"
                    && !label
                    && (is_macro || !index.targets.contains_key(&site))
                {
                    let decl = if prev == "." {
                        let target = index.targets.get(&qualifier);
                        if let Some(d) = target.filter(|d| d.start == d.end) {
                            exported(d.file, word, is_macro)
                        } else {
                            // Dynamic dispatch has no concrete implementation target.
                            let receiver = index.types.get(&qualifier).map_or_else(
                                || self.text(qualifier).unwrap_or_default(),
                                |&i| plain(&self.response.types[i].ty),
                            );
                            let file = exported(current, receiver, false)
                                .or(target.copied())
                                .map_or(current, |d| d.file);
                            members.get(&(file, receiver, word)).copied()
                        }
                    } else if is_macro {
                        exported(current, word, true)
                    } else if let Some(&file) = aliases.get(&(current, word.to_owned())) {
                        Some(Loc {
                            file,
                            start: 0,
                            end: 0,
                        })
                    } else {
                        exported(current, word, false)
                    };
                    if let Some(d) = decl {
                        index.targets.insert(site, d);
                    } else if is_macro {
                        index.targets.remove(&site);
                    }
                }
                if word == "." {
                    qualifier = previous_site;
                }
                // `Store[Int].get` names an operation of `Store`.
                let mut whole = site;
                if word == "[" {
                    opened.push(previous_site);
                } else if word == "]"
                    && let Some(name) = opened.pop()
                    && let Some(d) = index.targets.get(&name)
                    && index.kinds.get(d).is_some_and(|k| k == "effect")
                {
                    whole = name;
                }
                previous_site = whole;
                prev = word;
            }
        }
        index
    }

    pub(super) fn resolve(&self, at: usize) -> Option<(Loc, Loc)> {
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
        let mut seen = BTreeSet::new();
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
            let mut positions = HashMap::new();
            for (&site, d) in &root.index.targets {
                if site == target || !targets.contains(d) || root.text(site).is_none() {
                    continue;
                }
                let module = &root.request.modules[site.file];
                if seen.insert((&module.path, site.start, site.end)) {
                    let lines = positions
                        .entry(site.file)
                        .or_insert_with(|| Positions::new(&module.source));
                    let range = lines.range(Span {
                        file: site.file,
                        start: site.start,
                        end: site.end,
                    });
                    found.push(json!({"uri":module.path,"range":range}));
                }
            }
        }
        Some(Value::Array(found))
    }

    // ADR 0111. Use the supplied keys and required fields from the same
    // checked literal. A shorthand field's reference points to a local.
    pub(super) fn missing_defaults(&self) -> Vec<shiki_compiler::stage2_query::AnalysisDiagnostic> {
        let mut errors = vec![];
        let Some(editor) = &self.response.editor else {
            return errors;
        };
        if !self.response.diagnostics.is_empty() {
            return errors;
        }
        for literal in &editor.default_structs {
            let supplied: BTreeSet<_> = literal.supplied.iter().collect();
            if let Some(name) = literal.required.iter().find(|key| !supplied.contains(*key)) {
                errors.push(shiki_compiler::stage2_query::AnalysisDiagnostic {
                    anchor: None,
                    span_origin: None,
                    severity: "error".into(),
                    code: "SHK-T002".into(),
                    message: format!(
                        "missing required field '{name}' of {} (no default value declared)",
                        literal.ty
                    ),
                    span: Some(literal.span),
                    related: vec![],
                    suggested_fixes: vec![],
                });
            }
        }
        errors
    }

    // A syntax error in a later item prevents the parser from expanding
    // layouts. Ask the same worker for independent errors in prior records.
    pub(super) fn layout_prefix(&self) -> Option<usize> {
        let text = &self.request.modules[0].source;
        if !text.contains("@bitfield") && !text.contains("@packet") {
            return None;
        }
        let error = self
            .response
            .diagnostics
            .iter()
            .filter(|d| d.code == "SHK-P001")
            .filter_map(|d| d.span.filter(|s| s.file == 0))
            .map(|s| s.start)
            .min()?;
        let mut depth = 0usize;
        let mut record = false;
        let mut end = None;
        for &(s, e, _) in self.tokens().iter().take_while(|t| t.0 < error) {
            match text.get(s..e)? {
                "struct" if depth == 0 => record = true,
                "{" => depth += 1,
                "}" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && record {
                        end = Some(e);
                        record = false;
                    }
                }
                _ => (),
            }
        }
        end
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
                fix_refused: None,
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
                let start = decl.start;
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
                "function" if !self.response.diagnostics.is_empty() => written(),
                "struct" | "newtype"
                    if self.facts().iter().any(|f| {
                        f.parent == decl
                            && matches!(f.kind.as_str(), "generatedMethod" | "generatedAssociated")
                            && self.text(site) == Some(&f.detail)
                    }) =>
                {
                    // The generated declaration has no source signature. Use
                    // the inferred argument and result types of this call.
                    let call = self
                        .response
                        .types
                        .iter()
                        .filter(|t| {
                            t.span.file == site.file
                                && t.span.start <= site.start
                                && site.end < t.span.end
                        })
                        .min_by_key(|t| t.span.end - t.span.start)?;
                    let args = self
                        .facts()
                        .iter()
                        .filter(|f| f.kind == "argument" && self.name_site(f.parent) == site)
                        .filter_map(|f| self.ty(f.span))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("fn {name}.{}({args}) -> {}", self.text(site)?, call.ty)
                }
                "struct" | "enum" | "trait" | "type" | "const" | "newtype" | "effect"
                | "effect-group" => written(),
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
                    scoped_imports::shown(&self.request.modules[decl.file].key)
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
            docs.extend(self.implementation_info(decl, None));
            (site, label, docs)
        } else {
            let t = self
                .response
                .types
                .iter()
                .filter(|t| t.span.file == 0 && (t.span.start..t.span.end).contains(&at))
                .min_by_key(|t| t.span.end - t.span.start)?;
            let docs = self
                .derived_call(at)
                .map(|(owner, site)| self.implementation_info(owner, Some(site)))
                .unwrap_or_default();
            (t.span, t.ty.clone(), docs)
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
                    let param = params.get(index).and_then(|&s| self.text(s));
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
                        "trait" | "effect" => "interface",
                        "effect-group" => "type",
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
                        Some("!") if tokens[i + 1].0 == end => "macro",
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
        if let Some(at) = at()
            && let Some(value) = attributes::request(&self.request.modules, at, &req.method)
        {
            return Some(value);
        }
        match req.method.as_str() {
            "textDocument/documentHighlight" => {
                let (_, decl) = self.resolve(at()?)?;
                let sites = self
                    .index
                    .targets
                    .iter()
                    .filter(|(_, d)| **d == decl)
                    .map(|(s, _)| {
                        (
                            Span {
                                file: s.file,
                                start: s.start,
                                end: s.end,
                            },
                            *s == decl,
                        )
                    });
                Some(structure::highlights(
                    &self.request.modules[0].source,
                    matches!(
                        self.kind(decl),
                        "local" | "parameter" | "field" | "pattern" | "closure" | "inferredClosure"
                    ),
                    sites,
                ))
            }
            "textDocument/implementation" => self.implementations(p, roots),
            "textDocument/inlayHint" => self.inlay(&p["range"]),
            "textDocument/semanticTokens/full" => Some(self.semantic_tokens()),
            "textDocument/completion" => {
                Some(self.completions(&self.request.modules[0].source, at()?, state.snippets, None))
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

    fn receiver_type(&self, end: usize) -> Option<&str> {
        self.response
            .types
            .iter()
            .filter(|t| t.span.file == 0 && t.span.end == end)
            .min_by_key(|t| t.span.start)
            .map(|t| t.ty.as_str())
            .filter(|ty| !matches!(*ty, "" | "?"))
    }

    // Blank the unfinished selector, preserving receiver offsets. Match
    // existing closers first. An unmatched call inside a block must end at
    // the cursor, before the next statement or the block's closing brace.
    pub(super) fn repair(&self, params: &Value) -> Option<String> {
        if self.response.diagnostics.is_empty() {
            return None;
        }
        let text = &self.request.modules[0].source;
        let at = offset(text, &params["position"])?;
        if attributes::request(&self.request.modules, at, "textDocument/completion").is_some() {
            return None;
        }
        let mut source = text.clone();
        let prefix = text[..at].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
        if let Some(left) = prefix.strip_suffix('.').filter(|s| !s.ends_with('.')) {
            let end = text.len()
                - text[at..]
                    .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
                    .len();
            let start = left.strip_suffix('?').unwrap_or(left).len();
            let receiver_end = text[..start].trim_end().len();
            let selector_error = self.response.diagnostics.iter().any(|d| {
                d.span
                    .is_some_and(|s| s.file == 0 && s.start < end && start < s.end)
            });
            // Blanking a valid field can change the enclosing expression's
            // type (e.g. p.x + 1) and erase the receiver from the new query.
            if end == prefix.len() || selector_error || self.receiver_type(receiver_end).is_none() {
                source.replace_range(start..end, &" ".repeat(end - start));
            }
        }
        let mut stack = vec![];
        let mut missing = String::new();
        for &(s, e, ref kind) in self.tokens() {
            if kind != "symbol" {
                continue;
            }
            match text.get(s..e)? {
                "(" => stack.push((s, ')')),
                "[" => stack.push((s, ']')),
                "{" => stack.push((s, '}')),
                close @ (")" | "]" | "}") => {
                    let Some(index) = stack.iter().rposition(|&(_, c)| close.starts_with(c)) else {
                        continue;
                    };
                    for (open, c) in stack.drain(index + 1..).rev() {
                        if open < at && at <= s && c != '}' {
                            missing.push(c);
                        }
                    }
                    stack.pop();
                }
                _ => (),
            }
        }
        while let Some(&(open, c)) = stack.last() {
            if open >= at || c == '}' {
                break;
            }
            missing.push(c);
            stack.pop();
        }
        source.insert_str(at, &missing);
        if !stack.is_empty() {
            source.push('\n');
            source.extend(stack.into_iter().rev().map(|(_, c)| c));
        }
        (source != *text).then_some(source)
    }

    // A failing parse can omit the entire entry from the declaration
    // table. Recover names from Stage 2 tokens in the active scopes only.
    fn lexical_names(&self, at: usize, add: &mut impl FnMut(&str, u8)) {
        let words: Vec<_> = self
            .tokens()
            .iter()
            .filter(|t| t.2 != "comment")
            .filter_map(|(s, e, k)| Some((*s, self.text(entry(*s, *e))?, k.as_str())))
            .collect();
        let mut scopes = vec![vec![]];
        let mut params = vec![];
        let mut signature = false;
        let mut depth = 0usize;
        let mut braces = 0usize;
        for (i, &(start, word, _)) in words.iter().enumerate() {
            let next = |n: usize| words.get(i + n).map(|t| t.1);
            if braces == 0
                && matches!(
                    word,
                    "fn" | "struct" | "enum" | "newtype" | "trait" | "type" | "const"
                )
                && let Some(&(_, label, "identifier")) = words.get(i + 1)
            {
                add(
                    label,
                    match word {
                        "fn" => 3,
                        "const" => 21,
                        _ => 7,
                    },
                );
            }
            match word {
                "{" => braces += 1,
                "}" => braces = braces.saturating_sub(1),
                _ => (),
            }
            if start >= at {
                continue;
            }
            match word {
                "fn" => {
                    signature = true;
                    params.clear();
                }
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                "{" => {
                    scopes.push(std::mem::take(&mut params));
                    signature = false;
                }
                "}" if scopes.len() > 1 => {
                    scopes.pop();
                }
                "let" | "for" => {
                    let skip = 1 + usize::from(next(1) == Some("mut"));
                    if let Some(&(s, name, "identifier")) = words.get(i + skip)
                        && name != "_"
                        && s + name.len() <= at
                    {
                        scopes.last_mut().unwrap().push(name);
                    }
                }
                _ if signature && depth == 1 && next(1) == Some(":") => params.push(word),
                _ => (),
            }
        }
        for name in scopes.into_iter().flatten() {
            add(name, 6);
        }
    }

    pub(super) fn completions(
        &self,
        text: &str,
        at: usize,
        snippets: bool,
        original: Option<&Self>,
    ) -> Value {
        let items = self.completion_items(text, at, snippets, original);
        Value::Array(items.into_values().collect())
    }

    fn completion_items(
        &self,
        text: &str,
        at: usize,
        snippets: bool,
        original: Option<&Self>,
    ) -> BTreeMap<String, Value> {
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
                    "operation" if self.index.owners.contains_key(&s.selection_range) => continue,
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
        if let Some(left) = prefix.strip_suffix('.').filter(|s| !s.ends_with('.')) {
            let receiver = left.trim_end();
            let optional = receiver.ends_with('?');
            let end = receiver.trim_end_matches('?').trim_end().len();
            let end = self.effect_name(end).unwrap_or(end);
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
                let resolved = self.members(end, name, decl, optional, &mut items);
                // An unknown receiver offers every builtin method, so a
                // nonempty list alone does not indicate successful repair.
                if let Some(original) = original
                    && (!resolved || items.is_empty() || original.receiver_type(end).is_some())
                {
                    let before = original.completion_items(text, at, snippets, None);
                    if !resolved || before.keys().any(|k| !items.contains_key(k)) {
                        return before;
                    }
                }
            }
        } else {
            module(0);
            if !self.response.symbols.iter().any(|s| s.file == 0)
                && !self.response.diagnostics.is_empty()
            {
                self.lexical_names(at, &mut add);
            }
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
                    "parameter" => self
                        .index
                        .bodies
                        .get(&f.parent)
                        .copied()
                        .or_else(|| self.symbol(f.parent).map(|s| s.range)),
                    "local" | "pattern" | "closure" | "inferredClosure" => Some(f.parent),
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
        items
    }

    // The end of `Store` for a receiver `Store[Int]` that names an effect.
    fn effect_name(&self, end: usize) -> Option<usize> {
        let text = self.request.modules[0].source.get(..end)?;
        let mut depth = 0usize;
        let open = text
            .strip_suffix(']')?
            .char_indices()
            .rev()
            .find(|&(_, c)| {
                depth += usize::from(c == ']');
                let found = c == '[' && depth == 0;
                depth -= usize::from(c == '[' && depth > 0);
                found
            })?;
        let (_, decl) = self.resolve(open.0)?;
        (self.kind(decl) == "effect").then_some(open.0)
    }

    fn members(
        &self,
        end: usize,
        name: &str,
        decl: Option<Loc>,
        optional: bool,
        items: &mut BTreeMap<String, Value>,
    ) -> bool {
        let mut add = |name: &str, kind: u8, detail: Option<&str>| {
            let mut item = json!({"label":name,"kind":kind});
            if let Some(d) = detail {
                item["detail"] = json!(d);
            }
            items.insert(name.to_string(), item);
        };
        let mut ty = self
            .receiver_type(end)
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
                    .position(|f| scoped_imports::shown(&f.key) == m)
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
        let applies = |span: Loc| file.is_none_or(|i| i == span.file);
        for f in self
            .facts()
            .iter()
            .filter(|f| applies(f.parent) && self.text(f.parent).is_some_and(|n| plain(n) == owner))
        {
            match f.kind.as_str() {
                "generatedAssociated" if static_access => add(&f.detail, 3, None),
                "generatedMethod" if !static_access => add(&f.detail, 2, None),
                "implements" if !static_access => {
                    for method in self.facts().iter().filter(|m| {
                        m.kind == "defaultMethod" && self.text(m.parent) == Some(plain(&f.detail))
                    }) {
                        if let Some(word) = self.text(method.span) {
                            add(word, 2, self.ty(method.span));
                        }
                    }
                }
                _ => (),
            }
        }
        let generics = self
            .facts()
            .iter()
            .filter(|f| {
                f.kind == "generic" && applies(f.parent) && self.text(f.parent) == Some(owner)
            })
            .filter_map(|f| self.text(f.span));
        let substitutions: HashMap<_, _> = generics
            .zip(type_arguments(ty.unwrap_or_default()))
            .collect();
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
                "associated" | "operation" if static_access => 3,
                "field" if !static_access => 5,
                "method" | "traitMethod" if !static_access => 2,
                _ => continue,
            };
            if let Some(word) = self.text(span) {
                let detail = self.ty(span);
                let concrete = detail
                    .filter(|_| kind == "field" && !substitutions.is_empty())
                    .map(|t| substitute(t, &substitutions));
                add(word, item, concrete.as_deref().or(detail));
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
        ty.is_some() || static_access || name.is_empty()
    }
}
