//! Stage 2 emits worker code. Only this trusted packager supplies shaders.
//! WebGPU is a property of the destination, independent of Cargo's gpu feature.
use super::{By, check_output, digit, js_runtime, live, publish, route, stage2_route, status};
use std::{io, path::Path, process::Command};

pub(super) fn artifact(args: &[&str]) -> io::Result<Vec<String>> {
    let [target, out, hex, code, json, _] = args else {
        return Err(io::Error::other("invalid WebGPU request"));
    };
    let run = out.is_empty();
    let gc = *target == "wasm-gc";
    if !matches!(*target, "js" | "wasm-gc") || gc == hex.is_empty() {
        return Err(io::Error::other("invalid WebGPU target or module"));
    }
    let dir = tempfile::tempdir()?;
    let output = if run {
        dir.path()
            .join(if gc { "program.wasm" } else { "program.mjs" })
    } else {
        Path::new(out).to_owned()
    };
    check_output(&output)?;
    let mut size = 0;
    let host = if gc {
        let bytes = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| match pair {
                [a, b] => Ok(((digit(*a)? << 4) | digit(*b)?) as u8),
                _ => Err(io::Error::other("odd wasm hex length")),
            })
            .collect::<io::Result<Vec<_>>>()?;
        if let Err(e) = wasmparser::Validator::new().validate_all(&bytes) {
            // No other compiler can take a WebGPU program over.
            route::note(
                "validator_rejected",
                By::Stage2,
                serde_json::json!({"code": "SHK-B001", "feature": e.to_string()}),
            );
            stage2_route(Some(target), "unsupported", Some("core_unsupported"));
            return Err(io::Error::other(e));
        }
        size = bytes.len();
        let host = output.with_added_extension("mjs");
        check_output(&host)?;
        publish(&output, &bytes)?;
        host
    } else {
        if !output.extension().is_some_and(|s| s == "js" || s == "mjs") {
            return Err(io::Error::other("expected .js or .mjs for WebGPU JS"));
        }
        output.clone()
    };
    let mut module = js_runtime();
    module.push_str(include_str!("backend/javascript/autodiff.mjs"));
    module.push_str(include_str!("backend/javascript/inference.mjs"));
    module.push_str("const webShaders = Object.freeze(");
    module.push_str(&serde_json::to_string(
        &shiki_interpreter::wgsl::catalogue(),
    )?);
    module.push_str(");\n");
    module.push_str(include_str!("backend/javascript/webgpu_science.mjs"));
    module.push_str(code);
    if gc {
        module.push_str(include_str!("backend/wasmgc/webgpu.mjs"));
    }
    module.push_str(include_str!("backend/javascript/webgpu.mjs"));
    module.push_str(if gc {
        "\nexport { run };\n"
    } else {
        "\nexport { main };\n"
    });
    publish(&host, module.as_bytes())?;
    if !gc {
        size = module.len();
    }
    if !run {
        route::output(By::Stage2, "direct", size as u64);
    }
    stage2_route(Some(target), "core", None);
    if !run {
        return Ok(status(true));
    }
    let mut command = Command::new("node");
    command.env_remove("SHIKI_STAGE2_HANDOFF").arg(host);
    if gc {
        command.arg(output);
    }
    if *json == "true" {
        command.env("SHIKI_DIAGNOSTIC_FORMAT", "json");
    }
    live(&mut command)
}
