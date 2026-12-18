//! Inspect data, never call code from an unvalidated object.
use ::object::{Object, ObjectSection, ObjectSymbol};

pub fn validate(bytes: &[u8]) -> Result<(), String> {
    let file = ::object::File::parse(bytes).map_err(|e| format!("invalid native object: {e}"))?;
    let expected = shiki_rt::SHIKI_RT_ABI_VERSION;
    for name in ["shiki_program_abi_version", "shiki_program_frames"] {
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
                    .data_range(sym.address(), 4)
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
        if !shiki_rt::check_abi(found) {
            return Err(format!(
                "native ABI mismatch: expected {expected}, found {found} ({name})"
            ));
        }
    }
    Ok(())
}
