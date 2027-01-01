//! Trusted Stage 2 host services (ADR 0334). All cache operations are
//! optional. Neither a failed write nor an incomplete entry affects a build.
use sha2::{Digest, Sha256};
use shiki_interpreter::wit_schema::SourceFile;
use std::{
    env,
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime},
};

use std::sync::atomic::{AtomicBool, Ordering};

pub mod limit;
pub mod report;

static DISABLED: AtomicBool = AtomicBool::new(false);
static CAPTURE: AtomicBool = AtomicBool::new(false);
static READ_ONLY: AtomicBool = AtomicBool::new(false);

include!("takes_value.rs");

pub fn disabled() -> bool {
    DISABLED.load(Ordering::Relaxed)
        || env::var("SHIKI_NO_CACHE").as_deref() == Ok("1")
        // A cached artifact skips the passes that the report describes.
        || shiki_interpreter::ir::opt::refusal::is_requested()
}

/// The language server looks at projects without changing anything on disk, so
/// it reads the build caches but neither creates nor writes them. Keys keep
/// working: the server compares them in memory.
pub fn read_only() -> bool {
    READ_ONLY.load(Ordering::Relaxed)
}

/// Whether a compiler in a child process must run without a cache. It cannot
/// see the flags of this process, and `SHIKI_NO_CACHE` works in every version.
pub fn disabled_for_children() -> bool {
    disabled() || read_only()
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
    if args[0] == "lsp" {
        READ_ONLY.store(true, Ordering::Relaxed);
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

/// Metadata that changes whenever a file is written or replaced, and the time
/// of its last change. Unix takes that time from the inode's ctime: unlike the
/// mtime, no tool can set it back after it edits a file.
#[cfg(unix)]
fn stamp(info: &fs::Metadata) -> Option<(String, SystemTime)> {
    use std::os::unix::fs::MetadataExt;
    let changed = Duration::new(
        info.ctime().try_into().ok()?,
        info.ctime_nsec().try_into().ok()?,
    );
    let stamp = format!(
        "{} {} {} {}.{} {}.{}",
        info.len(),
        info.dev(),
        info.ino(),
        info.mtime(),
        info.mtime_nsec(),
        info.ctime(),
        info.ctime_nsec()
    );
    Some((stamp, SystemTime::UNIX_EPOCH.checked_add(changed)?))
}

#[cfg(windows)]
fn stamp(info: &fs::Metadata) -> Option<(String, SystemTime)> {
    use std::os::windows::fs::MetadataExt;
    let stamp = format!(
        "{} {} {}",
        info.len(),
        info.creation_time(),
        info.last_write_time()
    );
    Some((stamp, info.modified().ok()?))
}

#[cfg(not(any(unix, windows)))]
fn stamp(_: &fs::Metadata) -> Option<(String, SystemTime)> {
    None
}

/// A second write within the clock tick of the last one leaves the stamp as
/// it is. Remember only files older than the coarsest tick (2 s on FAT).
fn settled(changed: SystemTime) -> bool {
    changed
        .elapsed()
        .is_ok_and(|age| age > Duration::from_secs(2))
}

/// The SHA-256 of a compiler binary, in hex. These have hundreds of MB, so
/// `cache` remembers the digest of each path for as long as its stamp stays
/// the same (#1102, #1103). The entry has the format and the checks of the others.
fn digest(path: &Path, cache: Option<&Path>) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let info = fs::metadata(&path).ok()?;
    if !info.is_file() {
        return None;
    }
    let mut h = Sha256::new();
    field(&mut h, b"producer-digest-1");
    field(&mut h, path.as_os_str().as_encoded_bytes());
    let key = format!("{:x}", h.finalize());
    let slot = cache.map(|dir| dir.join(&key)).zip(stamp(&info));
    if let Some((entry, (stamp, _))) = &slot
        && let Ok(data) = load_from(entry, &key)
        && let Some((known, digest)) = data.split_once('\n')
        && known == stamp
        && is_digest(digest)
    {
        return Some(digest.to_owned());
    }
    // Decide before reading: a write during a long read must not look settled.
    let slot = slot.filter(|(_, (_, changed))| settled(*changed));
    // Stream the producer instead of allocating a second copy of the compiler.
    let mut file = fs::File::open(&path).ok()?;
    let mut h = Sha256::new();
    if std::io::copy(&mut file, &mut h).ok()? != info.len() {
        return None;
    }
    let digest = format!("{:x}", h.finalize());
    // Ask the open file, in case the path was replaced in the meantime.
    if let Some((entry, before)) = slot
        && file.metadata().ok().and_then(|info| stamp(&info)).as_ref() == Some(&before)
    {
        let _ = save_to(&entry, &key, &format!("{}\n{digest}", before.0));
    }
    Some(digest)
}

fn producer_identity(version: &str, executable: &Path, cache: Option<&Path>) -> Option<Sha256> {
    let mut h = Sha256::new();
    field(&mut h, b"stage2-v1/SHKC-2/rt-4/slot-4/provider-1/host-3");
    field(&mut h, version.as_bytes());
    field(&mut h, env!("SHIKI_TARGET").as_bytes());
    // Standalone native stages ship a replaceable compiler host beside them.
    let companion = executable.with_file_name(format!(
        "{}shiki_compiler{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    ));
    field(&mut h, digest(executable, cache)?.as_bytes());
    if companion.try_exists().ok()? {
        field(&mut h, digest(&companion, cache)?.as_bytes());
    } else {
        field(&mut h, b"static");
    }
    Some(h)
}

fn identity() -> Option<&'static Sha256> {
    static ID: OnceLock<Option<Sha256>> = OnceLock::new();
    ID.get_or_init(|| {
        let mut h = producer_identity(
            env!("CARGO_PKG_VERSION"),
            &env::current_exe().ok()?,
            root().as_deref(),
        )?;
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

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn path(key: &str) -> Option<PathBuf> {
    if !is_digest(key) {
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
    load_from(&path(key).ok_or("cache_unavailable")?, key)
}

fn load_from(path: &Path, key: &str) -> Result<String, &'static str> {
    let metadata = fs::symlink_metadata(path).map_err(|error| match error.kind() {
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
    let data = std::str::from_utf8(data).map_err(|_| "invalid_utf8")?;
    // The entries unused for the longest time are removed first (#1136).
    if !read_only() {
        limit::touch(path);
    }
    Ok(data.to_owned())
}

pub fn save(key: &str, data: &str) -> Option<()> {
    let bytes = data.len() as u64 + 32;
    // It would displace everything else and still not fit.
    if limit::configured().0.is_some_and(|limit| bytes > limit) {
        return None;
    }
    let path = path(key)?;
    save_to(&path, key, data)?;
    limit::stored(&path, bytes);
    Some(())
}

fn save_to(path: &Path, key: &str, data: &str) -> Option<()> {
    if read_only() {
        return None;
    }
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
        ["interface", source, spans @ ..] => report::measure("key", || interface(source, spans)),
        ["key", fields @ ..] => report::measure("key", || key(fields)),
        ["get", kind, digest] => report::read(kind, digest),
        ["put", key, data] => {
            if report::measure("store", || save(key, data)).is_none() {
                report::write_failed(key);
            }
            None
        }
        ["enabled"] => report::measure("key", || {
            root().and_then(|_| identity()).map(|_| "yes".to_owned())
        }),
        _ => None,
    }
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_interpreter::wit_schema::{Limits, Schema};

    #[test]
    fn version_executable_and_companion_change_identity() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        let companion = dir.path().join(format!(
            "{}shiki_compiler{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        ));
        let cache = tempfile::tempdir().unwrap();
        let hash = |version| {
            let identity = |cache| producer_identity(version, &exe, cache).unwrap().finalize();
            let cached = identity(Some(cache.path()));
            assert_eq!(cached, identity(None));
            cached
        };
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

    fn sha256(data: &[u8]) -> Option<String> {
        Some(format!("{:x}", Sha256::digest(data)))
    }

    fn entries(cache: &Path) -> Vec<PathBuf> {
        let entries = fs::read_dir(cache).unwrap();
        entries.map(|e| e.unwrap().path()).collect()
    }

    /// Wait until the last change of a file is old enough to be remembered.
    fn settle() {
        std::thread::sleep(Duration::from_millis(2100));
    }

    /// Replace the digest in the only entry, keeping its checksum valid. A
    /// later lookup returns it only if it did not read the binary.
    fn plant(cache: &Path) -> String {
        let [entry] = &entries(cache)[..] else {
            panic!("expected one entry");
        };
        let key = entry.file_name().unwrap().to_str().unwrap();
        let data = load_from(entry, key).unwrap();
        let planted = "0".repeat(64);
        let stamp = data.split_once('\n').unwrap().0;
        save_to(entry, key, &format!("{stamp}\n{planted}")).unwrap();
        planted
    }

    #[test]
    fn digests_are_remembered_until_the_binary_changes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        let get = || digest(&exe, Some(cache.path()));
        fs::write(&exe, b"first").unwrap();
        // The next write could still fall into the same clock tick.
        assert_eq!(get(), sha256(b"first"));
        assert_eq!(entries(cache.path()), [] as [PathBuf; 0]);

        // Rewrites of the same length with the same mtime, as `cp -p`, `tar`
        // and reproducible builds make them, and a file moved over the path.
        let time = fs::metadata(&exe).unwrap().modified().unwrap();
        let edits: [(&[u8], bool); 3] = [(b"other", false), (b"moved", true), (b"longer", false)];
        for (data, replace) in edits {
            settle();
            let before = get();
            let planted = plant(cache.path());
            assert_eq!(get().as_ref(), Some(&planted));
            let target = if replace {
                dir.path().join("next")
            } else {
                exe.clone()
            };
            fs::write(&target, data).unwrap();
            // Windows has no ctime: there the mtime has to differ.
            if cfg!(unix) {
                let file = fs::File::options().write(true).open(&target).unwrap();
                file.set_modified(time).unwrap();
            }
            if replace {
                fs::rename(&target, &exe).unwrap();
            }
            assert_eq!(get(), sha256(data));
            assert_ne!(get(), before);
        }
        settle();
        assert_eq!(get(), sha256(b"longer"));
        // One entry per path, whatever happened to the file.
        assert_eq!(entries(cache.path()).len(), 1);

        // The same contents elsewhere have the same digest, not the same entry.
        let copy = dir.path().join("copy");
        fs::copy(&exe, &copy).unwrap();
        plant(cache.path());
        assert_eq!(digest(&copy, Some(cache.path())), sha256(b"longer"));
        fs::remove_file(&exe).unwrap();
        assert_eq!(get(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_retargeted_link_has_the_digest_of_its_new_target() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let link = dir.path().join("shiki");
        for name in ["one", "two"] {
            fs::write(dir.path().join(name), name).unwrap();
        }
        settle();
        for name in ["one", "two", "one"] {
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(name, &link).unwrap();
            let found = digest(&link, Some(cache.path()));
            assert_eq!(found, sha256(name.as_bytes()));
        }
        assert_eq!(entries(cache.path()).len(), 2);
    }

    #[test]
    fn bad_digest_entries_are_recomputed_and_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        fs::write(&exe, b"binary").unwrap();
        settle();
        let get = || digest(&exe, Some(cache.path()));
        let expected = sha256(b"binary");
        assert_eq!(get(), expected);
        let [entry] = &entries(cache.path())[..] else {
            panic!("expected one entry");
        };
        let key = entry.file_name().unwrap().to_str().unwrap();
        let good = fs::read(entry).unwrap();
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        for bad in [&b""[..], b"torn", &good[..good.len() - 1], &flipped] {
            fs::write(entry, bad).unwrap();
            assert_eq!(get(), expected);
            assert_eq!(fs::read(entry).unwrap(), good);
        }
        // A valid checksum over something that is not a digest.
        let stamp = stamp(&fs::metadata(&exe).unwrap()).unwrap().0;
        for bad in [stamp.clone(), format!("{stamp}\nshort"), String::new()] {
            save_to(entry, key, &bad).unwrap();
            assert_eq!(get(), expected);
            assert_eq!(fs::read(entry).unwrap(), good);
        }
        // Neither a directory in place of the entry nor a missing cache
        // directory matters.
        fs::remove_file(entry).unwrap();
        fs::create_dir(entry).unwrap();
        assert_eq!(get(), expected);
        assert_eq!(digest(&exe, Some(&dir.path().join("missing"))), expected);
    }

    #[test]
    fn concurrent_lookups_and_replacements_never_mix_digests() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        let versions: Vec<_> = (0..4).map(|n| vec![n; 100_000]).collect();
        for (n, data) in versions.iter().enumerate() {
            fs::write(dir.path().join(format!("v{n}")), data).unwrap();
        }
        fs::copy(dir.path().join("v0"), &exe).unwrap();
        settle();
        let known: Vec<_> = versions.iter().map(|v| sha256(v)).collect();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        // Windows may refuse to open a path being replaced.
                        let found = digest(&exe, Some(cache.path()));
                        assert!(known.contains(&found) || cfg!(windows) && found.is_none());
                    }
                });
            }
            for n in 1..4 {
                std::thread::sleep(Duration::from_millis(3));
                let _ = fs::rename(dir.path().join(format!("v{n}")), &exe);
            }
        });
        let last = sha256(&fs::read(&exe).unwrap());
        assert_eq!(digest(&exe, Some(cache.path())), last);
        settle();
        assert_eq!(digest(&exe, Some(cache.path())), last);
        plant(cache.path());
        assert_ne!(digest(&exe, Some(cache.path())), last);
    }

    #[cfg(unix)]
    #[test]
    fn a_revision_needs_settled_and_unchanged_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        let name = || {
            let (stamp, changed) = stamp(&fs::metadata(&exe).unwrap()).unwrap();
            settled(changed).then_some(stamp)
        };
        fs::write(&exe, b"first").unwrap();
        assert_eq!(name(), None);
        settle();
        let first = name().unwrap();
        assert_eq!(name().unwrap(), first);
        // Restoring the modification time does not hide a write.
        let time = fs::metadata(&exe).unwrap().modified().unwrap();
        fs::write(&exe, b"other").unwrap();
        let file = fs::File::options().write(true).open(&exe).unwrap();
        file.set_modified(time).unwrap();
        assert_eq!(name(), None);
        settle();
        assert_ne!(name().unwrap(), first);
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

    // The mode is global and the cache directory comes from the environment, so
    // the assertions run in a child process.
    #[test]
    fn the_language_server_reads_the_cache_but_never_writes_it() {
        const CHILD: &str = "SHIKI_TEST_READ_ONLY_CACHE";
        let Some(base) = env::var_os(CHILD).map(PathBuf::from) else {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().canonicalize().unwrap().join("cache");
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "incremental::tests::the_language_server_reads_the_cache_but_never_writes_it",
                ])
                .env(CHILD, &base)
                .env("SHIKI_CACHE_DIR", &base)
                .env_remove("SHIKI_NO_CACHE")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("compiler");
        fs::write(&exe, b"compiler").unwrap();
        settle();
        options(&mut vec!["lsp".into(), "--stdio".into()]);
        assert!(read_only() && disabled_for_children() && !disabled());

        // Without a cache, the server gets its keys but creates no directory.
        let name = key(&["editor"]).unwrap();
        assert_eq!(root(), None);
        assert_eq!(save(&name, "data"), None);
        assert_eq!(request(&["put", &name, "data"]), "");
        assert!(!base.exists());

        // Other commands create it. The server still adds nothing to it, not
        // even the digest of a settled binary, which they would remember.
        READ_ONLY.store(false, Ordering::Relaxed);
        let cache = root().unwrap();
        READ_ONLY.store(true, Ordering::Relaxed);
        assert_eq!(root().as_ref(), Some(&cache));
        assert_eq!(digest(&exe, Some(&cache)), sha256(b"compiler"));
        assert_eq!(save(&name, "data"), None);
        assert_eq!(entries(&cache), [] as [PathBuf; 0]);

        // It uses the entries that they saved.
        READ_ONLY.store(false, Ordering::Relaxed);
        assert_eq!(digest(&exe, Some(&cache)), sha256(b"compiler"));
        let planted = plant(&cache);
        save(&name, "data").unwrap();
        READ_ONLY.store(true, Ordering::Relaxed);
        assert_eq!(digest(&exe, Some(&cache)), Some(planted));
        assert_eq!(read(&name).as_deref(), Some("data"));
        assert_eq!(entries(&cache).len(), 2);
        assert_eq!(entries(&base), [cache]);
    }

    // As above: the limit, the directory and the mode belong to the process.
    #[test]
    fn a_full_cache_keeps_what_was_used_and_the_language_server_changes_nothing() {
        const CHILD: &str = "SHIKI_TEST_CACHE_LIMIT";
        const LIMIT: u64 = 100_000;
        if env::var_os(CHILD).is_none() {
            let cache = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "incremental::tests::a_full_cache_keeps_what_was_used_and_the_language_server_changes_nothing",
                ])
                .env(CHILD, "1")
                .env(
                    "SHIKI_CACHE_DIR",
                    cache.path().canonicalize().unwrap().join("cache"),
                )
                .env(limit::VARIABLE, LIMIT.to_string())
                .env_remove("SHIKI_NO_CACHE")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cache = root().unwrap();
        let name = |n: usize| key(&["entry", &n.to_string()]).unwrap();
        let used = |n: usize| {
            let info = fs::metadata(cache.join(name(n))).unwrap();
            info.modified().unwrap()
        };
        let age = |path: &Path, seconds| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(seconds))
                .unwrap();
        };
        let size = || -> u64 {
            let sizes = entries(&cache).into_iter();
            sizes.map(|p| fs::metadata(p).unwrap().len()).sum()
        };
        let text = "x".repeat(9_000);
        for n in 0..10 {
            save(&name(n), &text).unwrap();
            age(&cache.join(name(n)), 1000 - n as u64);
        }
        assert!(size() > LIMIT * 9 / 10 && size() <= LIMIT);

        // The oldest entry was used last, so the next two go instead.
        assert_eq!(read(&name(0)).as_deref(), Some(&*text));
        save(&name(10), &text).unwrap();
        save(&name(11), &text).unwrap();
        assert!(size() <= LIMIT, "{}", size());
        assert_eq!(read(&name(1)), None);
        for n in [0, 9, 10, 11] {
            assert_eq!(read(&name(n)).as_deref(), Some(&*text), "{n}");
        }
        // Evicted entries are written again like any other.
        save(&name(1), &text).unwrap();
        assert_eq!(read(&name(1)).as_deref(), Some(&*text));
        // One that can never fit displaces nothing.
        let before = entries(&cache).len();
        assert_eq!(save(&name(12), &"x".repeat(LIMIT as usize)), None);
        assert_eq!(entries(&cache).len(), before);

        // The language server renews and removes nothing, whatever the size.
        fs::write(cache.join("f".repeat(64)), vec![0; 2 * LIMIT as usize]).unwrap();
        age(&cache.join("f".repeat(64)), 5000);
        age(&cache.join(name(0)), 4000);
        let state = || {
            let mut all: Vec<_> = entries(&cache)
                .into_iter()
                .map(|p| {
                    (
                        fs::metadata(&p).unwrap().modified().unwrap(),
                        fs::read(&p).unwrap(),
                        p,
                    )
                })
                .collect();
            all.sort();
            all
        };
        let before = state();
        options(&mut vec!["lsp".into(), "--stdio".into()]);
        assert_eq!(read(&name(0)).as_deref(), Some(&*text));
        assert_eq!(save(&name(13), &text), None);
        assert_eq!(request(&["put", &name(14), &text]), "");
        limit::stored(&cache.join(name(0)), 10 * LIMIT);
        assert!(state() == before);

        // The next command does both.
        READ_ONLY.store(false, Ordering::Relaxed);
        let old = used(0);
        assert_eq!(read(&name(0)).as_deref(), Some(&*text));
        assert!(used(0) > old);
        // Another process wrote the large entry. This one notices it after
        // adding a tenth of the limit.
        save(&name(13), &text).unwrap();
        save(&name(14), &text).unwrap();
        assert!(size() <= LIMIT, "{}", size());
        assert!(!cache.join("f".repeat(64)).exists());
        assert!(read(&name(0)).is_some() && read(&name(13)).is_some());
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
