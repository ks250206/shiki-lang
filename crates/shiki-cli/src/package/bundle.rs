//! Source archives are read in memory. Archive keys are never extracted to disk.
use super::{
    Dependency, MANIFEST, ManifestWarning, Result, error, manifest::statement_files,
    parse_manifest, valid_name,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shiki_interpreter::Statements;
use shiki_syntax::{Effects, Program};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::Path,
};
use toml_edit::DocumentMut;

pub const LIMIT: usize = 16 * 1024 * 1024;
const FILES: usize = 4096;

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn read(file: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = file.symlink_metadata().map_err(|e| error(file, e))?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(error(file, "expected a regular file within the size limit"));
    }
    let mut bytes = Vec::new();
    fs::File::open(file)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| error(file, e))?;
    if bytes.len() > limit {
        return Err(error(file, "file exceeds size limit"));
    }
    Ok(bytes)
}

pub fn directory(dir: &Path, create: bool) -> Result<()> {
    if create && !dir.try_exists().map_err(|e| error(dir, e))? {
        fs::create_dir(dir).map_err(|e| error(dir, e))?;
    }
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(error(dir, "expected a directory (no symlinks)"));
    }
    Ok(())
}

pub fn write(file: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    if bytes.len() > LIMIT || file.is_symlink() {
        return Err(error(file, "size limit exceeded or symlinked destination"));
    }
    let mut tmp = crate::output_file(file.parent().unwrap(), 0o666).map_err(|e| error(file, e))?;
    tmp.write_all(bytes).map_err(|e| error(file, e))?;
    if replace {
        tmp.persist(file)
    } else {
        tmp.persist_noclobber(file)
    }
    .map_err(|e| error(file, e.error))?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub manifest: String,
    pub sources: BTreeMap<String, String>,
    /// The SQL of `[statements]` by driver and name (ADR 0474). A package
    /// without that section keeps the bytes and the hash it always had.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub statements: BTreeMap<String, Statements>,
}

/// A JSON object of SQL by name. A name written twice is an error: readers
/// that keep different ones would approve different SQL.
struct StatementFile(Statements);

impl<'de> Deserialize<'de> for StatementFile {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> std::result::Result<Self, D::Error> {
        struct Names;
        impl<'de> serde::de::Visitor<'de> for Names {
            type Value = StatementFile;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of SQL texts by statement name")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut statements = Statements::new();
                while let Some((name, sql)) = map.next_entry::<String, String>()? {
                    if statements.contains_key(&name) {
                        return Err(serde::de::Error::custom(format!(
                            "statement {name:?} appears twice"
                        )));
                    }
                    statements.insert(name, sql);
                }
                Ok(StatementFile(statements))
            }
        }
        input.deserialize_map(Names)
    }
}

/// Read one file of `[statements]`.
pub fn statements(bytes: &[u8], file: &Path) -> Result<Statements> {
    let StatementFile(statements) = serde_json::from_slice(bytes).map_err(|e| error(file, e))?;
    Ok(statements)
}

impl Bundle {
    pub fn local(root: &Path, manifest: String) -> Result<Self> {
        let src = root.join("src");
        let mut remaining = LIMIT - manifest.len();
        let mut stack = vec![(src, String::new(), 0)];
        let mut sources = BTreeMap::new();
        let mut count = 0;
        while let Some((dir, prefix, depth)) = stack.pop() {
            directory(&dir, false)?;
            for entry in fs::read_dir(&dir).map_err(|e| error(&dir, e))? {
                count += 1;
                if depth > 64 || count > FILES {
                    return Err(error(&dir, "source tree exceeds limit"));
                }
                let entry = entry.map_err(|e| error(&dir, e))?;
                let path = entry.path();
                let kind = entry.file_type().map_err(|e| error(&path, e))?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| error(&path, "expected UTF-8 path"))?;
                let key = format!("{prefix}{name}");
                if kind.is_dir() {
                    stack.push((path, format!("{key}/"), depth + 1));
                } else if !kind.is_file() {
                    return Err(error(&path, "only regular source files allowed"));
                } else if name.ends_with(".shiki") {
                    let bytes = read(&path, remaining)?;
                    remaining -= bytes.len();
                    sources.insert(key, String::from_utf8(bytes).map_err(|e| error(&path, e))?);
                }
            }
        }
        let file = root.join(MANIFEST);
        let doc = manifest
            .parse::<DocumentMut>()
            .map_err(|e| error(&file, e))?;
        let mut statements = BTreeMap::new();
        for (driver, path) in statement_files(&doc, &file)? {
            // Every directory on the way is a real one, so the file is
            // inside the package.
            let mut at = root.to_owned();
            let (parents, name) = path.rsplit_once('/').unwrap_or(("", &path));
            for part in parents.split('/').filter(|part| !part.is_empty()) {
                at.push(part);
                directory(&at, false)?;
            }
            at.push(name);
            let bytes = read(&at, remaining)?;
            remaining -= bytes.len();
            statements.insert(driver, self::statements(&bytes, &at)?);
        }
        let bundle = Self {
            manifest,
            sources,
            statements,
        };
        bundle.check_statements(&doc, &file)?;
        Ok(bundle)
    }

    /// Whether the SQL belongs to the manifest and a policy could approve it.
    /// A bundle from a registry or a cache says both itself.
    pub fn check_statements(&self, doc: &DocumentMut, file: &Path) -> Result<()> {
        let declared = statement_files(doc, file)?;
        if !declared.keys().eq(self.statements.keys()) {
            return Err(error(
                file,
                "the SQL statements of the bundle do not match [statements]",
            ));
        }
        for (driver, statements) in &self.statements {
            for (name, sql) in statements {
                if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                    return Err(error(
                        file,
                        format!("invalid name {name:?} of a {driver} statement"),
                    ));
                }
                shiki_interpreter::approve_statement(sql)
                    .map_err(|_| error(file, format!("{driver} statement {name:?} is not a query or data change, so no policy can approve it")))?;
            }
        }
        Ok(())
    }

    pub fn encode(&self, file: &Path) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|e| error(file, e))?;
        if bytes.len() > LIMIT {
            return Err(error(file, "bundle exceeds size limit"));
        }
        Ok(bytes)
    }

    /// The built-in effects that the sources declare, and each effect of
    /// another package as `unexpanded util::Net`: without that package nobody
    /// knows whether it is an effect group (ADR 0398).
    pub fn effects(&self, file: &Path) -> Result<Effects> {
        let declared = self.declared(file)?;
        let mut effects = declared.effects;
        let unknown = declared.foreign.iter().chain(&declared.unresolved);
        effects.extend(unknown.map(|l| unexpanded(l)));
        Ok(effects)
    }

    pub fn declared(&self, file: &Path) -> Result<Declared> {
        if !self.sources.contains_key("lib.shiki") || self.sources.len() > FILES {
            return Err(error(
                file,
                "expected src/lib.shiki and at most 4096 sources",
            ));
        }
        let mut modules = Vec::with_capacity(self.sources.len());
        for (key, text) in &self.sources {
            if !key
                .strip_suffix(".shiki")
                .is_some_and(|path| path.split('/').all(valid_name))
            {
                return Err(error(file, format!("invalid module path {key:?}")));
            }
            modules.push((key.as_str(), text.as_str()));
        }
        // An import of a dependency means that package, even where a module of
        // this one has the same name.
        let doc = self
            .manifest
            .parse::<DocumentMut>()
            .map_err(|e| error(file, e))?;
        let (dependencies, ..) = parse_manifest(&doc, file)?;
        let dependencies: Vec<&str> = dependencies.keys().map(String::as_str).collect();
        match crate::stage2_query::query_module_info(&modules, &dependencies) {
            Ok(info) => {
                let mut declared = Declared {
                    effects: built_in(info.declared_effects),
                    ..Declared::default()
                };
                for m in info.modules {
                    declared.foreign.extend(m.foreign_effects);
                    declared.unresolved.extend(m.unresolved_effects);
                    let module = module_key(&m.path);
                    for name in m.ordinary_effects {
                        declared.ordinary.insert((module.clone(), name));
                    }
                    for g in m.effect_groups {
                        declared.groups.insert(
                            (module.clone(), g.name),
                            Expansion {
                                effects: built_in(g.effects),
                                foreign: g.foreign_effects,
                                unresolved: g.unresolved_effects,
                            },
                        );
                    }
                }
                Ok(declared)
            }
            Err(crate::stage2_query::QueryError::Diagnostic { path, message, .. }) => {
                if path.is_empty() {
                    Err(error(file, message))
                } else {
                    Err(error(file, format!("{path}: {message}")))
                }
            }
            Err(crate::stage2_query::QueryError::Transport(message)) => Err(error(
                file,
                format!("Stage 2 module-info query failed: {message}"),
            )),
            Err(crate::stage2_query::QueryError::Unavailable) => {
                let mut programs = BTreeMap::new();
                for (key, text) in &self.sources {
                    if let Some(reason) = crate::stage2_detect::stage0_only_reason(
                        text,
                        crate::stage2_detect::Guidance::Syntax,
                    ) {
                        return Err(error(
                            file,
                            format!(
                                "{key}: uses Stage 2 syntax ({reason}), which requires the distributed Shiki CLI built with Stage 2 (not a Stage 0-only build)"
                            ),
                        ));
                    }
                    let program = shiki_syntax::parse_syntax(text)
                        .map_err(|d| error(file, format!("{key}: {}", d.message)))?;
                    programs.insert(module_key(key), program);
                }
                Ok(syntax_declared(&programs, &dependencies))
            }
        }
    }
}

fn module_key(path: &str) -> String {
    path.strip_suffix(".shiki")
        .unwrap_or(path)
        .replace('/', ".")
}

/// The declared effects without Stage 2. Such sources declare no effect group,
/// but an effect of a dependency may be one, so it stays a foreign name.
fn syntax_declared(programs: &BTreeMap<String, Program>, dependencies: &[&str]) -> Declared {
    let mut declared = Declared::default();
    for (module, program) in programs {
        let labels = program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .chain(
                program
                    .traits
                    .iter()
                    .chain(&program.templates)
                    .flat_map(|t| &t.defaults),
            )
            .flat_map(|f| &f.effects.labels);
        for label in labels {
            match origin(programs, dependencies, module, label) {
                Origin::BuiltIn => {
                    declared.effects.insert(label.clone());
                }
                Origin::Ordinary => {}
                Origin::Foreign(name) => {
                    declared.foreign.insert(name);
                }
                Origin::Unresolved(name) => {
                    declared.unresolved.insert(name);
                }
            }
        }
        for op in program.operations.iter().filter(|op| op.name.public) {
            declared
                .ordinary
                .insert((module.clone(), op.name.text.clone()));
        }
        for name in program.imports.iter().flat_map(|i| &i.names) {
            let key = (module.clone(), name.text.clone());
            if !name.public {
                continue;
            }
            match origin(programs, dependencies, module, &name.text) {
                Origin::Ordinary => {
                    declared.ordinary.insert(key);
                }
                Origin::Foreign(name) => {
                    let foreign = vec![name];
                    declared.groups.insert(
                        key,
                        Expansion {
                            foreign,
                            ..Expansion::default()
                        },
                    );
                }
                // Most exports are no effects.
                Origin::BuiltIn | Origin::Unresolved(_) => {}
            }
        }
    }
    declared
}

/// Where the declaration behind a label is.
enum Origin {
    BuiltIn,
    Ordinary,
    Foreign(String),
    Unresolved(String),
}

fn origin(
    programs: &BTreeMap<String, Program>,
    dependencies: &[&str],
    module: &str,
    label: &str,
) -> Origin {
    if shiki_syntax::EFFECTS.contains(&label) {
        return Origin::BuiltIn;
    }
    let mut module = module.to_owned();
    let mut label = label.to_owned();
    let mut seen = BTreeSet::new();
    loop {
        let name = format!("{module}::{label}");
        // The compiler follows a chain of re-exports to its end.
        let Some(program) = programs.get(&module).filter(|_| seen.insert(name.clone())) else {
            return Origin::Unresolved(name);
        };
        if program.operations.iter().any(|op| op.name.text == label) {
            return Origin::Ordinary;
        }
        let (import, raw) = match label.split_once("::") {
            Some((alias, raw)) => (
                program.imports.iter().find(|i| i.alias.text == alias),
                raw.to_owned(),
            ),
            None => (
                program
                    .imports
                    .iter()
                    .find(|i| i.names.iter().any(|n| n.text == label)),
                label.clone(),
            ),
        };
        let Some(import) = import else {
            return Origin::Unresolved(name);
        };
        let first = import.path.split('.').next().unwrap_or_default();
        if import.path.starts_with("std.")
            || import.path.starts_with("wit.")
            || dependencies.contains(&first)
            || !programs.contains_key(&import.path)
        {
            return Origin::Foreign(format!("{}::{raw}", import.path));
        }
        module = import.path.clone();
        label = raw;
    }
}

/// Whether a standard module exports `name` as an effect of its own. Those
/// modules declare no effect group.
pub fn standard_effect(module: &str, name: &str) -> bool {
    shiki_syntax::standard_module(module)
        .and_then(|source| shiki_syntax::parse_syntax(source).ok())
        .is_some_and(|p| {
            p.operations
                .iter()
                .any(|op| op.name.public && op.name.text == name)
        })
}

/// The declared effects of one package (ADR 0398).
#[derive(Default)]
pub struct Declared {
    /// Built-in effects.
    pub effects: Effects,
    /// Effects `module::Name` of other packages.
    pub foreign: BTreeSet<String>,
    /// Effects `module::Name` that the package itself does not explain.
    pub unresolved: BTreeSet<String>,
    /// By module and name, the public effects that are no group. Only these
    /// need no permission: whoever performs one handles it.
    pub ordinary: BTreeSet<(String, String)>,
    /// By module and name, what each public effect group and each export
    /// that may be one stands for.
    pub groups: BTreeMap<(String, String), Expansion>,
}

#[derive(Default)]
pub struct Expansion {
    pub effects: Effects,
    pub foreign: Vec<String>,
    pub unresolved: Vec<String>,
}

fn built_in(labels: impl IntoIterator<Item = String>) -> Effects {
    labels
        .into_iter()
        .filter(|s| shiki_syntax::EFFECTS.contains(&s.as_str()))
        .collect()
}

pub fn unexpanded(label: &str) -> String {
    format!("unexpanded {label}")
}

pub fn registry_manifest(text: &str, file: &Path) -> Result<(DocumentMut, Vec<ManifestWarning>)> {
    let doc = text.parse::<DocumentMut>().map_err(|e| error(file, e))?;
    let (deps, _, warnings) = parse_manifest(&doc, file)?;
    if deps
        .values()
        .any(|d| matches!(d, Dependency::Path(_) | Dependency::Git(_)))
    {
        return Err(error(
            file,
            "registry packages cannot contain path or git dependencies",
        ));
    }
    if doc["package"]["version"].as_str().unwrap().contains('+') {
        return Err(error(
            file,
            "registry versions cannot contain build metadata",
        ));
    }
    Ok((doc, warnings))
}

pub fn publish(root: &Path, registry: &Path) -> Result<Vec<ManifestWarning>> {
    let file = root.join(MANIFEST);
    let manifest = String::from_utf8(read(&file, LIMIT)?).map_err(|e| error(&file, e))?;
    let (doc, warnings) = registry_manifest(&manifest, &file)?;
    let package = &doc["package"];
    let bundle = Bundle::local(root, manifest)?;
    bundle.effects(&file)?;
    let bytes = bundle.encode(&file)?;
    let dir = registry.join(package["name"].as_str().unwrap());
    let dest = dir.join(format!("{}.json", package["version"].as_str().unwrap()));
    fs::create_dir_all(registry).map_err(|e| error(registry, e))?;
    directory(registry, false)?;
    directory(&dir, true)?;
    write(&dest, &bytes, false)?;
    println!("{}  {}", digest(&bytes), dest.display());
    Ok(warnings)
}
