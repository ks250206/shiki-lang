//! Edition 2026 fallback. Keep the seed's binding-preserving local rename
//! (including shorthand expansion) and extend navigation for exported items.
use super::*;

impl Server {
    pub(super) fn seed_actions(&mut self, params: &Value) -> Value {
        let mut actions = match self.code_actions(params) {
            Some(Value::Array(actions)) => actions,
            _ => return json!([]),
        };
        let Some(p) = file(params) else {
            return json!([]);
        };
        let mut loaded = Loaded::default();
        let result = self.program(&p, &mut loaded);
        let errors = loaded.report.merge(
            crate::collect_diagnostics(result, &loaded.files),
            &mut loaded.files,
        );
        for d in errors.into_iter().filter(|d| d.span.file == 0) {
            let item = json!({"source":"Shiki","severity":1,"code":d.code,"message":d.message,"range":range(&self.docs[&p].text,d.span)});
            self.workspace();
            if let Some(import) = fixes::Import::discover(self, &p, params, item) {
                import.actions(
                    self,
                    &self.client_uri(&p),
                    &self.docs[&p].text,
                    &mut actions,
                    |path, name| {
                        self.workspace
                            .as_ref()
                            .and_then(|w| w.sources.get(path))
                            .and_then(|text| {
                                shiki_syntax::module_info(&crate::host_source::seed_text(text)).ok()
                            })
                            .is_some_and(|info| {
                                info.types
                                    .iter()
                                    .chain(&info.values)
                                    .any(|n| n.public && n.text == name)
                            })
                    },
                );
            }
        }
        Value::Array(actions)
    }

    pub(super) fn seed_search(
        &mut self,
        method: &str,
        params: &Value,
        output: &mut impl Write,
    ) -> io::Result<Option<Result<Value, String>>> {
        let Some(p) = file(params) else {
            return Ok(None);
        };
        let Some(doc) = self.docs.get(&p) else {
            return Ok(None);
        };
        let Some(at) = offset(&doc.text, &params["position"]) else {
            return Ok(None);
        };
        let mut loaded = Loaded::default();
        let Ok(program) = self.program(&p, &mut loaded) else {
            return Ok(None);
        };
        let checked = shiki_interpreter::check(&program).ok();
        let nav = self.navigation(&p, &loaded, &program, checked.as_ref());
        let Some((site, decl)) =
            nav.resolve(0, loaded.checked_offset(navigate::normalize(&doc.text, at)))
        else {
            return Ok(None);
        };
        let Some(item) = nav.decl(decl) else {
            return Ok(None);
        };
        if decl.file == 0
            && !program
                .type_names()
                .chain(program.value_names())
                .any(|n| n.span == decl && n.public)
        {
            return Ok(None);
        }
        let Some(definition) = loaded.written(decl) else {
            return Ok(None);
        };
        let Some(site) = loaded.written(site) else {
            return Ok(None);
        };
        let url = &loaded.files[decl.file].0;
        let target = workspace::path(url);
        let prepare = json!({"range":range(&doc.text,site),"placeholder":loaded.slice(decl)});
        let index = self.workspace();
        let mut issue = match &target {
            Some(path) => index.coverage(path),
            None => Some("external or standard library declaration".into()),
        };
        let mut roots = target
            .as_ref()
            .map(|path| index.callers(path))
            .unwrap_or_default();
        roots.insert(p.clone());
        if let Some(path) = &target
            && index.sources.contains_key(path)
        {
            roots.insert(path.clone());
        }
        let mut sites = rename::Sites::default();
        let mut locations = vec![];
        if params["context"]["includeDeclaration"] == true {
            locations.push(json!({"uri":url,"range":range(loaded.text(decl.file),definition)}));
        }
        sites.add(url, definition.start, definition.end);
        for root in &roots {
            let mut collect = || -> Option<()> {
                let mut snapshot = Loaded::default();
                let program = self
                    .program_source(root, &self.read(root).ok()?, &mut snapshot)
                    .ok()?;
                let checked = shiki_interpreter::check(&program).ok();
                let nav = self.navigation(root, &snapshot, &program, checked.as_ref());
                let original = nav.decls.iter().find(|d| {
                    snapshot.files[d.span.file].0 == *url
                        && snapshot
                            .written(d.span)
                            .is_some_and(|s| s.start == definition.start && s.end == definition.end)
                })?;
                for s in nav.uses(original.span) {
                    let s = snapshot.written(s)?;
                    let file = &snapshot.files[s.file].0;
                    sites.add(file, s.start, s.end);
                    let location = json!({"uri":file,"range":range(snapshot.text(s.file),s)});
                    if !locations.contains(&location) {
                        locations.push(location)
                    }
                }
                checked?;
                Some(())
            };
            if collect().is_none() {
                issue.get_or_insert_with(|| format!("analysis failed for {}", root.display()));
            }
        }
        if method == "textDocument/references" {
            if let Some(reason) = issue {
                workspace::warn(output, &reason)?;
            }
            return Ok(Some(Ok(Value::Array(locations))));
        }
        Ok(Some((|| {
            if let Some(reason) = issue {
                return Err(format!("cannot rename: {reason}"));
            }
            let kind = match item.item {
                navigate::Item::Function if item.owner.is_none() => "function",
                navigate::Item::Type => "type",
                navigate::Item::Const => "const",
                _ => return Err("this item cannot be renamed".into()),
            };
            let name = loaded.slice(decl).ok_or("invalid declaration")?;
            rename::supported(name, kind)?;
            if loaded.text(0).get(site.start..site.end) != Some(name) {
                return Err("ambiguous identifier".into());
            }
            if !self.editable(url, loaded.text(decl.file)) {
                return Err("read-only declaration".into());
            }
            if method == "textDocument/prepareRename" {
                return Ok(prepare);
            }
            let edit = sites.rename(
                self,
                name,
                kind,
                params["newName"].as_str().ok_or("expected newName")?,
            )?;
            let mut trial = Server::default();
            trial.docs.clone_from(&self.docs);
            trial.open_uris.clone_from(&self.open_uris);
            trial.folders.clone_from(&self.folders);
            for (path, text) in edit.sources {
                trial.docs.insert(path, Document { text, version: 0 });
            }
            for root in roots {
                let mut snapshot = Loaded::default();
                let program = trial
                    .program_source(
                        &root,
                        &trial.read(&root).map_err(|e| e.to_string())?,
                        &mut snapshot,
                    )
                    .map_err(|d| d.message)?;
                shiki_interpreter::check(&program).map_err(|d| d.message)?;
            }
            Ok(edit.value)
        })()))
    }
}
