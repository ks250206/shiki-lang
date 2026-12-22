//! Trusted Stage 2 host services (ADR 0334). All cache operations are
//! optional. Neither a failed write nor an incomplete entry affects a build.
use sha2::{Digest, Sha256};
use std::{env, ffi::OsString, fs, io::Write, path::PathBuf, sync::OnceLock};

use std::sync::atomic::{AtomicBool, Ordering};

static DISABLED: AtomicBool = AtomicBool::new(false);
static CAPTURE: AtomicBool = AtomicBool::new(false);

pub fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--target"
            | "--format"
            | "-o"
            | "--filter"
            | "--timeout-ms"
            | "--cc"
            | "--save-temps"
            | "--emit"
            | "--target-env"
            | "--staging-prefix"
            | "--iterations"
            | "--warmup"
            | "--baseline"
            | "--profile"
            | "--pipeline"
            | "--bindings"
            | "--registry"
            | "--policy"
            | "--seed"
            | "--coverage-lcov"
            | "--junit"
            | "--trust"
            | "--solver"
            | "--certificate"
            | "--suite"
            | "--compiler-host"
    )
}

pub fn disabled() -> bool {
    DISABLED.load(Ordering::Relaxed) || env::var("SHIKI_NO_CACHE").as_deref() == Ok("1")
}

// Called once at startup, before selecting an embedded or external driver.
// Never inspect program arguments beyond "--".
pub fn options(args: &mut Vec<String>) {
    if !matches!(
        args.first().map(String::as_str),
        Some("check" | "build" | "test" | "run" | "lsp" | "bench")
    ) {
        return;
    }
    let mut i = 1;
    while i < args.len() && args[i] != "--" {
        if args[i] == "--save-temps" {
            // ADR 0332 still materializes the user C runtime on captures.
            // Compiler bootstrap always compiles its own compiler_host.c.
            CAPTURE.store(true, Ordering::Relaxed);
        }
        if args[i] == "--policy" {
            DISABLED.store(true, Ordering::Relaxed);
        }
        if args[i] == "--no-cache" {
            DISABLED.store(true, Ordering::Relaxed);
            args.remove(i);
        } else {
            i += if takes_value(&args[i]) { 2 } else { 1 };
        }
    }
}

fn root() -> Option<PathBuf> {
    if disabled() {
        return None;
    }
    crate::runtime_cache::directory("stage2-v1")
}

fn field(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

/// A variable's value if it differs from leaving it unset.
fn setting(name: &str, value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| name != "SHIKI_PIPELINE" || !v.is_empty() && v != "auto")
}

fn identity() -> Option<&'static Sha256> {
    static ID: OnceLock<Option<Sha256>> = OnceLock::new();
    ID.get_or_init(|| {
        let mut h = Sha256::new();
        field(&mut h, b"stage2-v1/SHKC-1/rt-3/host-1");
        field(&mut h, env!("CARGO_PKG_VERSION").as_bytes());
        field(&mut h, env!("SHIKI_TARGET").as_bytes());
        // Include the producer even on a development build with an
        // unchanged workspace version, and the host-provided prelude.
        field(&mut h, &fs::read(env::current_exe().ok()?).ok()?);
        field(&mut h, crate::compiler_host::PRELUDE.as_bytes());
        field(&mut h, shiki_interpreter::ir::prelude::COMPLEX.as_bytes());
        field(&mut h, shiki_interpreter::ir::prelude::PARALLEL.as_bytes());
        // A standalone compiler can load a newer companion library. Source
        // maps include the host runtime line count, even with the same ABI.
        field(&mut h, crate::compiler_host::js_runtime().as_bytes());
        for variable in [
            "SHIKI_PIPELINE",
            "SHIKI_OPT_DISABLE",
            "SHIKI_NATIVE_INSTRUMENT",
            "SHIKI_NATIVE_OPT_ENABLE",
            "SHIKI_NATIVE_OPT_DISABLE",
            "SHIKI_CRANELIFT_OPT_LEVEL",
        ] {
            if let Some(value) = setting(variable, env::var_os(variable)) {
                field(&mut h, variable.as_bytes());
                field(&mut h, value.as_encoded_bytes());
            }
        }
        field(&mut h, b"inputs");
        Some(h)
    })
    .as_ref()
}

pub fn key(fields: &[&str]) -> Option<String> {
    if disabled() {
        return None;
    }
    let mut h = identity()?.clone();
    for f in fields {
        field(&mut h, f.as_bytes());
    }
    Some(format!("{:x}", h.finalize()))
}

// The Shiki parser identifies ordinary function bodies. Preserve every
// other byte, including contracts, initializers, layouts, imports, macros
// and impls. If a synthesized span isn't a source block, hash the full file.
fn interface(source: &str, spans: &[&str]) -> Option<String> {
    let mut parts = vec!["interface"];
    let [begin, limit, spans @ ..] = spans else {
        return None;
    };
    let mut cursor = begin.parse::<usize>().ok()?;
    let limit = limit.parse::<usize>().ok()?;
    let (bodies, remainder) = spans.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    for span in bodies {
        let start = span[0].parse::<usize>().ok()?;
        let end = span[1].parse::<usize>().ok()?;
        if start < cursor
            || !source
                .get(start..end)
                .is_some_and(|s| s.starts_with('{') && s.ends_with('}'))
        {
            return key(&["exact", source]);
        }
        parts.push(source.get(cursor..start)?);
        cursor = end;
    }
    parts.push(source.get(cursor..limit)?);
    key(&parts)
}

fn path(key: &str) -> Option<PathBuf> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(root()?.join(key))
}

fn checksum(key: &str, data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    field(&mut h, key.as_bytes());
    field(&mut h, data);
    h.finalize().into()
}

pub fn read(key: &str) -> Option<String> {
    let path = path(key)?;
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let (expected, data) = bytes.split_at_checked(32)?;
    if expected != checksum(key, data) {
        return None;
    }
    std::str::from_utf8(data).ok().map(str::to_owned)
}

pub fn save(key: &str, data: &str) -> Option<()> {
    let path = path(key)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
    file.write_all(&checksum(key, data.as_bytes())).ok()?;
    file.write_all(data.as_bytes()).ok()?;
    file.persist(path).ok()?;
    Some(())
}

pub(super) fn request(args: &[&str]) -> String {
    if disabled() || CAPTURE.load(Ordering::Relaxed) {
        return String::new();
    }
    match args {
        ["interface", source, spans @ ..] => interface(source, spans),
        ["key", fields @ ..] => key(fields),
        ["get", kind, digest] => {
            let data = read(digest);
            if env::var("SHIKI_CACHE_TRACE").as_deref() == Ok("1") {
                eprintln!(
                    "shiki cache {} {kind} {digest}",
                    if data.is_some() { "hit" } else { "miss" }
                );
            }
            data
        }
        ["put", key, data] => {
            let _ = save(key, data);
            None
        }
        ["enabled"] => root().and_then(|_| identity()).map(|_| "yes".to_owned()),
        _ => None,
    }
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_pipeline_has_one_cache_key() {
        let pipeline = |v: &str| setting("SHIKI_PIPELINE", Some(v.into()));
        assert_eq!(setting("SHIKI_PIPELINE", None), None);
        assert_eq!(pipeline(""), None);
        assert_eq!(pipeline("auto"), None);
        assert_eq!(pipeline("core"), Some("core".into()));
        // Other variables may give "auto" or an empty value a meaning.
        let other = |v: &str| setting("SHIKI_CRANELIFT_OPT_LEVEL", Some(v.into()));
        assert_eq!(other("auto"), Some("auto".into()));
        assert_eq!(other(""), Some("".into()));
    }
}
