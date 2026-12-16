//! A bounded index of successful native builds. Never load an executable from
//! the cache: a hit only leaves the caller's already matching output in place.
use super::{ABI_VERSION, HOST, RUSTC_FLAGS, metadata};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub(super) struct Record {
    key: [u8; 32],
    path: PathBuf,
}

/// The build cache directory: `SHIKI_BUILD_CACHE`, or `shiki` in the user's
/// cache directory. A relative value such as "off" disables caching.
pub(super) fn base_directory() -> Option<PathBuf> {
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

/// Hash the toolchain a build uses: the Shiki version and ABI, the target,
/// the common `rustc` flags, `rustc -vV` and the environment that can
/// change what `rustc` produces.
pub(super) fn toolchain(digest: &mut Sha256, target: &str) -> Option<()> {
    let version = Command::new("rustc").arg("-vV").output().ok()?;
    if !version.status.success() {
        return None;
    }
    let mut add = |bytes: &[u8]| {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    };
    add(env!("CARGO_PKG_VERSION").as_bytes());
    add(&ABI_VERSION.to_le_bytes());
    add(target.as_bytes());
    for arg in RUSTC_FLAGS {
        add(arg.as_bytes());
    }
    add(&version.stdout);
    for name in [
        "PATH",
        "RUSTUP_TOOLCHAIN",
        "RUSTUP_HOME",
        "RUSTFLAGS",
        "RUSTC_BOOTSTRAP",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "LIB",
        "LIBRARY_PATH",
        "LD_LIBRARY_PATH",
        "GCC_EXEC_PREFIX",
        "COMPILER_PATH",
        "SOURCE_DATE_EPOCH",
    ] {
        if let Some(value) = env::var_os(name) {
            add(name.as_bytes());
            add(value.as_encoded_bytes());
        }
    }
    Some(())
}

impl Record {
    pub(super) fn new(source: &str, optimization: &str) -> Option<Self> {
        let dir = base_directory()?.join("native-v1");
        let mut digest = Sha256::new();
        toolchain(&mut digest, HOST)?;
        let mut add = |bytes: &[u8]| {
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        };
        add(optimization.as_bytes());
        // All Shiki modules and the selected standalone runtime have already
        // been lowered, including constants, spans and imported function bodies.
        add(source.as_bytes());
        let key: [u8; 32] = digest.finalize().into();
        // 256 slots. A collision evicts a short record, never yields a hit.
        let path = dir.join(format!("{:02x}.sha256", key[0]));
        Some(Self { key, path })
    }

    pub(super) fn hit(&self, output: &Path) -> Option<serde_json::Value> {
        let mut bytes = [0; 96];
        let index = self.path.symlink_metadata().ok()?;
        if !index.is_file() || index.len() != bytes.len() as u64 {
            return None;
        }
        fs::File::open(&self.path)
            .ok()?
            .read_exact(&mut bytes)
            .ok()?;
        if bytes[..32] != self.key {
            return None;
        }
        let info = output.symlink_metadata().ok()?;
        if !info.is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if info.permissions().mode() & 0o100 == 0 {
                return None;
            }
        }
        let actual = metadata(output, "native").ok()?;
        (actual["sha256"].as_str()?.as_bytes() == &bytes[32..]).then_some(actual)
    }

    pub(super) fn save(&self, sha: &str) -> std::io::Result<()> {
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&self.key)?;
        tmp.write_all(sha.as_bytes())?;
        tmp.persist(&self.path)?;
        Ok(())
    }
}
