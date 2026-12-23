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
    let code = [
        "SHK-B001", "SHK-E001", "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005",
        "SHK-R006", "SHK-R007", "SHK-R008", "SHK-R009", "SHK-R011", "SHK-R012",
    ]
    .into_iter()
    .find(|x| *x == code)?;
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
fn run_child(command: &mut Command, target: &str) -> Fallible<()> {
    run_program(command, target, false).map(|_| ())
}

// With `own_status`, a failing exit without a trap diagnostic is the
// program's own status, as `Cli.exit` sets it (ADR 0209).
fn run_program(command: &mut Command, target: &str, own_status: bool) -> Fallible<u8> {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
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
    run: bool,
    target: &str,
    output: Option<&str>,
    input: &Path,
    json: bool,
    policy: Option<&str>,
    timeout: Option<u32>,
    args: &[String],
) -> Fallible<u8> {
    if matches!(target, "native" | "wasm" | "wasip2") && crate::pipeline::use_runner()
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
    let parallel_prelude =
        sources.len() == 2 && sources[1].1 == shiki_interpreter::ir::prelude::PARALLEL;
    let numeric_package = target == "wasm"
        && (differentiates(sources)
            || sources.iter().any(|(p, _)| p == "<complex>")
            || modules
                .iter()
                .any(|m| matches!(m.as_str(), "std.linalg" | "std.numpy")));
    if numeric_package
        || target == "wasip2"
        || target == "wasm" && (sources.len() == 1 || parallel_prelude)
    {
        if target == "wasm"
            && !numeric_package
            && crate::pipeline::native_core()
            && let Err(u) = shiki_interpreter::ir::lower_checked_to_core(checked)
        {
            return Err(Diagnostic::new("SHK-B001", u.span, u.feature));
        }
        if let Some(mut command) = source_emitter("emit-wasi")? {
            let snapshot;
            let input_text = if numeric_package {
                command.arg("--package");
                snapshot = numeric_snapshot(sources, modules)?;
                &snapshot
            } else if target == "wasip2" {
                command.arg("--package");
                snapshot = wasi_snapshot(sources, modules, true)?;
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
            let hex =
                emit_snapshot(command, input_text).map_err(|d| placed(d, input_text, sources))?;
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
            let status = shiki_compiler::compiler_host::artifact(&flags).map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    Diagnostic::new("SHK-B001", Span::default(), e.to_string())
                } else {
                    io(e)
                }
            })?;
            if !run {
                if json && target == "wasip2" {
                    print!("{}", status[1]);
                } else if json {
                    println!("{}", metadata(&dest, target)?);
                } else {
                    println!("{path}");
                }
            }
            crate::pipeline::enter_direct(if run { "run" } else { "build" }, target);
            return status[0].parse().map_err(|_| err("invalid WASI exit code"));
        }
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
        Diagnostic::new(
            "SHK-B001",
            u.span,
            if run {
                format!("unsupported native operation: {}", u.feature)
            } else {
                u.feature.to_owned()
            },
        )
    })?;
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

// The source-tree CLI can interpret the same WASI emitter as Stage 2.
// Pass resolved source snapshots on stdin, without granting filesystem access.
pub fn source_emitter(stage: &str) -> Fallible<Option<Command>> {
    let mut command = Command::new(std::env::current_exe().map_err(io)?);
    #[cfg(not(shiki_embedded_stage2))]
    {
        let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki");
        if !driver.is_file() {
            return Ok(None);
        }
        command
            .arg("run")
            .arg(driver)
            .args(["--target", "interpreter", "--stdin", "--"]);
    }
    command
        .arg(stage)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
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
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io)?;
    let sent = child.stdin.take().unwrap().write_all(input.as_bytes());
    let result = child.wait_with_output().map_err(io)?;
    if !result.status.success() {
        let refusal = refusal(&String::from_utf8_lossy(&result.stdout));
        return Err(refusal.unwrap_or_else(|| {
            Diagnostic::new(
                "SHK-B001",
                Span::default(),
                String::from_utf8_lossy(&result.stderr).trim().to_owned(),
            )
        }));
    }
    sent.map_err(io)?;
    String::from_utf8(result.stdout).map_err(|_| err("invalid emitter output"))
}

/// `! CODE FILE:START:END MESSAGE`, which the emitter prints in place of a
/// module it refuses. Its files count in the order of its own input.
fn refusal(stdout: &str) -> Option<Diagnostic> {
    let line = stdout.strip_prefix("! ")?;
    let (code, rest) = line.split_once(' ')?;
    let (at, message) = rest.split_once(' ')?;
    let mut at = at.split(':');
    let mut field = || at.next()?.parse().ok();
    let span = Span {
        file: field()?,
        start: field()?,
        end: field()?,
    };
    let known = code.len() == 8 && code.starts_with("SHK-") && code.is_ascii();
    // The code of a diagnostic is static. A command reports at most one here.
    let code = known.then(|| &*Box::leak(code.to_owned().into_boxed_str()))?;
    Some(Diagnostic::new(code, span, message.trim_end()))
}

/// Move a refusal from a file of the emitter's input to the same file of
/// `sources`. The input holds the reachable modules in another order, and
/// portable facades and the prelude that the caller never saw: name the place
/// in those, since no span can.
fn placed(mut d: Diagnostic, input: &str, sources: &[(String, String)]) -> Diagnostic {
    let fields: Vec<_> = input.split('\0').collect();
    let (path, text) = if fields.len() >= 4 && fields.len() % 4 == 0 {
        match fields.as_chunks::<4>().0.get(d.span.file) {
            Some(file) => (file[2], file[3]),
            None => return Diagnostic::new(d.code, Span::default(), d.message),
        }
    } else if d.span.file == 0 {
        (sources[0].0.as_str(), input)
    } else {
        ("<prelude>", "")
    };
    // Generated syntax has positions behind the text.
    let written = d.span.start <= d.span.end && text.get(d.span.start..d.span.end).is_some();
    match sources.iter().position(|(p, _)| p == path) {
        Some(file) if written => {
            d.span = Span {
                file,
                ..crate::host_source::original_span(text, &sources[file].1, d.span)
            };
        }
        Some(file) => {
            d.span = Span {
                file,
                ..Span::default()
            };
        }
        None => {
            if written && !text.is_empty() {
                let before = &text[..d.span.start];
                let row = before.matches('\n').count() + 1;
                let start = before.rfind('\n').map_or(0, |at| at + 1);
                let column = before[start..].chars().count() + 1;
                d.message = format!("{path}:{row}:{column}: {}", d.message);
            }
            d.span = Span::default();
        }
    }
    d
}

/// Const-generic shape witnesses require the Shiki monomorphizer. Pass a
/// closed package, never paths which the emitter would have to reopen.
pub fn numeric_wasmgc(sources: &[(String, String)], keys: &[String]) -> Fallible<Vec<u8>> {
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("WasmGC emitter unavailable"))?;
    command.args(["--package", "--gc"]);
    let snapshot = numeric_snapshot(sources, keys)?;
    let hex = emit_snapshot(command, &snapshot).map_err(|d| placed(d, &snapshot, sources))?;
    shiki_compiler::compiler_host::decode_hex(&hex).map_err(io)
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
        let d = placed(refusal(line).unwrap(), input, &sources);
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
        refuse("! SHK-B001 0:3:5 no good\n"),
        ("SHK-B001", 0, 3, 5, "no good".into())
    );
    assert_eq!(
        refuse("! SHK-T002 1:0:2 x"),
        ("SHK-T002", 2, 0, 2, "x".into())
    );
    assert_eq!(
        refuse("! SHK-B001 2:5:6 x"),
        ("SHK-B001", 0, 0, 0, "std.nn.shiki:2:2: x".into())
    );
    assert_eq!(refuse("! SHK-B001 1:900:901 x").1, 2);
    assert_eq!(
        refused("! SHK-B001 0:1:2 x", "ab cd", &sources),
        ("SHK-B001", 0, 1, 2, "x".into())
    );
    assert!(refusal("0061736d").is_none());
}

/// Use the Shiki monomorphizer for const-generic Matrix and NDArray methods.
/// The child emits only Core, leaving execution to the requested backend.
pub fn numeric_core(
    sources: &[(String, String)],
    keys: &[String],
) -> Fallible<shiki_compiler::compiler_host::UserCore> {
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("Core emitter unavailable"))?;
    command.args(["--package", "--core"]);
    let snapshot = numeric_snapshot(sources, keys)?;
    let request = emit_snapshot(command, &snapshot).map_err(|d| placed(d, &snapshot, sources))?;
    shiki_compiler::compiler_host::user_core(&request).map_err(io)
}

fn numeric_snapshot(sources: &[(String, String)], keys: &[String]) -> Fallible<String> {
    let mut snapshot = wasi_snapshot(sources, keys, false)?;
    snapshot.push_str("\0<prelude>\0\0<prelude>\0");
    snapshot.push_str(shiki_interpreter::ir::prelude::SOURCE);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::COMPLEX);
    snapshot.push('\n');
    snapshot.push_str(shiki_interpreter::ir::prelude::BASIC);
    Ok(snapshot)
}

fn wasi_snapshot(
    sources: &[(String, String)],
    keys: &[String],
    providers: bool,
) -> Fallible<String> {
    use shiki_compiler::compiler_host::provider_source;
    // Match cli.gather's preorder. The portable facades import std.science
    // and std.wire. Core file IDs must follow the reachable imports of these
    // sources, including the implicit std.octets import.
    // std.plot.export and std.signal also pull in hash and time. Use their
    // portable facades before checking the whole numeric package.
    let inputs: std::collections::HashMap<_, _> = keys
        .iter()
        .zip(sources)
        .map(|(key, (path, text))| {
            let (module, local) = key.split_once('\0').unwrap_or((key, ""));
            (module, (local, path.as_str(), text.as_str()))
        })
        .collect();
    let mut fields = Vec::new();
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
                | "std.wire"
                | "std.octets"
                | "std.nn"
                | "std.science"
                | "std.hash"
                | "std.time"
        );
        let facade = if providers || portable {
            provider_source(&module)
        } else {
            None
        };
        let (local, path, text) = if let Some(text) = facade {
            ("", format!("{module}.shiki"), text)
        } else {
            let &(local, path, text) = inputs
                .get(module.as_str())
                .ok_or_else(|| err("missing WASI source"))?;
            (local, path.to_owned(), text)
        };
        if text.contains('\0') {
            return Err(err("invalid WASI source"));
        }
        if module != "std.octets"
            && (text.contains("Bytes") || text.contains("ByteBuf"))
            && shiki_syntax::lex_recovering(text).0.iter().any(|t| {
                t.kind == shiki_syntax::Kind::Ident && matches!(t.text(text), "Bytes" | "ByteBuf")
            })
        {
            pending.push("std.octets".to_owned());
        }
        pending.extend(
            shiki_syntax::parse_imports(text)?
                .into_iter()
                .rev()
                .map(|i| i.path),
        );
        fields.extend([module, local.to_owned(), path, text.to_owned()]);
    }
    if providers {
        fields.extend([
            "<prelude>".into(),
            String::new(),
            "<prelude>".into(),
            format!(
                "{}\n{}",
                shiki_compiler::compiler_host::PRELUDE,
                shiki_interpreter::ir::prelude::BASIC
            ),
        ]);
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
    let snapshot = wasi_snapshot(sources, modules, target == "wasip2")?;
    let mut command =
        source_emitter("emit-wasi")?.ok_or_else(|| err("WASI emitter unavailable"))?;
    command
        .args(["--bench", name])
        .arg(warmup.to_string())
        .arg(fixed.to_string());
    let hex = emit_snapshot(command, &snapshot).map_err(|d| placed(d, &snapshot, sources))?;
    let dir = tempfile::tempdir().map_err(io)?;
    let guest = dir.path().join("bench.wasm");
    shiki_compiler::compiler_host::artifact(&[
        target,
        guest.to_str().ok_or_else(|| err("invalid WASI path"))?,
        &hex,
        "",
        policy.unwrap_or(""),
        "false",
        "",
    ])
    .map_err(io)?;
    let mut runner = Command::new("wasmtime");
    runner.args([
        "run",
        "-C",
        "cache=n",
        "-W",
        "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
    ]);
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
    warmup: usize,
    fixed: usize,
) -> Fallible<(usize, Vec<u64>)> {
    let dir = tempfile::tempdir().map_err(io)?;
    let root = dir.path();
    let mut runner = if matches!(target, "js" | "wasm-gc") {
        let setup = if target == "js" {
            javascript::benchmark(program, checked)?
        } else {
            fs::write(
                root.join("case.wasm"),
                crate::pipeline::wasmgc("bench", checked, false)?,
            )
            .map_err(io)?;
            fs::write(root.join("host.mjs"), wasmgc::portable_host()).map_err(io)?;
            r#"import { instantiate } from "./host.mjs";
import { readFileSync } from "node:fs";
const loaded = await instantiate(readFileSync(new URL("./case.wasm", import.meta.url)), {stdout:()=>{}, stderr:()=>{}});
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
        node.arg(path);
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
        .map_err(|u| Diagnostic::new("SHK-B001", u.span, u.feature))?;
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
