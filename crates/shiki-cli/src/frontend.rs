//! ADR 0310. Select the compiler once, before any host command consumes argv.
use std::{env, path::Path, process::ExitCode};

fn stage0_requested(args: impl Iterator<Item = String>) -> bool {
    let mut args = args.take_while(|s| s != "--");
    args.any(|arg| arg == "--frontend") && args.next().as_deref() == Some("stage0")
}

pub fn primary() -> &'static str {
    if env::var("SHIKI_FRONTEND").as_deref() == Ok("stage0")
        || stage0_requested(env::args().skip(1))
    {
        "stage0"
    } else if cfg!(shiki_embedded_stage2) || env::var_os("SHIKI_STAGE2_BIN").is_some() {
        "stage2"
    } else {
        "stage0"
    }
}

#[cfg(shiki_embedded_stage2)]
fn embedded(args: Vec<String>) -> Option<u8> {
    use shiki_compiler::compiler_host::*;
    unsafe extern "C" {
        fn shiki_stage2_entry() -> i32;
    }
    // GNU ld may scan the Rust rlib before encountering the C archive.
    // Keep all four exported callbacks reachable from the Rust side too.
    std::hint::black_box((
        shiki_host_v1_invoke as *const (),
        shiki_host_v1_number as *const (),
        shiki_host_v1_float_text as *const (),
        shiki_compiler::shiki_emit_v1 as *const (),
    ));
    set_stage2_args(args);
    // SAFETY: the linked compiler and its runtime come from the same capture.
    // The CLI invokes this non-reentrant startup exactly once per process.
    let status = unsafe { shiki_stage2_entry() };
    if status == 0 && host_required() {
        None
    } else {
        Some(status as u8)
    }
}

pub(crate) fn invoke(args: Vec<String>) -> Option<ExitCode> {
    if let Some(binary) = env::var_os("SHIKI_STAGE2_BIN") {
        // A separate compiler cannot use the in-process request bit. A
        // successful exit alone never means "run this program again".
        let result = (|| -> std::io::Result<_> {
            let dir = tempfile::tempdir()?;
            let marker = dir.path().join("host-backend");
            let status = std::process::Command::new(binary)
                .args(args)
                .env_remove("SHIKI_STAGE2_BIN")
                .env("SHIKI_STAGE2_HANDOFF", &marker)
                .status()?;
            let translations = marker.with_extension("sources");
            if status.success() && translations.is_file() {
                for line in std::fs::read_to_string(translations)?.lines() {
                    let (original, translated) = serde_json::from_str(line)?;
                    shiki_compiler::compiler_host::register_source(original, translated);
                }
            }
            Ok(if status.success() && marker.is_file() {
                None
            } else {
                Some(ExitCode::from(status.code().unwrap_or(1) as u8))
            })
        })();
        return result.unwrap_or_else(|error| {
            eprintln!("cannot start Stage 2: {error}");
            Some(ExitCode::FAILURE)
        });
    }
    #[cfg(shiki_embedded_stage2)]
    return embedded(args).map(ExitCode::from);
    #[cfg(not(shiki_embedded_stage2))]
    None
}

// Normalize before dispatch so the host receives the same options on handoff.
fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--target"
            | "--format"
            | "-o"
            | "--filter"
            | "--timeout-ms"
            | "--cc"
            | "--save-temps"
            | "--emit"
            | "--target-env"
            | "--staging-prefix"
            | "--iterations"
            | "--warmup"
            | "--baseline"
            | "--profile"
            | "--pipeline"
            | "--bindings"
            | "--registry"
            | "--policy"
            | "--seed"
            | "--coverage-lcov"
            | "--junit"
            | "--trust"
            | "--solver"
            | "--certificate"
            | "--suite"
            | "--compiler-host"
    )
}

pub fn normalize(args: &mut Vec<String>) {
    if !matches!(
        args.first().map(String::as_str),
        Some("run" | "build" | "check" | "test" | "bench" | "prove")
    ) {
        return;
    }
    let mut i = 1;
    while i < args.len() && args[i] != "--" {
        if let Some((flag, value)) = args[i].split_once('=')
            && flag.starts_with("--")
            && takes_value(flag)
        {
            let value = value.to_owned();
            args[i] = flag.to_owned();
            args.insert(i + 1, value);
        }
        i += if takes_value(&args[i]) { 2 } else { 1 };
    }
}

pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    if primary() != "stage2" {
        return None;
    }
    let host = ["SHIKI_PIPELINE_TRACE", "SHIKI_TEST_FORCE_LEGACY_FALLBACK"]
        .iter()
        .any(|key| env::var_os(key).is_some());
    let (request, preflight) = request(args, host)?;
    invoke(request).filter(|code| !preflight || *code != ExitCode::SUCCESS)
}

// None leaves both execution and usage diagnostics to the host.
fn request(args: &[String], mut host: bool) -> Option<(Vec<String>, bool)> {
    let cmd = args.first()?.as_str();
    if !matches!(cmd, "run" | "build" | "check" | "test" | "bench" | "prove") {
        return None;
    }
    let flags = args[1..].split(|a| a == "--").next()?;
    if cmd != "run" && flags.len() != args.len() - 1 {
        return None;
    }
    let mut target = None;
    let mut entry = None;
    let mut json = false;
    let mut iter = flags.iter();
    while let Some(flag) = iter.next() {
        let value = if takes_value(flag) {
            iter.next()
                .filter(|v| !v.is_empty() && !v.starts_with('-'))?
                .as_str()
        } else {
            ""
        };
        match flag.as_str() {
            "--target" => target = Some(value),
            "--format" => json = value == "json",
            "--locked" | "--sourcemap" | "-o" | "--filter" | "--timeout-ms" | "--cc"
            | "--save-temps" | "--emit" | "--target-env" | "--staging-prefix" | "--iterations"
            | "--warmup" | "--baseline" => (),
            "--suite" | "--all" | "--watch" => return None,
            "--offline" | "-u" | "--update-snapshots" | "--no-capture" | "--failed"
            | "--release" | "--explain" | "--proof-terms" | "--emit-lean"
            | "--emit-certificate" => host = true,
            s if takes_value(s) => host = true,
            s if s.starts_with('-') => return None,
            s if entry.is_none() => entry = Some(s),
            _ => return None,
        }
    }
    // The distributed run command defaults to the interpreter. WASI execution
    // also uses the host's bundled engine, without requiring a Wasmtime CLI.
    host |= matches!(
        (cmd, target),
        ("run", None | Some("wasm")) | ("test", Some(_))
    ) || target.is_some_and(|t| !matches!(t, "native" | "js" | "jit" | "wasm-gc" | "wasm"))
        || (cmd == "bench" && target.is_some_and(|t| t != "native"));
    let path = entry.unwrap_or_else(|| {
        if Path::new("shiki.toml").exists() {
            "."
        } else {
            "main.shiki"
        }
    });
    if !matches!(cmd, "test" | "bench")
        && Path::new(path).is_dir()
        && !Path::new(path).join("shiki.toml").exists()
    {
        return None;
    }
    if !host {
        let mut direct = args.to_vec();
        if entry.is_none() {
            direct.insert(1, path.into());
        }
        return Some((direct, false));
    }
    let mut check = vec!["check".into(), path.into()];
    if json {
        check.push("--format=json".into());
    }
    if flags.iter().any(|s| s == "--locked") {
        check.push("--locked".into());
    }
    Some((check, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(line: &str) -> Option<(Vec<String>, bool)> {
        let mut args = line.split_whitespace().map(String::from).collect();
        normalize(&mut args);
        request(&args, false)
    }

    #[test]
    fn host_without_preflight() {
        for line in [
            "lsp --stdio",
            "check --all f.shiki",
            "check --watch f.shiki",
            "run --watch f.shiki",
            "test --watch f.shiki",
            "run --bogus",
            "run --policy",
            "prove --trust",
        ] {
            assert_eq!(route(line), None, "{line}");
        }
    }

    #[test]
    fn timed_tests_reach_stage2_before_host_execution() {
        for flag in ["--timeout-ms 10", "--timeout-ms=10"] {
            let (args, preflight) = route(&format!("test {flag} file.shiki")).unwrap();
            assert!(!preflight);
            assert_eq!(args, ["test", "--timeout-ms", "10", "file.shiki"]);
        }
    }

    #[test]
    fn proof_values_are_never_entries() {
        for option in ["--trust checked", "--solver z3", "--certificate proof.json"] {
            for flag in [option.to_string(), option.replace(' ', "=")] {
                let (args, preflight) = route(&format!("prove {flag} file.shiki")).unwrap();
                assert!(preflight);
                assert_eq!(args, ["check", "file.shiki"]);
            }
        }
    }

    #[test]
    fn program_arguments_stay_opaque() {
        let requested = |line: &str| stage0_requested(line.split_whitespace().map(String::from));
        assert!(requested("run --frontend stage0 file.shiki"));
        assert!(!requested("run file.shiki -- --frontend stage0"));
        let (args, preflight) =
            route("run --target=native f.shiki -- --frontend stage0 --trust=x").unwrap();
        assert!(!preflight);
        assert_eq!(
            args,
            [
                "run",
                "--target",
                "native",
                "f.shiki",
                "--",
                "--frontend",
                "stage0",
                "--trust=x"
            ]
        );
    }

    #[test]
    fn loose_directories_use_project_directory() {
        let dir = tempfile::tempdir().unwrap();
        for cmd in ["run", "build", "prove", "check"] {
            assert!(
                request(
                    &[cmd.into(), dir.path().to_string_lossy().into_owned()],
                    false
                )
                .is_none()
            );
        }
    }
}
