//! Typed library outputs, separate from the ABI 3 command targets.
use serde_json::json;
use sha2::{Digest, Sha256};
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::{Diagnostic, Dtype, Fallible, Function, Numeric, Program, Span};
use std::{
    fmt::{Display, Write as _},
    fs,
    io::Write,
    path::Path,
    process::Command,
};
mod adt;
use adt::*;
mod csharp;
mod direct;
mod native;
mod wasm;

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
        let args = (0..self.params.len())
            .map(|i| format!("a{i}.into_value()"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "Bridge::from_value(dispatch({:?}, vec![{args}], 0))",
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

fn rust_type(t: &Ty) -> String {
    match t {
        Ty::Unit => "()".into(),
        Ty::Int => "i64".into(),
        Ty::F64 => "f64".into(),
        Ty::Narrow(Dtype::F32) => "f32".into(),
        Ty::Bool => "bool".into(),
        Ty::Char => "char".into(),
        Ty::String => "String".into(),
        Ty::Array(x) => format!("Vec<{}>", rust_type(x)),
        Ty::Option(x) => format!("Option<{}>", rust_type(x)),
        Ty::Result(x, y) => format!("Result<{}, {}>", rust_type(x), rust_type(y)),
        Ty::Named(name, _) => local(name).into(),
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
fn compile(source: &str, wasm: bool) -> Fallible<Vec<u8>> {
    let dir = tempfile::tempdir().map_err(error)?;
    let path = dir.path();
    let ext = if wasm {
        "wasm"
    } else {
        std::env::consts::DLL_EXTENSION
    };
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
    if wasm {
        rustc.args([
            "--target=wasm32-unknown-unknown",
            "-Cpanic=abort",
            "-Clink-arg=-zstack-size=16777216",
        ]);
    } else {
        rustc.arg("-Cpanic=unwind");
    }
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
        ("wit", None) => "wit",
        ("component", None) => "component.wasm",
        ("browser", None) => "mjs",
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
        None => wasm::build(checked, &api, target)?,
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
        println!(
            "{}",
            json!({"schemaVersion":1,"backend":target,"bindings":bindings,
            "compilerVersion":env!("CARGO_PKG_VERSION"),"path":path,"library":companion,
            "exports":api.iter().map(|f| f.name).collect::<Vec<_>>(),
            "sha256":format!("{:x}",Sha256::digest(&bytes))})
        );
    } else {
        println!("{}", path.display());
    }
    Ok(())
}

type Artifact = (Vec<u8>, Option<(String, Vec<u8>)>);

fn binary_name(bytes: &[u8], extension: &str) -> String {
    format!("shiki-{:x}.{extension}", Sha256::digest(bytes))
}
