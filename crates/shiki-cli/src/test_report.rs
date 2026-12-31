//! Engine-independent test metadata, outcomes and ADR 0087 reports.
use serde_json::{Value, json};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) const DEFAULT_TIMEOUT_MS: u32 = 10_000;

#[derive(Default)]
#[cfg_attr(
    not(target_family = "wasm"),
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub(crate) struct Case {
    pub id: usize,
    pub name: String,
    pub key: String,
    pub span: Span,
    pub case: Option<usize>,
    pub arguments: Option<String>,
    pub snapshot: bool,
    #[cfg(not(target_family = "wasm"))]
    pub timeout_ms: Option<u32>,
    #[cfg(not(target_family = "wasm"))]
    pub ignore: bool,
    #[cfg(not(target_family = "wasm"))]
    pub skip: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Snapshot {
    Matched,
    Written,
    Updated,
}

impl Snapshot {
    fn name(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Written => "written",
            Self::Updated => "updated",
        }
    }
}

pub(crate) struct Outcome<'p> {
    pub case: &'p Case,
    /// None for a test that the selection skipped.
    pub ran: Option<Ran>,
}

pub(crate) struct Ran {
    pub duration: Duration,
    pub output: Vec<u8>,
    pub stderr: Vec<u8>,
    pub snapshot: Option<Snapshot>,
    pub failure: Option<Failure>,
}

pub(crate) struct Failure {
    pub diagnostic: Diagnostic,
    /// Line diff of a snapshot mismatch, expected first.
    pub diff: Vec<String>,
}

pub(crate) fn io_error(path: &Path, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        "SHK-I001",
        Span::default(),
        format!("{}: {e}", path.display()),
    )
}

/// A source file that exists on disk. Standard modules and registry
/// snapshots have no file, so snapshots, coverage and watch mode leave them
/// out.
pub(crate) fn local(path: &str) -> bool {
    Path::new(path).is_file()
}

/// Replace `path` atomically with a temporary file in the same directory,
/// so that an interrupted write never truncates the previous contents.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(not(target_family = "wasm"))]
    {
        let mut file = crate::output_file(dir, 0o666)?;
        file.write_all(bytes)?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
    #[cfg(target_family = "wasm")]
    {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let temp = dir.join(format!(".{name}.tmp"));
        let result = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .and_then(|mut file| file.write_all(bytes))
            .and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

fn milliseconds(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

/// The one JSON document of `test --list --format json`. A workspace run
/// collects it with the results of the other members.
pub(crate) fn print_list(rows: Vec<Value>) {
    let value = json!({"schemaVersion":1,"event":"list","tests":rows});
    #[cfg(not(target_family = "wasm"))]
    if crate::json_capture::set_test_summary(value.clone()) {
        return;
    }
    println!("{value}");
}

pub(crate) fn summary(outcomes: &[Outcome<'_>], sources: &[(String, String)], json: bool) {
    let ran = outcomes
        .iter()
        .filter_map(|o| o.ran.as_ref().map(|r| (o.case, r)));
    let failures: Vec<&str> = ran
        .clone()
        .filter(|(_, r)| r.failure.is_some())
        .map(|(c, _)| c.name.as_str())
        .collect();
    let passed = ran.clone().count() - failures.len();
    let skipped = outcomes.len() - ran.clone().count();
    let snapshots = |status| {
        ran.clone()
            .filter(|(_, r)| r.snapshot == Some(status))
            .count()
    };
    if json {
        let tests: Vec<Value> = outcomes
            .iter()
            .map(|o| {
                let (path, source) = &sources[o.case.span.file];
                let (line, _) = crate::host_source::location(path, source, o.case.span);
                let mut value = json!({"event":"test", "id":o.case.id, "name": o.case.name, "file": path, "line": line});
                match &o.ran {
                    None => value["status"] = json!("skipped"),
                    Some(r) => {
                        value["status"] = json!(if r.failure.is_some() {
                            "failed"
                        } else {
                            "passed"
                        });
                        value["durationMs"] = json!(milliseconds(r.duration));
                        value["stdout"] = json!(String::from_utf8_lossy(&r.output));
                        value["stderr"] = json!(String::from_utf8_lossy(&r.stderr));
                        if let Some(s) = r.snapshot {
                            value["snapshot"] = json!(s.name());
                        }
                    }
                }
                if let Some(i) = o.case.case {
                    value["case"] = json!(i);
                }
                value
            })
            .collect();
        let mut value = json!({"schemaVersion":1,"event":"summary","passed":passed,"skipped":skipped,"tests":tests});
        if !failures.is_empty() {
            value["failed"] = json!(failures.len());
            value["failures"] = json!(failures);
        }
        #[cfg(not(target_family = "wasm"))]
        if crate::json_capture::set_test_summary(value.clone()) {
            return;
        }
        // Failures are diagnostics on stderr. The summary is the result, so
        // stdout is one JSON document as for doc, lint and bench.
        println!("{value}");
        return;
    }
    // Edition 2026 wording first; new counts follow after semicolons so
    // that they never read as one more failed test name.
    if outcomes.is_empty() {
        eprintln!("no tests found; mark a function with @test");
        return;
    }
    let mut line = format!("{passed} test(s) passed");
    if !failures.is_empty() {
        line += &format!(", {} failed: {}", failures.len(), failures.join(", "));
    }
    if skipped > 0 {
        line += &format!("; {skipped} skipped");
    }
    for status in [Snapshot::Written, Snapshot::Updated] {
        let n = snapshots(status);
        if n > 0 {
            line += &format!("; {n} snapshot(s) {}", status.name());
        }
    }
    eprintln!("{line}");
}

/// Snapshot files: `__snapshots__/<stem>.snap.json` beside each test
/// source. Each snapshot is stored as its lines so that a change shows up
/// as a line change in review, and `split('\n')`/`join` round-trips exactly.
/// Entries are keyed by [`Case::key`], the test's name in its own file.
#[derive(Default)]
pub(crate) struct Snapshots {
    files: BTreeMap<PathBuf, SnapshotFile>,
}

struct SnapshotFile {
    /// `Err` when the file cannot be used; its tests fail closed and the
    /// file is never replaced.
    entries: Result<BTreeMap<String, String>, String>,
    changed: bool,
}

pub(crate) fn snapshot_path(source: &str) -> PathBuf {
    let path = Path::new(source);
    let stem = path
        .file_stem()
        .map_or_else(|| "tests".into(), |s| s.to_string_lossy().into_owned());
    path.parent()
        .unwrap_or(Path::new("."))
        .join("__snapshots__")
        .join(format!("{stem}.snap.json"))
}

/// Which of the source directories `packages` holds `file`. The innermost
/// one does, since one package may sit inside another. The directories are
/// canonical, but `file` can be relative or lead through a symbolic link.
pub(crate) fn innermost<'a>(
    file: impl AsRef<Path>,
    packages: impl IntoIterator<Item = &'a Path>,
) -> Option<usize> {
    let file = file.as_ref();
    let real = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    packages
        .into_iter()
        .enumerate()
        .filter(|(_, src)| file.starts_with(src) || real.starts_with(src))
        .max_by_key(|(_, src)| src.components().count())
        .map(|(id, _)| id)
}

/// Whether `file` is part of the package under test. `packages` holds the
/// source directory of each package in the graph and whether it is the one
/// under test. A file outside all of them, such as a bundled module, belongs
/// to no dependency.
pub(crate) fn owned<'a>(file: &str, packages: impl IntoIterator<Item = (&'a Path, bool)>) -> bool {
    let (sources, selected): (Vec<_>, Vec<_>) = packages.into_iter().unzip();
    innermost(file, sources).is_none_or(|id| selected[id])
}

/// The snapshot keys that the plan declares for each local source file,
/// including files whose snapshot tests were all removed. The plan says
/// nothing about a file that is not `covered`, so its snapshots stay.
pub(crate) fn declared_snapshots(
    plan: &[Case],
    sources: &[(String, String)],
    covered: impl Fn(&str) -> bool,
) -> BTreeMap<PathBuf, BTreeSet<String>> {
    let mut declared = BTreeMap::new();
    for (file, (path, _)) in sources.iter().enumerate() {
        if !local(path) || !covered(path) {
            continue;
        }
        let keys = plan
            .iter()
            .filter(|c| c.snapshot && c.span.file == file)
            .map(|c| c.key.clone());
        declared
            .entry(snapshot_path(path))
            .or_insert_with(BTreeSet::new)
            .extend(keys);
    }
    declared
}

/// Whether `path` exists as a plain directory (or a plain file). Symbolic
/// links and other kinds of files are errors: they are neither read nor
/// replaced.
fn plain(path: &Path, directory: bool) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "{} is a symbolic link, which snapshots do not follow",
            path.display()
        )),
        Ok(m) if (directory && m.is_dir()) || (!directory && m.is_file()) => Ok(true),
        Ok(_) => Err(format!(
            "{} is not a {}",
            path.display(),
            if directory {
                "directory"
            } else {
                "regular file"
            }
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn snapshot_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn read_snapshots(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !plain(snapshot_dir(path), true)? || !plain(path, false)? {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if value["schemaVersion"] != json!(1) {
        return Err("expected schemaVersion 1".into());
    }
    let Some(entries) = value["snapshots"].as_object() else {
        return Err("expected a snapshots object".into());
    };
    let mut out = BTreeMap::new();
    for (name, lines) in entries {
        let lines = lines
            .as_array()
            .and_then(|lines| lines.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
            .ok_or_else(|| format!("snapshot '{name}' is not an array of lines"))?;
        out.insert(name.clone(), lines.join("\n"));
    }
    Ok(out)
}

/// Replace a snapshot file, or remove it once it has no entries left.
fn write_snapshots(path: &Path, entries: &BTreeMap<String, String>) -> Fallible<()> {
    let dir = snapshot_dir(path);
    let invalid = |e: String| io_error(path, e);
    let exists = plain(dir, true).map_err(invalid)? && plain(path, false).map_err(invalid)?;
    if entries.is_empty() {
        if exists {
            fs::remove_file(path).map_err(|e| io_error(path, e))?;
            // Only an empty directory is removed.
            let _ = fs::remove_dir(dir);
        }
        return Ok(());
    }
    if !plain(dir, true).map_err(invalid)? {
        fs::create_dir(dir).map_err(|e| io_error(dir, e))?;
    }
    let snapshots: serde_json::Map<String, Value> = entries
        .iter()
        .map(|(name, text)| (name.clone(), json!(text.split('\n').collect::<Vec<_>>())))
        .collect();
    let text = serde_json::to_string_pretty(&json!({"schemaVersion":1,"snapshots":snapshots}))
        .expect("snapshot JSON")
        + "\n";
    replace(path, text.as_bytes()).map_err(|e| io_error(path, e))
}

impl Snapshots {
    fn file(&mut self, path: PathBuf) -> &mut SnapshotFile {
        self.files
            .entry(path)
            .or_insert_with_key(|path| SnapshotFile {
                entries: read_snapshots(path),
                changed: false,
            })
    }

    pub fn check(
        &mut self,
        path: PathBuf,
        case: &Case,
        actual: &str,
        update: bool,
    ) -> Result<Snapshot, Failure> {
        let fail = |message: String, diff| {
            Err(Failure {
                diagnostic: Diagnostic::new("SHK-R003", case.span, message),
                diff,
            })
        };
        let file = self.file(path.clone());
        let entries = match &mut file.entries {
            Ok(entries) => entries,
            Err(e) => {
                return fail(
                    format!("cannot use snapshot file {}: {e}", path.display()),
                    vec![],
                );
            }
        };
        match entries.get(&case.key) {
            Some(expected) if expected == actual => Ok(Snapshot::Matched),
            Some(expected) if !update => fail(
                format!(
                    "snapshot '{}' does not match {}; run with --update-snapshots to accept the new text",
                    case.key,
                    path.display()
                ),
                diff(expected, actual),
            ),
            previous => {
                let status = if previous.is_some() {
                    Snapshot::Updated
                } else {
                    Snapshot::Written
                };
                entries.insert(case.key.clone(), actual.to_owned());
                file.changed = true;
                Ok(status)
            }
        }
    }

    /// Write the changed files. With the declared keys of an update over
    /// every test, also drop the entries of tests that no longer exist.
    pub fn save(&mut self, declared: Option<&BTreeMap<PathBuf, BTreeSet<String>>>) -> Fallible<()> {
        for (path, keys) in declared.into_iter().flatten() {
            let file = self.file(path.clone());
            if let Ok(entries) = &mut file.entries {
                let before = entries.len();
                entries.retain(|key, _| keys.contains(key));
                file.changed |= entries.len() != before;
            }
        }
        for (path, file) in &self.files {
            if let (Ok(entries), true) = (&file.entries, file.changed) {
                write_snapshots(path, entries)?;
            }
        }
        Ok(())
    }
}

/// A line diff of two texts: `- ` expected only, `+ ` actual only and
/// `  ` shared lines, with long shared runs shortened to `...`.
fn diff(expected: &str, actual: &str) -> Vec<String> {
    let a: Vec<&str> = expected.split('\n').collect();
    let b: Vec<&str> = actual.split('\n').collect();
    let (n, m) = (a.len(), b.len());
    if n.saturating_mul(m) > 4_000_000 {
        return a
            .iter()
            .map(|l| format!("- {l}"))
            .chain(b.iter().map(|l| format!("+ {l}")))
            .collect();
    }
    let width = m + 1;
    let mut lcs = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut lines = vec![];
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            lines.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if j == m || i < n && lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            lines.push(('-', a[i]));
            i += 1;
        } else {
            lines.push(('+', b[j]));
            j += 1;
        }
    }
    const CONTEXT: usize = 2;
    let near = |k: usize| {
        lines[k.saturating_sub(CONTEXT)..(k + CONTEXT + 1).min(lines.len())]
            .iter()
            .any(|(tag, _)| *tag != ' ')
    };
    let mut out = vec![];
    let mut elided = false;
    for (k, (tag, text)) in lines.iter().enumerate() {
        if *tag == ' ' && !near(k) {
            if !elided {
                out.push("  ...".to_owned());
                elided = true;
            }
            continue;
        }
        elided = false;
        // An empty line keeps its marker but no trailing space.
        out.push(if text.is_empty() {
            tag.to_string().trim().to_owned()
        } else {
            format!("{tag} {text}")
        });
    }
    out
}

fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            // XML 1.0 cannot carry other control characters, even escaped.
            c if (c as u32) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

fn seconds(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// JUnit XML: one `<testsuite>` per source file in plan order.
pub(crate) fn junit(outcomes: &[Outcome<'_>], sources: &[(String, String)]) -> String {
    let mut files: Vec<usize> = vec![];
    for o in outcomes {
        if !files.contains(&o.case.span.file) {
            files.push(o.case.span.file);
        }
    }
    let count = |items: &[&Outcome<'_>]| {
        let failures = items
            .iter()
            .filter(|o| o.ran.as_ref().is_some_and(|r| r.failure.is_some()))
            .count();
        let skipped = items.iter().filter(|o| o.ran.is_none()).count();
        let time: Duration = items
            .iter()
            .filter_map(|o| o.ran.as_ref().map(|r| r.duration))
            .sum();
        format!(
            "tests=\"{}\" failures=\"{failures}\" errors=\"0\" skipped=\"{skipped}\" time=\"{}\"",
            items.len(),
            seconds(time)
        )
    };
    let all: Vec<&Outcome<'_>> = outcomes.iter().collect();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"shiki test\" {}>\n",
        count(&all)
    );
    for file in files {
        let (path, source) = &sources[file];
        let items: Vec<&Outcome<'_>> = outcomes
            .iter()
            .filter(|o| o.case.span.file == file)
            .collect();
        out += &format!("  <testsuite name=\"{}\" {}>\n", xml(path), count(&items));
        let class = Path::new(path)
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        for o in items {
            let case = o.case;
            // The declaring module (the file's stem for the entry) and the
            // groups, outermost first; the name is the function and case.
            let module = case
                .name
                .strip_suffix(&case.key)
                .unwrap_or("")
                .trim_end_matches('.');
            let module = if module.is_empty() {
                class.as_str()
            } else {
                module
            };
            let mut path_parts = case.key.split('/');
            let name = path_parts.next_back().unwrap_or(&case.key);
            let classname = std::iter::once(module)
                .chain(path_parts)
                .collect::<Vec<_>>()
                .join(".");
            let (line, _) = crate::host_source::location(path, source, case.span);
            let head = format!(
                "    <testcase name=\"{}\" classname=\"{}\" file=\"{}\" line=\"{line}\"",
                xml(name),
                xml(&classname),
                xml(path)
            );
            let Some(r) = &o.ran else {
                out += &format!("{head}>\n      <skipped/>\n    </testcase>\n");
                continue;
            };
            out += &format!("{head} time=\"{}\">\n", seconds(r.duration));
            if let Some(f) = &r.failure {
                let d = &f.diagnostic;
                let (fpath, fsource) = &sources[d.span.file];
                let (l, c) = crate::host_source::location(fpath, fsource, d.span);
                let mut body = format!("{fpath}:{l}:{c}: error[{}]: {}", d.code, d.message);
                if let Some(arguments) = &case.arguments {
                    body += &format!("\ncase {arguments}");
                }
                for line in &f.diff {
                    body += &format!("\n{line}");
                }
                out += &format!(
                    "      <failure message=\"{}\" type=\"{}\">{}</failure>\n",
                    xml(&d.message),
                    xml(d.code),
                    xml(&body)
                );
            }
            if !r.output.is_empty() {
                out += &format!(
                    "      <system-out>{}</system-out>\n",
                    xml(&String::from_utf8_lossy(&r.output))
                );
            }
            if !r.stderr.is_empty() {
                out += &format!(
                    "      <system-err>{}</system-err>\n",
                    xml(&String::from_utf8_lossy(&r.stderr))
                );
            }
            out += "    </testcase>\n";
        }
        out += "  </testsuite>\n";
    }
    out + "</testsuites>\n"
}

/// Active failed-test record subdirectory name inside the test cache base.
#[cfg(not(target_family = "wasm"))]
pub(crate) const CACHE_DIR: &str = "test-v1";

/// Resolve the failed-test cache base directory without creating directories
/// (ADR 0087): `SHIKI_TEST_CACHE`, else `LOCALAPPDATA` (Windows) /
/// `XDG_CACHE_HOME` (Unix), else `~/.cache`, joined with `shiki`.
/// A relative value such as `off` disables the record.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn cache_base() -> Option<PathBuf> {
    let base = match std::env::var_os("SHIKI_TEST_CACHE") {
        Some(value) => PathBuf::from(value),
        None => std::env::var_os(if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_CACHE_HOME"
        })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".cache")))?
        .join("shiki"),
    };
    base.is_absolute().then_some(base)
}

/// The failed-test record behind `--failed`: JSON in the user cache, never
/// beside the sources. Like the native build cache it has 256 slots chosen
/// by the entry path's SHA-256; a collision evicts the other entry's record.
#[cfg(not(target_family = "wasm"))]
pub(crate) mod state {
    use super::{Outcome, io_error};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use shiki_syntax::{Diagnostic, Fallible, Span};
    use std::{
        collections::BTreeSet,
        fs,
        path::{Path, PathBuf},
    };

    pub struct Record {
        path: PathBuf,
        entry: String,
    }

    /// `$SHIKI_TEST_CACHE/test-v1`, else `shiki/test-v1` in the user cache
    /// directory. A relative value such as `off` disables the record.
    pub fn path(entry: &Path) -> Option<Record> {
        let base = super::cache_base()?;
        // A directory without shiki.toml has no entry file: its record is
        // keyed by the directory, through a name no file has
        // (`DIR/(directory)`).
        let entry = match fs::canonicalize(entry) {
            Ok(entry) => entry,
            Err(_) => fs::canonicalize(entry.parent()?)
                .ok()?
                .join(entry.file_name()?),
        }
        .display()
        .to_string();
        let slot = Sha256::digest(entry.as_bytes())[0];
        Some(Record {
            path: base.join(super::CACHE_DIR).join(format!("{slot:02x}.json")),
            entry,
        })
    }

    /// The recorded failures, or `None` without a record for this entry. A
    /// damaged record is an error rather than an empty selection.
    pub fn read(record: &Record) -> Fallible<Option<BTreeSet<String>>> {
        let path = &record.path;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(path, e)),
        };
        let damaged = || {
            Diagnostic::new(
                "SHK-I001",
                Span::default(),
                format!(
                    "{}: damaged failed-test record; delete it and run the tests again",
                    path.display()
                ),
            )
        };
        let value: Value = serde_json::from_str(&text).map_err(|_| damaged())?;
        if value["schemaVersion"] != json!(1) || !value["entry"].is_string() {
            return Err(damaged());
        }
        if value["entry"] != json!(record.entry) {
            return Ok(None);
        }
        value["failed"]
            .as_array()
            .and_then(|names| {
                names
                    .iter()
                    .map(|n| n.as_str().map(str::to_owned))
                    .collect::<Option<BTreeSet<_>>>()
            })
            .map(Some)
            .ok_or_else(damaged)
    }

    /// Keep earlier failures of tests that did not run, replace the status
    /// of those that did and forget tests that no longer exist.
    pub fn update(record: &Record, outcomes: &[Outcome<'_>], json: bool) {
        let previous = read(record).ok().flatten().unwrap_or_default();
        let names: BTreeSet<&str> = outcomes.iter().map(|o| o.case.name.as_str()).collect();
        let mut failed: BTreeSet<String> = previous
            .into_iter()
            .filter(|n| names.contains(n.as_str()))
            .collect();
        for o in outcomes {
            if let Some(r) = &o.ran {
                if r.failure.is_some() {
                    failed.insert(o.case.name.clone());
                } else {
                    failed.remove(&o.case.name);
                }
            }
        }
        let text = json!({"schemaVersion":1,"entry":record.entry,"failed":failed}).to_string();
        let path = &record.path;
        let result = fs::create_dir_all(path.parent().expect("record directory"))
            .and_then(|()| super::replace(path, text.as_bytes()));
        if let Err(e) = result {
            let message = format!("could not record failed tests in {}: {e}", path.display());
            if json {
                let val = json!({"schemaVersion":1,"severity":"warning","message":message});
                if !crate::json_capture::push_diagnostic(val.clone()) {
                    eprintln!("{val}");
                }
            } else {
                eprintln!("warning: {message}");
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ownership_sees_through_links_and_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        // The dependency sits inside the package that uses it.
        let (app, dep) = (root.join("app/src"), root.join("app/src/dep/src"));
        fs::create_dir_all(&dep).unwrap();
        fs::write(app.join("main.shiki"), "").unwrap();
        fs::write(dep.join("lib.shiki"), "").unwrap();
        std::os::unix::fs::symlink(root.join("app"), root.join("link")).unwrap();
        let owned = |file: PathBuf| {
            let packages = [(app.as_path(), true), (dep.as_path(), false)];
            super::owned(&file.display().to_string(), packages)
        };
        for app in [
            app.clone(),
            root.join("link/src"),
            root.join("link/../app/src"),
        ] {
            assert!(owned(app.join("main.shiki")), "{app:?}");
            assert!(!owned(app.join("dep/src/lib.shiki")), "{app:?}");
        }
        assert!(owned("std/math.shiki".into()));
    }
}
