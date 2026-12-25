//! A preview is a transaction on the exact source bytes used during inspection.
//! The second link never calls the original (possibly filesystem) reader.
use super::*;
use shiki_interpreter::{Hole, check, inspect, with_standard_module};
use shiki_syntax::{load, load_package, parse, parse_expression_with_imports};

const ENTRY: &str = ".";

fn located(names: &[String], error: Diagnostic) -> String {
    let file = error.span.file;
    let message = diagnostic(error);
    if file != 0
        && let Some(module) = names.get(file)
    {
        return format!("{module}: {message}");
    }
    message
}

pub(super) struct Snapshot {
    cmd: String,
    names: Vec<String>,
    sources: BTreeMap<String, String>,
    holes: Vec<Hole>,
}

impl Snapshot {
    pub(super) fn open_for(
        cmd: &str,
        source: &str,
        mut read: impl FnMut(&str) -> io::Result<String>,
    ) -> Result<Self> {
        let mut pre_inputs = vec![("@".to_owned(), source.to_owned())];
        let mut pre_loaded = BTreeMap::<String, String>::new();
        let mut pending: Vec<String> = crate::imports::parse_imports(source)
            .unwrap_or_default()
            .into_iter()
            .rev()
            .map(|i| i.path)
            .collect();
        while let Some(module) = pending.pop() {
            if pre_loaded.contains_key(&module) {
                continue;
            }
            if let Ok(text) = with_standard_module(&module, read(&module)) {
                if let Ok(more) = crate::imports::parse_imports(&text) {
                    pending.extend(more.into_iter().rev().map(|i| i.path));
                }
                pre_loaded.insert(module.clone(), text.clone());
                pre_inputs.push((module, text));
            }
        }
        crate::frontend::guard_unmigrated_sources(cmd, &pre_inputs, &[]).map_err(diagnostic)?;

        let mut names = vec![ENTRY.to_owned()];
        let mut sources = BTreeMap::from([(ENTRY.to_owned(), source.to_owned())]);
        let mut program = load_package(
            source,
            |_, module| (0, module.into()),
            |_, module, id| {
                debug_assert_eq!(id, names.len());
                let text = match pre_loaded.get(module) {
                    Some(text) => text.clone(),
                    None => with_standard_module(module, read(module))?,
                };
                names.push(module.into());
                sources.insert(module.into(), text.clone());
                Ok(text)
            },
        )
        .map_err(|e| located(&names, e))?;
        shiki_interpreter::c_import::prepare(&mut program);
        let holes = inspect(&program).map_err(|e| located(&names, e))?;
        Ok(Self {
            cmd: cmd.to_owned(),
            names,
            sources,
            holes,
        })
    }

    fn revisions(&self) -> Value {
        Value::Object(
            self.sources
                .iter()
                .map(|(name, text)| (name.clone(), Value::String(revision(text))))
                .collect(),
        )
    }

    pub(super) fn describe(&self) -> Value {
        let single = self.names.len() == 1;
        let holes = self
            .holes
            .iter()
            .map(|h| {
                let mut entry = json!({
                    "name":h.name,"expectedType":h.ty.to_string(),
                    "startByte":h.span.start,"endByte":h.span.end
                });
                if !single {
                    entry["file"] = json!(self.names[h.span.file]);
                }
                entry
            })
            .collect::<Vec<_>>();
        if single {
            json!({"schemaVersion":1,"revision":revision(&self.sources[ENTRY]),"holes":holes})
        } else {
            json!({"schemaVersion":2,"revisions":self.revisions(),"holes":holes})
        }
    }

    pub(super) fn patch(mut self, change: &Value) -> Result<Value> {
        let single = change["schemaVersion"] == 1;
        let edits = if single {
            if self.names.len() != 1 || change["revision"] != revision(&self.sources[ENTRY]) {
                return Err("SHK-H002 stale revision or unexpected imports".into());
            }
            let [hole] = self.holes.as_slice() else {
                return Err("SHK-H002 expected a single hole".into());
            };
            vec![
                json!({"file":ENTRY,"startByte":hole.span.start,"hole":change["hole"],
                    "replacement":change["replacement"]}),
            ]
        } else if change["schemaVersion"] == 2 {
            if change["revisions"] != self.revisions() {
                return Err("SHK-H002 stale revision or unexpected modules".into());
            }
            change["edits"]
                .as_array()
                .ok_or("SHK-H002 expected edits")?
                .clone()
        } else {
            return Err("SHK-H002 unsupported patch version".into());
        };
        if edits.is_empty() || edits.len() != self.holes.len() {
            return Err("SHK-H002 expected one edit for every hole".into());
        }
        let mut holes = self
            .holes
            .iter()
            .map(|h| ((self.names[h.span.file].as_str(), h.span.start as u64), h))
            .collect::<BTreeMap<_, _>>();
        let mut replacements = BTreeMap::new();
        let mut imports = BTreeMap::new();
        for edit in &edits {
            let file = edit["file"].as_str().ok_or("SHK-H002 expected file")?;
            let offset = edit["startByte"]
                .as_u64()
                .ok_or("SHK-H002 expected startByte")?;
            let hole = holes
                .remove(&(file, offset))
                .ok_or("SHK-H002 duplicate or unknown hole")?;
            if edit["hole"] != hole.name {
                return Err("SHK-H002 unknown hole".into());
            }
            let expr = edit["replacement"]
                .as_str()
                .ok_or("SHK-H002 missing replacement")?;
            if crate::frontend::primary() == "stage2" {
                if let Some(reason) = crate::stage2_detect::stage_a_requires_stage2_source(expr) {
                    return Err(format!(
                        "error[SHK-B001]: `shiki {}` does not support packages requiring Stage 2 ({reason}) yet",
                        self.cmd
                    ));
                }
            } else if let Some(reason) = crate::stage2_detect::stage0_only_reason(
                expr,
                crate::stage2_detect::Guidance::Syntax,
            ) {
                return Err(format!(
                    "error[SHK-B002]: this package uses Stage 2 syntax ({reason}), which requires the distributed Shiki CLI built with Stage 2 (not a Stage 0-only build)"
                ));
            }
            let aliases = match imports.entry(file) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(parse(&self.sources[file]).map_err(diagnostic)?.imports)
                }
            };
            let invalid = |e| format!("{file} ?{}: {}", hole.name, diagnostic(e));
            parse_expression_with_imports(expr, aliases).map_err(invalid)?;
            let wrapped = format!("({expr})");
            // A trailing line comment must not consume the closing parenthesis
            // or any source to the right of the hole.
            parse_expression_with_imports(&wrapped, aliases).map_err(invalid)?;
            replacements.insert(hole.span, wrapped);
        }
        // Larger offsets first so UTF-8 ranges remain valid in each file.
        let mut changed = BTreeSet::new();
        for (span, expr) in replacements.into_iter().rev() {
            let name = &self.names[span.file];
            changed.insert(name);
            self.sources
                .get_mut(name)
                .unwrap()
                .replace_range(span.start..span.end, &expr);
        }
        let patched_inputs: Vec<(String, String)> = self
            .names
            .iter()
            .filter_map(|name| {
                let key = if name == ENTRY {
                    "@".to_owned()
                } else {
                    name.clone()
                };
                self.sources.get(name).map(|text| (key, text.clone()))
            })
            .collect();
        crate::frontend::guard_unmigrated_sources(&self.cmd, &patched_inputs, &[])
            .map_err(diagnostic)?;
        let mut program = load(&self.sources[ENTRY], |name, _| {
            self.sources
                .get(name)
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        })
        .map_err(|e| located(&self.names, e))?;
        shiki_interpreter::c_import::prepare(&mut program);
        check(&program).map_err(|e| located(&self.names, e))?;
        if single {
            let source = &self.sources[ENTRY];
            Ok(json!({"source":source,"revision":revision(source)}))
        } else {
            let sources = changed
                .into_iter()
                .map(|k| (k, &self.sources[k]))
                .collect::<BTreeMap<_, _>>();
            Ok(json!({"schemaVersion":2, "sources":sources,"revisions":self.revisions()}))
        }
    }
}
