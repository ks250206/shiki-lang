//! `shiki test` (ADR 0087): selection, snapshots, text/JSON/JUnit reports,
//! the failed-test record, LCOV line coverage and watch mode.
//!
//! Without the new options and attributes the output is unchanged from
//! Edition 2026: every failure, then one summary line on stderr.
use serde_json::{Value, json};
use shiki_interpreter::{Checked, TestCase, TestOptions};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

/// Options that only `shiki test` accepts.
/// A test that never returns fails after this long instead of hanging the run.
pub(crate) const DEFAULT_TIMEOUT_MS: u32 = 10_000;

#[derive(Default)]
pub(crate) struct Options {
    /// Run tests whose reported name contains this text.
    pub filter: Option<String>,
    /// Accept new snapshot text instead of failing on a mismatch.
    pub update: bool,
    /// Write a JUnit XML report to this file.
    pub junit: Option<PathBuf>,
    /// The timeout of each test and hook invocation without
    /// `@test(timeout_ms = N)`; [`DEFAULT_TIMEOUT_MS`] when not given.
    pub timeout_ms: Option<u32>,
    /// Run only the tests that failed in the previous recorded run.
    #[cfg(not(target_family = "wasm"))]
    pub failed: bool,
    /// Re-run after a loaded source file changes.
    #[cfg(not(target_family = "wasm"))]
    pub watch: bool,
    /// Write LCOV line coverage to this file.
    #[cfg(not(target_family = "wasm"))]
    pub lcov: Option<PathBuf>,
    /// Stream every test's output as it runs instead of showing only the
    /// output of failed tests.
    pub no_capture: bool,
}

impl Options {
    /// Whether any test-only option was given. `--watch` also works for
    /// run and check, so it is not one.
    pub fn any(&self) -> bool {
        let common =
            self.filter.is_some() || self.update || self.junit.is_some() || self.no_capture;
        #[cfg(not(target_family = "wasm"))]
        return common || self.failed || self.lcov.is_some();
        #[cfg(target_family = "wasm")]
        common
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Snapshot {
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

struct Outcome<'p> {
    case: &'p TestCase,
    /// None for a test that the selection skipped.
    ran: Option<Ran>,
}

struct Ran {
    duration: Duration,
    output: Vec<u8>,
    snapshot: Option<Snapshot>,
    failure: Option<Failure>,
}

struct Failure {
    diagnostic: Diagnostic,
    /// Line diff of a snapshot mismatch, expected first.
    diff: Vec<String>,
}

/// Writes test output through and keeps a copy for the JUnit report.
struct Tee<'a> {
    out: &'a mut dyn Write,
    copy: Option<&'a mut Vec<u8>>,
}

impl Write for Tee<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.out.write(bytes)?;
        if let Some(copy) = &mut self.copy {
            copy.extend_from_slice(&bytes[..n]);
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn io_error(path: &Path, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        "SHK-I001",
        Span::default(),
        format!("{}: {e}", path.display()),
    )
}

/// A source file that exists on disk. Standard modules and registry
/// snapshots have no file, so snapshots, coverage and watch mode leave them
/// out.
fn local(path: &str) -> bool {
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

/// Run the selected tests and report them. `Err` is a load-time problem of
/// the run itself, such as an unwritable report file.
pub(crate) fn run(
    checked: &Checked<'_>,
    sources: &[(String, String)],
    entry: &Path,
    json: bool,
    options: &Options,
    rename: &dyn Fn(&str) -> String,
) -> Fallible<ExitCode> {
    let mut execution = Duration::ZERO;
    run_on(
        checked,
        Engine::Interpreter,
        sources,
        entry,
        json,
        options,
        rename,
        &mut execution,
    )
}

/// `shiki test --target jit` (ADR 0274): the same selection, reports,
/// exit status and record as [`run`], with every selected test run as
/// machine code of `jit`. Adds the time spent running tests to `execution`.
#[cfg(not(target_family = "wasm"))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_jit(
    checked: &Checked<'_>,
    jit: &shiki_interpreter::native_codegen::jit::Jit,
    sources: &[(String, String)],
    entry: &Path,
    json: bool,
    options: &Options,
    rename: &dyn Fn(&str) -> String,
    execution: &mut Duration,
) -> Fallible<ExitCode> {
    run_on(
        checked,
        Engine::Jit(jit),
        sources,
        entry,
        json,
        options,
        rename,
        execution,
    )
}

/// What runs each test.
#[derive(Clone, Copy)]
enum Engine<'a> {
    Interpreter,
    #[cfg(not(target_family = "wasm"))]
    Jit(&'a shiki_interpreter::native_codegen::jit::Jit),
    #[cfg(target_family = "wasm")]
    #[allow(dead_code)]
    Never(std::marker::PhantomData<&'a ()>),
}

/// The JIT's function for each selected test, or the first test it cannot
/// run, before any test runs: an unsupported test never counts as passed.
#[cfg(not(target_family = "wasm"))]
fn jit_functions(
    jit: &shiki_interpreter::native_codegen::jit::Jit,
    plan: &[TestCase],
    selected: &dyn Fn(&TestCase) -> bool,
) -> Fallible<Vec<Option<shiki_interpreter::ir::FnId>>> {
    plan.iter()
        .map(|case| {
            if !selected(case) {
                return Ok(None);
            }
            let why = if case.case.is_some() {
                Some("parameterized cases")
            } else if case.snapshot {
                Some("snapshots")
            } else if case.has_hooks() {
                Some("hooks")
            } else {
                None
            };
            match jit.function_at(case.span) {
                Some(f) if why.is_none() && jit.arity(f) == Some(0) && jit.returns_unit(f) => {
                    Ok(Some(f))
                }
                _ => Err(Diagnostic::new(
                    "SHK-B001",
                    case.span,
                    format!(
                        "--target jit cannot run test '{}' ({}); nothing was run",
                        case.name,
                        why.unwrap_or("test signature")
                    ),
                )),
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn run_on(
    checked: &Checked<'_>,
    engine: Engine<'_>,
    sources: &[(String, String)],
    entry: &Path,
    json: bool,
    options: &Options,
    rename: &dyn Fn(&str) -> String,
    execution: &mut Duration,
) -> Fallible<ExitCode> {
    let mut plan = checked.test_plan()?;
    // Integration tests in a package's tests/ come from an internal
    // package; name them `tests.file...` as the user wrote the path.
    for case in &mut plan {
        case.name = rename(&case.name);
        case.module = rename(&case.module);
    }
    #[cfg(not(target_family = "wasm"))]
    let record = state::path(entry);
    #[cfg(target_family = "wasm")]
    let _ = entry;
    #[cfg(not(target_family = "wasm"))]
    let previous = if options.failed {
        let Some(path) = &record else {
            return Err(Diagnostic::new(
                "SHK-I001",
                Span::default(),
                "--failed needs a cache directory: set SHIKI_TEST_CACHE, XDG_CACHE_HOME or HOME",
            ));
        };
        let failed = state::read(path)?;
        if failed.is_none() && !json {
            eprintln!("note: no failed tests are recorded; nothing to re-run");
        }
        Some(failed.unwrap_or_default())
    } else {
        None
    };
    let selected = |case: &TestCase| {
        let matched = options
            .filter
            .as_ref()
            .is_none_or(|text| case.name.contains(text.as_str()));
        #[cfg(not(target_family = "wasm"))]
        return matched
            && previous
                .as_ref()
                .is_none_or(|failed| failed.contains(&case.name));
        #[cfg(target_family = "wasm")]
        matched
    };
    if let Some(text) = &options.filter
        && !plan.iter().any(|case| case.name.contains(text.as_str()))
    {
        return Err(Diagnostic::new(
            "SHK-I001",
            Span::default(),
            format!("no test name contains '{text}'"),
        ));
    }
    #[allow(unused_mut)]
    let mut run_options = TestOptions {
        timeout_ms: Some(options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)),
        ..Default::default()
    };
    #[cfg(not(target_family = "wasm"))]
    let probes = options.lcov.as_ref().map(|_| {
        let starts: Vec<Option<Vec<usize>>> = sources
            .iter()
            .map(|(path, source)| local(path).then(|| super::line_starts(source).collect()))
            .collect();
        checked.coverage_probes(|span| {
            // Generated layout code (ADR 0108) has no line to cover.
            if span.is_synthetic() {
                return None;
            }
            let starts = starts.get(span.file)?.as_ref()?;
            Some(starts.partition_point(|&start| start <= span.start))
        })
    });
    #[cfg(not(target_family = "wasm"))]
    {
        run_options.coverage = probes
            .as_ref()
            .map(|p| shiki_interpreter::Probes::new(p.iter().map(|(span, _)| *span)));
    }
    #[cfg(not(target_family = "wasm"))]
    let natives = match engine {
        Engine::Jit(jit) => {
            let functions = jit_functions(jit, &plan, &selected)
                .inspect_err(|_| crate::pipeline::jit_unsupported("test"))?;
            crate::pipeline::enter_jit("test");
            functions
        }
        Engine::Interpreter => vec![],
    };
    let mut snapshots = Snapshots::default();
    let mut outcomes = vec![];
    let stdout = io::stdout();
    for (_index, case) in plan.iter().enumerate() {
        if !selected(case) {
            outcomes.push(Outcome { case, ran: None });
            continue;
        }
        let mut output = vec![];
        let started = Instant::now();
        // Like cargo test, keep the output of a test and show it only when
        // the test fails; --no-capture streams it (ADR 0131).
        let result = match engine {
            #[cfg(not(target_family = "wasm"))]
            Engine::Jit(jit) => {
                use shiki_interpreter::native_codegen::jit::Deadline;
                let timeout = case.timeout_ms.or(run_options.timeout_ms);
                let capture_jit = !options.no_capture || crate::json_capture::is_active();
                jit.call_uncounted(
                    natives[_index].unwrap(),
                    timeout.map(Deadline::after),
                    capture_jit.then_some(&mut output),
                )
                .map(|_| None)
            }
            #[cfg(target_family = "wasm")]
            Engine::Never(_) => unreachable!(),
            #[cfg(not(target_family = "wasm"))]
            Engine::Interpreter if options.no_capture && crate::json_capture::is_active() => {
                checked.run_test_case(case, &mut output, &run_options)
            }
            Engine::Interpreter if options.no_capture => {
                let mut lock = stdout.lock();
                let mut tee = Tee {
                    out: &mut lock,
                    copy: options.junit.as_ref().map(|_| &mut output),
                };
                checked.run_test_case(case, &mut tee, &run_options)
            }
            Engine::Interpreter => checked.run_test_case(case, &mut output, &run_options),
        };
        #[cfg(not(target_family = "wasm"))]
        if options.no_capture && crate::json_capture::is_active() && !output.is_empty() {
            crate::json_capture::push_test_output(String::from_utf8_lossy(&output).into_owned());
        }
        let duration = started.elapsed();
        *execution += duration;
        let (snapshot, failure) = match result {
            Ok(Some(text)) => {
                let path = snapshot_path(&sources[case.span.file].0);
                match snapshots.check(path, case, &text, options.update) {
                    Ok(status) => (Some(status), None),
                    Err(failure) => (None, Some(failure)),
                }
            }
            Ok(None) => (None, None),
            Err(diagnostic) => (
                None,
                Some(Failure {
                    diagnostic,
                    diff: vec![],
                }),
            ),
        };
        if let Some(failure) = &failure {
            if !options.no_capture && !output.is_empty() {
                #[cfg(not(target_family = "wasm"))]
                if crate::json_capture::push_test_output(
                    String::from_utf8_lossy(&output).into_owned(),
                ) {
                    // Captured into structured workspace JSON output instead of raw stdout.
                } else {
                    let mut lock = stdout.lock();
                    let _ = lock.write_all(&output).and_then(|()| lock.flush());
                }
                #[cfg(target_family = "wasm")]
                {
                    let mut lock = stdout.lock();
                    let _ = lock.write_all(&output).and_then(|()| lock.flush());
                }
            }
            print_failure(case, failure, sources, json);
        }
        outcomes.push(Outcome {
            case,
            ran: Some(Ran {
                duration,
                output,
                snapshot,
                failure,
            }),
        });
    }
    // An update without a selection also drops the entries of tests that no
    // longer exist. Which snapshots exist follows from the declarations, not
    // from which tests passed, so a failing test keeps its stored snapshot.
    #[cfg(not(target_family = "wasm"))]
    let selection = options.filter.is_some() || options.failed;
    #[cfg(target_family = "wasm")]
    let selection = options.filter.is_some();
    let declared = (options.update && !selection).then(|| declared_snapshots(&plan, sources));
    snapshots.save(declared.as_ref())?;
    // Write every report before the summary, so that a summary is the last
    // line of a run that wrote all of its files.
    if let Some(path) = &options.junit {
        fs::write(path, junit(&outcomes, sources)).map_err(|e| io_error(path, e))?;
    }
    #[cfg(not(target_family = "wasm"))]
    if let (Some(path), Some(probes), Some(counts)) =
        (&options.lcov, &probes, &run_options.coverage)
    {
        fs::write(path, lcov(probes, counts, sources)).map_err(|e| io_error(path, e))?;
    }
    #[cfg(not(target_family = "wasm"))]
    if let Some(path) = &record {
        state::update(path, &outcomes, &plan, json);
    }
    summary(&outcomes, sources, json);
    let failed = outcomes
        .iter()
        .any(|o| o.ran.as_ref().is_some_and(|r| r.failure.is_some()));
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn print_failure(case: &TestCase, failure: &Failure, sources: &[(String, String)], json: bool) {
    let d = &failure.diagnostic;
    let (path, source) = &sources[d.span.file];
    let written = crate::host_source::written(path, source, d.span);
    let (shown, span) = written
        .as_ref()
        .map_or((source, d.span), |(text, span)| (text, *span));
    if json {
        let located = Diagnostic::new(d.code, span, d.message.clone());
        let mut value = super::located_json(path, shown, &located);
        super::attach_backtrace_json(&mut value, path, source, Some(sources), d);
        value["test"] = json!(case.name);
        if let Some(i) = case.case {
            value["case"] = json!(i);
            value["arguments"] = json!(case.arguments);
        }
        if !failure.diff.is_empty() {
            value["diff"] = json!(failure.diff);
        }
        #[cfg(not(target_family = "wasm"))]
        if crate::json_capture::push_diagnostic(value.clone()) {
            return;
        }
        eprintln!("{value}");
        return;
    }
    match &case.arguments {
        Some(arguments) => eprintln!("test '{}' failed for case {arguments}", case.name),
        None => eprintln!("test '{}' failed", case.name),
    }
    let (line, column) = super::line_column(shown, span.start);
    eprintln!("{path}:{line}:{column}: error[{}]: {}", d.code, d.message);
    super::print_backtrace_text(path, source, Some(sources), d);
    for line in &failure.diff {
        if line.is_empty() {
            eprintln!();
        } else {
            eprintln!("  {line}");
        }
    }
}

fn milliseconds(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

fn summary(outcomes: &[Outcome<'_>], sources: &[(String, String)], json: bool) {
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
                let mut value = json!({"name": o.case.name, "file": path, "line": line});
                match &o.ran {
                    None => value["status"] = json!("skipped"),
                    Some(r) => {
                        value["status"] = json!(if r.failure.is_some() {
                            "failed"
                        } else {
                            "passed"
                        });
                        value["durationMs"] = json!(milliseconds(r.duration));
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
        let mut value = json!({"schemaVersion":1,"passed":passed,"skipped":skipped,"tests":tests});
        if !failures.is_empty() {
            value["failed"] = json!(failures.len());
            value["failures"] = json!(failures);
        }
        #[cfg(not(target_family = "wasm"))]
        if crate::json_capture::set_test_summary(value.clone()) {
            return;
        }
        eprintln!("{value}");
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
/// Entries are keyed by [`TestCase::key`], the test's name in its own file.
#[derive(Default)]
struct Snapshots {
    files: BTreeMap<PathBuf, SnapshotFile>,
}

struct SnapshotFile {
    /// `Err` when the file cannot be used; its tests fail closed and the
    /// file is never replaced.
    entries: Result<BTreeMap<String, String>, String>,
    changed: bool,
}

fn snapshot_path(source: &str) -> PathBuf {
    let path = Path::new(source);
    let stem = path
        .file_stem()
        .map_or_else(|| "tests".into(), |s| s.to_string_lossy().into_owned());
    path.parent()
        .unwrap_or(Path::new("."))
        .join("__snapshots__")
        .join(format!("{stem}.snap.json"))
}

/// The snapshot keys that the plan declares for each local source file,
/// including files whose snapshot tests were all removed.
fn declared_snapshots(
    plan: &[TestCase],
    sources: &[(String, String)],
) -> BTreeMap<PathBuf, BTreeSet<String>> {
    let mut declared = BTreeMap::new();
    for (file, (path, _)) in sources.iter().enumerate() {
        if !local(path) {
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

    fn check(
        &mut self,
        path: PathBuf,
        case: &TestCase,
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
    fn save(&mut self, declared: Option<&BTreeMap<PathBuf, BTreeSet<String>>>) -> Fallible<()> {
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
fn junit(outcomes: &[Outcome<'_>], sources: &[(String, String)]) -> String {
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
            let module = if case.module.is_empty() {
                class.as_str()
            } else {
                case.module.as_str()
            };
            let classname = std::iter::once(module)
                .chain(case.groups.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(".");
            let name = case.name.rsplit('/').next().unwrap_or(&case.name);
            let name = name
                .strip_prefix(case.module.as_str())
                .and_then(|n| n.strip_prefix('.'))
                .unwrap_or(name);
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
            out += "    </testcase>\n";
        }
        out += "  </testsuite>\n";
    }
    out + "</testsuites>\n"
}

/// LCOV tracefile with one record per local source file in load order.
#[cfg(not(target_family = "wasm"))]
fn lcov(
    probes: &[(Span, usize)],
    counts: &shiki_interpreter::Probes,
    sources: &[(String, String)],
) -> String {
    let mut files: BTreeMap<usize, BTreeMap<usize, u64>> = BTreeMap::new();
    for (span, line) in probes {
        *files
            .entry(span.file)
            .or_default()
            .entry(*line)
            .or_default() += counts.count(*span);
    }
    let mut out = String::new();
    for (file, lines) in files {
        let path = &sources[file].0;
        let path = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
        out += &format!("TN:\nSF:{}\n", path.display());
        for (line, count) in &lines {
            out += &format!("DA:{line},{count}\n");
        }
        let hit = lines.values().filter(|&&c| c > 0).count();
        out += &format!("LF:{}\nLH:{hit}\nend_of_record\n", lines.len());
    }
    out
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
mod state {
    use super::{Outcome, io_error};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use shiki_interpreter::TestCase;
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
    pub fn update(record: &Record, outcomes: &[Outcome<'_>], plan: &[TestCase], json: bool) {
        let previous = read(record).ok().flatten().unwrap_or_default();
        let names: BTreeSet<&str> = plan.iter().map(|c| c.name.as_str()).collect();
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
                let val = json!({"schemaVersion":super::super::DIAGNOSTIC_SCHEMA,"severity":"warning","message":message});
                if !crate::json_capture::push_diagnostic(val.clone()) {
                    eprintln!("{val}");
                }
            } else {
                eprintln!("warning: {message}");
            }
        }
    }
}

/// `shiki test --watch`: poll the files of every run so far and run again
/// after any of them changes. Runs until interrupted. `run` returns the
/// files it used, each with the text it read when that came from the file.
///
/// Known files are fingerprinted before each run, so an edit made while the
/// tests run still counts as a change, and a file that cannot be loaded is
/// compared with what is on disk rather than with what the run expected.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn watch(
    json: bool,
    mut run: impl FnMut() -> Vec<(PathBuf, Option<String>)>,
) -> ExitCode {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let hash = |bytes: &[u8]| {
        let mut h = DefaultHasher::new();
        bytes.hash(&mut h);
        h.finish()
    };
    let disk = |file: &PathBuf| fs::read(file).ok().map(|bytes| hash(&bytes));
    let mut known: Vec<PathBuf> = vec![];
    loop {
        let mut before: Vec<Option<u64>> = known.iter().map(disk).collect();
        for (path, text) in run() {
            if known.contains(&path) || path.is_dir() {
                continue;
            }
            // A file seen for the first time: the text this run used, which
            // also catches an edit made after it was read. Missing paths are
            // retained with a `None` fingerprint so creating them triggers a
            // new run.
            let now = disk(&path);
            before.push(match text {
                Some(text) if now.is_some() => Some(hash(text.as_bytes())),
                _ => now,
            });
            known.push(path);
        }
        if !json {
            eprintln!(
                "watching {} file(s) for changes; press Ctrl-C to stop",
                known.len()
            );
        }
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let now: Vec<Option<u64>> = known.iter().map(disk).collect();
            if now != before {
                let changed: Vec<String> = known
                    .iter()
                    .zip(before.iter().zip(&now))
                    .filter(|(_, (a, b))| a != b)
                    .map(|(p, _)| p.display().to_string())
                    .collect();
                if !json {
                    eprintln!("changed: {}; running tests again", changed.join(", "));
                }
                break;
            }
        }
    }
}
