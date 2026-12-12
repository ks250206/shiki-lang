//! Source packages. All dependency metadata is validated before linking.
//! Only source files reached through imports are passed to the interpreter.
mod bundle;
mod graph;
mod mirror;
use super::Project;
pub use graph::{LOCK_SCHEMA, Options, open, resolve};
pub use mirror::mirror;
use semver::Version;
use semver::VersionReq;
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

const MANIFEST: &str = "shiki.toml";
const MAIN: &str = r#"fn main() effects { Console } {
  println("Hello, Shiki!")
}
"#;
const LIB: &str = r#"pub fn double(n: Int) -> Int { n * 2 }

@test fn doubles() { assert double(21) == 42 }
"#;

#[derive(Debug)]
pub struct Error {
    pub file: PathBuf,
    pub message: String,
}
type Result<T> = std::result::Result<T, Error>;

fn error(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error {
        file: path.to_owned(),
        message: reason.to_string(),
    }
}

fn locate() -> Result<PathBuf> {
    let cwd = env::current_dir().map_err(|e| error(Path::new("."), e))?;
    cwd.ancestors()
        .find(|p| p.join(MANIFEST).is_file())
        .map(Path::to_owned)
        .ok_or_else(|| {
            error(
                &cwd,
                "no shiki.toml found; run shiki init or specify a file",
            )
        })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn valid_alias(alias: &str) -> bool {
    // Use exactly the parser's identifier rules, including reserved words and NFC.
    shiki_syntax::parse(&format!("import {alias}"))
        .is_ok_and(|p| p.imports.len() == 1 && p.imports[0].alias.text == alias)
}

fn create_file(path: &Path, content: &str) -> Result<()> {
    let mut file = fs::File::create_new(path).map_err(|e| error(path, e))?;
    if let Err(e) = file.write_all(content.as_bytes()) {
        let _ = fs::remove_file(path);
        return Err(error(path, e));
    }
    Ok(())
}

pub fn scaffold(dir: &Path, init: bool, library: bool) -> Result<()> {
    let path = env::current_dir().map_err(|e| error(dir, e))?.join(dir);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| valid_name(s))
        .ok_or_else(|| {
            error(
                dir,
                "invalid package name; use letters, numbers, hyphens or underscores",
            )
        })?;
    if init {
        if !path.is_dir() {
            return Err(error(dir, "init expects an existing directory"));
        }
    } else {
        fs::create_dir(&path).map_err(|e| error(dir, e))?;
    }
    let manifest = path.join(MANIFEST);
    let edition = shiki_syntax::EDITION;
    let text = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[dependencies]\n"
    );
    create_file(&manifest, &text)?;
    let src = path.join("src");
    let create_source = || {
        if src.is_symlink() {
            return Err(error(&src, "refusing to initialize through a symlink"));
        }
        fs::create_dir_all(&src).map_err(|e| error(&src, e))?;
        if init && (src.join("main.shiki").is_file() || src.join("lib.shiki").is_file()) {
            return Ok(());
        }
        if library {
            create_file(&src.join("lib.shiki"), LIB)
        } else {
            create_file(&src.join("main.shiki"), MAIN)
        }
    };
    if let Err(e) = create_source() {
        let _ = fs::remove_file(&manifest);
        return Err(e);
    }
    Ok(())
}

fn read_manifest(root: &Path) -> Result<DocumentMut> {
    let file = root.join(MANIFEST);
    let text =
        String::from_utf8(bundle::read(&file, bundle::LIMIT)?).map_err(|e| error(&file, e))?;
    text.parse::<DocumentMut>().map_err(|e| error(&file, e))
}

enum Dependency {
    Path(PathBuf),
    Registry(String, VersionReq),
}

fn dependencies(doc: &DocumentMut, file: &Path) -> Result<BTreeMap<String, Dependency>> {
    let invalid = |msg: &str| error(file, msg);
    let package = doc
        .get("package")
        .and_then(Item::as_table_like)
        .ok_or_else(|| invalid("missing [package]"))?;
    if !package
        .get("name")
        .and_then(Item::as_str)
        .is_some_and(valid_name)
    {
        return Err(invalid("missing or invalid package.name"));
    }
    let version = package
        .get("version")
        .and_then(Item::as_str)
        .ok_or_else(|| invalid("missing package.version"))?;
    Version::parse(version).map_err(|e| error(file, format!("invalid package.version: {e}")))?;
    if let Some(edition) = package.get("edition")
        && edition.as_str() != Some(shiki_syntax::EDITION)
    {
        return Err(invalid("unsupported package.edition (expected 2026)"));
    }
    if package
        .get("license")
        .is_some_and(|x| x.as_str().is_none_or(|s| s.trim().is_empty()))
    {
        return Err(invalid("invalid package.license"));
    }
    let mut deps = BTreeMap::new();
    if let Some(table) = doc.get("dependencies") {
        let table = table
            .as_table_like()
            .ok_or_else(|| invalid("expected [dependencies] table"))?;
        for (alias, item) in table.iter() {
            if !valid_alias(alias) {
                return Err(error(file, format!("invalid import alias '{alias}'")));
            }
            let table = item.as_table_like();
            let get = |name: &str| table.and_then(|t| t.get(name)).and_then(Item::as_str);
            let dep = if let Some(path) =
                get("path").filter(|s| !s.is_empty() && table.is_some_and(|t| t.len() == 1))
            {
                Dependency::Path(PathBuf::from(path))
            } else if let Some(req) = item.as_str().or_else(|| get("version")) {
                let name = get("package").unwrap_or(alias);
                if !valid_name(name)
                    || table.is_some_and(|t| t.len() != 1 + usize::from(get("package").is_some()))
                {
                    return Err(invalid("invalid version dependency"));
                }
                Dependency::Registry(
                    name.to_owned(),
                    VersionReq::parse(req).map_err(|e| error(file, e))?,
                )
            } else {
                return Err(error(
                    file,
                    format!("dependency '{alias}' needs a path or version"),
                ));
            };
            deps.insert(alias.to_owned(), dep);
        }
    }
    Ok(deps)
}

pub fn root(dir: Option<&Path>) -> Result<PathBuf> {
    match dir {
        Some(path) => path.canonicalize().map_err(|e| error(path, e)),
        None => locate(),
    }
}

pub fn publish(dir: Option<&Path>, options: &Options) -> Result<()> {
    bundle::publish(&root(dir)?, options.registry()?)
}

pub fn edit(alias: &str, add: Option<&Path>, version: Option<&str>) -> Result<()> {
    let root = locate()?;
    let file = root.join(MANIFEST);
    let mut doc = read_manifest(&root)?;
    if !valid_alias(alias) {
        return Err(error(&file, "invalid import alias"));
    }
    let deps = doc
        .entry("dependencies")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| error(&file, "expected [dependencies] table"))?;
    if (add.is_some() || version.is_some()) && deps.contains_key(alias) {
        return Err(error(&file, "dependency already exists"));
    }
    if let Some(req) = version {
        deps.insert(alias, value(req));
    } else if let Some(dir) = add {
        let dir = dir.canonicalize().map_err(|e| error(dir, e))?;
        let relative = pathdiff::diff_paths(&dir, &root).unwrap_or(dir);
        let mut dep = InlineTable::new();
        let path = relative
            .to_str()
            .ok_or_else(|| error(&file, "expected UTF-8 dependency path"))?;
        dep.insert("path", if path.is_empty() { "." } else { path }.into());
        deps.insert(alias, value(dep));
    } else if deps.remove(alias).is_none() {
        return Err(error(&file, "unknown dependency"));
    }
    // Validate first, then atomically replace the manifest without reformatting unrelated entries.
    graph::validate_edit(&root, &doc)?;
    if file.is_symlink() {
        return Err(error(&file, "cannot replace a symlinked manifest"));
    }
    let tmp = root.join(format!(".shiki-{}.tmp", std::process::id()));
    let permissions = file.metadata().map_err(|e| error(&file, e))?.permissions();
    create_file(&tmp, &doc.to_string())?;
    if let Err(e) = fs::set_permissions(&tmp, permissions).and_then(|()| fs::rename(&tmp, &file)) {
        let _ = fs::remove_file(tmp);
        return Err(error(&file, e));
    }
    Ok(())
}
