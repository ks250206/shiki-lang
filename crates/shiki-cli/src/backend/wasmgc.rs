//! Keep Console streams separate from the structured trap report.
pub mod deploy;
use super::{
    ABI_VERSION, Command, Diagnostic, Digest, Fallible, Path, Sha256, Span, err, fs, json,
    output_error, output_parent,
};
use shiki_compiler::compiler_host::compute;
use shiki_compiler::compiler_host::sites::{Site, nearest, position};
use std::io::Write;

pub fn check_destination(entry: &Path, dest: &Path) -> Fallible<()> {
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
    Ok(())
}

pub fn build(entry: &Path, dest: &Path, bytes: &[u8], json_output: bool) -> Fallible<()> {
    check_destination(entry, dest)?;
    let parent = output_parent(dest)?;
    let mut tmp = crate::output_file(parent, 0o666).map_err(|e| output_error(dest, e))?;
    tmp.write_all(bytes).map_err(|e| output_error(dest, e))?;
    tmp.persist(dest).map_err(|e| output_error(dest, e.error))?;
    crate::pipeline::published("direct", bytes.len());
    if json_output {
        crate::emit_build_json(json!({
            "schemaVersion": 1,
            "abiVersion": ABI_VERSION,
            "compilerVersion": env!("CARGO_PKG_VERSION"),
            "backend": "wasm-gc",
            "target": "wasm-gc",
            "features": [],
            "sha256": format!("{:x}", Sha256::digest(bytes)),
        }));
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
    out.push_str(&inline_esm_helper(&compute::module()));
    out.push('\n');
    out.push_str(super::javascript::strip_esm_export(include_str!(
        "javascript/normalization.mjs"
    )));
    out.push_str(&formats_module());
    out.push('\n');
    out.push_str(&strip_relative_imports(include_str!("wasmgc/host.mjs")));
    out
}

/// Count the files of the trap sites as the caller does.
pub fn renumber_sites(bytes: &[u8], file: impl Fn(usize) -> Option<usize>) -> Fallible<Vec<u8>> {
    let mut module = wasm_encoder::Module::new();
    for part in wasmparser::Parser::new(0).parse_all(bytes) {
        let part = part.map_err(|e| err(e.to_string()))?;
        let Some((id, range)) = part.as_section() else {
            continue;
        };
        if let wasmparser::Payload::CustomSection(custom) = &part
            && custom.name() == "shiki.sites"
        {
            let mut sites: Vec<Site> =
                serde_json::from_slice(custom.data()).map_err(|e| err(e.to_string()))?;
            for site in &mut sites {
                site.1 = site.1.and_then(&file);
                if site.1.is_none() {
                    (site.2, site.3) = (0, 0);
                }
            }
            module.section(&wasm_encoder::CustomSection {
                name: "shiki.sites".into(),
                data: serde_json::to_vec(&sites)
                    .map_err(|e| err(e.to_string()))?
                    .into(),
            });
        } else {
            module.section(&wasm_encoder::RawSection {
                id,
                data: &bytes[range],
            });
        }
    }
    Ok(module.finish())
}

#[test]
fn trap_sites_follow_the_callers_files() {
    let code = [3, 1, 2, 3];
    let mut module = wasm_encoder::Module::new();
    module.section(&wasm_encoder::RawSection { id: 1, data: &[0] });
    module.section(&wasm_encoder::CustomSection {
        name: "shiki.sites".into(),
        data: br#"[["main",0,1,2,"",""],["f",4,3,9,"SHK-R008","no"],["std.g",2,5,6,"",""]]"#.into(),
    });
    module.section(&wasm_encoder::CustomSection {
        name: "other".into(),
        data: (&code).into(),
    });
    let out = renumber_sites(&module.finish(), |file| match file {
        0 => Some(0),
        4 => Some(1),
        _ => None,
    })
    .unwrap();
    let mut found = Vec::new();
    for part in wasmparser::Parser::new(0).parse_all(&out) {
        if let wasmparser::Payload::CustomSection(c) = part.unwrap() {
            found.push((c.name().to_owned(), c.data().to_vec()));
        }
    }
    assert_eq!(found.len(), 2);
    assert_eq!(found[1], ("other".to_owned(), code.to_vec()));
    let sites: Vec<Site> = serde_json::from_slice(&found[0].1).unwrap();
    let span = |file, start, end| Some(Span { file, start, end });
    assert_eq!(position(&sites[0]), span(0, 1, 2));
    assert_eq!(position(&sites[1]), span(1, 3, 9));
    assert_eq!(sites[1].4, "SHK-R008");
    assert_eq!(position(&sites[2]), None);
}

/// The seed can lower immediate awaits without emitting any host import.
pub fn mark_async(bytes: &mut Vec<u8>) {
    use wasm_encoder::Section;
    const NAME: &str = "shiki.async";
    // The direct Shiki emitter already includes the marker (ADR 0432).
    if !wasmparser::Parser::new(0)
        .parse_all(bytes)
        .any(|part| matches!(part, Ok(wasmparser::Payload::CustomSection(s)) if s.name() == NAME))
    {
        wasm_encoder::CustomSection {
            name: NAME.into(),
            data: (&[][..]).into(),
        }
        .append_to(bytes);
    }
}

pub fn run(bytes: &[u8], policy: Option<&str>) -> Fallible<()> {
    let grants = shiki_compiler::compiler_host::wasmgc_grants(policy.unwrap_or_default())
        .map_err(|message| Diagnostic::new("SHK-I005", Span::default(), message))?;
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
        .arg(if grants.clock { "allow" } else { "deny" })
        .arg(if grants.random { "allow" } else { "deny" })
        .status()
        .map_err(io)?;
    if !status.success() {
        return Err(err(format!("wasm-gc Node host exited with {status}")));
    }
    if !report.try_exists().map_err(io)? {
        return Ok(());
    }
    let sites: Vec<Site> =
        serde_json::from_slice(&fs::read(report).map_err(io)?).map_err(|e| err(e.to_string()))?;
    Err(trap(&sites)?)
}

/// The failure that a trap report describes, innermost site first.
fn trap(sites: &[Site]) -> Fallible<Diagnostic> {
    let invalid = || err("invalid WasmGC trap report");
    let first = sites.first().ok_or_else(invalid)?;
    let code = [
        "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006", "SHK-R007",
        "SHK-R008", "SHK-R011", "SHK-R012",
    ]
    .into_iter()
    .find(|c| *c == first.4)
    .ok_or_else(invalid)?;
    let span = nearest(sites, |_| true).unwrap_or(crate::NO_POSITION);
    let mut d = Diagnostic::new(code, span, &first.5);
    if code != "SHK-R011" {
        for site in sites {
            if let Some(loc) = position(site)
                && !loc.is_synthetic()
            {
                d.push_frame(&site.0, loc)
            }
        }
    }
    Ok(d)
}

#[test]
fn a_trap_without_any_position_has_no_offsets() {
    let site = |name: &str, file: Option<usize>, code: &str| -> Site {
        let at = file.map_or(0, |_| 3);
        (name.into(), file, at, at + 4, code.into(), "no".into())
    };
    let source = "fn main() { f() }\n";
    let json = |sites: &[Site]| crate::located_json("main.shiki", source, &trap(sites).unwrap());
    // Every site is library code: the file, but no offset, line or column.
    let library = [site("std.g", None, "SHK-R008"), site("std.f", None, "")];
    let d = trap(&library).unwrap();
    assert!(d.span.is_synthetic() && d.backtrace.is_none());
    assert_eq!(
        json(&library),
        json!({
            "schemaVersion": 1, "code": "SHK-R008", "severity": "error", "message": "no",
            "span": {"file": "main.shiki", "startByte": 0, "endByte": 0},
            "suggestedFixes": []
        })
    );
    // With a caller that has a position, the failure belongs to it.
    let called = [&library[..], &[site("main", Some(0), "")]].concat();
    let value = json(&called);
    assert_eq!(value["code"], "SHK-R008");
    assert_eq!(value["span"]["startByte"], 3);
    assert_eq!(value["column"], 4);
}
