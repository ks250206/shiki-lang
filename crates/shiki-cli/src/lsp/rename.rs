//! Renames use original source spelling and ranges, including in importing
//! modules. Every edit is checked against the snapshot before it is returned.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::SourceLoc;

#[derive(Default)]
pub(super) struct Sites(pub BTreeMap<String, BTreeSet<(usize, usize)>>);

impl Sites {
    pub fn add(&mut self, url: &str, start: usize, end: usize) {
        self.0.entry(url.into()).or_default().insert((start, end));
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
        for (url, spans) in &self.0 {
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
            // Even a successful type check can hide capture by a binding of
            // the same type. Reject reuse of an identifier in any edited module.
            if new != name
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
                next.push_str(&source[previous..start]);
                next.push_str(new);
                previous = end;
                offsets.push((end, next.len()));
                let r = lines.range(Span {
                    file: 0,
                    start,
                    end,
                });
                edits.push(json!({"range":r,"newText":new}));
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
        })
    }
}

pub(super) struct Edit {
    pub value: Value,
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
        before.index.targets.len() == after.index.targets.len()
            && before
                .index
                .targets
                .iter()
                .all(|(&site, &decl)| after.index.targets.get(&shift(site)) == Some(&shift(decl)))
    }
}

pub(super) fn supported(name: &str, kind: &str) -> Result<(), String> {
    if name == "main" {
        return Err("main is the entry point and cannot be renamed".into());
    }
    if !editor::valid_identifier(name)
        || !matches!(
            kind,
            "function"
                | "type"
                | "struct"
                | "enum"
                | "newtype"
                | "trait"
                | "const"
                | "local"
                | "pattern"
                | "parameter"
        )
    {
        return Err(format!("'{name}' cannot be renamed"));
    }
    Ok(())
}

impl Analysis {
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
            && !self.facts().iter().any(|f| {
                f.span == decl && matches!(f.kind.as_str(), "local" | "parameter" | "pattern")
            })
        {
            return Err("cannot rename a built-in or synthetic item".into());
        }
        if req.method == "textDocument/prepareRename" {
            let range = self.location(&site).ok_or("invalid identifier")?.1;
            return Ok(Edit {
                value: json!({"range":range,"placeholder":name}),
                sources: Default::default(),
                shifts: Default::default(),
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
        sites.rename(state, name, kind, new)
    }
}
