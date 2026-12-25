//! Source archives are read in memory. Archive keys are never extracted to disk.
use super::{Dependency, MANIFEST, ManifestWarning, Result, error, parse_manifest, valid_name};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shiki_syntax::Effects;
use std::{
    collections::BTreeMap,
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
        Ok(Self { manifest, sources })
    }

    pub fn encode(&self, file: &Path) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|e| error(file, e))?;
        if bytes.len() > LIMIT {
            return Err(error(file, "bundle exceeds size limit"));
        }
        Ok(bytes)
    }

    pub fn effects(&self, file: &Path) -> Result<Effects> {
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
        match crate::stage2_query::query_module_info(&modules) {
            Ok(info) => Ok(info
                .declared_effects
                .into_iter()
                .filter(|s| shiki_syntax::EFFECTS.contains(&s.as_str()))
                .collect()),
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
                let mut effects = Effects::new();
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
                    let info = shiki_syntax::module_info(text)
                        .map_err(|d| error(file, format!("{key}: {}", d.message)))?;
                    effects.extend(
                        info.effects
                            .into_iter()
                            .filter(|s| shiki_syntax::EFFECTS.contains(&s.as_str())),
                    );
                }
                Ok(effects)
            }
        }
    }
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
