//! Renames use original source spelling and ranges, including in importing
//! modules. Every edit is checked against the snapshot before it is returned.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::SourceLoc;

#[derive(Default)]
pub(super) struct Sites {
    spans: BTreeMap<String, BTreeSet<(usize, usize)>>,
    // Original binding start -> start of its shorthand (possibly 'mut').
    shorthand: BTreeMap<usize, usize>,
}

impl Sites {
    pub fn add(&mut self, url: &str, start: usize, end: usize) {
        self.spans
            .entry(url.into())
            .or_default()
            .insert((start, end));
    }

    pub fn rename(
        &self,
        state: &Server,
        name: &str,
        kind: &str,
        new: &str,
    ) -> Result<Edit, String> {
        let uppercase = matches!(
            kind,
            "struct" | "enum" | "newtype" | "type" | "trait" | "const"
        );
        if !editor::valid_identifier(new)
            || new == "main"
            || (uppercase && !new.starts_with(char::is_uppercase))
            || (kind == "function" && new.starts_with(char::is_uppercase))
        {
            return Err(format!("'{new}' is not a valid identifier for {kind}"));
        }
        let mut changes = BTreeMap::new();
        let mut sources = BTreeMap::new();
        let mut shifts = BTreeMap::new();
        let mut labels = BTreeSet::new();
        for (url, spans) in &self.spans {
            let path = workspace::path(url).ok_or("read-only dependency")?;
            let source = state
                .workspace
                .as_ref()
                .and_then(|w| w.sources.get(&path))
                .or_else(|| state.docs.get(&path).map(|d| &d.text))
                .ok_or("external dependency")?;
            if !state.editable(url, source) {
                return Err(format!("read-only or changed file: {url}"));
            }
            // Cross-module renames conservatively reject existing names.
            // Local capture is checked precisely on the speculative result.
            if !local(kind)
                && new != name
                && shiki_syntax::lex_recovering(source)
                    .0
                    .iter()
                    .any(|t| t.kind == Kind::Ident && t.text(source) == new)
            {
                return Err(format!(
                    "renaming '{name}' to '{new}' would change what names refer to in {url}"
                ));
            }
            let lines = Positions::new(source);
            let mut edits = Vec::new();
            let mut next = String::new();
            let mut previous = 0;
            let mut offsets = vec![(0, 0)];
            for &(start, end) in spans {
                if start < previous || source.get(start..end) != Some(name) {
                    return Err(format!("ambiguous or stale reference in {url}"));
                }
                if new == name {
                    continue;
                }
                let edit_start = *self.shorthand.get(&start).unwrap_or(&start);
                next.push_str(
                    source
                        .get(previous..edit_start)
                        .ok_or("overlapping edits")?,
                );
                let replacement = if self.shorthand.contains_key(&start) {
                    labels.insert(SourceLoc {
                        file: 0,
                        start: next.len(),
                        end: next.len() + name.len(),
                    });
                    let prefix = format!("{name}: {}", &source[edit_start..start]);
                    offsets.push((start, next.len() + prefix.len()));
                    format!("{prefix}{new}")
                } else {
                    new.to_owned()
                };
                next.push_str(&replacement);
                previous = end;
                offsets.push((end, next.len()));
                let r = lines.range(Span {
                    file: 0,
                    start: edit_start,
                    end,
                });
                edits.push(json!({"range":r,"newText":replacement}));
            }
            next.push_str(&source[previous..]);
            shifts.insert(url.clone(), offsets);
            sources.insert(path, next);
            changes.insert(url.clone(), edits);
        }
        Ok(Edit {
            value: state.edits(changes),
            sources,
            shifts,
            labels,
        })
    }
}

pub(super) struct Edit {
    pub value: Value,
    labels: BTreeSet<SourceLoc>,
    pub sources: BTreeMap<PathBuf, String>,
    shifts: BTreeMap<String, Vec<(usize, usize)>>,
}

impl Edit {
    // A valid program can still silently bind a use to a different local.
    // Check both directions, including uses of names that weren't edited.
    pub fn preserves_bindings(&self, before: &Analysis, after: &Analysis) -> bool {
        let shift = |mut loc: SourceLoc| {
            let url = &before.request.modules[loc.file].path;
            if let Some(offsets) = self.shifts.get(url) {
                let map = |pos| {
                    let i = offsets.partition_point(|&(end, _)| end <= pos);
                    let (old, new) = offsets[i - 1];
                    new + (pos - old)
                };
                loc.start = map(loc.start);
                loc.end = map(loc.end);
            }
            loc
        };
        // Expanding a local shorthand introduces a second site for the
        // field label. It may be resolved separately by the worker.
        let added = self
            .labels
            .iter()
            .filter(|label| after.index.targets.contains_key(label))
            .count();
        before.index.targets.len() + added == after.index.targets.len()
            && before
                .index
                .targets
                .iter()
                .all(|(&site, &decl)| after.index.targets.get(&shift(site)) == Some(&shift(decl)))
    }
}

fn local(kind: &str) -> bool {
    matches!(
        kind,
        "local" | "pattern" | "parameter" | "closure" | "inferredClosure"
    )
}

pub(super) fn supported(name: &str, kind: &str) -> Result<(), String> {
    if name == "main" {
        return Err("main is the entry point and cannot be renamed".into());
    }
    if !editor::valid_identifier(name)
        || !(local(kind)
            || matches!(
                kind,
                "function" | "type" | "struct" | "enum" | "newtype" | "trait" | "const"
            ))
    {
        return Err(format!("'{name}' cannot be renamed"));
    }
    Ok(())
}

impl Analysis {
    // Stage 2 supplies original tokens even when the seed cannot parse a
    // record expression. Only consider the direct fields of a record brace,
    // never a nested block, call argument or an explicit field value.
    fn shorthands(&self, sites: &BTreeSet<(usize, usize)>) -> BTreeMap<usize, usize> {
        let mut out = BTreeMap::new();
        let text = &self.request.modules[0].source;
        let tokens: Vec<_> = self
            .response
            .editor
            .iter()
            .flat_map(|e| &e.tokens)
            .filter(|t| t.2 != "comment")
            .filter_map(|t| Some((t.0, t.1, text.get(t.0..t.1)?)))
            .collect();
        let bodies: BTreeSet<_> = self
            .facts()
            .iter()
            .filter(|f| f.kind == "body" && f.span.file == 0)
            .map(|f| f.span.start)
            .collect();
        let mut stack = vec![];
        for (i, &(start, end, word)) in tokens.iter().enumerate() {
            match word {
                "{" => {
                    let mut before = i;
                    if before > 0 && tokens[before - 1].2 == "]" {
                        let mut depth = 0;
                        while before > 0 {
                            before -= 1;
                            match tokens[before].2 {
                                "]" => depth += 1,
                                "[" => depth -= 1,
                                _ => (),
                            }
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    let record = before > 0
                        && !bodies.contains(&start)
                        && (before < 2 || tokens[before - 2].2 != "->")
                        && {
                            let (a, b, ty) = tokens[before - 1];
                            let owner = SourceLoc {
                                file: 0,
                                start: a,
                                end: b,
                            };
                            self.index.targets.get(&owner).map_or_else(
                                || ty.starts_with(char::is_uppercase),
                                |d| {
                                    matches!(
                                        self.kind(*d),
                                        "struct" | "type" | "newtype" | "variant"
                                    )
                                },
                            )
                        };
                    stack.push(record);
                }
                "(" | "[" => stack.push(false),
                ")" | "]" | "}" => {
                    stack.pop();
                }
                _ if stack.last() == Some(&true) && sites.contains(&(start, end)) => {
                    let field = i - usize::from(tokens[i - 1].2 == "mut");
                    if field > 0
                        && matches!(tokens[field - 1].2, "{" | ",")
                        && tokens.get(i + 1).is_some_and(|t| matches!(t.2, "," | "}"))
                    {
                        out.insert(start, tokens[field].0);
                    }
                }
                _ => (),
            }
        }
        out
    }

    pub fn target(&self, p: &Value) -> Option<(SourceLoc, SourceLoc)> {
        self.resolve(offset(&self.request.modules[0].source, &p["position"])?)
    }

    pub fn shared_target(&self, decl: SourceLoc) -> bool {
        decl.start == decl.end
            || self.symbol(decl).map_or_else(
                || {
                    !matches!(
                        self.kind(decl),
                        "parameter" | "local" | "pattern" | "closure" | "inferredClosure"
                    )
                },
                |s| s.visibility != "private",
            )
    }

    pub fn has_errors(&self) -> bool {
        self.response
            .diagnostics
            .iter()
            .any(|d| d.severity == "error")
    }

    pub fn rename(
        &self,
        state: &Server,
        req: &lsp_server::Request,
        roots: &BTreeMap<PathBuf, Box<Analysis>>,
    ) -> Result<Edit, String> {
        let (site, decl) = self
            .target(&req.params)
            .ok_or("no renameable symbol here")?;
        let name = self.text(decl).ok_or("missing declaration")?;
        let kind = self.kind(decl);
        supported(name, kind)?;
        let module = &self.request.modules[decl.file];
        if self.has_errors() {
            return Err(format!(
                "cannot rename while the file has errors: {}",
                self.response.diagnostics[0].message
            ));
        }
        if self.text(site) != Some(name) || !state.editable(&module.path, &module.source) {
            return Err("cannot rename an unresolved, generated or read-only symbol".into());
        }
        if self.symbol(decl).is_none()
            && !self
                .facts()
                .iter()
                .any(|f| f.span == decl && local(&f.kind))
        {
            return Err("cannot rename a built-in or synthetic item".into());
        }
        if req.method == "textDocument/prepareRename" {
            let range = self.location(&site).ok_or("invalid identifier")?.1;
            return Ok(Edit {
                value: json!({"range":range,"placeholder":name}),
                sources: Default::default(),
                shifts: Default::default(),
                labels: Default::default(),
            });
        }
        let new = req.params["newName"].as_str().ok_or("expected newName")?;
        let mut sites = Sites::default();
        sites.add(&module.path, decl.start, decl.end);
        for root in roots.values() {
            let Some(file) = root
                .request
                .modules
                .iter()
                .position(|m| m.path == module.path)
            else {
                continue;
            };
            let target = SourceLoc { file, ..decl };
            if root.request.modules[file].source != module.source {
                return Err("source changed during rename".into());
            }
            for (&s, &d) in &root.index.targets {
                if d == target {
                    let m = &root.request.modules[s.file];
                    if root.text(s) != Some(name) {
                        return Err("ambiguous or read-only reference".into());
                    }
                    sites.add(&m.path, s.start, s.end);
                }
            }
        }
        if local(kind) {
            if decl.file != 0 || sites.spans.len() != 1 {
                return Err("ambiguous local binding".into());
            }
            sites.shorthand = self.shorthands(&sites.spans[&module.path]);
        }
        sites.rename(state, name, kind, new)
    }
}
