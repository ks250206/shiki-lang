use super::*;
use std::io::Write;
use wasm_encoder::Encode;
use wasmparser::{Operator, Parser, Payload};

fn wasi(data: &[u8]) -> Fallible<Vec<u8>> {
    #[cfg(shiki_providers)]
    let template = include_bytes!(env!("SHIKI_PROVIDER_RUNNER")).as_slice();
    #[cfg(not(shiki_providers))]
    let template = &fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm32-wasip1/release/shiki.wasm"
    ))
    .map_err(io)?[..];
    if data.len() > (16 << 20) - 4 {
        return Err(err("WASI program bundle exceeds 16 MiB"));
    }
    let mut globals = Vec::new();
    let mut address = None;
    let mut module = wasm_encoder::Module::new();
    let mut inserted = false;
    let invalid = |e: wasmparser::BinaryReaderError| err(e.to_string());
    for part in Parser::new(0).parse_all(template) {
        let part = part.map_err(invalid)?;
        let Some((id, range)) = part.as_section() else {
            continue;
        };
        match part {
            Payload::GlobalSection(s) => {
                for g in s {
                    let op = g
                        .map_err(invalid)?
                        .init_expr
                        .get_operators_reader()
                        .read()
                        .map_err(invalid)?;
                    globals.push(if let Operator::I32Const { value } = op {
                        Some(value)
                    } else {
                        None
                    });
                }
            }
            Payload::ExportSection(s) => {
                for e in s {
                    let e = e.map_err(invalid)?;
                    if e.name == "SHIKI_BUNDLE" {
                        address = globals.get(e.index as usize).copied().flatten()
                    }
                }
            }
            Payload::DataCountSection { count, .. } => {
                module.section(&wasm_encoder::DataCountSection { count: count + 1 });
                continue;
            }
            Payload::DataSection(s) => {
                let addr = address.ok_or_else(|| err("missing WASI bundle region"))?;
                let mut payload = Vec::new();
                (s.count() + 1).encode(&mut payload);
                let mut reader = wasmparser::BinaryReader::new(&template[range], 0);
                reader.read_var_u32().map_err(invalid)?;
                payload.extend_from_slice(
                    reader
                        .read_bytes(reader.bytes_remaining())
                        .map_err(invalid)?,
                );
                payload.push(0);
                wasm_encoder::ConstExpr::i32_const(addr).encode(&mut payload);
                (data.len() + 4).encode(&mut payload);
                payload.extend_from_slice(&(data.len() as u32).to_le_bytes());
                payload.extend_from_slice(data);
                module.section(&wasm_encoder::RawSection { id, data: &payload });
                inserted = true;
                continue;
            }
            _ => {}
        }
        module.section(&wasm_encoder::RawSection {
            id,
            data: &template[range],
        });
    }
    if !inserted {
        return Err(err("invalid WASI runner"));
    }
    Ok(module.finish())
}

pub(crate) fn run_wasi(data: &[u8], json: bool) -> Fallible<u8> {
    let dir = tempfile::tempdir().map_err(io)?;
    let guest = dir.path().join("program.wasm");
    fs::write(&guest, wasi(data)?).map_err(io)?;
    let mut command = Command::new("wasmtime");
    command
        .args(["run", "-C", "cache=n"])
        .args(shiki_compiler::compiler_host::wasi_debug_args());
    if json {
        command.arg("--env=SHIKI_DIAGNOSTIC_FORMAT=json");
    }
    let status = command.arg(guest).status().map_err(io)?;
    Ok(status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1))
}

fn native(path: &Path, data: &[u8]) -> Fallible<()> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        let _ = fs::remove_file(path);
    }
    fs::copy(std::env::current_exe().map_err(io)?, path).map_err(io)?;
    let mut permissions = fs::metadata(path).map_err(io)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(windows)]
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "Windows read-only attribute"
    )]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions).map_err(io)?;
    #[cfg(target_os = "macos")]
    let sign = |args: &[&str]| -> Fallible<()> {
        let result = Command::new("codesign")
            .args(args)
            .arg(path)
            .output()
            .map_err(io)?;
        if !result.status.success() {
            return Err(err(String::from_utf8_lossy(&result.stderr)));
        }
        Ok(())
    };
    #[cfg(target_os = "macos")]
    sign(&["--remove-signature"])?;
    let mut file = fs::OpenOptions::new().append(true).open(path).map_err(io)?;
    #[cfg(target_os = "macos")]
    {
        let size = file.metadata().map_err(io)?.len() as usize + data.len() + 24;
        file.write_all(&[0; 16][..size.next_multiple_of(16) - size])
            .map_err(io)?;
    }
    file.write_all(data).map_err(io)?;
    file.write_all(&(data.len() as u64).to_le_bytes())
        .map_err(io)?;
    file.write_all(crate::bundle::MAGIC).map_err(io)?;
    drop(file);
    #[cfg(target_os = "macos")]
    sign(&["--force", "--sign", "-", "--no-strict"])?;
    Ok(())
}

pub(crate) fn publish(
    data: &[u8],
    target: &str,
    input: &Path,
    output: Option<&str>,
    json: bool,
) -> Fallible<u8> {
    let allowed = if target == "wasm" {
        crate::pipeline::use_wasm_build_runner()
    } else {
        crate::pipeline::use_runner()
    };
    if matches!(target, "wasm" | "native") && !allowed {
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            format!(
                "automatic interpreter bundling is disabled for --target {target} (ADR 0373); \
                 use --pipeline legacy explicitly or `shiki run`"
            ),
        ));
    }
    let dest = output.map_or_else(
        || {
            input.with_extension(if target == "wasm" {
                "wasm"
            } else {
                std::env::consts::EXE_EXTENSION
            })
        },
        PathBuf::from,
    );
    if dest == input || dest.extension().is_some_and(|e| e == "shiki") {
        return Err(err("refusing to overwrite source"));
    }
    let dir = tempfile::tempdir_in(output_parent(&dest)?).map_err(io)?;
    let path = dir.path().join("program");
    if target == "wasm" {
        fs::write(&path, wasi(data)?).map_err(io)?
    } else {
        native(&path, data)?
    }
    let bytes = fs::metadata(&path).map_err(io)?.len();
    fs::rename(path, &dest).map_err(|e| output_error(&dest, e))?;
    if target == "wasm" {
        crate::pipeline::published("bundled_runner", bytes as usize);
    }
    if json {
        crate::emit_build_json(metadata(&dest, target)?);
    } else {
        println!("{}", dest.display())
    }
    Ok(0)
}
