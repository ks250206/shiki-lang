pub mod javascript;
mod native_cache;
pub mod object;
mod runtime_library;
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
        "SHK-E001", "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006",
        "SHK-R007", "SHK-R008", "SHK-R009", "SHK-R011", "SHK-R012",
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
            "targets":{"native":HOST,"wasm":WASI},"wasmExports":["_start","shiki_abi_version"]})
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

const RUNNER: &str = r#"
const {readFileSync}=require('node:fs');
const {WASI}=require('node:wasi');
const bytes=readFileSync(process.argv[1]);
if(!WebAssembly.validate(bytes)) throw Error("invalid WebAssembly");
const moduleWasm = new WebAssembly.Module(bytes);
const exportsWasm=WebAssembly.Module.exports(moduleWasm);
for (const name of ['_start','shiki_abi_version']) {
 if(!exportsWasm.some(e=>e.kind==='function' && e.name===name))throw Error('missing export '+name);
}
if(process.argv[2]==='run'){
 // A worker with a large stack holds the calls and values the limits allow
 // (ADR 0153). A stack exhausted anyway reports SHK-R005 at the function
 // the module entered last. Fast API calls are off: a collection
 // inside WASI fd_write can crash V8 while a large module memory is live.
 require('node:v8').setFlagsFromString('--no-turbo-fast-api-calls');
 const {Worker}=require('node:worker_threads');
 const worker=new Worker(`
const {workerData,parentPort}=require('node:worker_threads');
const {WASI}=require('node:wasi');
const {writeSync}=require('node:fs');
// A policy's directory is visible to the module only to read its grant
// (ADR 0188); WASI programs have no file operations.
const policy=workerData.policy;
const path=require('node:path');
const wasi=new WASI({version:'preview1',args:policy?['shiki','--policy','/policy/'+path.basename(policy),'--']:['shiki'],env:{SHIKI_RUNTIME_SPANS:'bytes'},preopens:policy?{'/policy':path.dirname(policy)}:{},returnOnExit:true});
const instance=new WebAssembly.Instance(workerData.module,{wasi_snapshot_preview1:wasi.wasiImport});
if(instance.exports.shiki_abi_version()!==workerData.abi)throw Error('unsupported Shiki ABI');
let code;
const sp=instance.exports.__stack_pointer;
const top=sp?.value;
try{code=wasi.start(instance);}catch(e){
 // The host stack (RangeError) or the linear-memory stack (an access
 // below the module's memory) ran out. Rewind the linear-memory stack
 // first: the site reader runs on it too.
 if(!(e instanceof RangeError||e instanceof WebAssembly.RuntimeError&&/memory access out of bounds/.test(e.message)))throw e;
 if(sp)sp.value=top;
 const site=instance.exports.shiki_depth_site;
 let at=[];
 try{at=site?[0,1,2].map(i=>site(i)):[];}catch{}
 const where=at.length===3&&at[0]!==0xffffffff?at.join(':')+': ':'';
 writeSync(2,where+'error[SHK-R005]: call depth limit exceeded\\n');
 code=1;
}
parentPort.postMessage(code);
`,{eval:true,workerData:{module:moduleWasm,abi:Number(process.argv[3]),policy:process.argv[4]},
  resourceLimits:{stackSizeMb:256},stdout:true,stderr:true});
 // WASI writes to the inherited descriptors directly. Neither thread
 // opens process.stdout or process.stderr: Node would switch a pipe to
 // non-blocking mode, and a large write would then fail with EAGAIN.
 worker.on('message',code=>{process.exitCode=code;});
 worker.on('error',e=>{require('node:fs').writeSync(2,String(e?.stack??e)+'\n');process.exitCode=1;});
}
"#;
// Generated programs never inherit a Shiki project's Cargo manifest or
// build scripts. Dependency access is opt-in and separate from compilation.
fn runtime_project(dir: &Path) -> Fallible<Command> {
    fs::write(
        dir.join("Cargo.toml"),
        include_bytes!("../runtime/Cargo.toml"),
    )
    .map_err(io)?;
    fs::write(
        dir.join("Cargo.lock"),
        include_bytes!("../runtime/Cargo.lock"),
    )
    .map_err(io)?;
    let mut cargo = Command::new("cargo");
    cargo.current_dir(dir);
    Ok(cargo)
}

pub fn fetch_runtime() -> Fallible<()> {
    let dir = tempfile::tempdir().map_err(io)?;
    fs::write(
        dir.path().join("program.rs"),
        include_bytes!("../runtime/program.rs"),
    )
    .map_err(io)?;
    let out = runtime_project(dir.path())?
        .args(["fetch", "--locked", "--target", HOST, "--target", WASI])
        .output()
        .map_err(io)?;
    if !out.status.success() {
        return Err(err(String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

/// The optimization of a program's own part that links the runtime
/// library. Level 2 enables LLVM loop unswitching, constant-shift/div
/// folding, bounds-check hoisting, and auto-vectorization over hoisted
/// scalar slices and inlined `{id}_n` helpers (#269).
const LINKED_LEVEL: &str = "-Copt-level=2";

/// Bytes of the linear-memory stack of a WASI module (ADR 0153).
const WASM_STACK: usize = 32 << 20;

const RUSTC_FLAGS: [&str; 4] = [
    "--edition=2024",
    "-Cpanic=abort",
    "-Cdebuginfo=0",
    "-Cstrip=symbols",
];

/// The path remapping and the WASM linker arguments of a program build.
fn link_args(compiler: &mut Command, dir: &Path, target: &str) {
    compiler
        .arg("--remap-path-prefix")
        .arg(format!("{}=/shiki", dir.display()));
    if target == "wasm" {
        // The linear-memory stack holds the deepest calls and values the
        // limits allow (ADR 0153). Unused pages are never touched.
        compiler.arg(format!("-Clink-arg=-zstack-size={WASM_STACK}"));
        // The runner rewinds the exhausted stack before it reads the site
        // of a depth trap (ADR 0153).
        compiler.arg("-Clink-arg=--export=__stack_pointer");
    }
}

/// Compile a full-runtime program's own part and link it with the
/// optimized runtime library of its Cargo `features` from the build cache
/// (ADR 0220, ADR 0230). `None` leaves the caller with the single-crate
/// build.
fn compile_linked(
    program: &str,
    features: &[&'static str],
    dir: &Path,
    target: &str,
    suffix: &str,
) -> Option<PathBuf> {
    let triple = if target == "wasm" { WASI } else { HOST };
    let cached = runtime_library::Library::new(triple, features)?;
    let library = cached.install(dir)?;
    let source = dir.join("program.rs");
    let binary = dir.join("program").with_extension(suffix);
    fs::write(&source, program).ok()?;
    let mut rustc = Command::new("rustc");
    rustc
        .args(RUSTC_FLAGS)
        .args([LINKED_LEVEL, "--target", triple, "--extern"])
        .arg(format!(
            "{}={}",
            runtime_library::CRATE,
            library.rlib.display()
        ));
    if let Some(deps) = &library.deps {
        rustc
            .arg("-L")
            .arg(format!("dependency={}", deps.display()));
    }
    rustc.arg(&source).arg("-o").arg(&binary);
    link_args(&mut rustc, dir, target);
    let result = rustc.output().ok()?;
    let linked = result.status.success();
    cached.unlinked((!linked).then_some(&result.stderr[..]));
    linked.then_some(binary)
}

fn compile_program(
    code: &str,
    features: &[&str],
    optimization: &str,
    dir: &Path,
    target: &str,
    suffix: &str,
    benchmark: bool,
) -> Fallible<PathBuf> {
    let source = dir.join("program.rs");
    let binary = dir.join("program").with_extension(suffix);
    fs::write(&source, code).map_err(io)?;
    let triple = if target == "wasm" { WASI } else { HOST };
    let mut cargo_cache = None;
    let mut built = binary.clone();
    let mut compiler = if features.is_empty() {
        let mut rustc = Command::new("rustc");
        rustc
            .args(RUSTC_FLAGS)
            .arg(optimization)
            .args(["--target", triple]);
        rustc.arg(&source).arg("-o").arg(&binary);
        if target == "mir" {
            rustc.arg("--emit=mir");
        }
        rustc
    } else {
        let mut cargo = runtime_project(dir)?;
        cargo_cache = runtime_library::CargoCache::acquire(triple);
        let build = cargo_cache.as_ref().map_or_else(
            || dir.join("build"),
            runtime_library::CargoCache::target_dir,
        );
        cargo
            .args([
                "rustc",
                "--frozen",
                "--target",
                triple,
                "--features",
                &features.join(","),
                "--target-dir",
            ])
            .arg(&build)
            .arg("--");
        if target == "mir" {
            cargo.arg(format!("--emit=mir={}", binary.display()));
        } else {
            built = build
                .join(triple)
                .join("debug")
                .join("program")
                .with_extension(suffix);
            // Remove any prior output from the shared target dir so Cargo
            // never treats a previous program's binary as Fresh (dependencies
            // in `deps/` remain cached).
            if cargo_cache.is_some() {
                let _ = fs::remove_file(&built);
            }
        }
        cargo
    };
    if benchmark {
        compiler.args(["--cfg", "shiki_bench"]);
    }
    link_args(&mut compiler, dir, target);
    let result = compiler
        .output()
        .map_err(|e| err(format!("cannot start compiler for {target}: {e}")))?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        let hint = if features.is_empty() {
            ""
        } else {
            " (offline build, use 'shiki runtime fetch' to prepare dependencies)"
        };
        return Err(err(format!(
            "compilation failed for {target}{hint}: {detail}"
        )));
    }
    if let Some(cache) = cargo_cache {
        if target != "mir" {
            fs::copy(&built, &binary).map_err(io)?;
        }
        cache.prune();
        return Ok(binary);
    }
    Ok(built)
}

/// The source table an executable embeds so that its runtime errors read
/// `path:line:column` like those of `shiki run` (ADR 0128).
fn source_table(sources: &[(String, String)]) -> String {
    let lines: Vec<_> = sources
        .iter()
        .map(|(path, text)| {
            (
                path.clone(),
                crate::line_starts(text).collect(),
                text.as_str(),
            )
        })
        .collect();
    shiki_interpreter::source_table(&lines)
}

/// `shiki run` maps byte offsets itself, for `--format json` as well.
const RAW_SPANS: &str = "SHIKI_RUNTIME_SPANS";

/// Check a policy for `shiki run --target native` or `wasm`: the
/// interpreter's own validation, and only the fields of file access
/// (ADR 0183, native only), the random grant (ADR 0188) and the environment
/// variables (ADR 0209, native only).
pub fn native_policy(path: &str, target: &str) -> Result<(), String> {
    let fields: &[&str] = if target == "wasm" {
        &["random"]
    } else {
        &[
            "files",
            "read_root",
            "create_root",
            "modify_root",
            "file_limit",
            "random",
            "environment",
            "timeout_ms",
        ]
    };
    let what = if Path::new(path).is_file() {
        "invalid policy"
    } else {
        "cannot read policy"
    };
    shiki_interpreter::Policy::load(path).map_err(|e| format!("{what}: {e}"))?;
    let bytes = fs::read(path).map_err(|e| format!("{what}: {e}"))?;
    let policy: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| format!("{what}: {e}"))?;
    match policy.keys().find(|key| !fields.contains(&key.as_str())) {
        Some(key) if target == "wasm" => Err(format!(
            "invalid policy: WASM programs take only random, not {key}"
        )),
        Some(key) => Err(format!(
            "invalid policy: native programs take only files, read_root, create_root, modify_root, file_limit, random, environment and timeout_ms, not {key}"
        )),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn compile(
    checked: &Checked<'_>,
    sources: &[(String, String)],
    run: bool,
    target: &str,
    output: Option<&str>,
    input: &Path,
    json: bool,
    policy: Option<&str>,
    args: &[String],
) -> Fallible<u8> {
    let suffix = match target {
        "native" => std::env::consts::EXE_EXTENSION,
        "wasm" => "wasm",
        "mir" if !run => "mir",
        _ => {
            return Err(Diagnostic::new(
                "SHK-B001",
                Span::default(),
                format!("unsupported target '{target}' for this command"),
            ));
        }
    };
    let command = if run { "run" } else { "build" };
    let table = source_table(sources);
    let core = if target == "mir" {
        None
    } else {
        crate::pipeline::prepare(command, target, || {
            checked.lower_core_rust(&table, target == "wasm")
        })?
    };
    let mut features = if core.is_some() {
        Vec::new()
    } else {
        checked.runtime_features()
    };
    let lowered = if let Some(core) = core {
        core
    } else {
        crate::pipeline::enter_legacy(command, target);
        checked.lower_linked(&table, target == "wasm")?
    };
    let (code, optimize) = (lowered.code, lowered.optimize);
    let optimization = if optimize {
        "-Copt-level=2"
    } else {
        "-Copt-level=0"
    };
    if target == "wasm" {
        // WASI modules have no file host (ADR 0183).
        features.retain(|&f| f != "files");
    }
    let path = output.map_or_else(|| input.with_extension(suffix), Into::into);
    if !run
        && (path == input
            || path.extension().is_some_and(|ext| ext == "shiki")
            || path.is_symlink())
    {
        return Err(err("refusing to overwrite source or symlink"));
    }
    // Never bypass WASI validation or a fresh run. A program with Cargo
    // features whose last build linked its runtime library may skip the
    // build like any other (ADR 0230).
    let links = lowered.linked.is_some() && target != "mir";
    let cache = if !run && target == "native" && (features.is_empty() || links) {
        native_cache::Record::new(&code, if links { LINKED_LEVEL } else { optimization })
    } else {
        None
    };
    if let Some(record) = cache.as_ref().and_then(|c| c.hit(&path)) {
        if json {
            println!("{record}");
        } else {
            println!("{}", path.display());
        }
        return Ok(0);
    }
    let parent = if run {
        Path::new(".")
    } else {
        output_parent(&path)?
    };
    let dir = tempfile::tempdir().map_err(io)?;
    // A full-runtime program links the optimized runtime library of its
    // Cargo features when the build cache has or can build one (ADR 0220,
    // ADR 0230).
    let linked = lowered
        .linked
        .filter(|_| target != "mir")
        .and_then(|program| compile_linked(&program, &features, dir.path(), target, suffix));
    // Only a program that linked its library keeps a record: a later build
    // that can link the library does not reuse a single-crate build.
    let (binary, cache) = match linked {
        Some(binary) => (binary, cache),
        None => (
            compile_program(
                &code,
                &features,
                optimization,
                dir.path(),
                target,
                suffix,
                false,
            )?,
            cache.filter(|_| !links),
        ),
    };
    if run || target == "wasm" {
        let mut runner = if target == "wasm" {
            let mut node = Command::new("node");
            node.args(["--no-warnings", "--input-type=commonjs", "-e", RUNNER])
                .arg(&binary)
                .arg(if run { "run" } else { "validate" })
                .arg(ABI_VERSION.to_string());
            if let Some(policy) = policy {
                node.arg(std::path::absolute(policy).map_err(io)?);
            }
            node
        } else {
            let mut command = Command::new(&binary);
            command.env(RAW_SPANS, "bytes");
            if let Some(policy) = policy {
                let path = std::path::absolute(policy).map_err(io)?;
                command.arg("--policy").arg(path);
            }
            // The program's own arguments follow `--` (ADR 0209).
            command.arg("--").args(args);
            command
        };
        let status = run_program(&mut runner, target, target == "native")?;
        if status != 0 {
            return Ok(status);
        }
    }
    if !run {
        let tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| output_error(&path, e))?;
        fs::copy(&binary, tmp.path()).map_err(|e| output_error(&path, e))?;
        tmp.persist(&path)
            .map_err(|e| output_error(&path, e.error))?;
        // Hash our private binary, not the destination another build can replace.
        let record = if json || cache.is_some() {
            Some(metadata(&binary, target))
        } else {
            None
        };
        if let (Some(cache), Some(Ok(value))) = (cache, &record)
            && let Some(sha) = value["sha256"].as_str()
        {
            let _ = cache.save(sha);
        }
        if json {
            println!("{}", record.unwrap()?);
        } else {
            println!("{}", path.display());
        }
    }
    Ok(0)
}

#[test]
fn abi_three_includes_preceding_development_builds_only() {
    if ABI_VERSION != 3 {
        return;
    }
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    // Milestones batched into the same build do not create new ABI records.
    for minor in 0..current.minor {
        let published = matches!(minor, 0..=18 | 21 | 32 | 36 | 40);
        assert_eq!(
            supported_compiler(&format!("1.{minor}.0-dev")),
            published,
            "1.{minor}.0-dev"
        );
    }
    assert!(!supported_compiler(&format!(
        "1.{}.0-dev",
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
        let wasi = target == "wasm";
        let table = source_table(sources);
        let (mut code, features) = match crate::pipeline::prepare("bench", target, || {
            checked.lower_core_rust(&table, wasi)
        })? {
            Some(unit) => (unit.code, vec![]),
            None => (
                checked.lower_linked(&table, wasi)?.code,
                checked.runtime_features(),
            ),
        };
        // The generated runtime invokes this inside its stack trampoline.
        code.push_str(&format!(
            r#"
mod bench_sampler {{
{}
}}
fn bench_run(f:fn()) {{
    let (n,t) = bench_sampler::sample({warmup}, {fixed}, || {{
        std::hint::black_box(f)();
        Ok::<_,()>(())
    }}).unwrap();
    println!("\n[{{}},{{:?}}]",n,t);
}}
"#,
            include_str!("development/sample.rs")
        ));
        let binary = compile_program(
            &code,
            &features,
            "-Copt-level=2",
            root,
            target,
            if wasi {
                "wasm"
            } else {
                std::env::consts::EXE_EXTENSION
            },
            true,
        )?;
        if wasi {
            let mut node = Command::new("node");
            node.args(["--no-warnings", "--input-type=commonjs", "-e", RUNNER])
                .arg(binary)
                .arg("run")
                .arg(ABI_VERSION.to_string());
            node
        } else {
            Command::new(binary)
        }
    };
    let output = runner.output().map_err(io)?;
    if !output.status.success() {
        return Err(err(String::from_utf8_lossy(&output.stderr)));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.lines().last().unwrap_or(""))
        .map_err(|e| err(format!("invalid {target} sample: {e}")))
}
