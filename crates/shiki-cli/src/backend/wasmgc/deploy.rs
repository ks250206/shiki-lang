//! Package the emitted command without running guest code (ADR 0438).
use std::{collections::BTreeSet, fs, path::Path, process::ExitCode};

use serde_json::json;
use wasmparser::{ExternalKind, Parser, Payload, Validator};

pub fn command(args: &[String]) -> ExitCode {
    if let [input, flag, dest] = args
        && flag == "-o"
        && !input.starts_with('-')
        && !dest.starts_with('-')
        && !dest.is_empty()
    {
        return match bundle(Path::new(input), Path::new(dest)) {
            Ok(()) => {
                println!("{dest}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error[SHK-B002]: cannot bundle {input} into {dest}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    crate::usage_error("usage: shiki wasm-gc-bundle FILE.wasm -o NEW_DIRECTORY")
}

fn bundle(input: &Path, dest: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = fs::read(input)?;
    let metadata = manifest(&bytes)?;
    // Never merge a new guest with an old host or follow a destination link.
    if dest.symlink_metadata().is_ok() {
        return Err("output directory already exists".into());
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::tempdir_in(parent)?;
    fs::write(staging.path().join("main.wasm"), &bytes)?;
    fs::write(
        staging.path().join("host.mjs"),
        super::portable_host(&bytes)?,
    )?;
    fs::write(staging.path().join("fetch.mjs"), include_str!("fetch.mjs"))?;
    fs::write(
        staging.path().join("manifest.json"),
        serde_json::to_string_pretty(&metadata)? + "\n",
    )?;
    fs::rename(staging.path(), dest)?;
    Ok(())
}

// Mirror the permission gates of host.mjs. Math and the JS string bridge
// are implementation details, not host permissions.
fn manifest(bytes: &[u8]) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Validator::new().validate_all(bytes)?;
    let mut permissions = BTreeSet::new();
    let mut jspi = false;
    let mut main = false;
    for part in Parser::new(0).parse_all(bytes) {
        match part? {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import?;
                    match import.module {
                        "shiki:host" | "wasm:js-string" => continue,
                        "shiki:clock" | "shiki:entropy" => {
                            permissions.insert("async");
                            permissions.insert(&import.module[6..]);
                        }
                        "shiki:async" => {
                            permissions.insert("async");
                            jspi |= import.name == "wait_nested";
                        }
                        // The other gates in host.mjs are JSON, formats and
                        // the explicit COMPUTE_CAPABILITIES in compute.mjs.
                        module => match module.strip_prefix("shiki:") {
                            Some(
                                cap @ ("json" | "formats" | "unicode" | "calendar" | "compress"
                                | "crypto" | "digest" | "encoding" | "exact" | "random"
                                | "raster" | "regex" | "science"),
                            ) => {
                                permissions.insert(cap);
                            }
                            _ => return Err(format!("unsupported host import {module}").into()),
                        },
                    }
                }
            }
            Payload::CustomSection(section) if section.name() == "shiki.async" => {
                permissions.insert("async");
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export?;
                    main |= export.name == "main" && export.kind == ExternalKind::Func;
                }
            }
            _ => {}
        }
    }
    if !main {
        return Err("expected a WasmGC command exporting main".into());
    }
    Ok(json!({
        "schemaVersion": 1,
        "target": "wasm-gc",
        "module": "main.wasm",
        "host": "host.mjs",
        "requiredPermissions": permissions,
        "requiresJSPI": jspi,
    }))
}
