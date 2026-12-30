//! `shiki test` (ADR 0087): selection, snapshots, text/JSON/JUnit reports,
//! the failed-test record, LCOV line coverage and watch mode.
//!
//! Without the new options and attributes the output is unchanged from
//! Edition 2026: every failure, then one summary line on stderr.
pub(crate) use crate::test_report::*;
use serde_json::json;
use shiki_interpreter::{Checked, TestCase, TestOptions};
use shiki_syntax::{Diagnostic, Fallible, Span};
#[cfg(not(target_family = "wasm"))]
use std::collections::BTreeMap;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

/// Options that only `shiki test` accepts.
#[derive(Default)]
pub(crate) struct Options {
    pub list: bool,
    /// Canonical file or subtree selected within a package.
    #[cfg(not(target_family = "wasm"))]
    pub scope: Option<PathBuf>,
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
        let common = self.list
            || self.filter.is_some()
            || self.update
            || self.junit.is_some()
            || self.no_capture;
        #[cfg(not(target_family = "wasm"))]
        return common || self.failed || self.lcov.is_some();
        #[cfg(target_family = "wasm")]
        common
    }
}

/// What the reports need to know about the package under test.
#[derive(Clone, Copy)]
pub(crate) struct Origin<'a> {
    /// The name a linked name has in the source.
    pub rename: &'a dyn Fn(&str) -> String,
    /// Whether a source file is part of the selected package. The tests of
    /// its dependencies belong to their own `shiki test`.
    pub owned: &'a dyn Fn(&str) -> bool,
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

/// What the tests may do on the host (#1164). Without a policy that is
/// nothing, as the portable runner has it.
#[cfg(not(target_family = "wasm"))]
pub(crate) type Policy = std::sync::Arc<shiki_interpreter::Policy>;
#[cfg(target_family = "wasm")]
pub(crate) type Policy = std::convert::Infallible;

/// Run the selected tests and report them. `Err` is a load-time problem of
/// the run itself, such as an unwritable report file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    checked: &Checked<'_>,
    sources: &[(String, String)],
    entry: &Path,
    json: bool,
    options: &Options,
    policy: Option<Policy>,
    origin: Origin<'_>,
) -> Fallible<ExitCode> {
    let mut execution = Duration::ZERO;
    run_on(
        checked,
        Engine::Interpreter,
        sources,
        entry,
        json,
        options,
        policy,
        origin,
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
    places: Places<'_>,
    sources: &[(String, String)],
    entry: &Path,
    json: bool,
    options: &Options,
    origin: Origin<'_>,
    execution: &mut Duration,
) -> Fallible<ExitCode> {
    run_on(
        checked,
        Engine::Jit(jit, places),
        sources,
        entry,
        json,
        options,
        None,
        origin,
        execution,
    )
}

/// For tests that the self-hosted compiler lowered: where their code was
/// written, and the package as written.
#[cfg(not(target_family = "wasm"))]
type Places<'a> = Option<(&'a crate::jit_tests::Places, &'a crate::LoadReport)>;

/// What runs each test.
#[derive(Clone, Copy)]
enum Engine<'a> {
    Interpreter,
    #[cfg(not(target_family = "wasm"))]
    Jit(&'a shiki_interpreter::native_codegen::jit::Jit, Places<'a>),
    #[cfg(target_family = "wasm")]
    #[allow(dead_code)]
    Never(std::marker::PhantomData<&'a ()>),
}

/// The JIT's function for each selected test, or the first test it cannot
/// run, before any test runs: an unsupported test never counts as passed.
#[cfg(not(target_family = "wasm"))]
fn jit_functions(
    jit: &shiki_interpreter::native_codegen::jit::Jit,
    places: Places<'_>,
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
            let entry = match places {
                Some((places, _)) => places.entry(jit, case.span),
                None => jit.test_entry_at(case.span),
            };
            match entry {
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
    policy: Option<Policy>,
    origin: Origin<'_>,
    execution: &mut Duration,
) -> Fallible<ExitCode> {
    let mut plan = checked.test_plan()?;
    // Imports may carry their own tests. Exclude those before applying
    // --filter, --list, --failed, or compiling selected JIT entries.
    let covered = |file: &str| {
        #[cfg(not(target_family = "wasm"))]
        if let Some(path) = &options.scope
            && !(Path::new(file).starts_with(path)
                && fs::canonicalize(file).is_ok_and(|file| file.starts_with(path)))
        {
            return false;
        }
        (origin.owned)(file)
    };
    let selected: Vec<_> = sources.iter().map(|(file, _)| covered(file)).collect();
    plan.retain(|case| selected[case.span.file]);
    // Integration tests in a package's tests/ come from an internal
    // package; name them `tests.file...` as the user wrote the path.
    for case in &mut plan {
        case.name = (origin.rename)(&case.name);
        case.module = (origin.rename)(&case.module);
    }
    // Those places are in the text as written, so show all places there.
    #[cfg(not(target_family = "wasm"))]
    let sources = if let Engine::Jit(_, Some((_, report))) = engine {
        for case in &mut plan {
            case.span = report.closest_span(sources, case.span);
        }
        &report.original
    } else {
        sources
    };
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
    if options.list {
        let mut rows = vec![];
        for (id, case) in plan.iter().enumerate().filter(|(_, c)| selected(c)) {
            if json {
                let (file, source) = &sources[case.span.file];
                let (line, column) = crate::host_source::location(file, source, case.span);
                rows.push(json!({"id": id, "name":case.name, "file":file, "line":line,
                    "column":column,"span":case.span,"case":case.case,"arguments":case.arguments,
                    "snapshot":case.snapshot,"timeoutMs":case.timeout_ms,"key":case.key,
                    "hasHooks":case.has_hooks()}));
            } else {
                println!("{}", case.name);
            }
        }
        if json {
            crate::test_report::print_list(rows);
        }
        return Ok(ExitCode::SUCCESS);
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
        run_options.policy = policy;
        run_options.coverage = probes
            .as_ref()
            .map(|p| shiki_interpreter::Probes::new(p.iter().map(|(span, _)| *span)));
    }
    #[cfg(not(target_family = "wasm"))]
    let natives = match engine {
        Engine::Jit(jit, places) => {
            let functions = jit_functions(jit, places, &plan, &selected)
                .inspect_err(|_| crate::pipeline::jit_unsupported("test"))?;
            crate::pipeline::enter_jit("test");
            functions
        }
        Engine::Interpreter => vec![],
    };
    let cases: Vec<_> = plan
        .iter()
        .enumerate()
        .map(|(id, c)| Case {
            id,
            name: c.name.clone(),
            key: c.key.clone(),
            span: c.span,
            case: c.case,
            arguments: c.arguments.clone(),
            snapshot: c.snapshot,
            #[cfg(not(target_family = "wasm"))]
            timeout_ms: c.timeout_ms,
            #[cfg(not(target_family = "wasm"))]
            ignore: false,
            #[cfg(not(target_family = "wasm"))]
            skip: false,
        })
        .collect();
    let mut snapshots = Snapshots::default();
    let mut outcomes = vec![];
    let stdout = io::stdout();
    for (_index, case) in plan.iter().enumerate() {
        let metadata = &cases[_index];
        if !selected(case) {
            outcomes.push(Outcome {
                case: metadata,
                ran: None,
            });
            continue;
        }
        let mut output = vec![];
        let started = Instant::now();
        // Like cargo test, keep the output of a test and show it only when
        // the test fails; --no-capture streams it (ADR 0131). With JSON it is
        // the `stdout` of the test in the summary, which owns stdout.
        let result = match engine {
            #[cfg(not(target_family = "wasm"))]
            Engine::Jit(jit, places) => {
                use shiki_interpreter::native_codegen::jit::Deadline;
                let timeout = case.timeout_ms.or(run_options.timeout_ms);
                let capture_jit = !options.no_capture || json || crate::json_capture::is_active();
                jit.call_uncounted(
                    natives[_index].unwrap(),
                    timeout.map(Deadline::after),
                    capture_jit.then_some(&mut output),
                )
                .map(|_| None)
                .map_err(|d| match places {
                    Some((places, _)) => places.locate(d, case.span),
                    None => d,
                })
            }
            #[cfg(target_family = "wasm")]
            Engine::Never(_) => unreachable!(),
            #[cfg(not(target_family = "wasm"))]
            Engine::Interpreter if options.no_capture && crate::json_capture::is_active() => {
                checked.run_test_case(case, &mut output, &run_options)
            }
            Engine::Interpreter if options.no_capture && !json => {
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
                match snapshots.check(path, metadata, &text, options.update) {
                    Ok(status) => (Some(status), None),
                    Err(failure) => (None, Some(failure)),
                }
            }
            Ok(None) => (None, None),
            Err(mut diagnostic) => {
                if let Some(hint) = permission_hint(&diagnostic.message) {
                    diagnostic.message = format!("{}; {hint}", diagnostic.message);
                }
                (
                    None,
                    Some(Failure {
                        diagnostic,
                        diff: vec![],
                    }),
                )
            }
        };
        if let Some(failure) = &failure {
            if !options.no_capture && !output.is_empty() {
                #[cfg(not(target_family = "wasm"))]
                let captured = crate::json_capture::push_test_output(
                    String::from_utf8_lossy(&output).into_owned(),
                );
                #[cfg(target_family = "wasm")]
                let captured = false;
                if !captured && !json {
                    let mut lock = stdout.lock();
                    let _ = lock.write_all(&output).and_then(|()| lock.flush());
                }
            }
            print_failure(case, failure, sources, json);
        }
        outcomes.push(Outcome {
            case: metadata,
            ran: Some(Ran {
                duration,
                output,
                stderr: vec![],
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
    let declared =
        (options.update && !selection).then(|| declared_snapshots(&cases, sources, covered));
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
        state::update(path, &outcomes, json);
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

/// How to allow an operation that a test was denied.
fn permission_hint(message: &str) -> Option<&'static str> {
    // `shiki test` has no option for the input of a program.
    if message.contains("permission denied: Cli.") {
        return Some("a test has no program arguments or standard input");
    }
    super::permission_hint(message)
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
