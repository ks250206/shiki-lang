//! The size limit of the Stage 2 cache (ADR 0334, #1136). A process that adds
//! an entry measures the directory, and while it is above the limit removes
//! the entries that nobody used for the longest time. An entry's modification
//! time is the time of its last use: writing sets it and every hit renews it.
//!
//! No lock and no index: concurrent processes see the same order, an entry
//! that another one removed first counts as removed, and one that another
//! process just used or replaced is kept. A missing entry is an ordinary
//! miss, so nothing here can fail a build.
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

pub const VARIABLE: &str = "SHIKI_CACHE_MAX_SIZE";
pub const DEFAULT: u64 = 1 << 30;

/// A crash can leave the temporary file of an atomic write behind. No write
/// takes this long.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

/// Bytes, optionally with a binary unit as in `512M`, `2GiB` or `1.5 g`.
/// `Some(None)` is no limit, written `0` or `unlimited`.
fn parse(text: &str) -> Option<Option<u64>> {
    let text = text.trim().to_ascii_lowercase();
    if text == "unlimited" {
        return Some(None);
    }
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let shift = match unit.trim_start() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 10,
        "m" | "mb" | "mib" => 20,
        "g" | "gb" | "gib" => 30,
        "t" | "tb" | "tib" => 40,
        _ => return None,
    };
    let bytes = match number.parse::<u64>() {
        Ok(n) => n.checked_mul(1 << shift)?,
        // A fraction needs a unit. The result is far below 2^53 bytes.
        Err(_) if shift > 0 => {
            let n = number.parse::<f64>().ok()? * (1u64 << shift) as f64;
            if !(1.0..9e15).contains(&n) {
                return None;
            }
            n as u64
        }
        Err(_) => return None,
    };
    Some((bytes > 0).then_some(bytes))
}

/// The limit in bytes, or `None` without one. The error is the value of the
/// variable when it is not a size; the default applies then.
pub fn configured() -> (Option<u64>, Option<String>) {
    let Some(value) = env::var_os(VARIABLE).filter(|v| !v.is_empty()) else {
        return (Some(DEFAULT), None);
    };
    match value.to_str().and_then(parse) {
        Some(limit) => (limit, None),
        None => (Some(DEFAULT), Some(value.to_string_lossy().into_owned())),
    }
}

/// Mark an entry as used now. Failing to do so only makes it look older.
pub(super) fn touch(path: &Path) {
    let mut options = fs::File::options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options.read(true), libc::O_NOFOLLOW);
    #[cfg(windows)]
    {
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, FILE_WRITE_ATTRIBUTES);
    }
    if let Ok(file) = options.open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// A cache directory as this process last measured it, and what it added
/// since then.
#[derive(Clone, Copy, Default)]
struct Measured {
    size: u64,
    added: u64,
}

static MEASURED: Mutex<BTreeMap<PathBuf, Measured>> = Mutex::new(BTreeMap::new());

/// Account for `entry`, which this process just wrote with `bytes` bytes.
/// Other processes add entries too, so measure again after every tenth of
/// the limit: that is how far each running process can exceed it.
pub(super) fn stored(entry: &Path, bytes: u64) {
    if super::read_only() {
        return;
    }
    let (Some(limit), Some(dir)) = (configured().0, entry.parent()) else {
        return;
    };
    let Ok(mut measured) = MEASURED.lock() else {
        return;
    };
    if let Some(known) = measured.get_mut(dir) {
        known.added = known.added.saturating_add(bytes);
        if known.added <= limit / 10 && known.size.saturating_add(known.added) <= limit {
            return;
        }
    }
    let size = trim(dir, limit, Some(entry));
    measured.insert(dir.to_owned(), Measured { size, added: 0 });
}

/// Remove the least recently used entries of `dir` if they exceed `limit`,
/// down to nine tenths of it so that the next few writes need no other scan.
/// Returns the remaining size. `keep` stays: it is the newest entry.
///
/// Only regular files named like an entry are looked at. Links, directories
/// and unknown files are neither followed, counted nor removed.
fn trim(dir: &Path, limit: u64, keep: Option<&Path>) -> u64 {
    let Ok(listing) = fs::read_dir(dir) else {
        return 0;
    };
    let mut size = 0u64;
    let mut entries = Vec::new();
    for item in listing.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        let temporary = name.starts_with(".tmp");
        if !temporary && !super::is_digest(name) {
            continue;
        }
        // Like symlink_metadata, this describes a link itself.
        let Ok(info) = item.metadata() else { continue };
        let Ok(used) = info.modified() else { continue };
        if !info.is_file() {
            continue;
        }
        if temporary {
            if used.elapsed().is_ok_and(|age| age > ABANDONED) {
                let _ = fs::remove_file(item.path());
            }
            continue;
        }
        size = size.saturating_add(info.len());
        entries.push((used, item.path(), info.len()));
    }
    if size <= limit {
        return size;
    }
    entries.sort_unstable();
    let target = limit - limit / 10;
    for (used, path, bytes) in entries {
        if size <= target {
            break;
        }
        if Some(path.as_path()) == keep {
            continue;
        }
        match fs::symlink_metadata(&path) {
            // Used or replaced since the listing.
            Ok(info) if info.modified().ok() != Some(used) || !info.is_file() => continue,
            Ok(_) => match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => continue,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => continue,
        }
        size = size.saturating_sub(bytes);
    }
    size
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: u64) -> String {
        format!("{n:064x}")
    }

    /// Entry `n` with `len` bytes, last used `age` seconds ago.
    fn entry(dir: &Path, n: u64, len: usize, age: u64) -> PathBuf {
        let path = dir.join(name(n));
        fs::write(&path, vec![0; len]).unwrap();
        aged(&path, age);
        path
    }

    fn aged(path: &Path, age: u64) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age))
            .unwrap();
    }

    fn left(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn sizes_have_optional_binary_units() {
        for (text, bytes) in [
            ("1", 1),
            ("1048576", 1 << 20),
            ("4k", 4 << 10),
            ("512M", 512 << 20),
            (" 2 GiB ", 2 << 30),
            ("1.5g", 3 << 29),
            ("1TB", 1 << 40),
        ] {
            assert_eq!(parse(text), Some(Some(bytes)), "{text:?}");
        }
        assert_eq!(parse("0"), Some(None));
        assert_eq!(parse("Unlimited"), Some(None));
        for text in [
            "",
            "off",
            "-1",
            "1.5",
            "G",
            "1 X",
            "1e9",
            "..g",
            "99999999999999999999",
            "99999999999T",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_least_recently_used_entries_go_first() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        // The names and the order of creation say nothing about the last use.
        for (n, age) in [(1, 10), (2, 50), (3, 30), (4, 40), (5, 20)] {
            entry(dir, n, 100, age);
        }
        assert_eq!(trim(dir, 500, None), 500);
        assert_eq!(left(dir).len(), 5);
        // 450 bytes would fit, but trimming stops at nine tenths.
        assert_eq!(trim(dir, 499, None), 400);
        assert_eq!(left(dir), [1, 3, 4, 5].map(name));
        // A hit renews an entry.
        touch(&dir.join(name(4)));
        assert_eq!(trim(dir, 250, None), 200);
        assert_eq!(left(dir), [1, 4].map(name));
    }

    #[test]
    fn the_new_entry_stays_even_with_an_old_clock() {
        let dir = tempfile::tempdir().unwrap();
        let new = entry(dir.path(), 1, 95, 1000);
        entry(dir.path(), 2, 95, 10);
        assert_eq!(trim(dir.path(), 100, Some(&new)), 95);
        assert_eq!(left(dir.path()), [name(1)]);
    }

    #[test]
    fn only_entries_and_abandoned_temporary_files_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim");
        fs::write(&victim, "keep").unwrap();
        let cache = dir.path();
        entry(cache, 1, 100, 10);
        fs::write(cache.join("notes.txt"), "mine").unwrap();
        aged(&cache.join("notes.txt"), 1_000_000);
        fs::write(cache.join(".tmpNew"), "writing").unwrap();
        fs::write(cache.join(".tmpOld"), "crashed").unwrap();
        aged(&cache.join(".tmpOld"), 100_000);
        fs::create_dir(cache.join(name(2))).unwrap();
        fs::write(cache.join(name(2)).join("inner"), "x").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&victim, cache.join(name(3))).unwrap();
            std::os::unix::fs::symlink(outside.path(), cache.join(name(4))).unwrap();
            let before = fs::metadata(&victim).unwrap().modified().unwrap();
            touch(&cache.join(name(3)));
            assert_eq!(fs::metadata(&victim).unwrap().modified().unwrap(), before);
        }
        assert_eq!(trim(cache, 1, None), 0);
        let mut expected = vec![".tmpNew".to_owned(), name(2), "notes.txt".to_owned()];
        if cfg!(unix) {
            expected.splice(2..2, [name(3), name(4)]);
        }
        assert_eq!(left(cache), expected);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(trim(&cache.join("missing"), 1, None), 0);
    }

    #[test]
    fn concurrent_trims_and_writes_agree() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        for n in 0..400 {
            entry(dir, n, 100, 10_000 - n);
        }
        std::thread::scope(|scope| {
            for t in 0..8 {
                scope.spawn(move || {
                    for i in 0..20 {
                        let new = entry(dir, 1000 + t * 100 + i, 100, 0);
                        trim(dir, 20_000, Some(&new));
                    }
                });
            }
        });
        let size = trim(dir, 20_000, None);
        assert!(size <= 20_000, "{size}");
        // Every new entry fits, so only old ones went.
        let names = left(dir);
        for t in 0..8 {
            for i in 0..20 {
                assert!(names.contains(&name(1000 + t * 100 + i)));
            }
        }
        // Nobody removed more than the limit asks for.
        assert!(size > 15_000, "{size}");
    }
}
