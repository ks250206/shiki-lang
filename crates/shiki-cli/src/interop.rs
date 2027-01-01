//! Typed library outputs, separate from the ABI 4 command targets.
use serde_json::json;
use sha2::{Digest, Sha256};
use shiki_compiler::compiler_host::component::contract;
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::{Diagnostic, Dtype, Fallible, Function, Numeric, Program, Span, TUPLE, Width};
use std::{
    fmt::{Display, Write as _},
    fs,
    io::Write,
    path::Path,
    process::{Command, ExitCode},
};
mod adt;
use adt::*;
mod csharp;
mod direct;
mod native;

fn unsupported(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-B001", span, message)
}

fn error(e: impl Display) -> Diagnostic {
    Diagnostic::new("SHK-B002", Span::default(), e.to_string())
}

struct Export<'a> {
    function: &'a Function,
    name: &'a str,
    params: &'a [Ty],
    result: &'a Ty,
}

impl Export<'_> {
    fn signature(&self) -> String {
        self.params
            .iter()
            .enumerate()
            .map(|(i, t)| format!("a{i}: {}", rust_type(t)))
            .collect::<Vec<_>>()
            .join(", ")
    }
    fn call(&self) -> String {
        let args = self
            .params
            .iter()
            .enumerate()
            .map(|(i, t)| format!("crate::Bridge::<{}>::into_value(a{i})", marker(t)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "crate::Bridge::<{}>::from_value(dispatch({:?}, vec![{args}], 0))",
            marker(self.result),
            self.function.name.text
        )
    }
    fn invalid(&self, msg: impl Display) -> Diagnostic {
        unsupported(
            self.function.name.span,
            format!("export '{}': {msg}", self.name),
        )
    }
}

// A Rust representation can carry several Shiki types (e.g. f32 and both
// halves, or lists and sets). Keep that distinction in a zero-cost marker.
fn marker(t: &Ty) -> String {
    match t {
        Ty::Narrow(Dtype::F16 | Dtype::BF16) | Ty::Fixed(Width::I128 | Width::U128) => {
            format!("crate::As{t}")
        }
        Ty::Array(x) => format!("Vec<{}>", marker(x)),
        Ty::Set(x) => format!("crate::AsSet<{}>", marker(x)),
        Ty::Map(k, v) => format!("crate::AsMap<{}, {}>", marker(k), marker(v)),
        Ty::Result(k, v) => format!("Result<{}, {}>", marker(k), marker(v)),
        Ty::Option(x) => format!("Option<{}>", marker(x)),
        Ty::Named(n, ts) if n == TUPLE => tuple(ts, marker),
        _ => "()".into(),
    }
}

fn tuple(ts: &[Ty], render: fn(&Ty) -> String) -> String {
    format!("({})", ts.iter().map(render).collect::<Vec<_>>().join(", "))
}

fn rust_type(t: &Ty) -> String {
    match t {
        Ty::Unit => "()".into(),
        Ty::Int => "i64".into(),
        Ty::Fixed(Width::I128 | Width::U128) => format!("crate::Host{t}"),
        Ty::Fixed(w) => w.suffix().into(),
        Ty::Narrow(Dtype::F16 | Dtype::BF16) => "crate::HostHalf".into(),
        Ty::Named(n, ts) if n == TUPLE => tuple(ts, rust_type),
        Ty::Set(x) => format!("Vec<{}>", rust_type(x)),
        Ty::Map(k, v) => format!("Vec<({}, {})>", rust_type(k), rust_type(v)),
        Ty::F64 => "f64".into(),
        Ty::Narrow(Dtype::F32) => "f32".into(),
        Ty::Bool => "bool".into(),
        Ty::Char => "char".into(),
        Ty::String => "String".into(),
        Ty::Array(x) => format!("Vec<{}>", rust_type(x)),
        Ty::Option(x) => format!("Option<{}>", rust_type(x)),
        Ty::Result(x, y) => format!("Result<{}, {}>", rust_type(x), rust_type(y)),
        Ty::Named(name, _) => local(name),
        Ty::Numeric(Numeric::Tensor(..)) => "dlpack::Tensor".into(),
        _ => unreachable!("validated export"),
    }
}

fn exports<'a>(program: &'a Program, checked: &'a Checked<'_>) -> Fallible<Vec<Export<'a>>> {
    let mut exports = Vec::new();
    for f in &program.functions {
        // A public invariant/newtype or `impl` associated function uses `@` in
        // its lowered name and is not a top-level FFI export.
        let name = f.name.text.strip_prefix("@::").unwrap_or(&f.name.text);
        if !f.name.public
            || f.name.span.file != 0
            || f.name.span.is_synthetic()
            || f.test
            || f.ghost
            || name.contains('@')
            || program.structs.iter().any(|s| s.name.span == f.name.span)
        {
            continue;
        }
        let Some(Ty::Function(params, result, _)) = checked.type_at(f.name.span) else {
            return Err(unsupported(
                f.name.span,
                "missing checked function signature",
            ));
        };
        let export = Export {
            function: f,
            name,
            params,
            result,
        };
        if !f.generics.is_empty() || !f.effects.is_empty() || f.asynchronous {
            return Err(export.invalid("expected a synchronous, pure, non-generic function"));
        }
        if !name.starts_with(|c: char| c.is_ascii_lowercase())
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(
                export.invalid("expected an ASCII identifier beginning with a lowercase letter")
            );
        }
        exports.push(export);
    }
    if exports.is_empty() {
        return Err(unsupported(
            Span::default(),
            "expected at least one pub fn in the entry module",
        ));
    }
    Ok(exports)
}

fn library(checked: &Checked<'_>) -> Fallible<String> {
    let mut source = checked.lower_library()?;
    source.push_str(include_str!("interop/bridge.rs.in"));
    Ok(source)
}

// Use only compiler-owned sources, never a consumer's manifest or build scripts.
fn compile(source: &str) -> Fallible<Vec<u8>> {
    let dir = tempfile::tempdir().map_err(error)?;
    let path = dir.path();
    let ext = std::env::consts::DLL_EXTENSION;
    let artifact = path.join("library").with_extension(ext);
    fs::write(path.join("library.rs"), source).map_err(error)?;
    let mut rustc = Command::new("rustc");
    rustc
        .current_dir(path)
        .args([
            "library.rs",
            "--crate-type=cdylib",
            "--edition=2024",
            "-Cstrip=symbols",
            "--remap-path-prefix",
        ])
        .arg(format!("{}=/shiki", path.display()));
    rustc.arg("-Cpanic=unwind");
    let result = rustc.arg("-o").arg(&artifact).output().map_err(error)?;
    if !result.status.success() {
        return Err(error(format!(
            "library compilation failed: {}",
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    fs::read(artifact).map_err(error)
}

fn persist(path: &Path, bytes: &[u8]) -> Fallible<()> {
    if path.is_symlink() || path.extension().is_some_and(|s| s == "shiki") {
        return Err(error("refusing to overwrite source or symlink"));
    }
    let parent = crate::backend::output_parent(path)?;
    let fail = |e| crate::backend::output_error(path, e);
    // A shared library is executable like a linker's output.
    let shared = path
        .extension()
        .is_some_and(|e| matches!(e.to_str(), Some("so" | "dylib" | "dll")));
    let mode = if shared { 0o777 } else { 0o666 };
    let mut tmp = crate::output_file(parent, mode).map_err(fail)?;
    tmp.write_all(bytes).map_err(fail)?;
    tmp.persist(path).map_err(|e| fail(e.error))?;
    Ok(())
}

pub fn build(
    program: &Program,
    checked: &Checked<'_>,
    input: &Path,
    target: &str,
    bindings: Option<&str>,
    output: Option<&str>,
    json: bool,
) -> Fallible<()> {
    let ext = match (target, bindings) {
        ("native", Some("python")) => "py",
        ("native", Some("rust")) => "rs",
        ("native", Some("csharp")) => "cs",
        _ => {
            return Err(unsupported(
                Span::default(),
                format!("unsupported library target '{target}' with bindings {bindings:?}"),
            ));
        }
    };
    // The legacy library and bindings generator (ADR 0262), entered only once
    // the target and bindings are a pair it builds.
    crate::pipeline::enter_legacy("build", target);
    let path = output.map_or_else(|| input.with_extension(ext), Into::into);
    if path == input || path.is_symlink() || path.extension().is_some_and(|s| s == "shiki") {
        return Err(error("refusing to overwrite source or symlink"));
    }
    if path.file_name().is_none() || path.is_dir() {
        return Err(error("expected a file path for library output"));
    }
    let api = exports(program, checked)?;
    let (bytes, sidecar) = match bindings {
        Some("csharp") => csharp::build(checked, &api, &path)?,
        Some(language) => native::build(checked, &api, language == "python")?,
        None => unreachable!(),
    };
    // Content-addressed sidecars let an existing loader keep using its matching
    // binary until the replacement loader has been completely written.
    let mut companion = None;
    if let Some((name, binary)) = sidecar {
        let file = path.with_file_name(name);
        if file == path || file == input {
            return Err(error("output would overwrite library binary"));
        }
        persist(&file, &binary)?;
        companion = Some(file);
    }
    persist(&path, &bytes)?;
    if json {
        crate::emit_build_json(json!({
            "schemaVersion": 1,
            "backend": target,
            "bindings": bindings,
            "compilerVersion": env!("CARGO_PKG_VERSION"),
            "path": path,
            "library": companion,
            "exports": api.iter().map(|f| f.name).collect::<Vec<_>>(),
            "sha256": format!("{:x}", Sha256::digest(&bytes))
        }));
    } else {
        println!("{}", path.display());
    }
    Ok(())
}

type Artifact = (Vec<u8>, Option<(String, Vec<u8>)>);

fn binary_name(bytes: &[u8], extension: &str) -> String {
    format!("shiki-{:x}.{extension}", Sha256::digest(bytes))
}

/// Why a library was not built, by the files that the places are in.
pub enum Failure {
    /// The files of the program. Each declaration that does not match its WIT
    /// has its own diagnostic. The list is not empty.
    Checked(Vec<Diagnostic>),
    /// An emitter's error, in the modules of the snapshot that it read.
    Emitted(Diagnostic),
}

impl From<Diagnostic> for Failure {
    fn from(d: Diagnostic) -> Self {
        Self::Checked(vec![d])
    }
}

/// Preserve the loader's qualified names, including implicit modules, and the
/// original text before host-only source transformations.
fn snapshot(sources: &[(String, String)]) -> Fallible<(String, Option<usize>)> {
    // Stage 2 does not know the host operations of std.text. In the provider
    // form, only a library that normalizes reaches a provider (ADR 0385).
    let mut sources = sources.to_vec();
    let text = sources.iter().position(|(key, _)| key == "std.text");
    if let Some(index) = text {
        use shiki_compiler::compiler_host::provider_source;
        sources[index].1 = provider_source("std.text").unwrap().into();
        crate::mark_bundled(&mut sources[0].0, "std.text");
        for name in ["std.octets", "std.wire"] {
            if !sources.iter().any(|(key, _)| key == name) {
                sources.push((name.into(), provider_source(name).unwrap().into()));
                crate::mark_bundled(&mut sources[0].0, name);
            }
        }
    }
    let mut fields = Vec::new();
    for (key, source) in &sources {
        if source.contains('\0') {
            return Err(error("invalid library source"));
        }
        let (name, local) = key.split_once('\0').unwrap_or((key, ""));
        fields.extend([name, local, source]);
    }
    Ok((fields.join("\0"), text))
}

/// Read the contract before the program, whose imports can need it.
pub fn open_contract(
    wit: &str,
    world: Option<&str>,
    packages: &Path,
    policy: Option<&str>,
    json: bool,
) -> Result<contract::Contract, ExitCode> {
    contract::Contract::open(wit, world, packages, policy)
        .map_err(|problems| contract_failed(&problems, &[], json))
}

pub fn contract_failed(
    problems: &[contract::Problem],
    files: &[(&str, &str)],
    json: bool,
) -> ExitCode {
    let rendered = contract::report(problems, files, json);
    if json
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&rendered)
        && crate::json_capture::push_diagnostic(val)
    {
        // Captured into structured workspace JSON output.
    } else {
        eprint!("{rendered}");
    }
    crate::pipeline::unsupported("build", "component", &problems[0].diagnostic());
    ExitCode::FAILURE
}

/// `--target component --wit` in a source checkout (ADR 0364). Stage 2 makes
/// the same calls in `compiler/cli.shiki`. Nothing is cached here, because the
/// cache key does not cover the Shiki sources of an interpreted compiler.
/// An error has its place in `sources`.
pub fn contract(
    contract: &contract::Contract,
    sources: &[(String, String)],
    files: &[(&str, &str)],
    input: &Path,
    output: Option<&str>,
    json: bool,
) -> Fallible<ExitCode> {
    use crate::backend::{emit_snapshot, source_emitter};
    let path = output.map_or_else(|| input.with_extension("component.wasm"), Into::into);
    if path == input {
        return Err(error("refusing to overwrite source"));
    }
    let path = path.to_str().ok_or_else(|| error("invalid library path"))?;
    let failed = |problems: Vec<_>| Ok(contract_failed(&problems, files, json));
    let (snapshot, text) = snapshot(sources)?;
    let emit = |stage: &str, data: &str| {
        let command = source_emitter(stage)?.ok_or_else(|| error("Shiki emitter unavailable"))?;
        emit_snapshot(command, data).map_err(|mut d| {
            // The prelude follows the sources and has no text to show, and
            // `text` holds the other form of the rewritten module.
            if d.span.file >= sources.len() || text == Some(d.span.file) {
                d.span = Span::default();
            }
            crate::pipeline::unsupported("build", "component", &d);
            d
        })
    };
    let modules = contract.modules().collect::<Vec<_>>().join(" ");
    let outline = emit("emit-outline", &format!("{modules}\0{snapshot}"))?;
    let layout = match contract.link(&outline) {
        Ok(layout) => layout,
        Err(problems) => return failed(problems),
    };
    let hex = emit(
        "emit-component",
        &format!(
            "{layout}\0{}\0{snapshot}",
            shiki_interpreter::ir::prelude::wasm_source()
        ),
    )?;
    let report = match contract.publish(path, &hex, json) {
        Ok(report) => report,
        Err(problems) => return failed(problems),
    };
    crate::pipeline::enter_direct("build", "component");
    let bytes = std::fs::metadata(path).map_err(|e| error(e.to_string()))?;
    crate::pipeline::published("direct", bytes.len() as usize);
    if json
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&report)
        && crate::json_capture::push_artifact(val)
    {
        // Captured into structured workspace JSON output.
    } else {
        print!("{report}");
    }
    Ok(ExitCode::SUCCESS)
}

// A source checkout interprets the same two Shiki passes. No consumer
// manifest or compiler process is involved in the embedded Stage 2 path.
pub fn component(
    program: &Program,
    checked: &Checked<'_>,
    sources: &[(String, String)],
    input: &Path,
    target: &str,
    output: Option<&str>,
    json: bool,
) -> Result<(), Failure> {
    let ext = match target {
        "wit" => "wit",
        "browser" => "mjs",
        _ => "component.wasm",
    };
    let path = output.map_or_else(|| input.with_extension(ext), Into::into);
    if path == input {
        return Err(error("refusing to overwrite source").into());
    }
    let (snapshot, text) = snapshot(sources)?;
    let path = path.to_str().ok_or_else(|| error("invalid library path"))?;
    let report = emit_component(program, checked, &snapshot, target, path, json).map_err(
        |mut failure| {
            let problems = match &mut failure {
                Failure::Checked(problems) => problems.as_mut_slice(),
                Failure::Emitted(d) => std::slice::from_mut(d),
            };
            if let Some(d) = problems.iter().find(|d| d.code == "SHK-B001") {
                crate::pipeline::unsupported("build", target, d);
            }
            // The caller has the other form of this module.
            if let Failure::Emitted(d) = &mut failure
                && text == Some(d.span.file)
            {
                d.span = Span::default();
            }
            failure
        },
    )?;
    crate::pipeline::enter_direct("build", target);
    let bytes = std::fs::metadata(path).map_err(|e| error(e.to_string()))?;
    crate::pipeline::published("direct", bytes.len() as usize);
    if json
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&report)
        && crate::json_capture::push_artifact(val)
    {
        // Captured into structured workspace JSON output.
    } else {
        print!("{report}");
    }
    Ok(())
}

fn emit_component(
    program: &Program,
    checked: &Checked<'_>,
    snapshot: &str,
    target: &str,
    path: &str,
    json: bool,
) -> Result<String, Failure> {
    use crate::backend::{emit_snapshot, source_emitter};
    use shiki_compiler::compiler_host::component;
    use shiki_interpreter::ir::prelude::wasm_source;
    let emit = |stage: &str, data: &str| {
        let command = source_emitter(stage)?.ok_or_else(|| error("Shiki emitter unavailable"))?;
        // `emit_snapshot` keeps the code of an error and its place in `snapshot`.
        emit_snapshot(command, data).map_err(Failure::Emitted)
    };
    let description = emit("emit-wit", snapshot)?;
    let invalid = |e: std::io::Error| unsupported(Span::default(), e.to_string());
    // The WIT comes from the Shiki passes, and these types from the Rust
    // checker. An embedded Stage 2 has only the first of the two.
    let api = exports(program, checked)?;
    let declarations = api
        .iter()
        .map(|e| component::declared::Declaration {
            name: e.name,
            span: e.function.name.span,
            params: e
                .function
                .params
                .iter()
                .map(|p| p.0.text.as_str())
                .zip(e.params)
                .collect(),
            result: e.result,
        })
        .collect::<Vec<_>>();
    component::declared::check(checked, &declarations, &description).map_err(|problems| {
        let located =
            |p: component::declared::Problem| unsupported(p.span.unwrap_or_default(), p.message);
        Failure::Checked(problems.into_iter().map(located).collect())
    })?;
    let hex = if target == "wit" {
        String::new()
    } else {
        let layout = component::layout(&description).map_err(invalid)?;
        emit(
            "emit-component",
            &format!("{layout}\0{}\0{snapshot}", wasm_source()),
        )?
    };
    let report = component::publish_library(target, path, &description, &hex, json);
    Ok(report.map_err(if target == "wit" { invalid } else { error })?)
}
