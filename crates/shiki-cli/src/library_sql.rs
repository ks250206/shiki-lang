//! Policies that approve the named SQL of libraries (ADR 0474). The entry
//! `statements_from` of a database names dependencies of the package that the
//! policy file belongs to. Their SQL comes from the packages that its
//! `shiki.lock` pins, and only the commands of this CLI look it up. Programs
//! take the complete policy that `shiki policy bundle` writes.
use crate::package::Libraries;
use shiki_interpreter::{Policy, Statements};
use std::path::{Path, PathBuf};

/// The package around a policy file: the nearest directory with `shiki.toml`.
fn package_of(policy: &Path) -> Result<PathBuf, String> {
    let file = policy.canonicalize().map_err(|e| e.to_string())?;
    let root = file
        .ancestors()
        .skip(1)
        .find(|dir| dir.join("shiki.toml").is_file());
    root.map(Path::to_owned).ok_or_else(|| {
        "statements_from names dependencies of the package that contains the policy file, but no directory above it has a shiki.toml".to_owned()
    })
}

/// The libraries that a policy file may name. Nothing is read before the
/// first one is asked for.
pub struct Source<'p> {
    policy: &'p Path,
    libraries: Option<Libraries>,
}

impl<'p> Source<'p> {
    pub fn new(policy: &'p Path) -> Self {
        let libraries = None;
        Self { policy, libraries }
    }

    /// The SQL of the library `alias` for a database of `driver`.
    pub fn statements(&mut self, alias: &str, driver: &str) -> Result<&Statements, String> {
        let libraries = match &mut self.libraries {
            Some(libraries) => libraries,
            none => {
                let root = package_of(self.policy)?;
                let opened = Libraries::open(&root)
                    .map_err(|e| format!("{}: {}", e.file.display(), e.message))?;
                none.insert(opened)
            }
        };
        libraries.statements(alias, driver)
    }
}

/// Load a policy for this process, with the statements of its libraries.
pub fn load(path: &str) -> Result<Policy, String> {
    parse(path, &std::fs::read(path).map_err(|e| e.to_string())?)
}

/// `load` for the `bytes` that the caller read from `path`.
pub fn parse(path: &str, bytes: &[u8]) -> Result<Policy, String> {
    let mut source = Source::new(Path::new(path));
    Policy::parse_with(path, bytes, &mut |alias, driver| {
        source.statements(alias, driver).cloned()
    })
}

/// The same policy as JSON text without `statements_from`: every statement
/// it approves is in `statements`, and everything else is as it was. The file
/// is read once, so the text is the policy that was validated.
pub fn bundle(path: &str) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let policy = parse(path, &bytes)?;
    let mut document: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    for (name, statements) in policy.database_statements() {
        let Some(database) = document["databases"][name].as_object_mut() else {
            return Err("the policy has no entry for one of its databases".to_owned());
        };
        database.remove("statements_from");
        database.insert("statements".to_owned(), serde_json::json!(statements));
    }
    let mut text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text)
}
