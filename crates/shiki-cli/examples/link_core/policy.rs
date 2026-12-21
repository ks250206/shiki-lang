//! Exact host grants for one invocation of compiler/link.shiki.
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;

fn driver(cc: &Path) -> io::Result<PathBuf> {
    if cc.components().count() > 1 {
        return std::path::absolute(cc);
    }
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let path = dir.join(cc);
        if cfg!(windows) && path.extension().is_none() && path.with_extension("exe").is_file() {
            return std::path::absolute(path.with_extension("exe"));
        }
        if path.is_file() {
            return std::path::absolute(path);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("cannot run {}", cc.display()),
    ))
}

#[cfg(not(windows))]
fn linker_env() -> BTreeMap<String, String> {
    let keys = [
        "PATH",
        "TMPDIR",
        "TEMP",
        "TMP",
        #[cfg(target_os = "macos")]
        "SDKROOT",
    ];
    keys.into_iter()
        .filter_map(|key| env::var(key).ok().map(|v| (key.to_owned(), v)))
        .collect()
}

#[cfg(windows)]
fn linker_env() -> BTreeMap<String, String> {
    // Clang discovers MSVC through Windows setup and profile directories even
    // outside a developer prompt. Preserve native spelling for Env.list.
    let mut candidates = Vec::new();
    for (key, value) in env::vars() {
        let name = key.to_ascii_uppercase();
        if key.is_empty()
            || key.contains(['=', '\0'])
            || value.contains('\0')
            || ["GITHUB_", "ACTIONS_", "RUNNER_", "CARGO_", "RUST"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            || env::var(&key).ok().as_deref() != Some(value.as_str())
        {
            continue;
        }
        let essential = matches!(
            name.as_str(),
            "PATH"
                | "PATHEXT"
                | "TEMP"
                | "TMP"
                | "TMPDIR"
                | "SYSTEMROOT"
                | "WINDIR"
                | "SYSTEMDRIVE"
                | "PROGRAMDATA"
                | "ALLUSERSPROFILE"
                | "LOCALAPPDATA"
                | "APPDATA"
                | "USERPROFILE"
                | "COMSPEC"
                | "PROCESSOR_ARCHITECTURE"
                | "INCLUDE"
                | "LIB"
                | "LIBPATH"
                | "PROGRAMW6432"
                | "COMMONPROGRAMW6432"
        ) || [
            "PROGRAMFILES",
            "COMMONPROGRAMFILES",
            "VS",
            "VC",
            "WINDOWSSDK",
            "UNIVERSALCRT",
            "UCRT",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix));
        candidates.push((!essential, key, value));
    }
    candidates.sort_unstable();
    // Leave headroom below Env.list's 64 KiB limit.
    let mut remaining = 48 * 1024usize;
    let mut vars = BTreeMap::new();
    for (_, key, value) in candidates {
        if let Some(left) = remaining.checked_sub(key.len() + value.len()) {
            remaining = left;
            vars.insert(key, value);
        }
    }
    vars
}

pub fn command(
    cli: &Path,
    library: &Path,
    out: &Path,
    cc: &Path,
    input: Option<&Path>,
) -> io::Result<(Command, NamedTempFile)> {
    let out = std::path::absolute(out)?;
    let root = out.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let cc = driver(cc)?;
    let policy = tempfile::Builder::new().prefix(".shiki-").tempfile()?;
    // Fs.create_temp_dir uses a per-execution serial starting at 1.
    let prefix = policy.path().file_name().unwrap().to_str().unwrap();
    let dir = format!("{prefix}1");
    let mut argv = vec![
        cc.to_str().ok_or(io::ErrorKind::InvalidInput)?.to_owned(),
        "-std=c99".into(),
        "-O3".into(),
        "-DNDEBUG".into(),
        "-DSHIKI_EXPECTED_ABI=3".into(),
        format!("{dir}/program.o"),
        format!("{dir}/runtime.c"),
        "-o".into(),
        format!("{dir}/program.exe"),
    ];
    let target = if cfg!(target_env = "msvc") {
        argv.push("-Wl,/STACK:16777216".into());
        "msvc"
    } else {
        "host"
    };
    if cfg!(target_os = "linux") {
        argv.push("-lm".into());
    }
    let vars = linker_env();
    let grants = json!({
        "timeout_ms": 60000,
        "file_limit":64 * 1024 * 1024,
        "files":{"root":root,"temp":".","allow":["read","create","modify"]},
        "environment":vars.keys().collect::<Vec<_>>(),
        "c_functions":{"shiki_emit_v1":{"library":std::path::absolute(library)?,"params":["Array[Int]"],"result":"Int"}},
        "spawns":[{"argv":argv,"env":vars}]
    });
    fs::write(policy.path(), grants.to_string())?;
    let mut cmd = Command::new(std::path::absolute(cli)?);
    cmd.current_dir(root)
        .args([
            "run",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../compiler/main.shiki"),
            "--policy",
        ])
        .arg(policy.path());
    if input.is_none() {
        cmd.arg("--stdin");
    }
    cmd.args(["--", "link"])
        .arg(out.file_name().ok_or(io::ErrorKind::InvalidInput)?)
        .arg(cc)
        .args([target, prefix]);
    if let Some(path) = input {
        cmd.arg(path);
    }
    Ok((cmd, policy))
}
