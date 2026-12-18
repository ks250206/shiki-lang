//! Trusted host compiler bridge (ADR 0292). Never linked into shiki-rt.
#![cfg(not(target_family = "wasm"))]

#[allow(dead_code)]
mod lines;
use lines::Lines;
#[path = "backend/object/table.rs"]
mod table;
#[path = "backend/object/validation.rs"]
mod validation;
use shiki_interpreter::{ir, native_codegen};
use std::{fs, path::Path};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    abi: u32,
    sources: Vec<(String, String)>,
    core: ir::Program<ir::core::Function>,
}

fn emit(input: Input, dir: &Path) -> Result<(), i64> {
    if !shiki_rt::check_abi(input.abi) {
        return Err(4);
    }
    if input.sources.len() != input.core.source_file_count {
        return Err(2);
    }
    let verified = ir::verify(&input.core).map_err(|_| 2)?;
    let bytes = native_codegen::verified_object(&verified, |frames, sites| {
        table::table(&input.sources, frames, sites)
    })
    .map_err(|_| 3)?;
    validation::validate(&bytes).map_err(|_| 4)?;
    for (name, data) in [
        ("program.o", bytes),
        (
            "runtime.c",
            shiki_rt::c_runtime_source().as_bytes().to_vec(),
        ),
    ] {
        use std::io::Write;
        fs::File::create_new(dir.join(name))
            .and_then(|mut f| f.write_all(&data))
            .map_err(|_| 5)?;
    }
    Ok(())
}

unsafe fn decode(ptr: *const i64, n: usize) -> Result<String, i64> {
    if ptr.is_null() || n > 65536 {
        return Err(1);
    }
    // SAFETY: caller supplies a live, aligned array for the duration of this call.
    unsafe { std::slice::from_raw_parts(ptr, n) }
        .iter()
        .map(|&x| u32::try_from(x).ok().and_then(char::from_u32).ok_or(1))
        .collect()
}

/// Verify Core and stage the host object and matching C runtime in a fresh directory.
///
/// # Safety
/// Both arrays must be readable, aligned and immutable for their stated lengths.
/// The trusted host must own the staging directory and clean it on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_emit_v1(
    json: *const i64,
    n: usize,
    path: *const i64,
    m: usize,
) -> i64 {
    std::panic::catch_unwind(|| -> Result<(), i64> {
        // SAFETY: the two input slices satisfy the exported contract.
        let (text, dir) = unsafe { (decode(json, n)?, decode(path, m)?) };
        let input = serde_json::from_str(&text).map_err(|_| 1)?;
        emit(input, Path::new(&dir))
    })
    .unwrap_or(Err(6))
    .err()
    .unwrap_or(0)
}
