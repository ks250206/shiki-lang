//! Read-only graph snapshots and the boundary between Stage 2 byte spans
//! and the editor's UTF-16 coordinates.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::{AnalysisModuleInput, AnalysisRequest, SourceLoc};

fn bundled(name: &str) -> Option<String> {
    if name == "std.sync_events" {
        return Some("module std.sync_events\n\npub enum BroadcastRecv[T] { Item(T), Lagged(Int), Closed }\n".into());
    }
    if let Some(source) = shiki_compiler::compiler_host::provider_source(name) {
        return Some(source.into());
    }
    let mut text = shiki_interpreter::standard_module(name)?.to_owned();
    if let Some(extension) = shiki_interpreter::standard_extension(name) {
        text.push_str(extension);
    }
    Some(text)
}

impl Server {
    // The worker has already resolved the current overlay graph. Check its
    // identity before starting host preparation (which may itself need a
    // standalone Stage 2 query), including the package's lint policy.
    fn lint_key(&self, path: &Path, request: &AnalysisRequest) -> Option<String> {
        use sha2::{Digest, Sha256};
        if shiki_compiler::incremental::disabled() {
            return None;
        }
        let project = self.project(path).ok()?;
        if !project.extra.is_empty() {
            return None;
        }
        let mut hash = Sha256::new();
        for module in &request.modules {
            for field in [&module.key, &module.path, &module.source] {
                hash.update(field.len().to_le_bytes());
                hash.update(field.as_bytes());
            }
        }
        hash.update(format!("{:?}", project.lint.rules));
        Some(format!("{:x}", hash.finalize()))
    }

    pub(super) fn worker_diagnostics(
        &mut self,
        path: &Path,
        analysis: &Analysis,
        messages: &mut BTreeMap<String, Vec<Value>>,
    ) {
        analysis.diagnostics(messages);
        if analysis
            .response
            .diagnostics
            .iter()
            .any(|d| d.severity == "error")
        {
            return;
        }
        let key = self.lint_key(path, &analysis.request);
        let list = messages.entry(uri(path)).or_default();
        if let Some((previous, diagnostics)) = self.checks.get(path)
            && key.as_ref() == Some(previous)
        {
            list.extend_from_slice(diagnostics);
            return;
        }
        let start = list.len();
        let lines = Positions::new(&self.docs[path].text);
        // Keep the Edition 2026 quick-fix linter (ADR 0396) only for
        // graphs it can consume directly. Never translate a Stage 2 graph
        // back through the seed checker for diagnostics.
        let findings = if analysis
            .request
            .modules
            .iter()
            .any(|m| !crate::stage2_detect::seed_lint_compatible(&m.source))
        {
            let config = self.project(path).map(|p| p.lint).unwrap_or_default();
            analysis
                .binding_lints()
                .into_iter()
                .filter_map(|f| {
                    let severity = match config.get(f.code) {
                        Some(package::LintSeverity::Allow) => return None,
                        Some(package::LintSeverity::Deny) => 1,
                        _ => 2,
                    };
                    f.suppressed.is_none().then_some((f, severity))
                })
                .collect()
        } else {
            self.lint(path)
        };
        for (finding, severity) in findings {
            list.push(actions::diagnostic(&lines, &finding, severity));
        }
        if let Some(key) = key {
            self.checks
                .insert(path.to_owned(), (key, list[start..].to_vec()));
        }
    }

    pub(super) fn snapshot(
        &self,
        entry: &Path,
        generation: i64,
    ) -> Result<AnalysisRequest, String> {
        let project = self
            .project(entry)
            .map_err(|e| format!("{}: {}", e.file.display(), e.message))?;
        let doc = &self.docs[entry];
        let mut modules = vec![AnalysisModuleInput {
            key: "@".into(),
            path: uri(entry),
            source: doc.text.clone(),
        }];
        let mut seen = BTreeMap::<(usize, String), usize>::new();
        let mut pending = Vec::new();
        let mut owner = 0;
        let mut current = 0;
        loop {
            let source = &modules[current].source;
            // As in compiler/cli.shiki, implicit imports follow explicit ones.
            if source.contains("Broadcast") {
                pending.push((0, "std.sync_events".into()));
            }
            if shiki_interpreter::bytes::used(source) {
                pending.push((0, "std.octets".into()));
            }
            if let Ok(imports) = crate::imports::parse_imports(source) {
                pending.extend(imports.into_iter().rev().map(|i| (owner, i.path)));
            }
            loop {
                let Some((from, name)) = pending.pop() else {
                    return Ok(AnalysisRequest {
                        document_version: doc.version.max(0),
                        graph_generation: generation,
                        modules,
                    });
                };
                let (id, module) = project.resolve(from, &name);
                if let Some(&index) = seen.get(&(id, module.clone())) {
                    let key = &mut modules[index].key;
                    if key.split('\0').next() != Some(&name)
                        && !key
                            .split('\0')
                            .any(|s| s.strip_prefix("alias=") == Some(&name))
                    {
                        key.push_str(&format!("\0alias={name}"));
                    }
                    continue;
                }
                let path = project.module_file(id, &module);
                // A locked path dependency can also have a disk snapshot.
                // Only registry and Git snapshots are immutable in the editor.
                let external = project.packages[id].registry;
                let (source, standard) = if !external && let Some(text) = self.overlay(&path) {
                    (text.to_owned(), false)
                } else {
                    match project.read_module(id, &module, || self.read(&path)) {
                        Ok(source)
                            if shiki_interpreter::standard_module(&module) != Some(&source) =>
                        {
                            (source, false)
                        }
                        _ => match bundled(&module) {
                            Some(text) => (text, true),
                            None => continue,
                        },
                    }
                };
                let path = if external || !path.is_absolute() || standard {
                    source_uri(&source)
                } else {
                    uri(&path)
                };
                let key = if id == 0 || name.starts_with("std.") {
                    name
                } else {
                    format!("{name}\0{module}#{id}")
                };
                current = modules.len();
                seen.insert((id, module), current);
                modules.push(AnalysisModuleInput { key, path, source });
                owner = id;
                break;
            }
        }
    }
}

impl Analysis {
    pub(super) fn location(&self, span: &SourceLoc) -> Option<(&str, Value)> {
        let module = self.request.modules.get(span.file)?;
        module.source.get(span.start..span.end)?;
        Some((
            &module.path,
            range(
                &module.source,
                Span {
                    file: span.file,
                    start: span.start,
                    end: span.end,
                },
            ),
        ))
    }

    pub fn diagnostics(&self, out: &mut BTreeMap<String, Vec<Value>>) {
        for d in &self.response.diagnostics {
            let (path, range) = d
                .span
                .as_ref()
                .and_then(|s| self.location(s))
                .unwrap_or_else(|| {
                    (
                        self.request.modules[0].path.as_str(),
                        range("", Span::default()),
                    )
                });
            let item = json!({"source":"Shiki","code":d.code,"message":d.message,"range":range,
                "severity":if d.severity=="warning" {2} else {1}});
            let list = out.entry(path.into()).or_default();
            if !list.contains(&item) {
                list.push(item);
            }
        }
    }
}
