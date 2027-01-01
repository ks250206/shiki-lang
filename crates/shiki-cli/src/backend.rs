mod bundle;
pub mod javascript;
pub mod object;
pub mod wasmgc;

use serde_json::json;
use sha2::{Digest, Sha256};
use shiki_interpreter::{ABI_VERSION, Checked};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn err(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-B002", Span::default(), msg)
}
fn io(e: std::io::Error) -> Diagnostic {
    err(e.to_string())
}

/// The directory an output file is staged in, named by the requested path when
/// it is missing so errors never show the staging file's temporary name.
pub(crate) fn output_parent(path: &Path) -> Fallible<&Path> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(err(format!(
            "cannot write {}: directory {} does not exist",
            path.display(),
            parent.display()
        )));
    }
    // The staged file is renamed over the output, which would replace a
    // device such as /dev/null, a FIFO or a directory with a regular file.
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(err(format!(
            "cannot write {}: not a regular file",
            path.display()
        )));
    }
    Ok(parent)
}

/// Write failures name the requested output, not the staging file.
pub(crate) fn output_error(path: &Path, e: std::io::Error) -> Diagnostic {
    err(format!("cannot write {}: {e}", path.display()))
}

// Guest stdout is streamed separately. Decode only the runtime error envelope.
fn runtime_error(stderr: &str) -> Option<Diagnostic> {
    let (position, rest) = stderr
        .strip_suffix('\n')
        .unwrap_or(stderr)
        .split_once(": error[")?;
    let (code, msg) = rest.split_once("]: ")?;
    let code = shiki_compiler::runtime_code(code)?;
    // Core appends bounded frames to the raw position field. Names may
    // contain module separators, so split only the three numeric fields.
    let mut parts = position.split('|');
    let mut fields = parts.next()?.split(':');
    let span = Span {
        file: fields.next()?.parse().ok()?,
        start: fields.next()?.parse().ok()?,
        end: fields.next()?.parse().ok()?,
    };
    let mut d = Diagnostic::new(code, span, msg);
    if let Some(omitted) = parts.next() {
        let omitted = omitted.parse().ok()?;
        for frame in parts {
            let mut fields = frame.splitn(4, ':');
            let span = Span {
                file: fields.next()?.parse().ok()?,
                start: fields.next()?.parse().ok()?,
                end: fields.next()?.parse().ok()?,
            };
            d.push_frame(fields.next()?, span);
        }
        if let Some(bt) = &mut d.backtrace {
            bt.omitted = omitted;
        }
    }
    Some(d)
}

const HOST: &str = env!("SHIKI_TARGET");
const WASI: &str = "wasm32-wasip1";
use shiki_compiler::compiler_host::{WASIP2, build_record};

fn metadata(path: &Path, backend: &str) -> Fallible<serde_json::Value> {
    let mut file = fs::File::open(path).map_err(io)?;
    if !file.metadata().map_err(io)?.is_file() {
        return Err(err("expected regular artifact"));
    }
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).map_err(io)?;
    let target = match backend {
        "wasm" => WASI,
        "wasip2" => WASIP2,
        _ => HOST,
    };
    Ok(build_record(
        backend,
        target,
        format!("{:x}", hash.finalize()),
    ))
}

// The v0.9 development compiler introduced schema 1 with ABI 3.
// An exact match is still the default, including for other prereleases.
fn supported_compiler(version: &str) -> bool {
    if ABI_VERSION == 3
        && matches!(
            version,
            "0.9.0-dev"
                | "1.0.0-dev"
                | "1.0.0-rc.1"
                | "1.1.0-dev"
                | "1.2.0-dev"
                | "1.3.0-dev"
                | "1.4.0-dev"
                | "1.5.0-dev"
                | "1.6.0-dev"
                | "1.7.0-dev"
                | "1.8.0-dev"
                | "1.9.0-dev"
                | "1.10.0-dev"
                | "1.11.0-dev"
                | "1.12.0-dev"
                | "1.13.0-dev"
                | "1.14.0-dev"
                | "1.15.0-dev"
                | "1.16.0-dev"
                | "1.17.0-dev"
                | "1.18.0-dev"
                | "1.21.0-dev"
                | "1.32.0-dev"
                | "1.36.0-dev"
                | "1.40.0-dev"
        )
    {
        return true;
    }
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    semver::Version::parse(version)
        .is_ok_and(|v| v.major == current.major && v.pre.is_empty() && v <= current)
}

/// Compare a trusted build record without loading or executing the artifact.
pub fn abi(args: &[&str]) -> Fallible<()> {
    let record = match args {
        [] => {
            json!({"schemaVersion":1,"abiVersion":ABI_VERSION,"compilerVersion":env!("CARGO_PKG_VERSION"),
            "primaryPipeline":crate::frontend::primary(),"targets":{"native":HOST,"wasm":WASI,"wasip2":WASIP2},"wasip2Exports":["wasi:cli/run@0.2.0","wasi:http/incoming-handler@0.2.0"],"wasmExports":["_start","shiki_abi_version"]})
        }
        [artifact, "--metadata", path] | [artifact, "--metadata", path, "--compatible"] => {
            use std::io::Read;
            let file = fs::File::open(path).map_err(io)?;
            let info = file.metadata().map_err(io)?;
            if !info.is_file() || info.len() > 65536 {
                return Err(err("expected regular metadata file up to 64 KiB"));
            }
            let expected: serde_json::Value =
                serde_json::from_reader(file.take(65537)).map_err(|e| err(e.to_string()))?;
            let backend = match expected["backend"].as_str() {
                Some(b @ ("native" | "wasm" | "wasip2")) => b,
                _ => return Err(err("expected native, wasm or wasip2 metadata")),
            };
            let mut actual = metadata(Path::new(artifact), backend)?;
            if args.len() == 4
                && let Some(version) = expected["compilerVersion"].as_str()
                && supported_compiler(version)
            {
                actual["compilerVersion"] = json!(version);
            }
            if actual != expected {
                return Err(err("incompatible build metadata or SHA-256 mismatch"));
            }
            actual
        }
        _ => {
            return Err(err(
                "expected shiki abi [artifact --metadata FILE [--compatible]]",
            ));
        }
    };
    println!("{record}");
    Ok(())
}

// All three subprocess targets use stderr for both guest output and the
// terminal trap diagnostic. Forward ordinary lines as they arrive. Keep
// the last possible diagnostic and its continuation lines (a returned Err
// may contain embedded newlines). Successful exits lose no guest output.
// With `own_status`, a failing exit without a trap diagnostic is the
// program's own status, as `Cli.exit` sets it (ADR 0209).
fn run_program(command: &mut Command, target: &str, own_status: bool) -> Fallible<u8> {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let mut child = command
        .stdin(if own_status {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| err(format!("cannot start {target} runner: {e}")))?;
    let mut source = BufReader::new(child.stderr.take().unwrap());
    let mut output = std::io::stderr().lock();
    let mut line = Vec::new();
    let mut pending: Option<Vec<u8>> = None;
    let result = (|| -> std::io::Result<()> {
        while source.read_until(b'\n', &mut line)? != 0 {
            if runtime_error(&String::from_utf8_lossy(&line)).is_some() {
                if let Some(prev) = pending.replace(std::mem::take(&mut line)) {
                    output.write_all(&prev)?;
                }
            } else if let Some(rest) = &mut pending {
                rest.extend_from_slice(&line);
            } else {
                output.write_all(&line)?;
            }
            line.clear();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(io)?;
    result.map_err(io)?;
    if let Some(last) = pending {
        if !status.success()
            && let Some(d) = runtime_error(&String::from_utf8_lossy(&last))
        {
            return Err(d);
        }
        output.write_all(&last).map_err(io)?;
    }
    if !status.success() {
        if own_status && let Some(code) = status.code().and_then(|c| u8::try_from(c).ok()) {
            return Ok(code);
        }
        return Err(err(format!(
            "{target} execution or validation failed ({status})"
        )));
    }
    Ok(0)
}

mod policy;
pub use policy::native_policy;

#[allow(clippy::too_many_arguments)]
pub fn compile(
    specialized: Option<&shiki_interpreter::ir::Verified<'_>>,
    checked: &Checked<'_>,
    sources: &[(String, String)],
    modules: &[String],
    wasi_entry: Option<&str>,
    package: bool,
    run: bool,
    target: &str,
    output: Option<&str>,
    input: &Path,
    json: bool,
    policy: Option<&str>,
    timeout: Option<u32>,
    args: &[String],
) -> Fallible<u8> {
    let runner_requested = if !run && target == "wasm" {
        crate::pipeline::use_wasm_build_runner()
    } else {
        crate::pipeline::use_runner()
    };
    if matches!(target, "native" | "wasm" | "wasip2") && runner_requested
        || !run && target == "native" && crate::pipeline::native_runner()
    {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            if target == "wasip2" {
                "wasip2 requires the direct Core pipeline"
            } else {
                "runner requested"
            },
        ));
    }
    // Source checkouts can run the same direct emitter under Stage 0.
    // Packaged compilers always use the embedded Stage 2 entrypoint.
    let parallel_prelude = sources.len() == 2 && {
        use shiki_interpreter::ir::prelude::{PARALLEL, beside};
        sources[1].1 == beside(PARALLEL, &sources[0].1)
    };
    let numeric_package = target == "wasm"
        && (differentiates(sources)
            || sources.iter().any(|(p, _)| p == "<complex>")
            || modules
                .iter()
                .any(|m| matches!(m.as_str(), "std.linalg" | "std.numpy")));
    if (numeric_package || package || target == "wasm" && (sources.len() == 1 || parallel_prelude))
        && let Some(mut command) = source_emitter("emit-wasi")?
    {
        if target == "wasm" {
            command.arg("--preview1");
        }
        let snapshot;
        let input_text = if numeric_package {
            command.arg("--package");
            snapshot = numeric_snapshot(sources, modules, Some(true))?;
            &snapshot
        } else if package {
            command.arg("--package");
            snapshot = wasm_snapshot(sources, modules, target == "wasip2")?;
            &snapshot
        } else {
            command.arg(&sources[0].0);
            #[cfg(not(shiki_embedded_stage2))]
            if parallel_prelude {
                command.args(["--parallel-prelude", &sources[1].1]);
            }
            #[cfg(shiki_embedded_stage2)]
            command.arg("--prelude");
            wasi_entry.unwrap_or(&sources[0].1)
        };
        let emitted = if numeric_package || package {
            emit_package(command, input_text, sources)
        } else {
            emit_snapshot(command, input_text)
        };
        let hex = emitted.map_err(|mut e| {
            // The emitter's own prelude has no source to show.
            if e.span.file >= sources.len() {
                e.span = Span::default();
            }
            // Strict Core tries the same emitter as auto, and the trace has
            // the emitter's own reason under both. Only a failure without a
            // position is explained by the reference lowering, which has one.
            if target == "wasm"
                && !numeric_package
                && !package
                && e.span == Span::default()
                && !terminal(&e)
                && crate::pipeline::native_core()
                && let Err(u) = shiki_interpreter::ir::lower_checked_to_core(checked)
            {
                crate::pipeline::reject(e.code, &e.message, e.span);
                return u.diagnostic(str::to_owned);
            }
            e
        })?;
        let dest = output.map_or_else(|| input.with_extension("wasm"), PathBuf::from);
        if !run {
            output_parent(&dest)?;
        }
        let path = dest.to_str().ok_or_else(|| err("invalid WASI path"))?;
        let timeout = timeout.map(|ms| ms.to_string()).unwrap_or_default();
        let mut flags = vec![
            target,
            if run { "" } else { path },
            &hex,
            "",
            policy.unwrap_or(""),
            if json { "true" } else { "false" },
            &timeout,
        ];
        flags.extend(args.iter().map(String::as_str));
        let status = shiki_compiler::compiler_host::artifact(&flags, &|| {
            crate::pipeline::enter_direct(if run { "run" } else { "build" }, target)
        })
        .map_err(|e| {
            // Only the validator gives this inner error. A test's emitter must
            // not write such a module.
            let invalid = e
                .get_ref()
                .is_some_and(|e| e.is::<wasmparser::BinaryReaderError>());
            if e.kind() == std::io::ErrorKind::InvalidData && !(invalid && test_emitter().is_some())
            {
                let message = e.to_string();
                let message = message.strip_prefix("SHK-B001 ").unwrap_or(&message);
                if target == "wasm"
                    && let Err(d) = checked.check_bundle(true)
                {
                    return Diagnostic::new(d.code, d.span, message);
                }
                Diagnostic::new("SHK-B001", Span::default(), message)
            } else {
                io(e)
            }
        })?;
        if !run {
            if json && target == "wasip2" {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&status[1]) {
                    crate::emit_build_json(val);
                } else {
                    print!("{}", status[1]);
                }
            } else if json {
                crate::emit_build_json(metadata(&dest, target)?);
            } else {
                println!("{path}");
            }
        }
        return status[0].parse().map_err(|_| err("invalid WASI exit code"));
    }
    if target != "native" {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            if target == "mir" {
                "Rust MIR emission was retired; use --target core-ir".to_owned()
            } else {
                format!("{target} requires the direct Stage 2 backend")
            },
        ));
    }
    let dir = tempfile::tempdir().map_err(io)?;
    let exe = dir.path().join("program.exe");
    let destination = if run {
        Some(exe.to_str().ok_or_else(|| err("invalid temporary path"))?)
    } else {
        output
    };
    if modules.iter().any(|m| m == "std.plot.export") {
        let request = package_core(sources, modules)?;
        object::publish(
            object::Program::Package {
                request: &request,
                sources,
                // A run grants dynamic imports to the executable. Only
                // build --policy authorizes static archives at link time.
                policy: if run { "" } else { policy.unwrap_or_default() },
            },
            input.to_owned(),
            destination,
            json,
            run,
            false,
        )?;
    } else {
        object::emit(
            specialized,
            checked,
            sources,
            || Ok(input.to_owned()),
            destination,
            json,
            run,
            false,
        )?
        .map_err(|u| {
            u.diagnostic(|feature| {
                if run {
                    format!("unsupported native operation: {feature}")
                } else {
                    feature.to_owned()
                }
            })
        })?;
    }
    if !run {
        return Ok(0);
    }
    let mut command = Command::new(exe);
    if json {
        command.arg("--format=json");
    }
    if let Some(policy) = policy {
        command.arg("--policy").arg(policy);
    }
    let status = command.arg("--").args(args).status().map_err(io)?;
    Ok(status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1))
}

#[test]
fn abi_three_includes_preceding_development_builds_only() {
    if ABI_VERSION != 3 {
        return;
    }
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    // Milestones batched into the same build do not create new ABI records.
    for minor in 0..=44 {
        let published = matches!(minor, 0..=18 | 21 | 32 | 36 | 40);
        assert_eq!(
            supported_compiler(&format!("1.{minor}.0-dev")),
            published,
            "1.{minor}.0-dev"
        );
    }
    assert!(!supported_compiler(&format!(
        "{}.{}.0",
        current.major,
        current.minor + 1
    )));
    assert!(!supported_compiler("1.1.0-preview"));
    assert!(!supported_compiler("1.2.0-dev+unknown"));
}

#[test]
fn runtime_error_decodes_effect_and_cancellation_codes_278() {
    let e001 = runtime_error("0:93:104: error[SHK-E001]: unhandled operation Ask\n").unwrap();
    assert_eq!(e001.code, "SHK-E001");
    assert_eq!(
        e001.span,
        Span {
            file: 0,
            start: 93,
            end: 104
        }
    );
    assert_eq!(e001.message, "unhandled operation Ask");

    // A JavaScript host operation without a client traps once, without
    // a second SHK-B002 wrapper.
    let b001 = runtime_error("0:5:9: error[SHK-B001]: Http.request requires a handler\n").unwrap();
    assert_eq!(b001.code, "SHK-B001");
    assert_eq!(b001.message, "Http.request requires a handler");

    let r009 = runtime_error("1:10:20: error[SHK-R009]: task cancelled\n").unwrap();
    assert_eq!(r009.code, "SHK-R009");
    assert_eq!(
        r009.span,
        Span {
            file: 1,
            start: 10,
            end: 20
        }
    );
}

#[cfg(not(shiki_embedded_stage2))]
fn is_compiled_stage2_binary(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return false;
    }
    magic == *b"\x7fELF"
        || magic.starts_with(b"MZ")
        || matches!(
            magic,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
        )
}

/// A compiled compiler/main.shiki that takes the place of the interpreted one,
/// also under Stage 0. Only a test sets it (#878).
fn test_emitter() -> Option<std::ffi::OsString> {
    if cfg!(shiki_embedded_stage2) {
        return None;
    }
    std::env::var_os("SHIKI_TEST_EMITTER")
}

/// Whether no other emitter, runner or reference lowering may take over after
/// `d`: it would hide a compiler bug, or that a test's emitter did not work.
/// A refusal which that emitter reports with a place is not final.
pub fn terminal(d: &Diagnostic) -> bool {
    d.code == shiki_interpreter::ir::INTERNAL || d.code == "SHK-B002" && test_emitter().is_some()
}

// The source-tree CLI can interpret the same WASI emitter as Stage 2.
// Pass resolved source snapshots on stdin, without granting filesystem access.
pub fn source_emitter(stage: &str) -> Fallible<Option<Command>> {
    let mut command = {
        #[cfg(not(shiki_embedded_stage2))]
        if let Some(emitter) = test_emitter() {
            Command::new(emitter)
        } else if !crate::frontend::stage0_selected()
            && let Some(binary) = std::env::var_os("SHIKI_STAGE2_BIN")
            && is_compiled_stage2_binary(Path::new(&binary))
        {
            Command::new(binary)
        } else {
            let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki");
            if !driver.is_file() {
                return Ok(None);
            }
            let mut command = Command::new(std::env::current_exe().map_err(io)?);
            command
                .arg("run")
                .arg(driver)
                .args(["--target", "interpreter", "--stdin", "--"]);
            command
        }
        #[cfg(shiki_embedded_stage2)]
        Command::new(std::env::current_exe().map_err(io)?)
    };
    command.arg(stage);
    // Only a test sets this fault (`refuse` in compiler/main.shiki reports it).
    if let Some(fault) = std::env::var_os("SHIKI_TEST_CORE_FAULT") {
        command.arg("--core-fault").arg(fault);
    }
    command
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_PIPELINE_TRACE");
    Ok(Some(command))
}

pub fn emit_snapshot(mut command: Command, input: &str) -> Fallible<String> {
    use std::{io::Write, process::Stdio};
    // A package holds the original text, whose `dbg!` the emitter expands.
    if crate::NO_DBG.get() == Some(&true) && command.get_args().any(|arg| arg == "--package") {
        command.arg("--no-dbg");
    }
    let test_failure = |reason: String| err(format!("SHIKI_TEST_EMITTER failed: {reason}"));
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match test_emitter() {
            Some(_) => test_failure(e.to_string()),
            None => io(e),
        })?;
    let sent = child.stdin.take().unwrap().write_all(input.as_bytes());
    let result = child.wait_with_output().map_err(io)?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        return Err(
            emitter_error(&stderr).unwrap_or_else(|| match test_emitter() {
                Some(_) => test_failure(format!("{}: {}", result.status, stderr.trim())),
                None => Diagnostic::new("SHK-B001", Span::default(), stderr.trim()),
            }),
        );
    }
    sent.map_err(io)?;
    String::from_utf8(result.stdout).map_err(|_| err("invalid emitter output"))
}

/// What `refuse` in compiler/main.shiki wrote. The place is in the snapshot,
/// and the code must survive: SHK-B006 and WIT resource checks (SHK-E001,
/// SHK-T011, SHK-T013, SHK-T016) are final, SHK-B001 is not.
fn emitter_error(stderr: &str) -> Option<Diagnostic> {
    let (position, rest) = stderr.split_once(": error[")?;
    let (code, message) = rest.split_once("]: ")?;
    let mut fields = position.split(':').map(|n| n.parse().ok());
    let span = Span {
        file: fields.next()??,
        start: fields.next()??,
        end: fields.next()??,
    };
    if fields.next().is_some() {
        return None;
    }
    Some(Diagnostic::new(
        emitter_code(code)?,
        span,
        message.trim_end(),
    ))
}

fn emitter_code(code: &str) -> Option<&'static str> {
    let (kind, number) = code.strip_prefix("SHK-")?.split_at_checked(1)?;
    if !kind.starts_with(|c: char| c.is_ascii_uppercase())
        || number.len() != 3
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // The process stops after this error, so the code is leaked once.
    Some(Box::leak(code.to_owned().into_boxed_str()))
}

/// The place of `d` in `sources`, for an error in a `wasi_snapshot`. A module
/// which that replaces has no place there.
fn relocate(mut d: Diagnostic, snapshot: &str, sources: &[(String, String)]) -> Diagnostic {
    let parts: Vec<&str> = snapshot.split('\0').collect();
    let found = parts
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|record| record[0] != "<origin>")
        .nth(d.span.file)
        .and_then(|[_, _, path, text]| sources.iter().position(|(p, s)| p == path && s == text));
    match found {
        Some(file) => d.span.file = file,
        None => d.span = Span::default(),
    }
    d
}

/// `emit_snapshot` for the packages of `package_snapshot`. The emitter counts
/// files in the snapshot's order, the caller in the order of `sources`.
fn emit_package(
    command: Command,
    snapshot: &str,
    sources: &[(String, String)],
) -> Fallible<String> {
    emit_snapshot(command, snapshot).map_err(|d| relocate(d, snapshot, sources))
}

#[test]
fn emitter_failures_keep_their_position() {
    let d = emitter_error("2:10:14: error[SHK-B006]: no tensor\n").unwrap();
    let at = Span {
        file: 2,
        start: 10,
        end: 14,
    };
    assert_eq!((d.code, d.span, &*d.message), ("SHK-B006", at, "no tensor"));
    let d2 = emitter_error("0:1:4: error[SHK-T016]: no borrow\n").unwrap();
    assert_eq!(
        (d2.code, d2.span, &*d2.message),
        (
            "SHK-T016",
            Span {
                file: 0,
                start: 1,
                end: 4,
            },
            "no borrow",
        )
    );
    for text in [
        "",
        "stack overflow in emitter",
        "2:10: error[SHK-B001]: no end",
        "1:2:3:4: error[SHK-B001]: too many",
        "1:2:3: error[E0001]: not ours",
    ] {
        assert!(emitter_error(text).is_none(), "{text}");
    }
}
/// Const-generic shape witnesses require the Shiki monomorphizer. Pass a
/// closed package, never paths which the emitter would have to reopen.
pub fn numeric_wasmgc(sources: &[(String, String)], keys: &[String]) -> Fallible<Vec<u8>> {
    wasmgc_package(sources, keys, None)
}

pub fn wasmgc_package(
    sources: &[(String, String)],
    keys: &[String],
    benchmark: Option<&str>,
) -> Fallible<Vec<u8>> {
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("WasmGC emitter unavailable"))?;
    command.args(["--package", "--gc"]);
    if let Some(name) = benchmark {
        command
            .args(["--bench", name])
            .arg(std::env::var_os("SHIKI_OPT_DISABLE").unwrap_or_default());
    }
    let snapshot = numeric_snapshot(sources, keys, Some(false))?;
    // Unlike WASI and --core, --gc reports offsets in the normalized
    // modules. Apply their origins to diagnostics and to the artifact itself.
    let written = |span: Span| {
        let (path, text) = sources.get(span.file)?;
        // Generated kernels have no user source. Blame their caller.
        (path != shiki_interpreter::simd::SOURCE_NAME)
            .then(|| crate::host_source::written_span(path, text, span))
    };
    let hex = emit_package(command, &snapshot, sources).map_err(|mut d| {
        d.span = written(d.span).unwrap_or_default();
        d
    })?;
    let bytes = shiki_compiler::compiler_host::decode_guest(&hex).map_err(io)?;
    let fields: Vec<_> = snapshot.split('\0').collect();
    let files: Vec<_> = fields
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|record| record[0] != "<origin>")
        .map(|record| sources.iter().position(|(path, _)| path == record[2]))
        .collect();
    wasmgc::remap_sites(&bytes, |span| {
        let file = (*files.get(span.file)?)?;
        written(Span { file, ..span })
    })
}

/// Whether a source may take a derivative: a call `.grad(f)` or one of its
/// siblings with an argument. A function or field of that name is none. Only
/// the Shiki emitter transforms derivatives (ADR 0370), so another method of
/// the same shape merely tries it as well.
pub fn differentiates(sources: &[(String, String)]) -> bool {
    use shiki_syntax::Kind;
    const METHODS: [&str; 4] = ["grad", "value_and_grad", "hvp", "second_derivative"];
    sources.iter().any(|(_, text)| {
        if !METHODS.iter().any(|m| text.contains(m)) {
            return false;
        }
        let tokens = shiki_syntax::lex_recovering(text).0;
        let words: Vec<_> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
            .map(|t| t.text(text))
            .collect();
        words
            .windows(4)
            .any(|w| w[0] == "." && METHODS.contains(&w[1]) && w[2] == "(" && w[3] != ")")
    })
}

#[test]
fn only_a_method_call_with_an_argument_may_be_a_derivative() {
    let differentiates = |text: &str| differentiates(&[("main.shiki".into(), text.into())]);
    assert!(differentiates("fn main() { println(2.0.grad(f)) }"));
    assert!(differentiates("fn g(p: Array[F64]) { p\n  .hvp(\n f, p) }"));
    for other in [
        "fn grad(x: F64) -> F64 { x }\nfn main() { println(grad(1.0)) }",
        "struct P { grad: F64 }\nfn f(p: P) -> F64 { p.grad }",
        "fn f(p: P) -> F64 { p.grad() }",
        "// x.grad(f)\nfn main() { println(\"x.grad(f)\") }",
    ] {
        assert!(!differentiates(other), "{other}");
    }
}

#[test]
fn a_refusal_keeps_its_code_and_place() {
    let refused = |line: &str, input: &str, sources: &[(&str, &str)]| {
        let sources: Vec<_> = sources
            .iter()
            .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
            .collect();
        let d = relocate(emitter_error(line).unwrap(), input, &sources);
        (d.code, d.span.file, d.span.start, d.span.end, d.message)
    };
    let sources = [
        ("main.shiki", "ab cd"),
        ("b.shiki", "b"),
        ("c.shiki", "xyz"),
    ];
    // The third module comes second in the input of the emitter.
    let input = "@\0\0main.shiki\0ab cd\0c\0\0c.shiki\0xyz\0std.nn\0\0std.nn.shiki\0one\ntwo";
    let refuse = |line| refused(line, input, &sources);
    assert_eq!(
        refuse("0:3:5: error[SHK-B001]: no good\n"),
        ("SHK-B001", 0, 3, 5, "no good".into())
    );
    assert_eq!(
        refuse("1:0:2: error[SHK-T002]: x\n"),
        ("SHK-T002", 2, 0, 2, "x".into())
    );
    assert_eq!(
        refuse("2:5:6: error[SHK-B001]: x\n"),
        ("SHK-B001", 0, 0, 0, "x".into())
    );
    assert_eq!(refuse("1:900:901: error[SHK-B001]: x\n").1, 2);
    assert!(emitter_error("0061736d").is_none());
}

/// Use the Shiki monomorphizer for const-generic Matrix and NDArray methods.
/// The child emits only Core, leaving execution to the requested backend.
pub fn numeric_core(
    sources: &[(String, String)],
    keys: &[String],
) -> Fallible<shiki_compiler::compiler_host::UserCore> {
    let request = package_core(sources, keys)?;
    shiki_compiler::compiler_host::user_core(&request).map_err(io)?
}

fn package_core(sources: &[(String, String)], keys: &[String]) -> Fallible<String> {
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("Core emitter unavailable"))?;
    command.args(["--package", "--core"]);
    emit_package(command, &numeric_snapshot(sources, keys, None)?, sources)
}

fn numeric_snapshot(
    sources: &[(String, String)],
    keys: &[String],
    wasm: Option<bool>,
) -> Fallible<String> {
    let mut snapshot = package_snapshot(sources, keys, wasm, false)?;
    snapshot.push_str("\0<prelude>\0\0<prelude>\0");
    snapshot.push_str(shiki_interpreter::ir::prelude::SOURCE);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::COMPLEX);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::BASIC);
    Ok(snapshot)
}

/// A package for the Wasm emitter, with the prelude it may need.
fn wasm_snapshot(sources: &[(String, String)], keys: &[String], p2: bool) -> Fallible<String> {
    let mut snapshot = package_snapshot(sources, keys, Some(true), p2)?;
    snapshot.push_str("\0<prelude>\0\0<prelude>\0");
    snapshot.push_str(shiki_compiler::compiler_host::PRELUDE);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::COMPLEX);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::BASIC);
    Ok(snapshot)
}

/// `wasm` selects the sources of the Wasm targets, and there WASI or not.
fn package_snapshot(
    sources: &[(String, String)],
    keys: &[String],
    wasm: Option<bool>,
    p2: bool,
) -> Fallible<String> {
    use shiki_compiler::compiler_host::{provider_source, wasm_source};
    use std::collections::HashMap;
    // The entry carries the alias table passed to resolve.load_with. Walk
    // imports in that same package namespace, including bare library imports.
    let edges: HashMap<_, _> = keys
        .first()
        .and_then(|key| key.split_once('\0'))
        .map_or("", |(_, edges)| edges)
        .split(',')
        .filter_map(|edge| {
            let (from, to) = edge.split_once('=')?;
            Some((from.split_once(':')?, to))
        })
        .collect();
    // Match cli.gather's preorder. The portable facades import std.science
    // and std.wire. Core file IDs must follow the reachable imports of these
    // sources, including the implicit std.octets import.
    // std.plot.export and std.signal also pull in hash and time. Use their
    // portable facades before checking the whole numeric package. Core has no
    // `Linear` primitive: these modules reach it through std.science as well.
    let inputs: HashMap<_, _> = keys
        .iter()
        .zip(sources)
        .map(|(key, (path, text))| {
            let (module, local) = key.split_once('\0').unwrap_or((key, ""));
            (module, (local, path.as_str(), text.as_str()))
        })
        .collect();
    let mut fields = Vec::new();
    let mut providers = Vec::new();
    let mut modules = std::collections::HashSet::new();
    let mut pending = vec!["@".to_owned()];
    while let Some(module) = pending.pop() {
        if !modules.insert(module.clone()) {
            continue;
        }
        let portable = matches!(
            module.as_str(),
            "std.bytes"
                | "std.compress"
                | "std.image"
                | "std.tiff"
                | "std.wire"
                | "std.octets"
                | "std.nn"
                | "std.numpy"
                | "std.linalg"
                | "std.sparse"
                | "std.pde"
                | "std.science"
                | "std.hash"
                | "std.text"
                | "std.time"
        );
        let facade = if p2 {
            shiki_compiler::compiler_host::wasip2_source(&module)
        } else if let Some(wasi) = wasm {
            wasm_source(&module, wasi)
        } else if portable {
            provider_source(&module)
        } else {
            None
        };
        if facade.is_some() {
            providers.push(module.clone());
        }
        // A module with its own source keeps the path that errors name.
        let facade = facade.filter(|text| inputs.get(module.as_str()).is_none_or(|i| i.2 != *text));
        let (local, path, text) = if let Some(text) = facade {
            ("", format!("{module}.shiki"), text)
        } else {
            let &(local, path, text) = inputs
                .get(module.as_str())
                .ok_or_else(|| err(format!("missing source for module `{module}`")))?;
            (local, path.to_owned(), text)
        };
        if text.contains('\0') {
            return Err(err(format!("invalid source for module `{module}`")));
        }
        if module != "std.octets"
            && (text.contains("Bytes") || text.contains("ByteBuf"))
            && shiki_syntax::lex_recovering(text).0.iter().any(|t| {
                t.kind == shiki_syntax::Kind::Ident && matches!(t.text(text), "Bytes" | "ByteBuf")
            })
        {
            pending.push("std.octets".to_owned());
        }
        let owner = local.rsplit_once('#').map_or("", |(_, id)| id);
        for import in crate::imports::parse_imports(text)?.into_iter().rev() {
            let name = import.path;
            let (prefix, rest) = name.split_once('.').unwrap_or((&name, "lib"));
            let (id, path) = match edges.get(&(owner, prefix)) {
                Some(&id) => (id, rest),
                None if name.starts_with("std.") || name.starts_with("wit.") => ("", name.as_str()),
                None => (owner, name.as_str()),
            };
            let local = if owner.is_empty() {
                format!("#local.{name}")
            } else {
                format!("#{owner}.{name}")
            };
            pending.push(
                if name.starts_with("std.") && inputs.contains_key(local.as_str()) {
                    local
                } else if id.is_empty() {
                    path.to_owned()
                } else {
                    format!("#{id}.{path}")
                },
            );
        }
        let origin = crate::host_source::emitter_origin(&path, text);
        fields.extend([module, local.to_owned(), path, text.to_owned()]);
        if let Some(record) = origin {
            fields.extend(record);
        }
    }
    for provider in providers {
        if !fields[1].is_empty() {
            fields[1].push(',');
        }
        fields[1].push('+');
        fields[1].push_str(&provider);
    }
    Ok(fields.join("\0"))
}

pub fn wasi_benchmark(
    modules: &[String],
    sources: &[(String, String)],
    target: &str,
    policy: Option<&str>,
    name: &str,
    warmup: usize,
    fixed: usize,
) -> Fallible<(usize, Vec<u64>)> {
    let snapshot = wasm_snapshot(sources, modules, target == "wasip2")?;
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("WASI emitter unavailable"))?;
    command
        .args(["--bench", name])
        .arg(warmup.to_string())
        .arg(fixed.to_string());
    let hex = emit_package(command, &snapshot, sources)?;
    let dir = tempfile::tempdir().map_err(io)?;
    let guest = dir.path().join("bench.wasm");
    let flags = [
        target,
        guest.to_str().ok_or_else(|| err("invalid WASI path"))?,
        &hex,
        "",
        policy.unwrap_or(""),
        "false",
        "",
    ];
    // A benchmark has no route.
    shiki_compiler::compiler_host::artifact(&flags, &|| ()).map_err(io)?;
    let mut runner = Command::new("wasmtime");
    runner
        .args(["run", "-C", "cache=n"])
        .args(shiki_compiler::compiler_host::wasm_stack_args());
    runner.args(shiki_compiler::compiler_host::wasi_debug_args());
    let ((args, env), grants) = shiki_compiler::compiler_host::wasi_policy::snapshot(
        policy.unwrap_or(""),
        target == "wasip2",
    )
    .map_err(err)?;
    if target == "wasip2" {
        shiki_compiler::compiler_host::configure_wasi_network(&mut runner, &hex, &grants)
            .map_err(io)?;
    }
    runner.args(args).envs(env);
    let output = runner.arg(guest).output().map_err(io)?;
    if !output.status.success() {
        return Err(err(String::from_utf8_lossy(&output.stderr)));
    }
    let (n, samples): (usize, Vec<u64>) = serde_json::from_str(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .last()
            .unwrap_or(""),
    )
    .map_err(|e| err(e.to_string()))?;
    if n == 0 || samples.len() != 10 {
        return Err(err("invalid WASI benchmark samples"));
    }
    Ok((n, samples))
}

pub fn benchmark(
    program: &shiki_syntax::Program,
    checked: &Checked,
    sources: &[(String, String)],
    target: &str,
    (warmup, fixed): (usize, usize),
    name: &str,
    gc_module: Option<Vec<u8>>,
) -> Fallible<(usize, Vec<u64>)> {
    let dir = tempfile::tempdir().map_err(io)?;
    let root = dir.path();
    let mut runner = if matches!(target, "js" | "wasm-gc") {
        let setup = if target == "js" {
            javascript::benchmark(program, checked, sources, name)?
        } else {
            let bytes = match gc_module {
                Some(bytes) => bytes,
                None => crate::pipeline::wasmgc("bench", checked, false)?,
            };
            fs::write(root.join("case.wasm"), &bytes).map_err(io)?;
            fs::write(
                root.join("host.mjs"),
                wasmgc::portable_host(&bytes).map_err(|e| err(e.to_string()))?,
            )
            .map_err(io)?;
            // Measure on the stack that `shiki run` uses (wasmgc.js).
            fs::write(
                root.join("main.mjs"),
                r#"import { Worker } from "node:worker_threads";
new Worker(new URL("./bench.mjs", import.meta.url), { resourceLimits: { stackSizeMb: 256 } });
"#,
            )
            .map_err(io)?;
            r#"import { instantiate } from "./host.mjs";
import { readFileSync } from "node:fs";
const loaded = await instantiate(readFileSync(new URL("./case.wasm", import.meta.url)), {stackSize: 255 * 1024 * 1024, stdout:()=>{}, stderr:()=>{}});
const benchAsync = false;
const benchCall = loaded.instance.exports.main;"#.into()
        };
        let path = root.join("bench.mjs");
        fs::write(
            &path,
            format!(
                "{setup}\nconst benchFixed={fixed},benchWarmup={warmup};\n{}",
                include_str!("backend/benchmark.mjs")
            ),
        )
        .map_err(io)?;
        let mut node = Command::new("node");
        node.arg(if target == "js" {
            path
        } else {
            root.join("main.mjs")
        });
        node
    } else {
        if target != "native" {
            return Err(err("unknown benchmark target"));
        }
        let exe = root.join("bench.exe");
        object::emit(
            None,
            checked,
            sources,
            || Ok(root.join("case.shiki")),
            Some(exe.to_str().ok_or_else(|| err("invalid temporary path"))?),
            false,
            true,
            true,
        )?
        .map_err(|u| u.diagnostic(str::to_owned))?;
        let output = Command::new(exe)
            .arg("bench")
            .arg(warmup.to_string())
            .arg(fixed.to_string())
            .output()
            .map_err(io)?;
        if !output.status.success() {
            return Err(err(String::from_utf8_lossy(&output.stderr)));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut values = text.lines().last().unwrap_or_default().split_whitespace();
        let n = values
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| err("invalid benchmark count"))?;
        let times = values
            .map(str::parse)
            .collect::<Result<Vec<u64>, _>>()
            .map_err(|_| err("invalid benchmark samples"))?;
        if times.len() != 10 {
            return Err(err("incomplete benchmark samples"));
        }
        return Ok((n, times));
    };
    let output = runner.output().map_err(io)?;
    if !output.status.success() {
        return Err(err(String::from_utf8_lossy(&output.stderr)));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.lines().last().unwrap_or(""))
        .map_err(|e| err(format!("invalid {target} sample: {e}")))
}
pub(crate) use bundle::{publish as publish_bundle, run_wasi};

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn package_snapshot_preserves_owners_and_deduplicates_qualified_imports() {
        // Exercise the snapshot even when a source-only native run takes
        // the evaluator fallback. Both packages have a module named data.
        let mut project = crate::Project::file("app/main.shiki");
        let mut dep = project.packages[0].clone();
        dep.src = "dep".into();
        project.packages.push(dep);
        project.packages[0].deps.insert("sensor".into(), 1);
        let mut report = crate::LoadReport::default();
        let mut sources = vec![("app/main.shiki".into(), String::new())];
        crate::load_snapshot(
            &project,
            &mut sources,
            "import sensor\nimport sensor.data as other\nimport data\nfn main() {}".into(),
            false,
            Some(&mut report),
            |path| {
                Ok(if path.ends_with("lib.shiki") {
                    "import data\n"
                } else {
                    "module data\n"
                }
                .into())
            },
        )
        .unwrap();
        let snapshot = package_snapshot(&report.original, &report.modules, None, false).unwrap();
        let fields: Vec<_> = snapshot.split('\0').collect();
        let (records, remainder) = fields.as_chunks::<4>();
        assert!(remainder.is_empty());
        let keys: Vec<_> = records.iter().map(|f| (f[0], f[1])).collect();
        assert_eq!(
            keys,
            [
                ("@", ":sensor=1"),
                ("#1.lib", "lib#1"),
                ("#1.data", "data#1"),
                ("data", "")
            ]
        );
    }

    #[test]
    fn emitter_errors_keep_their_code_and_place() {
        let d = emitter_error("1:4:9: error[SHK-B006]: bug (Core verifier: a: error[b]: c)\nd\n")
            .unwrap();
        assert_eq!(d.code, "SHK-B006");
        assert_eq!(d.message, "bug (Core verifier: a: error[b]: c)\nd");
        assert_eq!(
            d.span,
            Span {
                file: 1,
                start: 4,
                end: 9
            }
        );
        for other in [
            "invalid WASI sources\n",
            "main.shiki:1:2: error[SHK-R001]: trapped\n",
            "1:4: error[SHK-B006]: x\n",
            "1:4:9:2: error[SHK-B006]: x\n",
            "1:4:9: error[SHK-B06]: x\n",
            "1:4:9: error[SHK-日06]: x\n",
        ] {
            assert!(emitter_error(other).is_none(), "{other}");
        }
    }

    #[test]
    fn snapshot_places_move_to_the_sources() {
        let snapshot = "@\0\0main.shiki\0fn main() {}\0std.octets\0\0std.octets.shiki\0own\0dep\0\0dep.shiki\0text";
        let sources = [
            ("main.shiki".to_owned(), "fn main() {}".to_owned()),
            ("dep.shiki".to_owned(), "text".to_owned()),
            ("std.octets.shiki".to_owned(), "another".to_owned()),
        ];
        let at = |file| Span {
            file,
            start: 1,
            end: 3,
        };
        let moved = |file| {
            relocate(
                Diagnostic::new("SHK-B006", at(file), ""),
                snapshot,
                &sources,
            )
            .span
        };
        assert_eq!(moved(0), at(0));
        assert_eq!(moved(2), at(1));
        assert_eq!(moved(1), Span::default());
        assert_eq!(moved(9), Span::default());
    }
}
