//! ADR 0332. Both linkers compile in private staging. Only complete, verified
//! pairs are published, and a cache failure never prevents an uncached build.
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The build cache directory: `SHIKI_BUILD_CACHE`, or `shiki` in the user's
/// cache directory. A relative value such as "off" disables caching.
fn base_directory() -> Option<PathBuf> {
    let base = match env::var_os("SHIKI_BUILD_CACHE") {
        Some(value) => PathBuf::from(value), // "off" and other relative paths disable caching
        None => env::var_os(if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_CACHE_HOME"
        })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".cache")))?
        .join("shiki"),
    };
    base.is_absolute().then_some(base)
}

fn create_private(path: &Path) -> Option<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).ok()
}

/// Check the entry itself using symlink_metadata, never the target of a link.
fn owned_directory(info: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        if info.uid() != user {
            return false;
        }
    }
    info.is_dir()
}

/// A directory, not a link, that only the user can write. On Windows the
/// user's local application data has a per-user ACL.
fn private(path: &Path) -> bool {
    let Ok(info) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::mode(&info) & 0o022 != 0 {
        return false;
    }
    owned_directory(&info)
}

fn field(h: &mut Sha256, data: &[u8]) {
    h.update(data.len().to_le_bytes());
    h.update(data);
}

pub const RUNTIME_CACHE_DIR: &str = "dev-rt-v1";
pub const RUNTIME_LOCKS_DIR: &str = "runtime-locks";

/// Resolve the build cache base directory without creating directories or
/// consulting `SHIKI_NO_CACHE`. Returns `None` when disabled by a relative
/// path (such as `off`) or when no user cache directory is available.
pub fn resolved_base_dir() -> Option<PathBuf> {
    let base = env::var_os("SHIKI_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(base_directory)?;
    base.is_absolute().then_some(base)
}

/// A private directory of the build cache. The language server only finds
/// existing ones. All other commands create it if necessary.
pub(crate) fn directory(name: &str) -> Option<PathBuf> {
    if crate::incremental::disabled() {
        return None;
    }
    let create = !crate::incremental::read_only();
    let base = resolved_base_dir()?;
    if create {
        create_private(&base)?;
    }
    let root = base.join(name);
    if !private(&base) {
        return None;
    }
    if create {
        create_private(&root)?;
    }
    if !private(&root) {
        return None;
    }

    Some(root)
}

fn entry(command: &Command, dir: &Path) -> Option<PathBuf> {
    Some(directory(RUNTIME_CACHE_DIR)?.join(key(command, dir)?))
}

/// Whether a `PATH` search runs this file. It skips files without permission.
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: name is a C string that lives through the call.
        if unsafe { libc::access(name.as_ptr(), libc::X_OK) } != 0 {
            return false;
        }
    }
    path.is_file()
}

/// The driver's name, resolved file and version are part of the key, so no
/// two compilers share an object.
fn key(command: &Command, dir: &Path) -> Option<String> {
    let cc = Path::new(command.get_program());
    let driver = if cc.components().count() > 1 {
        cc.to_owned()
    } else {
        env::split_paths(&env::var_os("PATH")?).find_map(|p| {
            let path = p.join(cc);
            if cfg!(windows) && path.extension().is_none() && path.with_extension("exe").is_file() {
                Some(path.with_extension("exe"))
            } else {
                executable(&path).then_some(path)
            }
        })?
    };
    let mut probe = Command::new(command.get_program());
    if let Some(cwd) = command.get_current_dir() {
        probe.current_dir(cwd).env_clear();
        probe.envs(command.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))));
    }
    // A driver that does not answer in time still compiles, but uncached.
    let deadline = std::time::Instant::now() + crate::c_driver::PROBE_LIMIT;
    let version = crate::c_driver::bounded_output(probe.arg("--version"), deadline)?;
    if !version.status.success() {
        return None;
    }
    let mut h = Sha256::new();
    field(&mut h, env!("SHIKI_TARGET").as_bytes());
    field(&mut h, command.get_program().as_encoded_bytes());
    field(
        &mut h,
        driver.canonicalize().ok()?.as_os_str().as_encoded_bytes(),
    );
    field(&mut h, &version.stdout);
    field(&mut h, &version.stderr);
    let meta = fs::metadata(&driver).ok()?;
    field(&mut h, &meta.len().to_le_bytes());
    field(
        &mut h,
        &meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .to_le_bytes(),
    );
    // Drivers include wrappers. Hash the wrapper too, even if it delegates --version.
    if meta.len() < 1 << 20 {
        field(&mut h, &fs::read(driver).ok()?);
    }
    if command.get_current_dir().is_some() {
        field(&mut h, b"staged");
        for (k, v) in command.get_envs() {
            field(&mut h, k.as_encoded_bytes());
            field(&mut h, v?.as_encoded_bytes());
        }
    } else {
        for key in [
            "PATH",
            "SDKROOT",
            "MACOSX_DEPLOYMENT_TARGET",
            "INCLUDE",
            "CPATH",
            "C_INCLUDE_PATH",
            "CCC_OVERRIDE_OPTIONS",
            "GCC_EXEC_PREFIX",
            "SOURCE_DATE_EPOCH",
        ] {
            field(
                &mut h,
                env::var_os(key).unwrap_or_default().as_encoded_bytes(),
            );
        }
    }
    let src = dir.join("runtime.c");
    let obj = dir.join("runtime.o");
    for arg in command.get_args() {
        let value = if arg == src {
            b"runtime.c".as_slice()
        } else if arg == obj {
            b"runtime.o".as_slice()
        } else {
            arg.as_encoded_bytes()
        };
        field(&mut h, value);
    }
    field(&mut h, &fs::read(src).ok()?);
    Some(format!("{:x}", h.finalize()))
}

fn read(path: &Path) -> Option<Vec<u8>> {
    if !private(path) {
        return None;
    }
    let regular = |file: &str| {
        let file = path.join(file);
        let meta = fs::symlink_metadata(&file).ok()?;
        (meta.is_file() && meta.len() > 0).then(|| fs::read(file).ok())?
    };
    let bytes = regular("runtime.o")?;
    (regular("sha256")?[..] == Sha256::digest(&bytes)[..]).then_some(bytes)
}

fn publish(path: &Path, obj: &Path) -> io::Result<()> {
    let parent = path.parent().unwrap();
    if !private(parent) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let builder = &mut tempfile::Builder::new();
    // The published directory must pass private() even with umask 0002.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let tmp = builder.tempdir_in(parent)?;
    let bytes = fs::read(obj)?;
    fs::write(tmp.path().join("runtime.o"), &bytes)?;
    fs::write(tmp.path().join("sha256"), Sha256::digest(&bytes))?;
    // Older versions published group-writable directories under umask 0002.
    // Never read their contents. Under the per-key lock we can replace our
    // own directory in a private parent, including a corrupt private entry.
    match fs::symlink_metadata(path) {
        Ok(info) if owned_directory(&info) => fs::remove_dir_all(path)?,
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::rename(tmp.path(), path)?;
    let _ = tmp.keep();
    Ok(())
}

/// Run a prepared runtime.c compile, returning None for a cache hit.
/// A per-key lock coalesces concurrent misses and protects corruption repair.
pub fn compile(command: &mut Command, dir: &Path) -> io::Result<Option<Output>> {
    let obj = dir.join("runtime.o");
    // Even a hit needs a lock file.
    if crate::incremental::read_only() {
        return command.output().map(Some);
    }
    let Some(path) = entry(command, dir) else {
        return command.output().map(Some);
    };
    let locks = path.parent().unwrap().with_file_name(RUNTIME_LOCKS_DIR);
    if create_private(&locks).is_none() || !private(&locks) {
        return command.output().map(Some);
    }
    let Ok(lock) = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks.join(path.file_name().unwrap()))
    else {
        return command.output().map(Some);
    };
    if lock.lock().is_err() {
        return command.output().map(Some);
    }
    if let Some(bytes) = read(&path) {
        fs::write(obj, bytes)?;
        return Ok(None);
    }
    let output = command.output()?;
    if output.status.success() {
        let _ = publish(&path, &obj);
    }
    Ok(Some(output))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn key_follows_the_resolved_compiler() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("runtime.c"), "int x;").unwrap();
        let install = |name: &str, version: &str| {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let key = |name: &str| {
            let mut command = Command::new(dir.join(name));
            command.args(["-O3", "-c"]).arg(dir.join("runtime.c"));
            super::key(&command, dir).unwrap()
        };
        for name in ["clang", "gcc", "custom"] {
            install(name, "1");
        }
        symlink("gcc", dir.join("cc")).unwrap();
        let keys = ["clang", "gcc", "custom", "cc"].map(key);
        for (i, a) in keys.iter().enumerate() {
            assert!(keys[i + 1..].iter().all(|b| a != b), "{keys:?}");
        }
        assert_eq!(key("cc"), keys[3]);
        // `cc` itself keeps its name when the alternative behind it changes.
        fs::remove_file(dir.join("cc")).unwrap();
        symlink("clang", dir.join("cc")).unwrap();
        assert_ne!(key("cc"), keys[3]);
        install("clang", "2");
        assert_ne!(key("clang"), keys[0]);
    }

    /// `PATH` is global, so the assertions run in a child process.
    #[test]
    fn key_skips_files_that_path_lookup_cannot_run() {
        const CHILD: &str = "SHIKI_TEST_PATH_LOOKUP";
        let Some(dir) = env::var_os(CHILD).map(PathBuf::from) else {
            let tmp = tempfile::tempdir().unwrap();
            let dirs = ["plain", "directory", "real"].map(|name| tmp.path().join(name));
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "runtime_cache::tests::key_skips_files_that_path_lookup_cannot_run",
                ])
                .env(CHILD, tmp.path())
                .env("PATH", env::join_paths(dirs).unwrap())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        fs::write(dir.join("runtime.c"), "int x;").unwrap();
        fs::create_dir_all(dir.join("directory/clang")).unwrap();
        let install = |name: &str, mode: u32, note: &str| {
            let path = dir.join(name).join("clang");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\n# {note}\necho 1\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let key = || {
            let mut command = Command::new("clang");
            command.arg("-c").arg(dir.join("runtime.c"));
            super::key(&command, &dir).unwrap()
        };
        install("plain", 0o644, "a");
        install("real", 0o755, "a");
        let first = key();
        // The file in front does not matter, but the wrapper does, even if
        // it reports the same version.
        install("plain", 0o644, "b");
        assert_eq!(key(), first);
        install("real", 0o755, "b");
        let second = key();
        assert_ne!(second, first);
        install("plain", 0o755, "b");
        assert_ne!(key(), second);
    }
}
