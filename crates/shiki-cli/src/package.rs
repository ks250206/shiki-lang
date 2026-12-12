//! Local path packages. All dependency metadata is validated before linking.
//! Only source files reached through imports are passed to the interpreter.
use super::{Package, Project};
use semver::Version;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
    let text = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n"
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
    let text = fs::read_to_string(&file).map_err(|e| error(&file, e))?;
    text.parse::<DocumentMut>().map_err(|e| error(&file, e))
}

fn dependencies(doc: &DocumentMut, file: &Path) -> Result<Vec<(String, PathBuf)>> {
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
        && edition.as_str() != Some("2026")
    {
        return Err(invalid("unsupported package.edition (expected 2026)"));
    }
    let mut deps = vec![];
    if let Some(table) = doc.get("dependencies") {
        let table = table
            .as_table_like()
            .ok_or_else(|| invalid("expected [dependencies] table"))?;
        for (alias, item) in table.iter() {
            if !valid_alias(alias) {
                return Err(error(file, format!("invalid import alias '{alias}'")));
            }
            let path = item
                .as_table_like()
                .filter(|dep| dep.len() == 1)
                .and_then(|dep| dep.get("path"))
                .and_then(Item::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    error(
                        file,
                        format!("dependency '{alias}' requires a local path only"),
                    )
                })?;
            deps.push((alias.to_owned(), PathBuf::from(path)));
        }
    }
    Ok(deps)
}

#[derive(Default)]
struct Graph {
    packages: Vec<Package>,
    ids: HashMap<PathBuf, usize>,
    active: HashSet<usize>,
}
impl Graph {
    fn visit(&mut self, root: PathBuf, manifest: &DocumentMut) -> Result<usize> {
        let file = root.join(MANIFEST);
        if let Some(&id) = self.ids.get(&root) {
            if self.active.contains(&id) {
                return Err(error(&file, "cyclic package dependency"));
            }
            return Ok(id);
        }
        if self.active.len() >= 64 {
            return Err(error(&file, "package dependency depth limit exceeded"));
        }
        let id = self.packages.len();
        self.ids.insert(root.clone(), id);
        self.active.insert(id);
        self.packages.push(Package {
            src: root.join("src"),
            deps: BTreeMap::new(),
        });
        for (alias, path) in dependencies(manifest, &file)? {
            let dir = root
                .join(&path)
                .canonicalize()
                .map_err(|e| error(&file, format!("dependency '{alias}': {e}")))?;
            let dep = read_manifest(&dir)?;
            let child = self.visit(dir.clone(), &dep)?;
            if !dir.join("src/lib.shiki").is_file() {
                return Err(error(
                    &file,
                    format!("dependency '{alias}' needs src/lib.shiki"),
                ));
            }
            self.packages[id].deps.insert(alias, child);
        }
        self.active.remove(&id);
        Ok(id)
    }
}

pub fn open(dir: Option<&Path>) -> Result<Project> {
    let root = match dir {
        Some(path) => path.canonicalize().map_err(|e| error(path, e))?,
        None => locate()?,
    };
    let doc = read_manifest(&root)?;
    let mut graph = Graph::default();
    graph.visit(root, &doc)?;
    let src = &graph.packages[0].src;
    let entry = if src.join("main.shiki").is_file() {
        src.join("main.shiki")
    } else {
        src.join("lib.shiki")
    };
    if !entry.is_file() {
        return Err(error(src, "expected src/main.shiki or src/lib.shiki"));
    }
    Ok(Project {
        entry,
        packages: graph.packages,
    })
}

pub fn edit(alias: &str, add: Option<&Path>) -> Result<()> {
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
    if let Some(dir) = add {
        if deps.contains_key(alias) {
            return Err(error(&file, "dependency already exists"));
        }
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
    Graph::default().visit(root.clone(), &doc)?;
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
