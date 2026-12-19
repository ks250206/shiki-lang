//! Developer example for ADR 0292. Only the policy and CLI launch are host-specific.
#[cfg(not(target_family = "wasm"))]
mod policy;

#[cfg(not(target_family = "wasm"))]
fn main() -> std::io::Result<std::process::ExitCode> {
    use std::{env, path::PathBuf, process::ExitCode};
    let bin = env::current_exe()?
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let cli = bin.join(format!("shiki{}", env::consts::EXE_SUFFIX));
    let lib = bin.join(format!(
        "{}shiki_compiler{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    ));
    let cc = env::var_os("CC")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
    let Some(out) = env::args_os().nth(1) else {
        eprintln!("usage: link_core OUTPUT [INPUT_RELATIVE_TO_OUTPUT_DIR]");
        return Ok(ExitCode::FAILURE);
    };
    let input = env::args_os().nth(2).map(PathBuf::from);
    let (mut cmd, _policy) = policy::command(
        &cli,
        &lib,
        &PathBuf::from(out),
        &PathBuf::from(cc),
        input.as_deref(),
    )?;
    Ok(if cmd.status()?.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(target_family = "wasm")]
fn main() {}
