//! Open roots relative to the trusted policy. Guest paths are resolved by
//! cap-std from those directory handles, including during symlink traversal.
use super::{Error, Literal, Result, Span, Value, int, string, text};
use crate::codec::Dialect;
use crate::standard::{self, TextEncoding};
use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub(super) const TEXT_LIMIT: usize = 4 * 1024 * 1024;
const ENTRIES: usize = 16384;

#[derive(Default)]
pub(super) struct Files {
    read: Option<Dir>,
    create: Option<Dir>,
    modify: Option<Dir>,
    // Whether every operation resolves paths from the same directory.
    unified: bool,
    // Where Fs.create_temp_* places entries, when the policy names it.
    temp: Option<Temp>,
}

/// The `files` policy entry: one root and the operations allowed in it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    root: PathBuf,
    allow: Vec<String>,
    /// The directory, relative to `root`, for temporary entries (ADR 0081).
    #[serde(default)]
    temp: Option<String>,
}

/// Where a policy places temporary entries (ADR 0081). Names are a prefix,
/// a per-policy serial and a suffix, created exclusively, so a program cannot
/// observe OS randomness through them and runs stay reproducible.
struct Temp {
    // Normalized path below the root with `/` separators; empty for the root.
    area: String,
    serial: AtomicU64,
}

/// The temporary entries of one execution (ADR 0081). All tasks of a run
/// share it, and runs that share a policy never see each other's entries.
/// When the last handle goes, at the end of `main` or while a panic
/// unwinds, the entries the program left behind are removed.
#[derive(Clone, Default)]
pub(crate) struct Temporaries(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    // The file root, cloned from the policy when the first entry is made.
    root: Option<Dir>,
    // Paths returned to the program and not yet removed, in creation order.
    entries: Vec<String>,
}

impl Temporaries {
    /// Remove every entry the program has not removed, newest first.
    pub(crate) fn release(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).release();
    }
}

impl Registry {
    fn release(&mut self) {
        if let Some(root) = &self.root {
            for entry in self.entries.drain(..).rev() {
                let _ = remove_entry(root, &entry);
            }
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.release();
    }
}

const TEMP_ENTRIES: usize = 4096;
const TEMP_ATTEMPTS: usize = 1024;

/// A prefix or suffix of a temporary name: part of one path component.
fn name_part<'a>(value: &'a str, what: &str, limit: usize) -> Result<&'a str> {
    if value.len() > limit
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '\0'))
    {
        return Err(format!(
            "temporary {what} must be at most {limit} bytes without '/', '\\', ':' or control characters"
        )
        .into());
    }
    Ok(value)
}

/// Whether a path ends in `/`, `/.` or is `.`, and so asks for a directory
/// (ADR 0358). cap-std drops this ending in some operations on some hosts, so
/// the helpers below decide before it changes anything.
fn asks_directory(path: &Path) -> bool {
    dotted(path) || path.to_str().is_some_and(|s| s.ends_with('/'))
}

/// Whether the last component is `.`, which names an existing directory.
fn dotted(path: &Path) -> bool {
    path.to_str().is_some_and(|s| {
        let s = s.trim_end_matches('/');
        s == "." || s.ends_with("/.")
    })
}

/// The entry itself, without the ending that asks for a directory.
fn bare(path: &Path) -> &Path {
    path.components().as_path()
}

fn directory(dir: &Dir, path: &Path) -> std::io::Result<Metadata> {
    let meta = dir.metadata(path)?;
    if meta.is_dir() {
        Ok(meta)
    } else {
        Err(ErrorKind::NotADirectory.into())
    }
}

/// The metadata of an entry, without following a link in the last component.
/// A path that asks for a directory follows a link to one, as in POSIX.
fn inspect(dir: &Dir, path: &Path) -> std::io::Result<Metadata> {
    if asks_directory(path) {
        directory(dir, path)
    } else {
        dir.symlink_metadata(path)
    }
}

/// The metadata of a component of a path that may not pass through a symbolic
/// link. `directory` tells whether the path needs a directory here.
fn unlinked(dir: &Dir, name: &OsStr, directory: bool) -> std::io::Result<Metadata> {
    let meta = dir.symlink_metadata(name)?;
    if !directory || meta.is_dir() {
        Ok(meta)
    } else if meta.is_symlink() {
        Err(ErrorKind::PermissionDenied.into())
    } else {
        Err(ErrorKind::NotADirectory.into())
    }
}

/// Open the directory of the last component without passing through a link,
/// like the native runtime (ADR 0381). Each directory is opened from the one
/// before it, so a link that replaces one meanwhile cannot lead out of it.
fn unlinked_parent(dir: &Dir, path: &Path) -> std::io::Result<Dir> {
    let mut dir = dir.try_clone()?;
    for part in path.parent().into_iter().flat_map(Path::components) {
        if let Component::Normal(name) = part {
            unlinked(&dir, name, true)?;
            dir = dir.open_dir(name)?;
        }
    }
    Ok(dir)
}

/// The directory in which the last component is looked up must exist.
fn parent(dir: &Dir, path: &Path) -> std::io::Result<()> {
    let parent = if dotted(path) {
        Some(path)
    } else {
        path.parent().filter(|p| !p.as_os_str().is_empty())
    };
    parent.map_or(Ok(()), |p| directory(dir, p).map(drop))
}

/// Refuse to create a file under a name that asks for a directory.
fn file_name(dir: &Dir, path: &Path) -> std::io::Result<()> {
    if !asks_directory(path) {
        return Ok(());
    }
    parent(dir, path)?;
    Err(if path.to_str().is_some_and(|s| s.ends_with('/')) {
        ErrorKind::IsADirectory
    } else {
        ErrorKind::AlreadyExists
    }
    .into())
}

fn create_file(dir: &Dir, path: &Path) -> std::io::Result<File> {
    file_name(dir, path)?;
    dir.open_with(path, OpenOptions::new().write(true).create_new(true))
}

fn create_dir(dir: &Dir, path: &Path) -> std::io::Result<()> {
    if dotted(path) {
        parent(dir, path)?;
        return Err(ErrorKind::AlreadyExists.into());
    }
    dir.create_dir(path)
}

/// Remove an empty directory. A link to one is not a directory here.
fn remove_dir(dir: &Dir, path: &Path) -> std::io::Result<()> {
    if dotted(path) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let path = bare(path);
    if dir.symlink_metadata(path)?.is_dir() {
        dir.remove_dir(path)
    } else {
        Err(ErrorKind::NotADirectory.into())
    }
}

/// Rename a file or directory. With a trailing `/` on either name, the source
/// and an existing destination must be directories themselves, not links to one.
fn rename(dir: &Dir, from: &Path, to: &Path) -> std::io::Result<()> {
    parent(dir, to)?;
    if dotted(from) || dotted(to) {
        return Err(ErrorKind::ResourceBusy.into());
    }
    if asks_directory(from) || asks_directory(to) {
        let replaced = match dir.symlink_metadata(bare(to)) {
            Ok(meta) => asks_directory(to) && !meta.is_dir(),
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if replaced || !dir.symlink_metadata(bare(from))?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
    }
    dir.rename(from, dir, to)
}

// Remove an entry without following symbolic links. A missing entry counts
// as removed, so cleanup in defer stays idempotent with Fs.remove.
fn remove_entry(dir: &Dir, path: &str) -> Result<()> {
    match dir.symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => dir.remove_dir_all(path)?,
        Ok(_) => dir.remove_file(path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

// Distinguishes temporary files of concurrent replacements in one process.
static REPLACEMENTS: AtomicU64 = AtomicU64::new(0);

fn check_text_size(size: u64, limit: usize) -> Result<()> {
    if size <= limit as u64 {
        Ok(())
    } else if limit == TEXT_LIMIT {
        Err("text exceeds 4 MiB".into())
    } else {
        Err(format!("text exceeds {limit} bytes").into())
    }
}

pub(super) fn read_text(source: impl Read, limit: usize) -> Result<String> {
    let mut result = String::new();
    source.take(limit as u64 + 1).read_to_string(&mut result)?;
    check_text_size(result.len() as u64, limit)?;
    Ok(result)
}

pub(super) fn strings(values: Vec<String>) -> Result<Value> {
    Value::array(values.into_iter().map(string).collect(), Span::default())
        .map_err(|d| d.message.into())
}

// All aliases share one cursor. Drop the descriptor on EOF, explicit close
// and any read/decode failure, even when an alias outlives the stream.
enum Lines {
    Open(BufReader<File>, TextEncoding),
    Eof,
    Closed,
}

impl Lines {
    fn open(file: File, label: Option<&Value>) -> Result<Value> {
        let encoding = match label
            .map(text)
            .unwrap_or("utf-8")
            .to_ascii_lowercase()
            .as_str()
        {
            "utf-8" | "utf8" => TextEncoding::Utf8,
            "latin1" | "latin-1" | "iso-8859-1" => TextEncoding::Latin1,
            "windows-1252" => TextEncoding::Windows1252,
            "shift_jis" | "shift-jis" => TextEncoding::ShiftJis,
            _ => return Err("unsupported text encoding".into()),
        };
        let lines = Self::Open(BufReader::new(file), encoding);
        Ok(Value::Handle("FileLines", Arc::new(Mutex::new(lines))))
    }

    fn next(&mut self, limit: usize) -> Result<Option<String>> {
        let (reader, encoding) = match self {
            Self::Closed => return Err("file stream closed".into()),
            Self::Eof => return Ok(None),
            Self::Open(reader, encoding) => (reader, encoding),
        };
        // Bound input before searching for LF. At most two additional bytes
        // can be consumed for a CRLF terminator, including across buffer fills.
        let mut data = Vec::new();
        if reader.take(limit as u64 + 2).read_until(b'\n', &mut data)? == 0 {
            *self = Self::Eof;
            return Ok(None);
        }
        if data.last() == Some(&b'\n') {
            data.pop();
            if data.last() == Some(&b'\r') {
                data.pop();
            }
        }
        check_text_size(data.len() as u64, limit)?;
        Ok(Some(encoding.decode(data)?))
    }

    fn call(name: &str, stream: &Value, limit: usize) -> Result<Value> {
        let cursor = super::sync::handle::<Mutex<Self>>(stream);
        let mut lines = cursor.try_lock().map_err(|_| "file stream busy")?;
        if name == "Fs.close" {
            *lines = Self::Closed;
            return Ok(Value::Lit(Literal::Unit));
        }
        let (tag, fields) = match lines.next(limit) {
            Ok(Some(line)) => ("Some", vec![string(line)]),
            Ok(None) => ("None", vec![]),
            Err(error) => {
                *lines = Self::Closed;
                return Err(error);
            }
        };
        Value::variant(tag, fields, Span::default()).map_err(|e| e.message.into())
    }
}

// A CSV record ends at an LF outside quotes, so it may span lines. Records
// share the cursor discipline of `Lines`: every alias sees one position and
// the descriptor is dropped on EOF, explicit close or the first error.
enum Records {
    Open {
        reader: BufReader<File>,
        dialect: Dialect,
        index: usize,
    },
    Eof,
    Closed,
}

impl Records {
    fn open(file: File, delimiter: &Value, quote: &Value) -> Result<Value> {
        let (Value::Lit(Literal::Char(delimiter)), Value::Lit(Literal::Char(quote))) =
            (delimiter, quote)
        else {
            unreachable!("checked CSV dialect")
        };
        let dialect = Dialect::new(*delimiter, *quote)?;
        let records = Self::Open {
            reader: BufReader::new(file),
            dialect,
            index: 0,
        };
        Ok(Value::Handle("CsvRecords", Arc::new(Mutex::new(records))))
    }

    fn next(&mut self, limit: usize) -> Result<Option<Value>> {
        let (reader, dialect, index) = match self {
            Self::Closed => return Err("file stream closed".into()),
            Self::Eof => return Ok(None),
            Self::Open {
                reader,
                dialect,
                index,
            } => (reader, *dialect, index),
        };
        // Track RFC 4180 field-start quoting so a stray quote inside an
        // unquoted cell does not swallow following records.
        #[derive(Clone, Copy)]
        enum Scan {
            FieldStart,
            Unquoted,
            Quoted,
            QuotedEnd,
        }
        let quote = dialect.quote();
        let mut delim_buf = [0u8; 4];
        let delim = dialect.delimiter().encode_utf8(&mut delim_buf).as_bytes();
        let mut state = Scan::FieldStart;
        let mut delim_match = 0usize;
        let mut step = |b: u8| -> bool {
            match state {
                Scan::FieldStart => {
                    delim_match = 0;
                    if b == quote {
                        state = Scan::Quoted;
                    } else if b == b'\n' {
                        return true;
                    } else if b == delim[0] {
                        if delim.len() == 1 {
                            state = Scan::FieldStart;
                        } else {
                            delim_match = 1;
                            state = Scan::Unquoted;
                        }
                    } else {
                        state = Scan::Unquoted;
                    }
                }
                Scan::Unquoted => {
                    if b == b'\n' {
                        return true;
                    }
                    if delim.len() == 1 {
                        if b == delim[0] {
                            state = Scan::FieldStart;
                        }
                    } else if b == delim[delim_match] {
                        delim_match += 1;
                        if delim_match == delim.len() {
                            delim_match = 0;
                            state = Scan::FieldStart;
                        }
                    } else {
                        delim_match = usize::from(b == delim[0]);
                    }
                }
                Scan::Quoted => {
                    if b == quote {
                        state = Scan::QuotedEnd;
                    }
                }
                Scan::QuotedEnd => {
                    if b == quote {
                        state = Scan::Quoted;
                    } else if b == b'\n' {
                        return true;
                    } else if b == delim[0] {
                        if delim.len() == 1 {
                            state = Scan::FieldStart;
                        } else {
                            delim_match = 1;
                            state = Scan::Unquoted;
                        }
                    } else {
                        delim_match = 0;
                        state = Scan::Unquoted;
                    }
                }
            }
            false
        };
        const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];
        let mut bom = if *index == 0 { 0 } else { 3 };
        let mut data = Vec::new();
        loop {
            let buffer = reader.fill_buf()?;
            if buffer.is_empty() {
                break;
            }
            let mut used = buffer.len();
            let mut ended = false;
            for (i, &b) in buffer.iter().enumerate() {
                if bom < 3 {
                    if b == BOM[bom] {
                        bom += 1;
                        continue;
                    }
                    let matched = bom;
                    bom = 3;
                    for &prev in &BOM[..matched] {
                        let _ = step(prev);
                    }
                }
                if step(b) {
                    used = i + 1;
                    ended = true;
                    break;
                }
            }
            // At most two further bytes belong to a CRLF terminator, and
            // three more to a leading BOM in the first record.
            let slack = if *index == 0 { 5 } else { 2 };
            if data.len() + used > limit.saturating_add(slack) {
                return Err(format!("CSV record {} exceeds {limit} bytes", *index + 1).into());
            }
            data.extend_from_slice(&buffer[..used]);
            reader.consume(used);
            if ended {
                break;
            }
        }
        if *index == 0 && data.starts_with("\u{feff}".as_bytes()) {
            data.drain(..3);
        }
        if data.is_empty() {
            *self = Self::Eof;
            return Ok(None);
        }
        *index += 1;
        let n = *index;
        let body =
            data.len() - usize::from(data.ends_with(b"\n")) - usize::from(data.ends_with(b"\r\n"));
        if body > limit {
            return Err(format!("CSV record {n} exceeds {limit} bytes").into());
        }
        let text = String::from_utf8(data).map_err(|_| format!("CSV record {n}: invalid UTF-8"))?;
        let record = dialect
            .record(&text)
            .map_err(|e| format!("CSV record {n}: {e}"))?;
        Ok(Some(record))
    }

    fn call(name: &str, stream: &Value, limit: usize) -> Result<Value> {
        let cursor = super::sync::handle::<Mutex<Self>>(stream);
        let mut records = cursor.try_lock().map_err(|_| "file stream busy")?;
        if name == "Fs.close_records" {
            *records = Self::Closed;
            return Ok(Value::Lit(Literal::Unit));
        }
        let (tag, fields) = match records.next(limit) {
            Ok(Some(record)) => ("Some", vec![record]),
            Ok(None) => ("None", vec![]),
            Err(error) => {
                *records = Self::Closed;
                return Err(error);
            }
        };
        Value::variant(tag, fields, Span::default()).map_err(|e| e.message.into())
    }
}

impl Files {
    pub(super) fn open(
        base: &Path,
        read: Option<&Path>,
        create: Option<&Path>,
        modify: Option<&Path>,
    ) -> Result<Self> {
        let open =
            |path: &Path| Dir::open_ambient_dir(base.join(path), cap_std::ambient_authority());
        Ok(Self {
            read: read.map(open).transpose()?,
            create: create.map(open).transpose()?,
            modify: modify.map(open).transpose()?,
            unified: false,
            temp: None,
        })
    }

    /// Open one root and share its handle among the allowed operations, so
    /// the same relative path names the same file for every call.
    pub(super) fn unified(base: &Path, grant: &Grant) -> Result<Self> {
        let mut allowed = [false; 3];
        for name in &grant.allow {
            let slot = match name.as_str() {
                "read" => 0,
                "create" => 1,
                "modify" => 2,
                _ => {
                    return Err(format!(
                        "unknown file permission '{name}'; {}",
                        shiki_syntax::suggest::unknown_value(name, &["read", "create", "modify"])
                    )
                    .into());
                }
            };
            if std::mem::replace(&mut allowed[slot], true) {
                return Err(format!("duplicate file permission '{name}'").into());
            }
        }
        if grant.allow.is_empty() {
            return Err("files.allow must name at least one permission".into());
        }
        let temp = match &grant.temp {
            Some(area) => {
                let path = relative(area).map_err(|_| {
                    "files.temp must be a relative path inside files.root".to_string()
                })?;
                let parts: Vec<_> = path
                    .components()
                    .filter_map(|c| match c {
                        Component::Normal(part) => part.to_str(),
                        _ => None,
                    })
                    .collect();
                Some(Temp {
                    area: parts.join("/"),
                    serial: AtomicU64::new(0),
                })
            }
            None => None,
        };
        let dir = Dir::open_ambient_dir(base.join(&grant.root), cap_std::ambient_authority())?;
        let share = |on: bool| -> Result<Option<Dir>> {
            Ok(if on { Some(dir.try_clone()?) } else { None })
        };
        Ok(Self {
            read: share(allowed[0])?,
            create: share(allowed[1])?,
            modify: share(allowed[2])?,
            unified: true,
            temp,
        })
    }

    // Fs.create_temp_dir, Fs.create_temp_file and Fs.remove_temp. Creating
    // needs create and modify, so every entry can also be cleaned up.
    pub(super) fn temporary(
        &self,
        name: &str,
        args: &[Value],
        temporaries: &Temporaries,
    ) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        let temp = self.temp.as_ref().ok_or_else(denied)?;
        let modify = self.modify.as_ref().ok_or_else(denied)?;
        let mut state = temporaries.0.lock().unwrap_or_else(|e| e.into_inner());
        if name == "Fs.remove_temp" {
            let path: PathBuf = relative(text(&args[0]))?
                .components()
                .filter(|c| !matches!(c, Component::CurDir))
                .collect();
            let index = state
                .entries
                .iter()
                .position(|entry| {
                    let normalized: PathBuf = Path::new(entry)
                        .components()
                        .filter(|c| !matches!(c, Component::CurDir))
                        .collect();
                    normalized == path
                })
                .ok_or("expected a path returned by Fs.create_temp_dir or Fs.create_temp_file")?;
            remove_entry(modify, &state.entries[index])?;
            state.entries.remove(index);
            return Ok(Value::Lit(Literal::Unit));
        }
        let create = self.create.as_ref().ok_or_else(denied)?;
        let directory = name == "Fs.create_temp_dir";
        let prefix = name_part(text(&args[0]), "prefix", 64)?;
        let suffix = if directory {
            ""
        } else {
            name_part(text(&args[1]), "suffix", 32)?
        };
        if state.entries.len() >= TEMP_ENTRIES {
            return Err("too many temporary entries (4096)".into());
        }
        if state.root.is_none() {
            state.root = Some(modify.try_clone()?);
        }
        let mut private = cap_std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use cap_std::fs::DirBuilderExt;
            private.mode(0o700);
        }
        if !temp.area.is_empty() {
            private.recursive(true);
            create.create_dir_with(&temp.area, &private)?;
            private.recursive(false);
            if !create.metadata(&temp.area)?.is_dir() {
                return Err("files.temp is not a directory".into());
            }
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        for _ in 0..TEMP_ATTEMPTS {
            let serial = temp.serial.fetch_add(1, Ordering::Relaxed) + 1;
            let leaf = format!("{prefix}{serial}{suffix}");
            let entry = if temp.area.is_empty() {
                leaf
            } else {
                format!("{}/{leaf}", temp.area)
            };
            let made = if directory {
                create.create_dir_with(&entry, &private)
            } else {
                create.open_with(&entry, &options).map(drop)
            };
            match made {
                Ok(()) => {
                    state.entries.push(entry.clone());
                    return Ok(string(entry));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err("no free temporary name after 1024 attempts".into())
    }

    // Replace a regular file atomically: write a sibling temporary file and
    // rename it over the target. A failure leaves the original untouched.
    fn replace(&self, name: &str, path: &Path, contents: &[u8], limit: usize) -> Result<()> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        let modify = self.modify.as_ref().ok_or_else(denied)?;
        if path.to_str().is_some_and(|s| s.ends_with('/')) {
            return Err(format!("is a directory: {}", path.display()).into());
        }
        let file_name = path
            .file_name()
            .ok_or("cannot modify the granted root")?
            .to_str()
            .ok_or("file name is not UTF-8")?;
        if contents.len() > limit {
            return Err(if name == "Fs.replace_text" {
                check_text_size(contents.len() as u64, limit).unwrap_err()
            } else {
                "byte limit exceeded".into()
            });
        }
        // The replacement keeps the permissions of the file it replaces.
        let permissions = match inspect(modify, path) {
            Ok(meta) if meta.is_file() => Some(meta.permissions()),
            Ok(_) => return Err("expected a regular file".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Creating through replace needs both grants on the same root.
                if !self.unified || self.create.is_none() {
                    return Err(denied());
                }
                if asks_directory(path) {
                    return Err(e.into());
                }
                None
            }
            Err(e) => return Err(e.into()),
        };
        // A stale temporary file (for example after PID reuse) is never ours:
        // pick another name instead of overwriting or later removing it.
        let mut attempt = 0;
        let (temporary, mut file) = loop {
            let serial = REPLACEMENTS.fetch_add(1, Ordering::Relaxed);
            let temporary = path.with_file_name(format!(
                ".{file_name}.{}-{serial}.shiki-tmp",
                std::process::id()
            ));
            match modify.open_with(&temporary, OpenOptions::new().write(true).create_new(true)) {
                Ok(file) => break (temporary, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                    attempt += 1;
                }
                Err(e) => return Err(e.into()),
            }
        };
        // Only the file created above is removed on failure.
        let written = (|| -> Result<()> {
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            file.write_all(contents)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            modify.rename(&temporary, modify, path)?;
            Ok(())
        })();
        if written.is_err() {
            let _ = modify.remove_file(&temporary);
        }
        written
    }

    pub(super) fn call(&self, name: &str, args: &[Value], limit: usize) -> Result<Value> {
        if matches!(name, "Fs.next" | "Fs.close") {
            return Lines::call(name, &args[0], limit);
        }
        if matches!(name, "Fs.next_record" | "Fs.close_records") {
            return Records::call(name, &args[0], limit);
        }
        if matches!(name, "Fs.read_at" | "Fs.seek" | "Fs.position") {
            return super::io::random_access(name, args, limit.min(standard::BYTE_LIMIT));
        }
        if matches!(name, "Fs.replace_text" | "Fs.replace_bytes") {
            let path = relative(text(&args[0]))?;
            let contents = if name == "Fs.replace_text" {
                text(&args[1]).as_bytes().to_vec()
            } else {
                standard::bytes(&args[1])?
            };
            let limit = if name == "Fs.replace_bytes" {
                limit.min(standard::BYTE_LIMIT)
            } else {
                limit
            };
            self.replace(name, path, &contents, limit)?;
            return Ok(Value::Lit(Literal::Unit));
        }
        let dir = match name {
            "Fs.lines" | "Fs.csv" | "Fs.read_text" | "Fs.read_bytes" | "Fs.list" | "Fs.exists"
            | "Fs.metadata" | "Fs.open_reader" => &self.read,
            "Fs.remove" | "Fs.rename" | "Fs.append_text" | "Fs.append_writer" | "Fs.write_at" => {
                &self.modify
            }
            "Fs.create_dir" | "Fs.write_text" | "Fs.write_bytes" | "Fs.create_writer" => {
                &self.create
            }
            _ => unreachable!(),
        }
        .as_ref()
        .ok_or_else(|| -> Error { format!("permission denied: {name}").into() })?;
        let path = relative(text(&args[0]))?;
        match name {
            "Fs.exists" => {
                let found = match inspect(dir, path) {
                    Ok(_) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => return Err(e.into()),
                };
                return Ok(Value::Lit(Literal::Bool(found)));
            }
            "Fs.metadata" => {
                let meta = inspect(dir, path)?;
                let kind = if meta.is_file() {
                    "file"
                } else if meta.is_dir() {
                    "directory"
                } else if meta.file_type().is_symlink() {
                    "symlink"
                } else {
                    "other"
                };
                let modified = meta.modified()?.into_std();
                let millis = match modified.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => i64::try_from(d.as_millis())?,
                    Err(e) => -i64::try_from(e.duration().as_millis())?,
                };
                return Value::record(
                    crate::types::FILE_METADATA,
                    [
                        ("kind".into(), string(kind.into())),
                        ("size".into(), int(meta.len().try_into()?)),
                        ("modified_ms".into(), int(millis)),
                    ]
                    .into(),
                    Span::default(),
                )
                .map_err(|e| e.message.into());
            }
            "Fs.remove" | "Fs.rename" | "Fs.append_text" => {
                if path.file_name().is_none() {
                    return Err("cannot modify the granted root".into());
                }
                let meta = inspect(dir, path)?;
                if !meta.is_dir() && !meta.is_file() {
                    return Err("expected a regular file or directory".into());
                }
                match name {
                    "Fs.rename" => {
                        let destination = relative(text(&args[1]))?;
                        if destination.file_name().is_none() {
                            return Err("cannot modify the granted root".into());
                        }
                        rename(dir, path, destination)?;
                    }
                    "Fs.remove" if meta.is_dir() => remove_dir(dir, path)?,
                    "Fs.remove" => dir.remove_file(path)?,
                    _ => {
                        if !meta.is_file() {
                            return Err("expected a regular file".into());
                        }
                        let contents = text(&args[1]);
                        let mut file = dir.open_with(path, OpenOptions::new().append(true))?;
                        let stat = file.metadata()?;
                        if !stat.is_file() {
                            return Err("expected a regular file".into());
                        }
                        check_text_size(stat.len().saturating_add(contents.len() as u64), limit)?;
                        file.write_all(contents.as_bytes())?;
                        file.flush()?;
                    }
                }
            }
            "Fs.append_writer" => {
                if path.file_name().is_none() {
                    return Err("cannot modify the granted root".into());
                }
                if !inspect(dir, path)?.is_file() {
                    return Err("expected a regular file".into());
                }
                let file = dir.open_with(path, OpenOptions::new().append(true))?;
                let stat = file.metadata()?;
                if !stat.is_file() {
                    return Err("expected a regular file".into());
                }
                return Ok(super::io::Writer::handle(file, true, limit));
            }
            "Fs.write_at" => {
                let data = standard::bytes(&args[2])?;
                if data.len() > limit {
                    return Err("byte limit exceeded".into());
                }
                let Some(leaf) = path.file_name() else {
                    return Err("cannot modify the granted root".into());
                };
                let dir = unlinked_parent(dir, path)?;
                if !unlinked(&dir, leaf, asks_directory(path))?.is_file() {
                    return Err("expected a regular file".into());
                }
                let file = dir.open_with(leaf, OpenOptions::new().write(true))?;
                if !file.metadata()?.is_file() {
                    return Err("expected a regular file".into());
                }
                super::io::write_at(file, args[1].integer(), &data, limit)?;
            }
            "Fs.create_writer" => {
                let file = create_file(dir, path)?;
                return Ok(super::io::Writer::handle(file, false, limit));
            }
            "Fs.read_text" | "Fs.read_bytes" | "Fs.lines" | "Fs.csv" | "Fs.open_reader" => {
                if !inspect(dir, path)?.is_file() {
                    return Err("expected a regular file".into());
                }
                let file = dir.open(path)?;
                if !file.metadata()?.is_file() {
                    return Err("expected a regular file".into());
                }
                if name == "Fs.lines" {
                    return Lines::open(file, args.get(1));
                }
                if name == "Fs.open_reader" {
                    return Ok(super::io::Reader::handle(file));
                }
                if name == "Fs.csv" {
                    return Records::open(file, &args[1], &args[2]);
                }
                if name == "Fs.read_bytes" {
                    let limit = limit.min(standard::BYTE_LIMIT);
                    let mut bytes = Vec::new();
                    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
                    if bytes.len() > limit {
                        return Err("byte limit exceeded".into());
                    }
                    return standard::array(bytes).map_err(Into::into);
                }
                return read_text(file, limit).map(string);
            }
            "Fs.write_bytes" => {
                let contents = standard::bytes(&args[1])?;
                if contents.len() > limit {
                    return Err("byte limit exceeded".into());
                }
                let mut file = create_file(dir, path)?;
                file.write_all(&contents)?;
                file.flush()?;
            }
            "Fs.write_text" => {
                let contents = text(&args[1]);
                check_text_size(contents.len() as u64, limit)?;
                let mut file = create_file(dir, path)?;
                file.write_all(contents.as_bytes())?;
                file.flush()?;
            }
            "Fs.create_dir" => create_dir(dir, path)?,
            "Fs.list" => {
                let mut entries = Vec::new();
                for entry in dir.read_dir(path)? {
                    if entries.len() >= ENTRIES {
                        return Err("directory exceeds 16384 entries".into());
                    }
                    entries.push(
                        entry?
                            .file_name()
                            .into_string()
                            .map_err(|_| "file name is not UTF-8")?,
                    );
                }
                entries.sort();
                return strings(entries);
            }
            _ => unreachable!(),
        }
        Ok(Value::Lit(Literal::Unit))
    }
}

fn relative(raw: &str) -> Result<&Path> {
    let path = Path::new(raw);
    if raw.is_empty()
        || raw.contains(['\\', ':', '\0'])
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err("expected a relative path inside the granted directory".into());
    }
    Ok(path)
}
