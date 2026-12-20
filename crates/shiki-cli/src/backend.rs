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

fn metadata(path: &Path, backend: &str) -> Fallible<serde_json::Value> {
    let mut file = fs::File::open(path).map_err(io)?;
    if !file.metadata().map_err(io)?.is_file() {
        return Err(err("expected regular artifact"));
    }
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).map_err(io)?;
    Ok(
        json!({"schemaVersion":1,"abiVersion":ABI_VERSION,"compilerVersion":env!("CARGO_PKG_VERSION"),
        "backend":backend,"target":if backend=="wasm"{WASI}else{HOST},"features":[],
        "sha256":format!("{:x}",hash.finalize())}),
    )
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
            "primaryPipeline":crate::frontend::primary(),"targets":{"native":HOST,"wasm":WASI},"wasmExports":["_start","shiki_abi_version"]})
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
                Some(b @ ("native" | "wasm")) => b,
                _ => return Err(err("expected native or wasm metadata")),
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
    checked: &Checked<'_>,
    sources: &[(String, String)],
    wasi_entry: Option<&str>,
    run: bool,
    target: &str,
    output: Option<&str>,
    input: &Path,
    json: bool,
    policy: Option<&str>,
    args: &[String],
) -> Fallible<u8> {
    if matches!(target, "native" | "wasm") && crate::pipeline::use_runner() {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "runner requested",
        ));
    }
    // Source checkouts can run the same direct emitter under Stage 0.
    // Packaged compilers always use the embedded Stage 2 entrypoint.
    let parallel_prelude =
        sources.len() == 2 && sources[1].1 == shiki_interpreter::ir::prelude::PARALLEL;
    if target == "wasm" && (sources.len() == 1 || parallel_prelude) {
        if crate::pipeline::native_core()
            && let Err(u) = shiki_interpreter::ir::lower_checked_to_core(checked)
        {
            return Err(Diagnostic::new("SHK-B001", u.span, u.feature));
        }
        use std::{io::Write, process::Stdio};
        let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki");
        if cfg!(shiki_embedded_stage2) || driver.is_file() {
            let mut command = Command::new(std::env::current_exe().map_err(io)?);
            #[cfg(shiki_embedded_stage2)]
            command.env_remove("SHIKI_FRONTEND").arg("emit-wasi");
            #[cfg(not(shiki_embedded_stage2))]
            command.arg("run").arg(driver).args([
                "--target",
                "interpreter",
                "--stdin",
                "--",
                "emit-wasi",
            ]);
            command.arg(&sources[0].0);
            #[cfg(not(shiki_embedded_stage2))]
            if parallel_prelude {
                command.args(["--parallel-prelude", &sources[1].1]);
            }
            #[cfg(shiki_embedded_stage2)]
            command.arg("--prelude");
            let mut child = command
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_PIPELINE")
                .env_remove("SHIKI_PIPELINE_TRACE")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(io)?;
            let sent = child
                .stdin
                .take()
                .unwrap()
                .write_all(wasi_entry.unwrap_or(&sources[0].1).as_bytes());
            let result = child.wait_with_output().map_err(io)?;
            if !result.status.success() {
                return Err(Diagnostic::new(
                    "SHK-B001",
                    Span::default(),
                    String::from_utf8_lossy(&result.stderr).trim().to_owned(),
                ));
            }
            sent.map_err(io)?;
            let hex =
                std::str::from_utf8(&result.stdout).map_err(|_| err("invalid WASI output"))?;
            let dest = output.map_or_else(|| input.with_extension("wasm"), PathBuf::from);
            if !run {
                output_parent(&dest)?;
            }
            let path = dest.to_str().ok_or_else(|| err("invalid WASI path"))?;
            let mut flags = vec![
                "wasm",
                if run { "" } else { path },
                hex,
                "",
                policy.unwrap_or(""),
                if json { "true" } else { "false" },
                "",
            ];
            flags.extend(args.iter().map(String::as_str));
            let status = shiki_compiler::compiler_host::artifact(&flags).map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    Diagnostic::new("SHK-B001", Span::default(), e.to_string())
                } else {
                    output_error(&dest, e)
                }
            })?;
            if !run {
                if json {
                    println!("{}", metadata(&dest, "wasm")?);
                } else {
                    println!("{path}");
                }
            }
            crate::pipeline::enter_direct(if run { "run" } else { "build" }, "wasm");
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
            format!("unsupported native operation: {}", u.feature),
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
pub fn wasi_benchmark(
    sources: &[(String, String)],
    name: &str,
    warmup: usize,
    fixed: usize,
) -> Fallible<(usize, Vec<u64>)> {
    use std::{io::Write, process::Stdio};
    let mut fields = Vec::new();
    for (i, (path, text)) in sources.iter().enumerate() {
        let module = if i == 0 {
            "@".to_owned()
        } else {
            shiki_syntax::parse_syntax(text)?
                .module
                .ok_or_else(|| err("missing module name"))?
        };
        if text.contains('\0') {
            return Err(err("invalid benchmark source"));
        }
        fields.extend([module, path.clone(), text.clone()]);
    }
    let mut child = Command::new(std::env::current_exe().map_err(io)?)
        .arg("run")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../compiler/main.shiki"
        ))
        .args([
            "--target",
            "interpreter",
            "--stdin",
            "--",
            "emit-wasi",
            "--bench",
            name,
        ])
        .arg(warmup.to_string())
        .arg(fixed.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io)?;
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(fields.join("\0").as_bytes());
    let result = child.wait_with_output().map_err(io)?;
    if !result.status.success() {
        return Err(err(String::from_utf8_lossy(&result.stderr)));
    }
    sent.map_err(io)?;
    let hex = std::str::from_utf8(&result.stdout).map_err(|_| err("invalid WASI output"))?;
    let dir = tempfile::tempdir().map_err(io)?;
    let guest = dir.path().join("bench.wasm");
    shiki_compiler::compiler_host::artifact(&[
        "wasm",
        guest.to_str().ok_or_else(|| err("invalid WASI path"))?,
        hex,
        "",
        "",
        "false",
        "",
    ])
    .map_err(io)?;
    let output = Command::new("wasmtime")
        .args([
            "run",
            "-C",
            "cache=n",
            "-W",
            "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
        ])
        .args(shiki_compiler::compiler_host::wasi_debug_args())
        .arg(guest)
        .output()
        .map_err(io)?;
    if !output.status.success() {
        return Err(err(String::from_utf8_lossy(&output.stderr)));
    }
    let (n, samples): (usize, Vec<u64>) =
        serde_json::from_slice(&output.stdout).map_err(|e| err(e.to_string()))?;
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
