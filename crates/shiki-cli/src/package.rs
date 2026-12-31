//! Source packages. All dependency metadata is validated before linking.
//! Only source files reached through imports are passed to the interpreter.
mod bundle;
mod git;
mod graph;
mod manifest;
mod mirror;
pub mod workspace;
use super::Project;
// Only the library crate loads policies.
#[allow(unused_imports)]
pub use graph::Libraries;
pub use graph::{
    LOCK_SCHEMA, Options, mismatched_packages, open, open_readonly, resolve, resolve_file,
};
pub use manifest::{LintConfig, LintSeverity, ManifestWarning, dedup_warnings, emit_warnings};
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

@test fn doubles() {
  assert double(21) == 42
}
"#;

#[derive(Debug)]
pub struct Error {
    pub file: PathBuf,
    pub message: String,
    /// Hard manifest validation errors (such as incompatible `package.shiki` or
    /// invalid `[lint]` configuration) that must never be bypassed by the
    /// standalone single-file fallback.
    pub mandatory: bool,
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Default, Debug)]
pub struct AddGit {
    pub url: String,
    pub tag: Option<String>,
    pub rev: Option<String>,
    pub branch: Option<String>,
    pub version: Option<String>,
    pub subdir: Option<String>,
}

fn error(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error {
        file: path.to_owned(),
        message: reason.to_string(),
        mandatory: false,
    }
}

fn mandatory_error(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error {
        file: path.to_owned(),
        message: reason.to_string(),
        mandatory: true,
    }
}

pub fn locate_optional() -> Option<PathBuf> {
    let cwd = env::current_dir().ok()?;
    cwd.ancestors()
        .find(|p| p.join(MANIFEST).is_file())
        .map(Path::to_owned)
}

pub fn global_git_cache_root() -> Option<PathBuf> {
    git::global_cache_root()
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

fn write_manifest_atomic(root: &Path, file: &Path, content: &str) -> Result<()> {
    if file.is_symlink() {
        return Err(error(file, "cannot replace a symlinked manifest"));
    }
    let tmp = root.join(format!(".shiki-{}.tmp", std::process::id()));
    let permissions = file.metadata().map_err(|e| error(file, e))?.permissions();
    create_file(&tmp, content)?;
    if let Err(e) = fs::set_permissions(&tmp, permissions).and_then(|()| fs::rename(&tmp, file)) {
        let _ = fs::remove_file(tmp);
        return Err(error(file, e));
    }
    Ok(())
}

/// Write a file that a command was asked for, whole or not at all.
#[allow(dead_code)]
pub fn write_output(file: &Path, bytes: &[u8]) -> std::result::Result<(), String> {
    let parent = file.parent().filter(|p| !p.as_os_str().is_empty());
    crate::output_file(parent.unwrap_or(Path::new(".")), 0o666)
        .and_then(|mut tmp| {
            tmp.write_all(bytes)?;
            tmp.persist(file).map_err(|e| e.error)?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}

pub fn scaffold(dir: &Path, init: bool, library: bool, name: Option<&str>) -> Result<()> {
    let path = env::current_dir().map_err(|e| error(dir, e))?.join(dir);
    let name = match name {
        Some(name) => name,
        None => path.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
            error(
                dir,
                "cannot name the package after this directory; pass --name NAME",
            )
        })?,
    };
    // A package name starts with a letter so that it also works as the
    // default import alias in a dependent's shiki.toml.
    if !valid_name(name) || !name.starts_with(|c: char| c.is_alphabetic()) {
        let hint = if init { "; pass --name NAME" } else { "" };
        return Err(error(
            dir,
            format!(
                "invalid package name '{name}'; start with a letter and use letters, numbers, hyphens or underscores{hint}"
            ),
        ));
    }
    if init {
        if !path.is_dir() {
            return Err(error(dir, "init expects an existing directory"));
        }
    } else {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| error(dir, e))?;
        }
        fs::create_dir(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                error(dir, "directory already exists; use shiki init inside it")
            } else {
                error(dir, e)
            }
        })?;
    }
    let manifest = path.join(MANIFEST);
    if init && manifest.symlink_metadata().is_ok() {
        return Err(error(
            &manifest,
            "this directory already has a shiki.toml; edit it or run shiki init in another directory",
        ));
    }
    // Existing sources decide the kind: src/main.shiki is an application,
    // src/lib.shiki alone is a library, whatever --lib says.
    let src = path.join("src");
    let library = if init && src.join("main.shiki").is_file() {
        false
    } else if init && src.join("lib.shiki").is_file() {
        true
    } else {
        library
    };
    let edition = shiki_syntax::EDITION;
    let text = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[dependencies]\n"
    );
    create_file(&manifest, &text)?;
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
    // Build outputs go to target/ (ADR 0131); keep them out of version
    // control. An existing .gitignore is left as it is.
    let ignore = path.join(".gitignore");
    if ignore.symlink_metadata().is_err() {
        let _ = create_file(&ignore, "/target/\n");
    }
    let kind = if library { "library" } else { "application" };
    let shown = dir.display().to_string();
    let shown = if shown.ends_with('/') {
        shown
    } else {
        format!("{shown}/")
    };
    if init {
        println!("initialized {kind} package '{name}' in {shown}");
    } else {
        println!("created {kind} package '{name}' at {shown}");
    }
    Ok(())
}

/// `package.name` of the shiki.toml in `root`, if it has a valid one.
pub fn manifest_name(root: &Path) -> Option<String> {
    let doc = read_manifest(root).ok()?;
    doc.get("package")?
        .get("name")?
        .as_str()
        .filter(|n| valid_name(n))
        .map(str::to_owned)
}

/// The `.shiki` files below `dir` in path order, without hidden
/// directories and snapshot directories.
pub fn shiki_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = vec![];
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !name.starts_with('.') && name != "__snapshots__" {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "shiki") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The module that `file` below `dir` is, as an import names it
/// (`account/deposit.shiki` is `account.deposit`), if its path spells one.
pub fn module_name(dir: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(dir).unwrap_or(file).with_extension("");
    let module = relative
        .components()
        .map(|c| c.as_os_str().to_str().unwrap_or("-"))
        .collect::<Vec<_>>()
        .join(".");
    shiki_syntax::parse(&format!("import {module}"))
        .ok()
        .filter(|p| p.imports.len() == 1 && p.imports[0].path == module)
        .map(|_| module)
}

/// The `tests/` directory of a root package, mounted by
/// `attach_integration_tests`.
// The CLI itself reads only `modules`; `compiler_host` passes on the rest.
#[allow(dead_code)]
pub struct IntegrationTests {
    pub dir: PathBuf,
    /// The name under which the root package imports the modules.
    pub mount: String,
    /// The modules, as the root package imports them (`MOUNT.FILE`).
    pub modules: Vec<String>,
}

/// The first of `tests`, `__shiki_tests`, `__shiki_tests_1`, ... that names
/// neither a module of `src` nor a dependency: a mount hides both (ADR 0389).
pub(super) fn tests_mount(src: &Path, deps: &BTreeMap<String, usize>) -> String {
    let taken = |name: &String| {
        deps.contains_key(name)
            || src.join(format!("{name}.shiki")).exists()
            || src.join(name).exists()
    };
    let numbered = (1..).map(|i| format!("__shiki_tests_{i}"));
    ["tests".to_owned(), "__shiki_tests".to_owned()]
        .into_iter()
        .chain(numbered)
        .find(|name| !taken(name))
        .expect("a directory has finitely many names")
}

/// Attach a root package's `tests/` directory beside `shiki.toml` as an
/// internal package that depends on the root package under its manifest name
/// (with `_` for `-`), when active (ADR 0131).
pub fn attach_integration_tests(project: &mut Project) -> Option<IntegrationTests> {
    if project.loose || project.source.is_some() || project.packages[0].snapshot.is_some() {
        return None;
    }
    let root = project.packages[0].src.parent()?;
    if !root.join(MANIFEST).is_file() {
        return None;
    }
    let dir = root.join("tests");
    if !dir.is_dir() || project.packages[0].deps.contains_key("tests") {
        return None;
    }
    let modules: Vec<String> = shiki_files(&dir)
        .iter()
        .filter_map(|file| module_name(&dir, file))
        .collect();
    let name = manifest_name(root)?;
    if modules.is_empty() {
        return None;
    }
    let mount = tests_mount(&project.packages[0].src, &project.packages[0].deps);
    let modules = modules.iter().map(|m| format!("{mount}.{m}")).collect();
    let id = project.packages.len();
    let mut deps = project.packages[0].deps.clone();
    deps.insert(name.replace('-', "_"), 0);
    project.packages.push(super::Package {
        src: dir.clone(),
        deps,
        snapshot: None,
        registry: false,
    });
    project.packages[0].deps.insert(mount.clone(), id);
    Some(IntegrationTests {
        dir,
        mount,
        modules,
    })
}

/// Validate mandatory root manifest rules (such as `[package].shiki` and
/// `[lint]` severity syntax) even if lockfile or dependency resolution failed
/// earlier. Non-mandatory errors are ignored so caller error/fallback behavior
/// is preserved.
pub(super) fn check_root_manifest_mandatory(root: &Path) -> Result<()> {
    let file = root.join(MANIFEST);
    let Ok(doc) = read_manifest(root) else {
        return Ok(());
    };
    if let Err(err) = manifest::validate_manifest(&doc, &file, &manifest::current_cli_version())
        && err.mandatory
    {
        return Err(err);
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
    Git(git::GitSpec),
}

fn parse_manifest(
    doc: &DocumentMut,
    file: &Path,
) -> Result<(
    BTreeMap<String, Dependency>,
    LintConfig,
    Vec<ManifestWarning>,
)> {
    let invalid = |msg: &str| error(file, msg);
    let package = doc
        .get("package")
        .and_then(Item::as_table_like)
        .ok_or_else(|| {
            if doc.get("workspace").is_some() {
                invalid("virtual workspace manifest has no [package]; use --workspace or -p <member> with fmt, check, lint, test, doc, or build, or run from a member directory")
            } else {
                invalid("missing [package]")
            }
        })?;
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
    let (lint, warnings) =
        manifest::validate_manifest(doc, file, &manifest::current_cli_version())?;
    manifest::statement_files(doc, file)?;
    let mut deps = BTreeMap::new();
    if let Some(table) = doc.get("dependencies") {
        let table = table
            .as_table_like()
            .ok_or_else(|| invalid("expected [dependencies] table"))?;
        for (alias, item) in table.iter() {
            if !valid_alias(alias) {
                return Err(error(file, format!("invalid import alias '{alias}'")));
            }
            let what = format!("dependency '{alias}'");
            let dep = parse_dependency(&what, alias, item, file)?;
            deps.insert(alias.to_owned(), dep);
        }
    }
    Ok((deps, lint, warnings))
}

/// Parse one entry of `[dependencies]` or `[patch]`. `what` names it in errors.
fn parse_dependency(what: &str, alias: &str, item: &Item, file: &Path) -> Result<Dependency> {
    const GIT_KEYS: &[&str] = &["git", "subdir", "tag", "rev", "branch", "version"];
    const REGISTRY_KEYS: &[&str] = &["version", "package"];
    let dep = if let Some(req) = item.as_str() {
        if !valid_name(alias) {
            return Err(error(file, "invalid version dependency"));
        }
        Dependency::Registry(
            alias.to_owned(),
            VersionReq::parse(req).map_err(|e| error(file, e))?,
        )
    } else if let Some(t) = item.as_table_like() {
        if t.contains_key("git") {
            for (k, v) in t.iter() {
                if matches!(k, "path" | "package") {
                    return Err(error(
                        file,
                        format!("{what}: cannot combine 'git' with '{k}'"),
                    ));
                }
                if !GIT_KEYS.contains(&k) {
                    let sk = git::sanitize_terminal(k);
                    let hint = shiki_syntax::suggest::did_you_mean(k, GIT_KEYS.iter().copied());
                    return Err(error(
                        file,
                        format!("{what}: unknown field '{sk}' in git dependency{hint}"),
                    ));
                }
                if v.as_str().is_none() {
                    return Err(error(
                        file,
                        format!(
                            "{what}: field '{}' in git dependency must be a string",
                            git::sanitize_terminal(k)
                        ),
                    ));
                }
            }
            let get = |name: &str| t.get(name).and_then(Item::as_str);
            let git_raw = get("git").unwrap();
            let url = git::normalize_url(git_raw, file)?;
            let subdir = match get("subdir") {
                Some(s) => Some(git::normalize_subdir(s, file)?),
                None => None,
            };
            let tag = get("tag");
            let rev = get("rev");
            let branch = get("branch");
            let version = get("version");
            let selector_count = usize::from(tag.is_some())
                + usize::from(rev.is_some())
                + usize::from(branch.is_some())
                + usize::from(version.is_some());
            if selector_count > 1 {
                return Err(error(
                    file,
                    format!("{what}: specify at most one of tag, rev, branch, or version"),
                ));
            }
            let selector = if let Some(tag) = tag {
                git::validate_ref_name(tag, "tag", file)?;
                git::GitSelector::Tag(tag.to_owned())
            } else if let Some(rev) = rev {
                git::GitSelector::Rev(git::validate_rev(rev, file)?)
            } else if let Some(branch) = branch {
                git::validate_ref_name(branch, "branch", file)?;
                git::GitSelector::Branch(branch.to_owned())
            } else if let Some(req) = version {
                git::GitSelector::Version(VersionReq::parse(req).map_err(|e| error(file, e))?)
            } else {
                git::GitSelector::DefaultHead
            };
            Dependency::Git(git::GitSpec {
                url,
                selector,
                subdir,
            })
        } else if t.contains_key("path") {
            for (k, v) in t.iter() {
                if matches!(
                    k,
                    "version" | "package" | "tag" | "rev" | "branch" | "subdir"
                ) {
                    return Err(error(
                        file,
                        format!("{what}: cannot combine 'path' with '{k}'"),
                    ));
                }
                if k != "path" {
                    let sk = git::sanitize_terminal(k);
                    return Err(error(
                        file,
                        format!("{what}: unknown field '{sk}' in path dependency"),
                    ));
                }
                if v.as_str().is_none_or(str::is_empty) {
                    return Err(error(
                        file,
                        format!("{what}: field 'path' must be a non-empty string"),
                    ));
                }
            }
            Dependency::Path(PathBuf::from(t.get("path").and_then(Item::as_str).unwrap()))
        } else if t.contains_key("version") {
            for (k, v) in t.iter() {
                if matches!(k, "tag" | "rev" | "branch" | "subdir") {
                    return Err(error(
                        file,
                        format!("{what}: cannot use '{k}' without 'git' in dependency"),
                    ));
                }
                if !REGISTRY_KEYS.contains(&k) {
                    let sk = git::sanitize_terminal(k);
                    let hint =
                        shiki_syntax::suggest::did_you_mean(k, REGISTRY_KEYS.iter().copied());
                    return Err(error(
                        file,
                        format!("{what}: unknown field '{sk}' in version dependency{hint}"),
                    ));
                }
                if v.as_str().is_none() {
                    return Err(error(
                        file,
                        format!(
                            "{what}: field '{}' in version dependency must be a string",
                            git::sanitize_terminal(k)
                        ),
                    ));
                }
            }
            let req = t.get("version").and_then(Item::as_str).unwrap();
            let name = t.get("package").and_then(Item::as_str).unwrap_or(alias);
            if !valid_name(name) {
                return Err(error(file, "invalid version dependency"));
            }
            Dependency::Registry(
                name.to_owned(),
                VersionReq::parse(req).map_err(|e| error(file, e))?,
            )
        } else {
            return Err(error(file, format!("{what} needs a path, version, or git")));
        }
    } else {
        return Err(error(file, format!("{what} needs a path, version, or git")));
    };
    Ok(dep)
}

/// The `[patch]` table of a top-level manifest (ADR 0484): the source to use
/// for every package of a name. Only the top level calls this, so whatever a
/// dependency writes there is ignored, also when it is malformed.
fn parse_patches(doc: &DocumentMut, file: &Path) -> Result<BTreeMap<String, Dependency>> {
    let mut patches = BTreeMap::new();
    let Some(item) = doc.get("patch") else {
        return Ok(patches);
    };
    let table = item
        .as_table_like()
        .ok_or_else(|| error(file, "expected [patch] table"))?;
    for (name, item) in table.iter() {
        let what = format!("[patch] '{}'", git::sanitize_terminal(name));
        if !valid_name(name) {
            return Err(error(
                file,
                format!("{what} is not a package name (expected the package.name to replace)"),
            ));
        }
        let entry = item.as_table_like();
        if !entry.is_some_and(|t| t.contains_key("git") || t.contains_key("path")) {
            return Err(error(
                file,
                format!(
                    "{what} needs a git or path source, such as {{ git = \"https://...\", rev = \"...\" }} or {{ path = \"../{name}\" }}"
                ),
            ));
        }
        let dep = parse_dependency(&what, name, item, file).map_err(|mut e| {
            if !e.message.starts_with(&what) {
                e.message = format!("{what}: {}", e.message);
            }
            e
        })?;
        patches.insert(name.to_owned(), dep);
    }
    Ok(patches)
}

pub fn root(dir: Option<&Path>) -> Result<PathBuf> {
    match dir {
        Some(path) => path.canonicalize().map_err(|e| error(path, e)),
        None => locate(),
    }
}

pub fn publish(dir: Option<&Path>, options: &Options) -> Result<Vec<ManifestWarning>> {
    bundle::publish(&root(dir)?, options.registry()?)
}

fn print_effect_summary(
    effects: &shiki_syntax::Effects,
    permissions: &[String],
    transitive_effects: &[(String, String, shiki_syntax::Effects)],
    transitive_permissions: &[(String, String, Vec<String>)],
) {
    if effects.is_empty() {
        println!("  effects: none (pure)");
    } else {
        let list = effects.iter().cloned().collect::<Vec<_>>().join(", ");
        println!("  effects: {list}");
    }
    if permissions.is_empty() {
        println!(
            "  declared permissions: none (self-declared metadata only; grants no runtime permissions — runtime access requires --policy)"
        );
    } else {
        println!(
            "  declared permissions: {} (self-declared metadata only; grants no runtime permissions — runtime access requires --policy)",
            permissions.join(", ")
        );
    }
    for (name, ver, effs) in transitive_effects {
        let list = effs.iter().cloned().collect::<Vec<_>>().join(", ");
        println!(
            "  transitive effects ({} {}): {list}",
            git::sanitize_terminal(name),
            git::sanitize_terminal(ver)
        );
    }
    for (name, ver, perms) in transitive_permissions {
        println!(
            "  transitive declared permissions ({} {}): {} (self-declared metadata only; runtime access requires --policy)",
            git::sanitize_terminal(name),
            git::sanitize_terminal(ver),
            perms.join(", ")
        );
    }
}

pub fn add_git(alias: &str, spec: &AddGit, options: &Options) -> Result<Vec<ManifestWarning>> {
    let root = locate()?;
    let file = root.join(MANIFEST);
    let mut doc = read_manifest(&root)?;
    if !valid_alias(alias) {
        return Err(error(&file, "invalid import alias"));
    }
    let url = git::normalize_url(&spec.url, &file)?;
    let subdir = match &spec.subdir {
        Some(s) => Some(git::normalize_subdir(s, &file)?),
        None => None,
    };
    let selector_count = usize::from(spec.tag.is_some())
        + usize::from(spec.rev.is_some())
        + usize::from(spec.branch.is_some())
        + usize::from(spec.version.is_some());
    if selector_count > 1 {
        return Err(error(
            &file,
            "specify at most one of --tag, --rev, --branch, or --version",
        ));
    }
    let normalized_rev = match &spec.rev {
        Some(r) => Some(git::validate_rev(r, &file)?),
        None => None,
    };
    if let Some(tag) = &spec.tag {
        git::validate_ref_name(tag, "tag", &file)?;
    }
    if let Some(branch) = &spec.branch {
        git::validate_ref_name(branch, "branch", &file)?;
    }
    if let Some(req) = &spec.version {
        VersionReq::parse(req).map_err(|e| error(&file, e))?;
    }

    let deps = doc
        .entry("dependencies")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| error(&file, "expected [dependencies] table"))?;
    if deps.contains_key(alias) {
        return Err(error(&file, "dependency already exists"));
    }

    let mut dep = InlineTable::new();
    dep.insert("git", url.as_str().into());
    if let Some(tag) = &spec.tag {
        dep.insert("tag", tag.as_str().into());
    }
    if let Some(rev) = &normalized_rev {
        dep.insert("rev", rev.as_str().into());
    }
    if let Some(branch) = &spec.branch {
        dep.insert("branch", branch.as_str().into());
    }
    if let Some(ver) = &spec.version {
        dep.insert("version", ver.as_str().into());
    }
    if let Some(sub) = &subdir {
        dep.insert("subdir", sub.as_str().into());
    }
    deps.insert(alias, value(dep));

    let outcome = graph::prepare_add_git(&root, &doc, alias, options)?;
    write_manifest_atomic(&root, &file, &doc.to_string())?;
    let locked = outcome.commit_lock(&root)?;

    let short_rev = &outcome.commit[..12.min(outcome.commit.len())];
    let short_sha = &outcome.sha256[..12.min(outcome.sha256.len())];
    let mut details = if outcome.url.is_empty() {
        "path".to_owned()
    } else {
        format!("git {} @ {short_rev}", git::sanitize_terminal(&outcome.url))
    };
    if let Some(tag) = &outcome.tag {
        details.push_str(&format!(" (tag {})", git::sanitize_terminal(tag)));
    }
    if let Some(sub) = &outcome.subdir {
        details.push_str(&format!(", subdir {}", git::sanitize_terminal(sub)));
    }
    if outcome.patched {
        details.push_str(", from [patch]");
    }
    println!(
        "Added {alias} ({} {}, {details}, sha256 {short_sha})",
        git::sanitize_terminal(&outcome.name),
        git::sanitize_terminal(&outcome.version)
    );
    print_effect_summary(
        &outcome.effects,
        &outcome.permissions,
        &outcome.transitive_effects,
        &outcome.transitive_permissions,
    );
    if !locked {
        eprintln!("note: run shiki lock --registry DIR to update shiki.lock");
    }
    Ok(outcome.warnings)
}

pub fn edit(
    alias: &str,
    add: Option<&Path>,
    version: Option<&str>,
    package_name: Option<&str>,
    options: &Options,
) -> Result<Vec<ManifestWarning>> {
    let root = locate()?;
    let file = root.join(MANIFEST);
    // A version requirement is only resolvable against a registry, so name
    // the missing registry now instead of at the next `shiki lock`.
    if version.is_some() && options.registry.is_none() {
        return Err(error(
            &file,
            "no registry configured; pass --registry DIR or set SHIKI_REGISTRY",
        ));
    }
    let mut doc = read_manifest(&root)?;
    if !valid_alias(alias) {
        let msg = if (add.is_some() || version.is_some()) && alias.contains('-') {
            format!("invalid import alias; use an identifier alias with --package {alias}")
        } else {
            "invalid import alias".to_owned()
        };
        return Err(error(&file, msg));
    }
    if let Some(pkg) = package_name
        && !valid_name(pkg)
    {
        return Err(error(&file, "invalid package name"));
    }
    let deps = doc
        .entry("dependencies")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| error(&file, "expected [dependencies] table"))?;
    if (add.is_some() || version.is_some()) && deps.contains_key(alias) {
        return Err(error(&file, "dependency already exists"));
    }
    let mut added_local: Option<(PathBuf, String)> = None;
    if let Some(req) = version {
        if let Some(pkg) = package_name {
            let mut dep = InlineTable::new();
            dep.insert("package", pkg.into());
            dep.insert("version", req.into());
            deps.insert(alias, value(dep));
        } else {
            deps.insert(alias, value(req));
        }
    } else if let Some(dir) = add {
        let dir = dir.canonicalize().map_err(|e| error(dir, e))?;
        let relative = pathdiff::diff_paths(&dir, &root).unwrap_or_else(|| dir.clone());
        let mut dep = InlineTable::new();
        let path = relative
            .to_str()
            .ok_or_else(|| error(&file, "expected UTF-8 dependency path"))?;
        let shown = if path.is_empty() { "." } else { path };
        dep.insert("path", shown.into());
        deps.insert(alias, value(dep));
        added_local = Some((dir, shown.to_owned()));
    } else if deps.remove(alias).is_none() {
        return Err(error(&file, "unknown dependency"));
    }
    // Validate first, then atomically replace the manifest without reformatting unrelated entries.
    let mut warnings = graph::validate_edit(&root, &doc)?;
    let mut registry_permissions = Vec::new();
    if let Some(req) = version {
        let (perms, reg_warnings) =
            graph::check_registry(&root, package_name.unwrap_or(alias), req, options)?;
        registry_permissions = perms;
        warnings.extend(reg_warnings);
    }
    let added_local_summary = if let Some((dir, shown)) = added_local {
        let dep_manifest = dir.join(MANIFEST);
        let dep_doc = read_manifest(&dir)?;
        let bundle = bundle::Bundle::local(&dir, dep_doc.to_string())?;
        let effects = bundle.effects(&dep_manifest)?;
        Some((dep_doc, shown, effects))
    } else {
        None
    };
    // An existing lock follows the manifest, so the next plain command does
    // not fail with a stale lock.
    let relock = graph::Relock::prepare(&root, Some(&doc), options)?;
    write_manifest_atomic(&root, &file, &doc.to_string())?;
    match relock {
        Some(relock) => relock.write(&root)?,
        None if root.join("shiki.lock").is_file() => {
            eprintln!("note: run shiki lock --registry DIR to update shiki.lock");
        }
        None => {}
    }

    if let Some((dep_doc, shown, effects)) = added_local_summary {
        let name = dep_doc["package"]["name"].as_str().unwrap_or(alias);
        let ver = dep_doc["package"]["version"].as_str().unwrap_or("0.0.0");
        let permissions = git::declared_permissions(&dep_doc);
        println!(
            "Added {alias} ({} {}, path {})",
            git::sanitize_terminal(name),
            git::sanitize_terminal(ver),
            git::sanitize_terminal(&shown)
        );
        print_effect_summary(&effects, &permissions, &[], &[]);
    } else if let Some(req) = version {
        // The registry checked that a matching version exists; shiki lock
        // picks and pins it.
        println!(
            "Added {alias} (registry, version {})",
            git::sanitize_terminal(req)
        );
        if !registry_permissions.is_empty() {
            println!(
                "  declared permissions: {} (self-declared metadata only; grants no runtime permissions — runtime access requires --policy)",
                registry_permissions.join(", ")
            );
        }
    } else if add.is_none() {
        println!("Removed {alias}");
    }
    Ok(dedup_warnings(warnings))
}
