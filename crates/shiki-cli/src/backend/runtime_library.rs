//! The optimized runtime library that full-runtime programs link (ADR 0220),
//! one for each set of Cargo features (ADR 0230).
//!
//! This is the only compiled code that a build takes from the cache. A
//! library is used only from a directory chain that the user alone owns and
//! can write, and only while its bytes match the SHA-256 recorded when it
//! was built; the build then links its own copy of those bytes. Any other
//! state, a missing toolchain or a failed build leaves the caller with its
//! single-crate build: the cache never fails a build.
use super::{RUSTC_FLAGS, native_cache};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

/// The crate name that a program's own part links (ADR 0220).
pub(super) const CRATE: &str = "shiki_runtime";
const FILE: &str = "libshiki_runtime.rlib";
const HASH: &str = "sha256";
/// The dependencies of a library with Cargo features, and the SHA-256 and
/// name of each, one per line (ADR 0230).
const DEPS: &str = "deps";
const DEPS_HASH: &str = "deps.sha256";
/// The extension of the record of a program that did not link.
const UNLINKED: &str = "unlinked";
/// The library is optimized like the direct path. Overflow checks stay on,
/// as in the unoptimized single-crate build.
const FLAGS: [&str; 2] = ["-Copt-level=2", "-Coverflow-checks=on"];
/// A library that failed to build is not tried again for this long.
const RETRY: Duration = Duration::from_secs(24 * 60 * 60);
/// The libraries kept for other Shiki versions, toolchains and targets.
const KEEP: usize = 8;

pub(super) struct Library {
    /// `<cache>/runtime-v1`.
    root: PathBuf,
    /// The hex key of the source, features, target and toolchain.
    key: String,
    source: String,
    triple: &'static str,
    features: Vec<&'static str>,
}

/// A build's own copy of a verified library.
pub(super) struct Installed {
    pub(super) rlib: PathBuf,
    /// The directory of its dependencies, for a library with Cargo
    /// features.
    pub(super) deps: Option<PathBuf>,
}

/// The cached files of a library, read and verified.
struct Verified {
    rlib: Vec<u8>,
    deps: Vec<(String, Vec<u8>)>,
}

impl Library {
    /// The library for `triple` and the program's Cargo `features`, or
    /// `None` when the build cache is off or `rustc` is missing.
    pub(super) fn new(triple: &'static str, features: &[&'static str]) -> Option<Self> {
        let root = native_cache::base_directory()?.join("runtime-v1");
        let source = shiki_interpreter::runtime_library(features);
        let mut digest = Sha256::new();
        native_cache::toolchain(&mut digest, triple)?;
        let (flags, list) = (FLAGS.concat(), features.join(","));
        let mut parts: Vec<Vec<u8>> = vec![CRATE.into(), flags.into(), source.clone().into()];
        // The dependencies come from the embedded manifest and lockfile,
        // built by this Cargo from the sources of its home.
        if !features.is_empty() {
            let cargo = Command::new("cargo").arg("-V").output().ok()?;
            if !cargo.status.success() {
                return None;
            }
            parts.extend([
                list.into(),
                include_bytes!("../../runtime/Cargo.toml").to_vec(),
                include_bytes!("../../runtime/Cargo.lock").to_vec(),
                cargo.stdout,
            ]);
            for name in [
                "CARGO_HOME",
                "CARGO_ENCODED_RUSTFLAGS",
                "CARGO_BUILD_RUSTFLAGS",
            ] {
                if let Some(value) = std::env::var_os(name) {
                    parts.extend([name.into(), value.as_encoded_bytes().to_vec()]);
                }
            }
        }
        for part in parts {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part);
        }
        let key = format!("{:x}", digest.finalize());
        Some(Self {
            root,
            key,
            source,
            triple,
            features: features.to_vec(),
        })
    }

    /// Copy the verified library into `dir`, building it first when the
    /// cache has none. `None` leaves the caller with its single-crate build.
    pub(super) fn install(&self, dir: &Path) -> Option<Installed> {
        if let Some(installed) = self.copy(dir) {
            return Some(installed);
        }
        self.build()?;
        self.copy(dir)
    }

    fn entry(&self) -> PathBuf {
        self.root.join(&self.key)
    }

    /// Keep the compiler's messages when a program's own part did not link
    /// with this library, which leaves the build on its single crate, and
    /// drop them once a program links. The build never shows them.
    pub(super) fn unlinked(&self, messages: Option<&[u8]>) {
        let record = self.root.join(format!("{}.{UNLINKED}", self.key));
        match messages {
            Some(messages) => {
                let _ = fs::write(record, messages);
            }
            None => {
                let _ = fs::remove_file(record);
            }
        }
    }

    /// Copy the cached library into `dir` when it is trusted and its bytes
    /// match the recorded hashes. The copy is hashed, so a later change in
    /// the cache cannot reach the build.
    fn copy(&self, dir: &Path) -> Option<Installed> {
        let verified = self.verified()?;
        let rlib = dir.join(FILE);
        fs::write(&rlib, verified.rlib).ok()?;
        if self.features.is_empty() {
            return Some(Installed { rlib, deps: None });
        }
        let deps = dir.join(DEPS);
        fs::create_dir(&deps).ok()?;
        for (name, bytes) in verified.deps {
            fs::write(deps.join(name), bytes).ok()?;
        }
        Some(Installed {
            rlib,
            deps: Some(deps),
        })
    }

    /// The bytes of the cached library and its dependencies, when they are
    /// trusted and match their recorded hashes.
    fn verified(&self) -> Option<Verified> {
        let entry = self.entry();
        if !private(&self.root) || !private(&entry) {
            return None;
        }
        let regular = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
        let read = |file: &Path, expected: &str| {
            if !regular(file) {
                return None;
            }
            let bytes = fs::read(file).ok()?;
            (format!("{:x}", Sha256::digest(&bytes)) == expected).then_some(bytes)
        };
        let hash = entry.join(HASH);
        if !regular(&hash) {
            return None;
        }
        let rlib = read(&entry.join(FILE), fs::read_to_string(&hash).ok()?.trim())?;
        let mut deps = Vec::new();
        if !self.features.is_empty() {
            let (dir, list) = (entry.join(DEPS), entry.join(DEPS_HASH));
            if !private(&dir) || !regular(&list) {
                return None;
            }
            for line in fs::read_to_string(&list).ok()?.lines() {
                let (expected, name) = line.split_once(' ')?;
                // Plain file names only: nothing outside the directory.
                if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
                    return None;
                }
                deps.push((name.to_owned(), read(&dir.join(name), expected)?));
            }
        }
        Some(Verified { rlib, deps })
    }

    /// Build the library in a private directory of the cache and move it
    /// into place. One process builds while the others go on with their
    /// single-crate builds; a loser of a race discards its copy.
    fn build(&self) -> Option<()> {
        create_private(&self.root)?;
        if !private(&self.root) {
            return None;
        }
        let failed = self.root.join(format!("{}.failed", self.key));
        if fs::metadata(&failed)
            .and_then(|m| m.modified())
            .is_ok_and(|at| SystemTime::now().duration_since(at).unwrap_or_default() < RETRY)
        {
            return None;
        }
        // Opened without truncation, which a lock on Windows would refuse.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(format!("{}.lock", self.key)))
            .ok()?;
        let locked = match lock.try_lock() {
            Ok(()) => true,
            Err(fs::TryLockError::WouldBlock) => return None,
            // A file system without locks builds without one.
            Err(fs::TryLockError::Error(_)) => false,
        };
        // Another process may have finished meanwhile. An entry that fails
        // the checks is rebuilt.
        let entry = self.entry();
        if fs::symlink_metadata(&entry).is_ok() {
            if self.verified().is_some() {
                return Some(());
            }
            fs::remove_dir_all(&entry).ok()?;
        }
        let mut staging = tempfile::Builder::new();
        staging.prefix(".build-");
        // The directory becomes the library's entry, private to the user
        // whatever the umask.
        #[cfg(unix)]
        staging.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let staging = staging.tempdir_in(&self.root).ok()?;
        let source = staging.path().join("runtime.rs");
        fs::write(&source, &self.source).ok()?;
        if self.features.is_empty() {
            let output = Command::new("rustc")
                .args(RUSTC_FLAGS)
                .args(FLAGS)
                .args(["--crate-type=rlib", "--crate-name", CRATE])
                .args(["--target", self.triple])
                .arg("--remap-path-prefix")
                .arg(format!("{}=/shiki", staging.path().display()))
                .arg(&source)
                .arg("--out-dir")
                .arg(staging.path())
                .output()
                .ok()?;
            if !output.status.success() {
                let _ = fs::write(&failed, &output.stderr);
                return None;
            }
        } else {
            self.build_with_cargo(staging.path(), &failed)?;
        }
        fs::remove_file(&source).ok()?;
        let bytes = fs::read(staging.path().join(FILE)).ok()?;
        {
            // Closed before the move: Windows does not move a directory
            // with an open file.
            let mut hash = fs::File::create(staging.path().join(HASH)).ok()?;
            writeln!(hash, "{:x}", Sha256::digest(&bytes)).ok()?;
            hash.sync_all().ok()?;
        }
        let staged = staging.keep();
        if fs::rename(&staged, &entry).is_err() {
            let _ = fs::remove_dir_all(&staged);
        }
        if locked {
            self.prune();
        }
        Some(())
    }

    /// Build a library with Cargo features in `staging` from the embedded
    /// manifest and lockfile, offline like a program's own Cargo build, and
    /// keep it with its dependencies and their hashes (ADR 0230).
    fn build_with_cargo(&self, staging: &Path, failed: &Path) -> Option<()> {
        let manifest = String::from_utf8_lossy(include_bytes!("../../runtime/Cargo.toml"));
        let program = "[[bin]]\nname = \"program\"\npath = \"program.rs\"";
        if !manifest.contains(program) {
            return None;
        }
        let manifest = manifest.replace(
            program,
            &format!("[lib]\nname = \"{CRATE}\"\npath = \"runtime.rs\""),
        );
        // The profile of the library flags.
        fs::write(
            staging.join("Cargo.toml"),
            format!(
                "{manifest}\n[profile.release]\nopt-level = 2\noverflow-checks = true\npanic = \"abort\"\ndebug = 0\nincremental = false\n"
            ),
        )
        .ok()?;
        fs::write(
            staging.join("Cargo.lock"),
            include_bytes!("../../runtime/Cargo.lock"),
        )
        .ok()?;
        let build = staging.join("build");
        let output = Command::new("cargo")
            .current_dir(staging)
            .args(["rustc", "--frozen", "--release", "--lib"])
            // Cargo names every artifact it builds, wherever its version
            // keeps them: since 1.100 dependencies are no longer in
            // `release/deps`.
            .arg("--message-format=json-render-diagnostics")
            .args([
                "--target",
                self.triple,
                "--features",
                &self.features.join(","),
            ])
            .arg("--target-dir")
            .arg(&build)
            .arg("--")
            .arg("--remap-path-prefix")
            .arg(format!("{}=/shiki", staging.display()))
            .output()
            .ok()?;
        let artifacts = artifacts(&output.stdout);
        if !output.status.success() {
            // A build that compiled no dependency could not resolve them,
            // as before `shiki runtime fetch`: it is tried again next time.
            if artifacts.iter().any(|(own, _)| !own) {
                let _ = fs::write(failed, &output.stderr);
            }
            return None;
        }
        let mut library = artifacts
            .iter()
            .filter(|(own, path)| *own && path.extension().is_some_and(|e| e == "rlib"));
        let (Some((_, rlib)), None) = (library.next(), library.next()) else {
            return None;
        };
        fs::rename(rlib, staging.join(FILE)).ok()?;
        let deps = staging.join(DEPS);
        create_private(&deps)?;
        let mut list = String::new();
        // The target's libraries, and the procedural macros of the host
        // that their metadata names.
        for (_, path) in artifacts.iter().filter(|(own, _)| !own) {
            if !path
                .extension()
                .is_some_and(|e| ["rlib", "so", "dylib", "dll"].iter().any(|k| e == *k))
            {
                continue;
            }
            let name = path.file_name()?.to_string_lossy().into_owned();
            // Two dependencies never share a file name: Cargo adds a hash.
            if deps.join(&name).exists() {
                return None;
            }
            let bytes = fs::read(path).ok()?;
            writeln!(list, "{:x} {name}", Sha256::digest(&bytes)).ok()?;
            fs::rename(path, deps.join(&name)).ok()?;
        }
        fs::write(staging.join(DEPS_HASH), list).ok()?;
        for leftover in ["Cargo.toml", "Cargo.lock"] {
            fs::remove_file(staging.join(leftover)).ok()?;
        }
        fs::remove_dir_all(&build).ok()
    }

    /// Keep the libraries built last, for other toolchains and targets, and
    /// remove the staging directories of builds that ended a day ago.
    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let now = SystemTime::now();
        let mut built = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(info) = fs::symlink_metadata(&path) else {
                continue;
            };
            let at = info.modified().unwrap_or(now);
            let name = entry.file_name();
            if !info.is_dir() {
                continue;
            }
            if name.to_string_lossy().starts_with(".build-") {
                if now.duration_since(at).unwrap_or_default() > RETRY {
                    let _ = fs::remove_dir_all(&path);
                }
            } else {
                built.push((at, path));
            }
        }
        built.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        for (_, path) in built.into_iter().skip(KEEP) {
            let _ = fs::remove_dir_all(&path);
            let _ = fs::remove_file(path.with_extension("lock"));
            let _ = fs::remove_file(path.with_extension(UNLINKED));
        }
    }
}

/// Create the directory and its missing parents, private to the user.
/// The files of the libraries a `cargo --message-format=json` build
/// reported, each with whether it is the runtime library itself. Build
/// scripts and their outputs are left out.
fn artifacts(stdout: &[u8]) -> Vec<(bool, PathBuf)> {
    let mut out = Vec::new();
    for line in stdout.split(|&b| b == b'\n') {
        let Ok(message) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let target = &message["target"];
        let kinds = target["kind"].as_array().cloned().unwrap_or_default();
        if kinds.iter().any(|k| k == "custom-build") {
            continue;
        }
        let own = target["name"] == CRATE;
        for file in message["filenames"].as_array().into_iter().flatten() {
            if let Some(file) = file.as_str() {
                out.push((own, PathBuf::from(file)));
            }
        }
    }
    out
}

fn create_private(path: &Path) -> Option<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).ok()
}

/// A directory, not a link, that only the user can write. On Windows the
/// user's local application data has a per-user ACL.
fn private(path: &Path) -> bool {
    let Ok(info) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        if info.uid() != user || info.mode() & 0o022 != 0 {
            return false;
        }
    }
    info.is_dir()
}
