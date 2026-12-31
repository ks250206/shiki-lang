//! Import errors of Stage 2 as the host reports them. The compiler places a
//! wrong `module` declaration at the import of the file, which `shiki test`
//! can generate, and says of a missing module only that it is missing. The
//! host resolved the package graph, so it knows the file and the package.
use crate::imports;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// A package of the graph the compiler asked for.
#[derive(Clone)]
pub(super) struct Package {
    pub src: PathBuf,
    /// Whether it is the package under test rather than a dependency.
    pub own: bool,
    pub deps: BTreeMap<String, usize>,
}

const ERROR: &str = ": error[SHK-I002]: ";

/// `text` with every import error in it pointing at its cause.
pub(super) fn explain(text: &str) -> Cow<'_, str> {
    if !text.contains("SHK-I002") {
        return text.into();
    }
    text.split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            match explain_line(body, super::graph_packages()) {
                Some(better) => better + &line[body.len()..],
                None => line.to_owned(),
            }
        })
        .collect::<String>()
        .into()
}

fn explain_line(line: &str, mut packages: Vec<Package>) -> Option<String> {
    let mut json: Option<serde_json::Value> = serde_json::from_str(line).ok();
    let (site, message) = match &json {
        Some(v) => {
            if v["code"] != "SHK-I002" {
                return None;
            }
            (
                v["span"]["file"].as_str()?.to_owned(),
                v["message"].as_str()?.to_owned(),
            )
        }
        None => {
            let (place, message) = line.split_once(ERROR)?;
            // `path:line:column`, and a path can hold colons of its own.
            let path = place.rsplitn(3, ':').nth(2)?;
            (path.to_owned(), message.to_owned())
        }
    };
    let file = Path::new(&site);
    if packages.is_empty() {
        packages.push(Package {
            src: file.parent()?.to_owned(),
            own: true,
            deps: BTreeMap::new(),
        });
    }
    if let Some(local) = imports::mismatched(&message) {
        let (path, text, range) = declaration(file, local, &packages)?;
        if json.is_some() {
            return Some(super::diagnostic(
                "SHK-I002",
                &message,
                &path,
                &text,
                range.start,
                range.end,
            ));
        }
        let (line, column) = crate::lines::line_column(&text, range.start);
        return Some(format!("{path}:{line}:{column}{ERROR}{message}"));
    }
    let import = message
        .strip_prefix("cannot import '")?
        .strip_suffix("': not found")?;
    let from = &packages[owner(file, &packages)?];
    let deps = from.deps.iter();
    let hint = imports::own_module_hint(
        &from.src,
        deps.map(|(alias, &id)| (alias.as_str(), packages[id].src.as_path())),
        import,
    )?;
    Some(match &mut json {
        Some(v) => {
            v["message"] = serde_json::json!(message + &hint);
            v.to_string()
        }
        None => format!("{line}{hint}"),
    })
}

/// The innermost package that holds `file`.
fn owner(file: &Path, packages: &[Package]) -> Option<usize> {
    crate::test_report::innermost(file, packages.iter().map(|p| p.src.as_path()))
}

/// The file that `site` imports as the module `local` although it declares
/// another name, with its text and the place of that name.
fn declaration(
    site: &Path,
    local: &str,
    packages: &[Package],
) -> Option<(String, String, std::ops::Range<usize>)> {
    let wrong = |path: PathBuf| {
        let text = fs::read_to_string(&path).ok()?;
        let (name, range) = imports::declared_module(&text)?;
        (name != local).then(|| (path.display().to_string(), text, range))
    };
    let written = || {
        let text = fs::read_to_string(site).ok()?;
        let from = &packages[owner(site, packages)?];
        imports::parse_imports(&text)
            .ok()?
            .into_iter()
            .find_map(|import| {
                let (prefix, rest) = import.path.split_once('.').unwrap_or((&import.path, "lib"));
                let (src, module) = match from.deps.get(prefix) {
                    Some(&id) => (&packages[id].src, rest),
                    None => (&from.src, import.path.as_str()),
                };
                (module == local)
                    .then(|| wrong(imports::module_path(src, module)))
                    .flatten()
            })
    };
    // No such import is written: `check` and `test` generate an entry that
    // imports the modules of the package and of its tests. They report it
    // as the package directory or as the package's own entry.
    written().or_else(|| {
        packages
            .iter()
            .filter(|p| p.own)
            .find_map(|p| wrong(imports::module_path(&p.src, local)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_errors_point_at_their_cause() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let (app, lib, tests) = (
            root.join("app/src"),
            root.join("lib/src"),
            root.join("app/tests"),
        );
        for dir in [&app, &lib, &tests] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(app.join("main.shiki"), "import money\n").unwrap();
        fs::write(app.join("report.shiki"), "").unwrap();
        fs::write(lib.join("lib.shiki"), "// note\nmodule money\n").unwrap();
        fs::write(tests.join("t.shiki"), "import report\n").unwrap();
        let package = |src: &PathBuf, own, deps: &[(&str, usize)]| Package {
            src: src.clone(),
            own,
            deps: deps.iter().map(|(n, id)| (n.to_string(), *id)).collect(),
        };
        let packages = vec![
            package(&app, true, &[("money", 1)]),
            package(&lib, false, &[]),
            package(&tests, true, &[("app", 0), ("money", 1)]),
        ];
        let at = |path: &Path, rest: &str| format!("{}:{rest}", path.display());
        let wrong = "error[SHK-I002]: module name does not match 'lib'";
        assert_eq!(
            explain_line(
                &at(&app.join("main.shiki"), &format!("1:8: {wrong}")),
                packages.clone()
            ),
            Some(at(&lib.join("lib.shiki"), &format!("2:8: {wrong}")))
        );
        let missing = at(
            &tests.join("t.shiki"),
            "1:8: error[SHK-I002]: cannot import 'report': not found",
        );
        let better = explain_line(&missing, packages.clone()).unwrap();
        assert!(better.starts_with(&missing), "{better}");
        assert!(better.contains("`import app.report`"), "{better}");
        let other = missing.replace("'report'", "'nosuch'");
        assert_eq!(explain_line(&other, packages.clone()), None);
        assert_eq!(
            explain_line("a.shiki:1:1: error[SHK-T001]: x", packages),
            None
        );
    }
}
