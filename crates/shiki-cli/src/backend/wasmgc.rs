//! Keep Console streams separate from the structured trap report.
use super::{
    ABI_VERSION, Command, Diagnostic, Digest, Fallible, Path, Sha256, Span, err, fs, json,
    output_error, output_parent,
};
use std::io::Write;

pub fn build(entry: &Path, dest: &Path, bytes: &[u8], json_output: bool) -> Fallible<()> {
    if dest == entry
        || dest.extension().is_some_and(|e| e == "shiki")
        || dest.is_symlink()
        || dest.is_dir()
        || fs::canonicalize(dest)
            .ok()
            .zip(fs::canonicalize(entry).ok())
            .is_some_and(|(a, b)| a == b)
    {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "refusing to overwrite source or symlink",
        ));
    }
    let parent = output_parent(dest)?;
    let mut tmp = crate::output_file(parent, 0o666).map_err(|e| output_error(dest, e))?;
    tmp.write_all(bytes).map_err(|e| output_error(dest, e))?;
    tmp.persist(dest).map_err(|e| output_error(dest, e.error))?;
    if json_output {
        println!(
            "{}",
            json!({
                "schemaVersion": 1,
                "abiVersion": ABI_VERSION,
                "compilerVersion": env!("CARGO_PKG_VERSION"),
                "backend": "wasm-gc",
                "target": "wasm-gc",
                "features": [],
                "sha256": format!("{:x}", Sha256::digest(bytes)),
            })
        );
    } else {
        println!("{}", dest.display());
    }
    Ok(())
}

/// Strip relative ES `import ... from "./...";` / `from "../...";` statements
/// when bundling `wasmgc/host.mjs` and its siblings into a single-file ES module.
fn strip_relative_imports(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut skipping = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if !skipping && trimmed.starts_with("import ") {
            skipping = true;
        }
        if skipping {
            if trimmed.ends_with(".mjs\";") || trimmed.ends_with(".mjs';") {
                skipping = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Strip relative ES imports and leading `export ` keywords from an internal
/// sibling module being inlined into the single-file bundle.
fn inline_esm_helper(src: &str) -> String {
    let stripped = strip_relative_imports(src);
    let stripped = stripped.strip_prefix("export ").unwrap_or(&stripped);
    stripped.replace("\nexport ", "\n")
}

/// The `shiki:formats` host. The modules behind it go inside its function,
/// where a program without TOML and YAML never evaluates them.
fn formats_module() -> String {
    let modules = [
        include_str!("wasmgc/formatvalues.mjs"),
        include_str!("javascript/documents.mjs"),
        include_str!("javascript/yamlread.mjs"),
    ]
    .map(super::javascript::strip_esm_export)
    .concat();
    inline_esm_helper(include_str!("wasmgc/formats.mjs")).replace("  //@modules\n", &modules)
}

/// The portable, zero-Node-API ES module host glue for browsers, Cloudflare
/// Workers, Deno, Bun, and Node.js 24+ (ADR 0290).
///
/// `wasmgc/host.mjs` is directly importable as an ES module with standard
/// relative imports; `portable_host()` bundles it and its sibling modules into
/// one self-contained `.mjs` file by stripping relative imports and inlining
/// their bodies.
pub fn portable_host() -> String {
    let mut out = String::new();
    out.push_str(super::javascript::strip_esm_export(include_str!(
        "javascript/fmath.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!("wasmgc/json.mjs")));
    out.push('\n');
    out.push_str(super::javascript::strip_esm_export(include_str!(
        "javascript/regex.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!("wasmgc/regex.mjs")));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!("wasmgc/crypto.mjs")));
    out.push('\n');
    out.push_str(&formats_module());
    out.push('\n');
    out.push_str(&strip_relative_imports(include_str!("wasmgc/host.mjs")));
    out
}

pub fn run(bytes: &[u8]) -> Fallible<()> {
    let io = |e: std::io::Error| err(format!("wasm-gc host: {e}"));
    let dir = tempfile::tempdir().map_err(io)?;
    let path = dir.path().join("program.wasm");
    let report = dir.path().join("trap.json");
    let host_path = dir.path().join("host.mjs");
    let runner_path = dir.path().join("runner.mjs");
    fs::write(&path, bytes).map_err(io)?;
    fs::write(&host_path, portable_host()).map_err(io)?;
    fs::write(&runner_path, include_str!("wasmgc.js")).map_err(io)?;
    let js_string_mode = std::env::var("SHIKI_WASMGC_JS_STRING").unwrap_or_else(|_| "auto".into());
    let status = Command::new("node")
        .arg(&runner_path)
        .arg(&path)
        .arg(&report)
        .arg(&js_string_mode)
        .status()
        .map_err(io)?;
    if !status.success() {
        return Err(err(format!("wasm-gc Node host exited with {status}")));
    }
    if !report.try_exists().map_err(io)? {
        return Ok(());
    }
    type Site = (String, usize, usize, usize, String, String);
    let sites: Vec<Site> =
        serde_json::from_slice(&fs::read(report).map_err(io)?).map_err(|e| err(e.to_string()))?;
    let invalid = || err("invalid WasmGC trap report");
    let first = sites.first().ok_or_else(invalid)?;
    let code = [
        "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006", "SHK-R007",
        "SHK-R011", "SHK-R012",
    ]
    .into_iter()
    .find(|c| *c == first.4)
    .ok_or_else(invalid)?;
    let span = |s: &Site| Span {
        file: s.1,
        start: s.2,
        end: s.3,
    };
    let mut d = Diagnostic::new(code, span(first), &first.5);
    if code != "SHK-R011" {
        for site in &sites {
            let loc = span(site);
            if !loc.is_synthetic() {
                d.push_frame(&site.0, loc)
            }
        }
    }
    Err(d)
}
