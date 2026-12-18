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
    let keys = [
        "PATH",
        "TMPDIR",
        "TEMP",
        "TMP",
        #[cfg(target_os = "macos")]
        "SDKROOT",
    ];
    #[cfg(windows)]
    let keys = keys
        .into_iter()
        .chain([
            "SystemRoot",
            "WINDIR",
            "INCLUDE",
            "LIB",
            "VCToolsInstallDir",
            "WindowsSdkDir",
            "ProgramFiles",
            "ProgramFiles(x86)",
        ])
        .collect::<Vec<_>>();
    let vars = keys
        .iter()
        .filter_map(|&key| env::var(key).ok().map(|v| (key, v)))
        .collect::<BTreeMap<_, _>>();
    let grants = json!({
        "file_limit":64 * 1024 * 1024,
        "files":{"root":root,"temp":".","allow":["read","create","modify"]},
        "environment":keys,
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
