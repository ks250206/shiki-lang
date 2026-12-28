//! Stage 2 keys share one namespace. When a dependency imports a local
//! module also present in the application, qualify only the conflicting
//! path on the wire. The alias, declaration and editor text stay unchanged.
use super::*;
use shiki_compiler::stage2_query::{AnalysisModuleInput, AnalysisResponse, SourceLoc};

fn package(key: &str) -> Option<&str> {
    let tag = key.split('\0').nth(1)?;
    // A module of the root package has no tag but those of its aliases.
    if tag.starts_with("alias=") {
        return None;
    }
    tag.rsplit_once('#').map(|(_, id)| id)
}

pub(super) fn resolve(modules: &[AnalysisModuleInput], from: usize, path: &str) -> Option<usize> {
    let owner = package(&modules[from].key);
    // As in compiler/resolve.shiki, a spelling of this package comes first.
    let alias = format!("alias={path}#{}", owner.unwrap_or_default());
    let named = |m: &AnalysisModuleInput| m.key.split('\0').any(|k| k == alias);
    modules.iter().position(named).or_else(|| {
        modules
            .iter()
            .enumerate()
            .filter(|(_, m)| m.key.split('\0').next() == Some(path))
            .min_by_key(|(_, m)| package(&m.key) != owner)
            .map(|(file, _)| file)
    })
}

#[derive(Default)]
pub(super) struct Prefixes {
    keys: BTreeMap<usize, String>,
    inserted: BTreeMap<usize, Vec<(usize, usize)>>,
}

pub(super) fn qualify(modules: &mut [AnalysisModuleInput]) -> Prefixes {
    let mut prefixes = Prefixes::default();
    let mut names = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    for m in modules.iter() {
        let name = m.key.split('\0').next().unwrap();
        if !names.insert(name) {
            conflicts.insert(name.to_owned());
        }
    }
    if conflicts.is_empty() {
        return prefixes;
    }
    let mut edits = vec![];
    for (file, m) in modules.iter().enumerate() {
        let Some(owner) = package(&m.key) else {
            continue;
        };
        let imports = crate::imports::parse_imports(&m.source).unwrap_or_default();
        let (mut tokens, _) = shiki_syntax::lex_recovering(&m.source);
        tokens.retain(|t| t.kind != shiki_syntax::Kind::Trivia);
        let starts = tokens
            .windows(2)
            .filter(|w| w[0].text(&m.source) == "import")
            .map(|w| w[1].span.start);
        for (import, at) in imports.iter().zip(starts) {
            if !conflicts.contains(&import.path) {
                continue;
            }
            let Some(target) = resolve(modules, file, &import.path) else {
                continue;
            };
            if package(&modules[target].key) == Some(owner) {
                edits.push((file, at, target, format!("_pkg{owner}.")));
            }
        }
    }
    for (file, at, target, prefix) in edits.into_iter().rev() {
        prefixes.keys.entry(target).or_insert_with(|| {
            let key = &mut modules[target].key;
            let old = key.clone();
            key.insert_str(0, &prefix);
            old
        });
        modules[file].source.insert_str(at, &prefix);
        prefixes
            .inserted
            .entry(file)
            .or_default()
            .push((at, prefix.len()));
    }
    prefixes
}

impl Prefixes {
    pub(super) fn restore(
        self,
        modules: &mut [AnalysisModuleInput],
        result: &mut AnalysisResponse,
    ) {
        if self.inserted.is_empty() {
            return;
        }
        for (file, key) in self.keys {
            modules[file].key.clone_from(&key);
            result.files[file].key = key;
        }
        let restore = |file, mut pos: usize| {
            if let Some(edits) = self.inserted.get(&file) {
                for &(at, len) in edits.iter().rev() {
                    if pos > at {
                        pos = pos.saturating_sub(len).max(at);
                    }
                }
            }
            pos
        };
        let span = |s: &mut SourceLoc| {
            s.start = restore(s.file, s.start);
            s.end = restore(s.file, s.end);
        };
        for (&file, edits) in &self.inserted {
            for &(at, len) in edits.iter().rev() {
                modules[file].source.replace_range(at..at + len, "");
            }
        }
        if let Some(lookup) = &mut result.lookup {
            for i in &mut lookup.impls {
                span(&mut i.span);
            }
            for item in &mut lookup.items {
                if let Some(s) = &mut item.span {
                    span(s);
                }
            }
        }
        for d in &mut result.diagnostics {
            if let Some(s) = &mut d.span {
                span(s);
            }
            for r in &mut d.related {
                span(&mut r.span);
            }
            for e in d.suggested_fixes.iter_mut().flat_map(|f| &mut f.edits) {
                span(&mut e.span);
            }
        }
        for s in &mut result.symbols {
            span(&mut s.selection_range);
            span(&mut s.range);
        }
        for t in &mut result.types {
            span(&mut t.span);
        }
        for g in &mut result.references {
            span(&mut g.definition);
            for s in &mut g.references {
                span(s);
            }
        }
        if let Some(editor) = &mut result.editor {
            for literal in &mut editor.default_structs {
                span(&mut literal.span);
            }
            for f in &mut editor.facts {
                span(&mut f.span);
                span(&mut f.parent);
            }
            for (i, tokens) in editor.dependencies.iter_mut().enumerate() {
                tokens.retain_mut(|(start, end, _)| {
                    *start = restore(i + 1, *start);
                    *end = restore(i + 1, *end);
                    *start < *end
                });
            }
        }
    }
}
