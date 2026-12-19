//! ADR 0310. Select the compiler once, before any host command consumes argv.
use std::{env, path::Path, process::ExitCode};

pub fn primary() -> &'static str {
    if env::var("SHIKI_FRONTEND").as_deref() == Ok("stage0")
        || env::args()
            .skip(1)
            .take_while(|s| s != "--")
            .collect::<Vec<_>>()
            .windows(2)
            .any(|w| w == ["--frontend", "stage0"])
    {
        "stage0"
    } else if cfg!(shiki_embedded_stage2) || env::var_os("SHIKI_STAGE2_BIN").is_some() {
        "stage2"
    } else {
        "stage0"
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
    return shiki_compiler::compiler_host::embedded(args).map(ExitCode::from);
    #[cfg(not(shiki_embedded_stage2))]
    None
}

/// None continues into the in-process host with the original options.
pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    let cmd = args.first()?.as_str();
    if primary() != "stage2" {
        return None;
    }
    let flags = args[1..].split(|a| a == "--").next()?;
    if cmd == "lsp" {
        return invoke(args.to_vec());
    }
    // The built-in array suite has no user source file.
    if cmd == "bench" && flags.iter().any(|s| s == "--suite") {
        return None;
    }
    if !matches!(cmd, "run" | "build" | "check" | "test" | "bench" | "prove") {
        return None;
    }
    let mut host = ["SHIKI_PIPELINE_TRACE", "SHIKI_TEST_FORCE_LEGACY_FALLBACK"]
        .iter()
        .any(|key| env::var_os(key).is_some());
    let mut target = None;
    let mut entry = None;
    let mut json = false;
    let mut policy = false;
    let mut iter = flags.iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--target" => target = Some(iter.next()?.as_str()),
            "--format" => json = iter.next()? == "json",
            "--format=json" => json = true,
            "--format=text" | "--locked" | "--sourcemap" => (),
            "-o" | "--filter" | "--timeout-ms" | "--cc" | "--save-temps" | "--emit"
            | "--target-env" | "--staging-prefix" | "--iterations" | "--warmup" | "--baseline" => {
                iter.next()?;
            }
            "--wasi-bench" if cmd == "run" => {
                iter.next()?;
                iter.next()?;
                iter.next()?;
            }
            "--policy" => {
                policy = true;
                iter.next()?;
            }
            "--profile" | "--pipeline" | "--bindings" | "--registry" | "--seed"
            | "--coverage-lcov" | "--junit" | "--timeout" => {
                host = true;
                iter.next()?;
            }
            s if s.starts_with("--target=") => target = Some(&s[9..]),
            s if s.starts_with('-') => host = true,
            s if entry.is_none() => entry = Some(s),
            _ => host = true,
        }
    }
    host |= policy && target != Some("wasm");
    // The distributed run command defaults to the interpreter.
    host |= matches!((cmd, target), ("run", None) | ("test", Some(_)))
        || target.is_some_and(|t| !matches!(t, "native" | "js" | "jit" | "wasm-gc" | "wasm"))
        || (cmd == "bench" && target.is_some_and(|t| t != "native"));
    let path = entry.unwrap_or_else(|| {
        if Path::new("shiki.toml").exists() {
            "."
        } else {
            "main.shiki"
        }
    });
    if !host {
        let mut direct = args.to_vec();
        if entry.is_none() {
            direct.insert(1, path.into());
        }
        return invoke(direct);
    }
    let mut check = vec!["check".into(), path.into()];
    if json {
        check.push("--format=json".into());
    }
    if flags.iter().any(|s| s == "--locked") {
        check.push("--locked".into());
    }
    invoke(check).filter(|code| *code != ExitCode::SUCCESS)
}
