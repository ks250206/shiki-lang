//! Trusted Stage 2 host services (ADR 0334). All cache operations are
//! optional. Neither a failed write nor an incomplete entry affects a build.
use sha2::{Digest, Sha256};
use shiki_interpreter::wit_schema::SourceFile;
use std::{env, ffi::OsString, fs, io::Write, path::PathBuf, sync::OnceLock};

use std::sync::atomic::{AtomicBool, Ordering};

pub mod report;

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
            | "--wit"
            | "--world"
            | "--seed"
            | "--coverage-lcov"
            | "--junit"
            | "--trust"
            | "--solver"
            | "--certificate"
            | "--suite"
            | "--compiler-host"
            | "-p"
            | "--package"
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
    let mut report = None;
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
        if matches!(args[0].as_str(), "check" | "test" | "run")
            && matches!(args[i].as_str(), "--cache-report" | "--cache-report=json")
        {
            report = Some(args.remove(i) == "--cache-report=json");
        } else if args[i] == "--no-cache" {
            DISABLED.store(true, Ordering::Relaxed);
            args.remove(i);
        } else {
            i += if takes_value(&args[i]) { 2 } else { 1 };
        }
    }
    if let Some(json) = report {
        report::start(args, json);
    }
}

pub const CACHE_DIR: &str = "stage2-v1";

fn root() -> Option<PathBuf> {
    if disabled() {
        return None;
    }
    crate::runtime_cache::directory(CACHE_DIR)
}

fn field(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

/// A variable's value if it differs from leaving it unset.
fn setting(name: &str, value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| name != "SHIKI_PIPELINE" || !v.is_empty() && v != "auto")
}

fn producer_identity(version: &str, executable: &std::path::Path) -> Option<Sha256> {
    let mut h = Sha256::new();
    field(&mut h, b"stage2-v1/SHKC-1/rt-4/slot-4/provider-1/host-2");
    field(&mut h, version.as_bytes());
    field(&mut h, env!("SHIKI_TARGET").as_bytes());
    // Stream the producer instead of allocating a second copy of the compiler.
    // Standalone native stages ship a replaceable compiler host beside them.
    let companion = executable.with_file_name(format!(
        "{}shiki_compiler{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    ));
    for path in [executable, &companion] {
        if path == companion && !path.try_exists().ok()? {
            field(&mut h, b"static");
            break;
        }
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let mut producer = fs::File::open(path).ok()?;
        h.update(metadata.len().to_le_bytes());
        if std::io::copy(&mut producer, &mut h).ok()? != metadata.len() {
            return None;
        }
    }
    Some(h)
}

fn identity() -> Option<&'static Sha256> {
    static ID: OnceLock<Option<Sha256>> = OnceLock::new();
    ID.get_or_init(|| {
        let mut h = producer_identity(env!("CARGO_PKG_VERSION"), &env::current_exe().ok()?)?;
        field(&mut h, crate::compiler_host::PRELUDE.as_bytes());
        field(&mut h, shiki_interpreter::ir::prelude::BASIC.as_bytes());
        field(&mut h, shiki_interpreter::ir::prelude::COMPLEX.as_bytes());
        field(&mut h, shiki_interpreter::ir::prelude::PARALLEL.as_bytes());
        // A standalone compiler can load a newer companion library. Source
        // maps include the host runtime line count, even with the same ABI.
        field(&mut h, crate::compiler_host::js_runtime().as_bytes());
        for variable in [
            "SHIKI_PIPELINE",
            "SHIKI_OPT_DISABLE",
            "SHIKI_WASMGC_JS_STRING",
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

/// The key of a build that reads a WIT contract (ADR 0364, section 1). The
/// schema hashed its files when it parsed them, so an edit between the two is
/// impossible. `source` is the key of the source graph. Target, build options
/// and embedded policy records follow in `options`. Builds with `--target
/// component --wit` use it. Code-first components have no artifact cache.
pub fn wit_key(
    source: &str,
    schema: &shiki_interpreter::wit_schema::Schema,
    options: &[&str],
) -> Option<String> {
    if disabled() {
        return None;
    }
    let mut h = identity()?.clone();
    wit_fields(&mut h, source, &schema.world, &schema.files, options);
    Some(format!("{:x}", h.finalize()))
}

/// Both lists start with a tag and their length. Without them, a file and its
/// digest could read as two options, and the other way round.
fn wit_fields(h: &mut Sha256, source: &str, world: &str, files: &[SourceFile], options: &[&str]) {
    let section = |h: &mut Sha256, tag: &str, count: usize| {
        field(h, tag.as_bytes());
        field(h, &(count as u64).to_le_bytes());
    };
    field(h, source.as_bytes());
    field(h, b"wit");
    field(h, &shiki_interpreter::wit_schema::VERSION.to_le_bytes());
    field(h, world.as_bytes());
    section(h, "files", files.len());
    for file in files {
        field(h, file.path.as_bytes());
        field(h, &file.sha256);
    }
    section(h, "options", options.len());
    for option in options {
        field(h, option.as_bytes());
    }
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
    load(key).ok()
}

fn load(key: &str) -> Result<String, &'static str> {
    let path = path(key).ok_or("cache_unavailable")?;
    let metadata = fs::symlink_metadata(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "unknown",
        _ => "read_failed",
    })?;
    if !metadata.is_file() {
        return Err("not_file");
    }
    let bytes = fs::read(path).map_err(|_| "read_failed")?;
    let (expected, data) = bytes.split_at_checked(32).ok_or("truncated")?;
    if expected != checksum(key, data) {
        return Err("checksum");
    }
    std::str::from_utf8(data)
        .map(str::to_owned)
        .map_err(|_| "invalid_utf8")
}

pub fn save(key: &str, data: &str) -> Option<()> {
    let path = path(key)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
    file.write_all(&checksum(key, data.as_bytes())).ok()?;
    file.write_all(data.as_bytes()).ok()?;
    file.persist(path).ok()?;
    Some(())
}

pub fn trace(kind: &str, digest: &str, hit: bool) {
    if env::var("SHIKI_CACHE_TRACE").as_deref() == Ok("1") {
        let result = if hit { "hit" } else { "miss" };
        eprintln!("shiki cache {result} {kind} {digest}");
    }
}

pub(super) fn request(args: &[&str]) -> String {
    if let ["report", fields @ ..] = args {
        report::event(fields);
        return String::new();
    }
    if disabled() || CAPTURE.load(Ordering::Relaxed) {
        return String::new();
    }
    match args {
        ["interface", source, spans @ ..] => report::measure_key(|| interface(source, spans)),
        ["key", fields @ ..] => report::measure_key(|| key(fields)),
        ["get", kind, digest] => report::read(kind, digest),
        ["put", key, data] => {
            if save(key, data).is_none() {
                report::write_failed(key);
            }
            None
        }
        ["enabled"] => {
            report::measure_key(|| root().and_then(|_| identity()).map(|_| "yes".to_owned()))
        }
        _ => None,
    }
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_interpreter::wit_schema::{Limits, Schema};
    use std::path::Path;

    #[test]
    fn version_executable_and_companion_change_identity() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        let companion = dir.path().join(format!(
            "{}shiki_compiler{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        ));
        let hash = |version| producer_identity(version, &exe).unwrap().finalize();
        fs::write(&exe, b"first").unwrap();
        let first = hash("1");
        assert_ne!(first, hash("2"));
        fs::write(&exe, b"other").unwrap();
        let second = hash("1");
        assert_ne!(first, second);
        fs::write(&companion, b"abc").unwrap();
        let third = hash("1");
        assert_ne!(second, third);
        fs::write(&companion, b"xyz").unwrap();
        assert_ne!(third, hash("1"));
    }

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

    fn package(dir: &Path) {
        for (path, text) in [
            (
                "app.wit",
                "package acme:app; world one { use acme:mid/m.{t}; export f: func(x: t); } world two { export f: func(); }",
            ),
            (
                "deps/mid.wit",
                "package acme:mid; interface m { use acme:leaf/l.{t}; }",
            ),
            (
                "deps/leaf/leaf.wit",
                "package acme:leaf; interface l { type t = s64; }",
            ),
            ("deps/leaf/unused.wit", "interface unused { type u = s64; }"),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    fn key_of(dir: &Path, world: &str) -> String {
        let schema = Schema::load(dir, Some(world), &Limits::CONTRACT).unwrap();
        wit_key("source", &schema, &["component"]).unwrap()
    }

    #[test]
    fn wit_files_and_options_are_separate_sections() {
        let file = |path: &str, sha256| SourceFile {
            path: path.into(),
            sha256,
        };
        let digest = |files: &[SourceFile], options: &[&str]| {
            let mut h = Sha256::new();
            wit_fields(&mut h, "source", "a:b/w", files, options);
            h.finalize()
        };
        let text = "x".repeat(32);
        let sha = *b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        let (a, b) = (file("a.wit", sha), file("b.wit", sha));
        let digests = [
            digest(&[a.clone(), b.clone()], &[]),
            digest(std::slice::from_ref(&a), &["b.wit", &text]),
            digest(&[], &["a.wit", &text, "b.wit", &text]),
            // The words that introduce a section are ordinary values too.
            digest(std::slice::from_ref(&a), &["options", "b.wit", &text]),
            digest(&[a, file("options", sha)], &["b.wit"]),
        ];
        for (i, x) in digests.iter().enumerate() {
            assert!(digests[..i].iter().all(|y| x != y), "{i}");
        }
    }

    // The cache directory comes from the environment, so the assertions run
    // in a child process with a private one.
    #[test]
    fn editing_a_transitive_wit_file_misses_the_cache() {
        const CHILD: &str = "SHIKI_TEST_WIT_CACHE";
        if env::var_os(CHILD).is_none() {
            let cache = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "incremental::tests::editing_a_transitive_wit_file_misses_the_cache",
                ])
                .env(CHILD, "1")
                .env("SHIKI_CACHE_DIR", cache.path().canonicalize().unwrap())
                .env_remove("SHIKI_NO_CACHE")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        package(dir.path());
        let first = key_of(dir.path(), "one");
        save(&first, "artifact").unwrap();
        assert_eq!(
            read(&key_of(dir.path(), "one")).as_deref(),
            Some("artifact")
        );

        // The world names acme:mid, and only acme:mid names acme:leaf.
        let leaf = dir.path().join("deps/leaf/leaf.wit");
        let text = fs::read_to_string(&leaf).unwrap();
        fs::write(&leaf, text.replace("s64", "s32")).unwrap();
        let edited = key_of(dir.path(), "one");
        assert_ne!(edited, first);
        assert_eq!(read(&edited), None);
        fs::write(&leaf, &text).unwrap();
        assert_eq!(
            read(&key_of(dir.path(), "one")).as_deref(),
            Some("artifact")
        );

        // Files count even if nothing selects their items.
        fs::write(
            dir.path().join("deps/leaf/unused.wit"),
            "interface unused {}",
        )
        .unwrap();
        assert_ne!(key_of(dir.path(), "one"), first);
        package(dir.path());
        fs::write(dir.path().join("deps/extra.wit"), "package acme:extra;").unwrap();
        assert_ne!(key_of(dir.path(), "one"), first);
        fs::remove_file(dir.path().join("deps/extra.wit")).unwrap();
        assert_eq!(key_of(dir.path(), "one"), first);
        // So does the name of a file.
        fs::rename(
            dir.path().join("deps/mid.wit"),
            dir.path().join("deps/renamed.wit"),
        )
        .unwrap();
        assert_ne!(key_of(dir.path(), "one"), first);
        fs::rename(
            dir.path().join("deps/renamed.wit"),
            dir.path().join("deps/mid.wit"),
        )
        .unwrap();

        assert_ne!(key_of(dir.path(), "two"), first);
        let schema = Schema::load(dir.path(), Some("one"), &Limits::CONTRACT).unwrap();
        assert_ne!(
            wit_key("source", &schema, &["component", "x"]).unwrap(),
            first
        );
        assert_ne!(wit_key("other", &schema, &["component"]).unwrap(), first);
        // A copy in another directory has the same key.
        let copy = tempfile::tempdir().unwrap();
        package(copy.path());
        assert_eq!(key_of(copy.path(), "one"), first);
    }
}
