//! Inspect data, never call code from an unvalidated object.
use ::object::{Object, ObjectSection, ObjectSymbol};

/// Optional runtime components imported by the verified object.
#[derive(Debug, Default)]
pub struct Imports {
    pub parallel: bool,
    pub user_host: bool,
    pub tasks: bool,
}

pub fn validate(bytes: &[u8]) -> Result<Imports, String> {
    let file = ::object::File::parse(bytes).map_err(|e| format!("invalid native object: {e}"))?;
    let expected = shiki_rt::SHIKI_RT_ABI_VERSION;
    for (name, offset, expected) in [
        ("shiki_program_abi_version", 0, expected),
        ("shiki_program_frames", 0, expected),
        (
            "shiki_program_frames",
            4,
            shiki_interpreter::native_codegen::SLOT_VERSION,
        ),
    ] {
        let word = file
            .symbols()
            .find(|sym| {
                sym.is_definition()
                    && sym.is_global()
                    && sym
                        .name()
                        .is_ok_and(|n| n.strip_prefix('_').unwrap_or(n) == name)
            })
            .and_then(|sym| {
                file.section_by_index(sym.section_index()?)
                    .ok()?
                    .data_range(sym.address().checked_add(offset)?, 4)
                    .ok()??
                    .try_into()
                    .ok()
            })
            .ok_or_else(|| {
                format!(
                    "native ABI mismatch: expected {expected}, found missing or truncated {name}"
                )
            })?;
        let found = if file.is_little_endian() {
            u32::from_le_bytes(word)
        } else {
            u32::from_be_bytes(word)
        };
        if found != expected {
            return Err(format!(
                "native ABI mismatch: expected {expected}, found {found} ({name})"
            ));
        }
    }
    let mut imports = Imports::default();
    for sym in file.symbols().filter(|sym| sym.is_undefined()) {
        match sym.name() {
            Ok("shiki_rt_parallel" | "_shiki_rt_parallel") => imports.parallel = true,
            Ok("shiki_rt_perform" | "_shiki_rt_perform") => imports.user_host = true,
            Ok("shiki_rt_task" | "_shiki_rt_task") => imports.tasks = true,
            _ => {}
        }
    }
    Ok(imports)
}
