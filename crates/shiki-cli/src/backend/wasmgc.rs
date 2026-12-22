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
    out.push_str(&strip_relative_imports(include_str!("wasmgc/host.mjs")));
    out
}

/// A trap site or call frame of the `shiki.sites` section: the function, its
/// file, start and end, and for a site the code and message. A site without
/// a file has no position. A synthetic span would not say so: it can be the
/// address of generated code that belongs to some other source text.
type Site = (String, Option<usize>, usize, usize, String, String);

fn position(site: &Site) -> Option<Span> {
    let (_, file, start, end, ..) = *site;
    file.map(|file| Span { file, start, end })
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
    let sites: Vec<Site> =
        serde_json::from_slice(&fs::read(report).map_err(io)?).map_err(|e| err(e.to_string()))?;
    let invalid = || err("invalid WasmGC trap report");
    let first = sites.first().ok_or_else(invalid)?;
    let code = [
        "SHK-R001", "SHK-R002", "SHK-R003", "SHK-R004", "SHK-R005", "SHK-R006", "SHK-R007",
        "SHK-R008", "SHK-R011", "SHK-R012",
    ]
    .into_iter()
    .find(|c| *c == first.4)
    .ok_or_else(invalid)?;
    // A failure inside library code without a source belongs to the call that
    // entered it, as in the interpreter. The last address is no source text's.
    let span = sites.iter().find_map(position).unwrap_or(Span {
        file: 0,
        start: usize::MAX,
        end: usize::MAX,
    });
    let mut d = Diagnostic::new(code, span, &first.5);
    if code != "SHK-R011" {
        for site in &sites {
            if let Some(loc) = position(site)
                && !loc.is_synthetic()
            {
                d.push_frame(&site.0, loc)
            }
        }
    }
    Err(d)
}
