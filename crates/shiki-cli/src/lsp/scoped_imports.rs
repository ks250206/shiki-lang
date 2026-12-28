//! Stage 2 keys share one namespace, so a snapshot names each module by
//! `Project::module_key`, however its importers spell it. Two kinds of tags
//! follow in the key. `alias=PATH#ID` is a spelling in the package `ID`, which
//! `resolve.build_package_tables` also reads. `name=PATH` is what to show for
//! a key that no source can write.
use shiki_compiler::stage2_query::{AnalysisModuleInput, AnalysisResponse};

fn path(key: &str) -> &str {
    key.split('\0').next().unwrap()
}

/// The package id of a module outside the root package.
fn package(key: &str) -> Option<&str> {
    let tag = key.split('\0').nth(1)?;
    if tag.starts_with("alias=") {
        return None;
    }
    tag.rsplit_once('#').map(|(_, id)| id)
}

/// Record that a module of the package `from` imports the module as `name`.
pub(super) fn spell(key: &mut String, from: usize, name: &str) {
    let importer = if from == 0 {
        String::new()
    } else {
        from.to_string()
    };
    let alias = format!("alias={name}#{importer}");
    if path(key) != name && !key.split('\0').any(|k| k == alias) {
        key.push('\0');
        key.push_str(&alias);
    }
}

/// Record the name to show for a dependency that the root package lacks.
pub(super) fn show(key: &mut String, user_names: impl FnOnce(&str) -> String) {
    if key.starts_with('#') {
        let name = user_names(path(key));
        key.push_str("\0name=");
        key.push_str(&name);
    }
}

/// The path of a module as the messages and types of `restore` have it.
pub(super) fn shown(key: &str) -> &str {
    key.split('\0')
        .find_map(|k| k.strip_prefix("name="))
        .unwrap_or_else(|| path(key))
}

pub(super) fn resolve(modules: &[AnalysisModuleInput], from: usize, name: &str) -> Option<usize> {
    let owner = package(&modules[from].key).unwrap_or_default();
    // As in compiler/resolve.shiki, a spelling of this package comes first.
    let alias = format!("alias={name}#{owner}");
    let spelled = |m: &AnalysisModuleInput| m.key.split('\0').any(|k| k == alias);
    modules
        .iter()
        .position(spelled)
        .or_else(|| modules.iter().position(|m| path(&m.key) == name))
}

/// Write the keys that no source can write out of the text of a response.
pub(super) fn restore(modules: &[AnalysisModuleInput], result: &mut AnalysisResponse) {
    let mut names: Vec<_> = modules
        .iter()
        .map(|m| (path(&m.key), shown(&m.key)))
        .filter(|(key, name)| key != name)
        .collect();
    if names.is_empty() {
        return;
    }
    // `#2.lib.sub` before `#2.lib`.
    names.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
    let text = |s: &mut String| {
        let mut out = String::new();
        let mut rest = s.as_str();
        while let Some(at) = rest.find('#') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let found = names.iter().find_map(|(key, name)| {
                let after = rest.strip_prefix(key)?;
                let ends = |c: char| c != '_' && !c.is_alphanumeric();
                (after.is_empty() || after.starts_with(ends)).then_some((name, after))
            });
            if let Some((name, after)) = found {
                out.push_str(name);
                rest = after;
            } else {
                out.push('#');
                rest = &rest[1..];
            }
        }
        out.push_str(rest);
        *s = out;
    };
    for d in &mut result.diagnostics {
        text(&mut d.message);
        for r in &mut d.related {
            text(&mut r.message);
        }
        for fix in &mut d.suggested_fixes {
            text(&mut fix.title);
            for edit in &mut fix.edits {
                text(&mut edit.replacement);
            }
        }
    }
    for s in &mut result.symbols {
        if let Some(signature) = &mut s.signature {
            text(signature);
        }
        s.effects.iter_mut().for_each(text);
    }
    for t in &mut result.types {
        text(&mut t.ty);
    }
    if let Some(editor) = &mut result.editor {
        for f in &mut editor.facts {
            text(&mut f.detail);
        }
        for literal in &mut editor.default_structs {
            text(&mut literal.ty);
        }
    }
}
