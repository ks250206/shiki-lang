//! ADR 0312. Decode a single snapshot before constructing any Wasmtime arguments.
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Grants {
    files: Option<Files>,
    read_root: Option<PathBuf>,
    create_root: Option<PathBuf>,
    modify_root: Option<PathBuf>,
    environment: Vec<String>,
    clock: bool,
    random: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    root: PathBuf,
    allow: Vec<String>,
}

type Arguments = (Vec<String>, Vec<(String, String)>);
pub fn arguments(path: &str) -> Result<Arguments, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?;
    let grants: Grants =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid policy: {e}"))?;
    let base = Path::new(path).parent().unwrap_or(Path::new("."));
    let mut roots = [grants.read_root, grants.create_root, grants.modify_root];
    let names = ["read", "create", "modify"];
    if let Some(files) = grants.files {
        if roots.iter().any(Option::is_some) || files.allow.is_empty() {
            return Err("invalid policy: files requires permissions and cannot be combined with separate roots".into());
        }
        for name in files.allow {
            let i = names
                .iter()
                .position(|n| *n == name)
                .ok_or_else(|| format!("invalid policy: unknown file permission '{name}'"))?;
            if roots[i].replace(files.root.clone()).is_some() {
                return Err(format!(
                    "invalid policy: duplicate file permission '{name}'"
                ));
            }
        }
    }
    let mut args = Vec::new();
    let mut env = Vec::new();
    let mut fd = 3;
    for (name, root) in names.into_iter().zip(roots) {
        if let Some(root) = root {
            if root.as_os_str().is_empty() {
                return Err("invalid policy: empty root".into());
            }
            let dir = base
                .join(root)
                .canonicalize()
                .map_err(|e| format!("invalid policy: {name} root: {e}"))?;
            let host = dir
                .to_str()
                .filter(|s| dir.is_dir() && !s.contains("::") && !s.ends_with(':'))
                .ok_or_else(|| format!("invalid policy: invalid {name} directory"))?;
            args.push(format!("--dir={host}::/{name}"));
            args.push(format!("--env=SHIKI_WASI_{}={fd}", name.to_uppercase()));
            fd += 1;
        }
    }
    for key in grants.environment {
        if key.is_empty() || key.contains(['=', '\0']) {
            return Err(format!("invalid policy: invalid environment name '{key}'"));
        }
        match std::env::var(&key) {
            Ok(value) if value.len() <= 65536 => {
                env.push((format!("SHIKI_VALUE_{key}"), format!("1{value}")));
                args.push(format!("--env=SHIKI_VALUE_{key}"))
            }
            Err(std::env::VarError::NotPresent) => args.push(format!("--env=SHIKI_VALUE_{key}=0")),
            _ => {
                return Err(format!(
                    "invalid policy: invalid environment value for '{key}'"
                ));
            }
        }
    }
    if grants.clock {
        args.push("--env=SHIKI_WASI_CLOCK=1".into());
    }
    if grants.random {
        args.push("--env=SHIKI_WASI_RANDOM=1".into());
    }
    Ok((args, env))
}
