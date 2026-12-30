//! Hints for the errors of the frozen Stage 0 front end (ADR 0310), in the
//! words that Stage 2 uses for the same mistakes (#1177).
use crate::Project;
use shiki_syntax::Diagnostic;
use std::io;

/// Completes an error of the parser or the checker about `source`.
pub(crate) fn enrich(source: &str, d: &mut Diagnostic) {
    match d.code {
        "SHK-P001" if !d.message.contains("..<") && bare_range(source, d.span.start) => {
            d.message
                .push_str("; write a range as `0..<5` (half-open) or `0..=5` (inclusive)");
        }
        // One table has the fields and the methods, so that `x.f(...)` can
        // call a field of a function type (ADR 0294).
        "SHK-T007" => {
            let name = d
                .message
                .strip_prefix('\'')
                .and_then(|m| m.split_once("' is already a field of "))
                .filter(|(_, owner)| !owner.contains(';'))
                .map(|(name, _)| name.to_owned());
            if let Some(name) = name {
                d.message.push_str(&format!(
                    "; a field and a method cannot share a name, so rename one of them, such as the method to 'with_{name}'"
                ));
            }
        }
        _ => {}
    }
}

/// Whether `..` at `at` stands between two operands. `a ..b`, with a space
/// only on its left, is a spread or a rest pattern after a missing comma.
fn bare_range(source: &str, at: usize) -> bool {
    let (Some(left), Some(right)) = (
        source.get(..at),
        source.get(at..).and_then(|s| s.strip_prefix("..")),
    ) else {
        return false;
    };
    let operand = |c: char| c == '_' || c == '"' || c == '\'' || c.is_alphanumeric();
    let (before, after) = (
        left.trim_end_matches([' ', '\t']),
        right.trim_start_matches([' ', '\t']),
    );
    before.ends_with(|c| operand(c) || c == ')' || c == ']')
        && after.starts_with(|c| operand(c) || c == '(' || c == '-')
        && (before.len() == left.len() || after.len() != right.len())
}

/// The module `x` that the import `x.Model` may mean. The gatherers also read
/// it when there is no module `x.Model`, so that Stage 2 can say so.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn enclosing(import: &str) -> Option<String> {
    let (owner, _) = import.rsplit_once('.')?;
    (owner != "std").then(|| owner.to_owned())
}

/// Completes `cannot import 'x.Model'` when a module `x` has the item.
/// `package` is the one whose module has the import.
pub(crate) fn import_item(
    project: &Project,
    package: usize,
    d: &mut Diagnostic,
    read: impl FnOnce(&std::path::Path) -> io::Result<String>,
) {
    let Some((owner, name)) = (d.code == "SHK-I002")
        .then(|| d.message.strip_prefix("cannot import '")?.split_once("': "))
        .flatten()
        .and_then(|(path, _)| path.rsplit_once('.'))
        .map(|(owner, name)| (owner.to_owned(), name.to_owned()))
    else {
        return;
    };
    let (id, module) = project.resolve(package, &owner);
    let path = project.module_file(id, &module);
    let Ok(source) = project.read_module(id, &module, || read(&path)) else {
        return;
    };
    if !exports(&source, &name, id == package) {
        return;
    }
    // The part about a missing dependency `x` would mislead: `x` exists.
    if let Some(at) = d.message.find(", and '") {
        d.message.truncate(at);
    }
    d.message.push_str(&format!(
        "; '{name}' is an item of the module '{owner}', so write `import {owner}.{{{name}}}`"
    ));
}

/// Whether another module can import `name` from a module with this source.
fn exports(source: &str, name: &str, same_package: bool) -> bool {
    let Ok(p) = shiki_syntax::parse_syntax(source) else {
        return false;
    };
    let macros = p
        .syntax
        .iter()
        .flat_map(|s| &s.macros)
        .map(|(m, _)| &m.name);
    let consts = p.syntax.iter().flat_map(|s| &s.initializers);
    p.type_names()
        .chain(p.value_names())
        .chain(macros)
        .chain(consts.map(|(n, _)| n))
        .chain(p.templates.iter().map(|t| &t.name))
        .any(|n| {
            n.text == name && (n.public || same_package && p.package_visible.contains(&n.span))
        })
        || p.imports
            .iter()
            .flat_map(|i| &i.names)
            .any(|n| n.public && n.text == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_syntax::Span;

    #[test]
    fn a_bare_range_is_no_spread() {
        for (source, expected) in [
            ("for i in 0..5 {", true),
            ("for i in 0 .. n {", true),
            ("for i in xs.len()..-n {", true),
            ("P { a: 1 ..base }", false),
            ("P { a .. }", false),
            ("let r = 2..\n", false),
            ("f(..xs)", false),
            ("for i in 0..<5 {", false),
        ] {
            let at = source.find("..").unwrap();
            assert_eq!(bare_range(source, at), expected, "{source}");
        }
    }

    #[test]
    fn a_hint_is_added_once() {
        let mut d = Diagnostic::new(
            "SHK-T007",
            Span::default(),
            "'key' is already a field of Command",
        );
        enrich("", &mut d);
        let once = d.message.clone();
        assert!(once.ends_with("the method to 'with_key'"), "{once}");
        enrich("", &mut d);
        assert_eq!(d.message, once);
    }

    #[test]
    fn only_importable_names_are_exports() {
        let source = "pub struct Model { n: Int }\nstruct Hidden { n: Int }\npub(pkg) fn inner() -> Int { 1 }\npub const LIMIT: Int = 1\npub macro twice(n: Int) -> Int { n * 2 }\npub trait Show[T] { fn show(self: Self) -> T }\n";
        for name in ["Model", "LIMIT", "twice", "Show"] {
            assert!(exports(source, name, false), "{name}");
        }
        for name in ["Hidden", "Missing", "inner"] {
            assert!(!exports(source, name, false), "{name}");
        }
        assert!(exports(source, "inner", true));
        let source = "pub import y.{Other}\nimport y.{Plain}\n";
        assert!(exports(source, "Other", false));
        assert!(!exports(source, "Plain", false));
    }
}
