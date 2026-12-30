//! Stage 2 TestPlan v1. Selection is frozen before code generation.
use super::{host_command, status, test_process};
use crate::test_report::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiki_syntax::{Diagnostic, Span};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::PathBuf,
    time::Instant,
};

mod dispatcher;
pub(crate) use dispatcher::install;

#[derive(Serialize, Deserialize)]
struct Hook {
    name: String,
    role: String,
    scope: String,
    span: Span,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestPlan {
    schema_version: u32,
    entry: PathBuf,
    sources: Vec<(String, String)>,
    hooks: Vec<Hook>,
    cases: Vec<Case>,
}

impl TestPlan {
    fn hooks(&self, case: &Case) -> Vec<&Hook> {
        let mut hooks: Vec<_> = self
            .hooks
            .iter()
            .filter(|h| h.span.file == case.span.file && case.key.starts_with(&h.scope))
            .collect();
        hooks.sort_by_key(|h| h.scope.len());
        hooks
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Options {
    list: bool,
    failed: bool,
    update: bool,
    no_capture: bool,
    junit: Option<PathBuf>,
    timeout_ms: Option<u32>,
}

impl Options {
    fn parse(flags: &[&str]) -> io::Result<Self> {
        let mut options = Self::default();
        let mut args = flags.iter().copied();
        while let Some(flag) = args.next() {
            match flag {
                "--list" if !options.list => options.list = true,
                "--failed" if !options.failed => options.failed = true,
                "--no-capture" if !options.no_capture => options.no_capture = true,
                "-u" | "--update-snapshots" if !options.update => options.update = true,
                "--junit" if options.junit.is_none() => {
                    let path = args
                        .next()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| io::Error::other("missing --junit path"))?;
                    options.junit = Some(path.into());
                }
                "--timeout-ms" if options.timeout_ms.is_none() => {
                    let ms = args
                        .next()
                        .and_then(|s| s.parse().ok())
                        .filter(|&ms| ms > 0)
                        .ok_or_else(|| io::Error::other("expected positive --timeout-ms"))?;
                    options.timeout_ms = Some(ms);
                }
                _ => {
                    return Err(io::Error::other(format!(
                        "invalid or duplicate test option {flag}"
                    )));
                }
            }
        }
        Ok(options)
    }
}

#[derive(Serialize, Deserialize)]
struct Selection {
    plan: TestPlan,
    /// The source directories of the package graph (`test_report::owned`).
    packages: Vec<(PathBuf, bool)>,
    selected: BTreeSet<usize>,
    options: Options,
    filtered: bool,
    json: bool,
}

fn problem(d: Diagnostic) -> io::Error {
    io::Error::other(format!("{} {}", d.code, d.message))
}

fn belongs(file: &str, packages: &[(PathBuf, bool)]) -> bool {
    owned(
        file,
        packages.iter().map(|(src, own)| (src.as_path(), *own)),
    )
}

pub(super) fn select(args: &[&str]) -> io::Result<Vec<String>> {
    let [raw, format, filter, flags @ ..] = args else {
        return Err(io::Error::other("missing test plan"));
    };
    let json = *format == "true";
    let options = Options::parse(flags)?;
    let mut plan: TestPlan = serde_json::from_str(raw)?;
    if plan.schema_version != 1
        || plan
            .cases
            .iter()
            .enumerate()
            .any(|(i, c)| c.id != i || c.span.file >= plan.sources.len())
    {
        return Err(io::Error::other("invalid TestPlan v1"));
    }
    // The plan covers every loaded module. A dependency's own tests run
    // when it is tested itself.
    let packages: Vec<_> = super::graph_packages()
        .into_iter()
        .map(|p| (p.src, p.own))
        .collect();
    let sources = &plan.sources;
    plan.cases
        .retain(|c| belongs(&sources[c.span.file].0, &packages));
    for (id, case) in plan.cases.iter_mut().enumerate() {
        case.id = id;
    }
    if !filter.is_empty() && !plan.cases.iter().any(|c| c.name.contains(filter)) {
        return Ok(vec![
            "1".into(),
            String::new(),
            format!("no test name contains '{filter}'"),
        ]);
    }
    let previous = if options.failed {
        let record = state::path(&plan.entry)
            .ok_or_else(|| io::Error::other("--failed needs a cache directory"))?;
        let previous = state::read(&record).map_err(problem)?;
        if previous.is_none() && !json {
            eprintln!("note: no failed tests are recorded; nothing to re-run");
        }
        Some(previous.unwrap_or_default())
    } else {
        None
    };
    let mut roots = BTreeSet::new();
    let mut selected = BTreeSet::new();
    for case in &plan.cases {
        if !case.name.contains(filter)
            || previous
                .as_ref()
                .is_some_and(|set| !set.contains(&case.name))
        {
            continue;
        }
        if !options.list && (case.ignore || case.skip) {
            continue;
        }
        selected.insert(case.id);
        if !options.list {
            for span in std::iter::once(case.span).chain(plan.hooks(case).iter().map(|h| h.span)) {
                roots.insert(format!("{}:{}", span.file, span.start));
            }
        }
    }
    let filtered = options.failed || !filter.is_empty();
    let selection = Selection {
        plan,
        packages,
        options,
        selected,
        filtered,
        json,
    };
    Ok(vec![
        "0".into(),
        roots.into_iter().collect::<Vec<_>>().join(","),
        serde_json::to_string(&selection)?,
    ])
}

fn list(selection: &Selection) {
    let plan = &selection.plan;
    let mut rows = vec![];
    for case in plan
        .cases
        .iter()
        .filter(|c| selection.selected.contains(&c.id))
    {
        if selection.json {
            let (path, source) = &plan.sources[case.span.file];
            let (line, column) = crate::host_source::location(path, source, case.span);
            let mut row = json!(case);
            row["file"] = json!(path);
            row["line"] = json!(line);
            row["column"] = json!(column);
            row["hooks"] = json!(plan.hooks(case));
            rows.push(row);
        } else {
            println!("{}", case.name);
        }
    }
    if selection.json {
        print_list(rows);
    }
}

// A successful snapshot wrapper appends its UTF-8 result, NUL, and byte
// count. Read backwards so arbitrary guest output and embedded NULs survive.
fn snapshot(output: &mut Vec<u8>) -> Option<String> {
    let end = output.iter().rposition(|&b| b == 0)?;
    let size = std::str::from_utf8(&output[end + 1..])
        .ok()?
        .parse::<usize>()
        .ok()?;
    let begin = end.checked_sub(size)?;
    // A truncated stream keeps its final half intact. Never persist a
    // snapshot whose bytes would cross the truncation marker.
    if output.len() > test_process::STREAM_LIMIT
        && begin < output.len() - test_process::STREAM_LIMIT / 2
    {
        return None;
    }
    let text = std::str::from_utf8(&output[begin..end]).ok()?.to_owned();
    output.truncate(begin);
    Some(text)
}

/// How much of `stderr` the test wrote. On a trap the native runtime adds its
/// JSON diagnostic as the last line, which the reports show as the failure.
fn written(stderr: &[u8]) -> usize {
    let text = stderr.strip_suffix(b"\n").unwrap_or(stderr);
    let last = text.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    match serde_json::from_slice::<Value>(&text[last..]) {
        Ok(v) if v["code"].is_string() && v["span"].is_object() => last,
        _ => stderr.len(),
    }
}

fn failed(case: &Case, code: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        diagnostic: Diagnostic::new(code, case.span, message),
        diff: vec![],
    }
}

fn execute(
    exe: &str,
    case: &Case,
    options: &Options,
    plan: &TestPlan,
    snapshots: &mut Snapshots,
) -> Ran {
    let ms = case
        .timeout_ms
        .or(options.timeout_ms)
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let start = Instant::now();
    let result = host_command(exe, "").and_then(|mut cmd| {
        cmd.args(["--format=json", "--"]);
        test_process::run(&mut cmd, ms, Some(case.id))
    });
    let mut ran = Ran {
        duration: start.elapsed(),
        output: vec![],
        stderr: vec![],
        snapshot: None,
        failure: None,
    };
    let mut child = match result {
        Ok(child) => child,
        Err(e) => {
            ran.failure = Some(failed(case, "SHK-I001", e.to_string()));
            return ran;
        }
    };
    ran.failure = if child.timed_out {
        Some(failed(
            case,
            "SHK-R009",
            format!("test timed out after {ms} ms"),
        ))
    } else if !child.status.success() {
        let event = child
            .stderr
            .split(|&b| b == b'\n')
            .rev()
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find(|v| v["code"].is_string() && v["message"].is_string());
        child.stderr.truncate(written(&child.stderr));
        if let Some(v) = event {
            let code = v["code"]
                .as_str()
                .and_then(crate::runtime_code)
                .unwrap_or("SHK-R003");
            let mut f = failed(case, code, v["message"].as_str().unwrap());
            let loc = &v["span"];
            if let (Some(file), Some(start), Some(end)) = (
                plan.sources
                    .iter()
                    .position(|(path, _)| loc["file"] == *path),
                loc["startByte"].as_u64(),
                loc["endByte"].as_u64(),
            ) {
                f.diagnostic.span = Span {
                    file,
                    start: start as usize,
                    end: end as usize,
                };
            }
            Some(f)
        } else {
            Some(failed(
                case,
                "SHK-R003",
                format!("test process exited with {}", child.status),
            ))
        }
    } else if case.snapshot {
        match snapshot(&mut child.stdout) {
            None => Some(failed(
                case,
                "SHK-R003",
                "missing or truncated snapshot result",
            )),
            Some(text) => match snapshots.check(
                snapshot_path(&plan.sources[case.span.file].0),
                case,
                &text,
                options.update,
            ) {
                Ok(value) => {
                    ran.snapshot = Some(value);
                    None
                }
                Err(f) => Some(f),
            },
        }
    } else {
        None
    };
    ran.output = child.stdout;
    ran.stderr = child.stderr;
    super::route::note(
        "test-case",
        super::By::Stage2,
        json!({"id":case.id,"pid":child.pid}),
    );
    ran
}

fn report(case: &Case, ran: &Ran, selection: &Selection) {
    if !selection.json && (ran.failure.is_some() || selection.options.no_capture) {
        let _ = io::stdout().write_all(&ran.output);
        let _ = io::stderr().write_all(&ran.stderr);
    }
    let Some(f) = &ran.failure else { return };
    let d = &f.diagnostic;
    let (path, source) = &selection.plan.sources[d.span.file];
    let path = &*super::shown_path(path);
    if selection.json {
        let mut event: Value = serde_json::from_str(&super::diagnostic(
            d.code,
            &d.message,
            path,
            source,
            d.span.start,
            d.span.end,
        ))
        .unwrap();
        event["test"] = json!(case.name);
        if let Some(index) = case.case {
            event["case"] = json!(index);
            event["arguments"] = json!(case.arguments);
        }
        if !f.diff.is_empty() {
            event["diff"] = json!(f.diff);
        }
        eprintln!("{event}");
    } else {
        let (line, col) = crate::host_source::location(path, source, d.span);
        let args = case
            .arguments
            .as_ref()
            .map(|s| format!(" for case {s}"))
            .unwrap_or_default();
        eprintln!(
            "test '{}' failed{args}\n{path}:{line}:{col}: error[{}]: {}",
            case.name, d.code, d.message
        );
        for line in &f.diff {
            eprintln!("  {line}");
        }
    }
}

pub(super) fn run(raw: &str, exe: &str) -> io::Result<Vec<String>> {
    let selection: Selection = serde_json::from_str(raw)?;
    if selection.options.list {
        list(&selection);
        return Ok(status(true));
    }
    let plan = &selection.plan;
    let mut snapshots = Snapshots::default();
    let mut outcomes = vec![];
    for case in &plan.cases {
        let ran = selection.selected.contains(&case.id).then(|| {
            let ran = execute(exe, case, &selection.options, plan, &mut snapshots);
            report(case, &ran, &selection);
            ran
        });
        outcomes.push(Outcome { case, ran });
    }
    super::stage2_route(Some("test"), "core", None);
    if let Some(record) = state::path(&plan.entry) {
        state::update(&record, &outcomes, selection.json);
    }
    let declared = (selection.options.update && !selection.filtered).then(|| {
        declared_snapshots(&plan.cases, &plan.sources, |file| {
            belongs(file, &selection.packages)
        })
    });
    snapshots.save(declared.as_ref()).map_err(problem)?;
    if let Some(path) = &selection.options.junit {
        fs::write(path, junit(&outcomes, &plan.sources)).map_err(|e| problem(io_error(path, e)))?;
    }
    summary(&outcomes, &plan.sources, selection.json);
    let ok = !outcomes
        .iter()
        .any(|o| o.ran.as_ref().is_some_and(|r| r.failure.is_some()));
    Ok(status(ok))
}
