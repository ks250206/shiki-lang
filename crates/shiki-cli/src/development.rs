//! Developer commands share the loader and type checker with execution. Only
//! debug and bench run user code, with the default host policy.
use super::*;
use crate::fmt::format_host;
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::{Expr, ExprKind, Name, Program, parse_recovering};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
struct Options {
    file: Option<String>,
    json: bool,
    fix: bool,
    interactive: bool,
    stop: Option<usize>,
    steps: Option<usize>,
    iterations: Option<usize>,
    arrays: bool,
    check_budget: bool,
    targets: Option<String>,
    pipeline: Option<String>,
    warmup: Option<usize>,
    baseline: Option<String>,
    policy: Option<String>,
    filter: Option<String>,
    seed: Option<u64>,
    deny_warnings: bool,
    workspace: bool,
    packages: Vec<String>,
    pkg_opts: package::Options,
}
fn number(s: Option<String>, limit: usize) -> Option<usize> {
    s?.parse().ok().filter(|n| (1..=limit).contains(n))
}
fn options(cmd: &str, mut args: impl Iterator<Item = String>) -> Option<Options> {
    let mut o = Options::default();
    let mut format = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" | "--format=json" | "--format=text" if format.is_none() => {
                let value = arg
                    .strip_prefix("--format=")
                    .map(str::to_owned)
                    .or_else(|| args.next())?;
                format = Some(match value.as_str() {
                    "json" => true,
                    "text" if cmd == "bench" => false,
                    _ => return None,
                });
            }
            "--check-budget" if cmd == "bench" && !o.check_budget => o.check_budget = true,
            "--filter" if cmd == "bench" && o.filter.is_none() => o.filter = Some(args.next()?),
            "--pipeline" if cmd == "bench" && o.pipeline.is_none() => {
                o.pipeline = Some(args.next()?)
            }
            "--target" if cmd == "bench" && o.targets.is_none() => {
                let targets = args.next()?;
                let mut seen = HashSet::new();
                for t in targets.split(',') {
                    if !matches!(
                        t,
                        "cpu"
                            | "gpu"
                            | "interpreter"
                            | "jit"
                            | "native"
                            | "wasm"
                            | "wasip2"
                            | "wasm-gc"
                            | "js"
                    ) || !seen.insert(t)
                    {
                        return None;
                    }
                }
                o.targets = Some(targets);
            }
            "--policy" if cmd == "bench" && o.policy.is_none() => o.policy = Some(args.next()?),
            "--baseline" if cmd == "bench" && o.baseline.is_none() => {
                o.baseline = Some(args.next()?)
            }
            "--warmup" if cmd == "bench" && o.warmup.is_none() => {
                o.warmup = Some(args.next()?.parse().ok().filter(|n| *n <= 10000)?)
            }
            "--suite"
                if cmd == "bench" && !o.arrays && o.file.is_none() && args.next()? == "arrays" =>
            {
                o.arrays = true
            }
            "--fix" if cmd == "lint" && !o.fix => o.fix = true,
            "--deny-warnings" if cmd == "lint" && !o.deny_warnings => o.deny_warnings = true,
            "--workspace" if matches!(cmd, "lint" | "doc") => o.workspace = true,
            "-p" | "--package" if matches!(cmd, "lint" | "doc") => {
                let raw = args.next()?;
                let names = package::workspace::parse_package_selector(&raw).ok()?;
                o.packages.extend(names);
            }
            s if matches!(cmd, "lint" | "doc")
                && (s.starts_with("--package=") || s.starts_with("-p=")) =>
            {
                let raw = s.split_once('=').unwrap().1;
                let names = package::workspace::parse_package_selector(raw).ok()?;
                o.packages.extend(names);
            }
            "--locked" if matches!(cmd, "lint" | "doc") && !o.pkg_opts.locked => {
                o.pkg_opts.locked = true;
            }
            "--offline" if matches!(cmd, "lint" | "doc") && !o.pkg_opts.offline => {
                o.pkg_opts.offline = true;
            }
            "--registry" if matches!(cmd, "lint" | "doc") && o.pkg_opts.registry.is_none() => {
                let path = args
                    .next()
                    .filter(|p| !p.is_empty() && !p.starts_with('-'))?;
                o.pkg_opts.registry = Some(PathBuf::from(path));
            }
            s if matches!(cmd, "lint" | "doc")
                && s.starts_with("--registry=")
                && o.pkg_opts.registry.is_none() =>
            {
                let path = s.strip_prefix("--registry=").unwrap();
                if path.is_empty() || path.starts_with('-') {
                    return None;
                }
                o.pkg_opts.registry = Some(PathBuf::from(path));
            }
            "--iterations" if matches!(cmd, "bench" | "fuzz") && o.iterations.is_none() => {
                o.iterations = Some(number(args.next(), 10000)?)
            }
            "--seed" if cmd == "fuzz" && o.seed.is_none() => {
                o.seed = Some(args.next()?.parse().ok()?)
            }
            "--steps" if cmd == "debug" && o.steps.is_none() => {
                o.steps = Some(number(args.next(), 100_000)?)
            }
            "--break" if cmd == "debug" && o.stop.is_none() => {
                o.stop = Some(number(args.next(), usize::MAX)?)
            }
            "--interactive" if cmd == "debug" && !o.interactive => o.interactive = true,
            _ if !arg.starts_with('-') && !o.arrays && o.file.is_none() => o.file = Some(arg),
            _ => return None,
        }
    }
    o.json = format.unwrap_or_default();
    ((!o.interactive || !o.json)
        && !(o.arrays
            && (o.filter.is_some()
                || o.targets.is_some()
                || o.baseline.is_some()
                || o.warmup.is_some())))
    .then_some(o)
}

pub fn command(mut args: impl Iterator<Item = String>) -> ExitCode {
    let cmd = args.next().unwrap();
    let mut opts = match options(&cmd, args) {
        Some(opts) => opts,
        None => return usage(),
    };
    if opts
        .targets
        .as_deref()
        .is_some_and(|ts| ts.split(',').any(|t| t == "js"))
    {
        match pipeline::select(opts.pipeline.as_deref()) {
            Ok(pipeline::Requested::Legacy) => {
                return report(
                    "bench",
                    "",
                    pipeline::reject_legacy("bench", "js"),
                    opts.json,
                );
            }
            Err((source, value)) => {
                return usage_error_maybe_json(
                    &format!("invalid {source} value '{value}'"),
                    opts.json,
                );
            }
            _ => {}
        }
    } else if opts.pipeline.is_some() {
        return usage();
    }
    if opts.pkg_opts.registry.is_none() && !opts.pkg_opts.offline {
        opts.pkg_opts.registry = env::var_os("SHIKI_REGISTRY")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
    }
    opts.pkg_opts.json = opts.json;
    // Unannotated Native cases retain their ordinary seed timing path.
    // Stage A routes @budget itself to the self-hosted compiler (ADR 0429).
    if opts.check_budget && (opts.arrays || opts.targets.as_deref() != Some("native")) {
        return report(
            "bench",
            "",
            Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "--check-budget requires --target native and an @bench suite",
            ),
            opts.json,
        );
    }
    if let Some(path) = &opts.policy {
        if opts.targets.as_deref() != Some("wasip2")
            && (opts.targets.as_deref() != Some("wasm") || crate::frontend::primary() != "stage2")
        {
            return usage();
        }
        let component = opts.targets.as_deref() == Some("wasip2");
        let snapshot = shiki_compiler::compiler_host::wasi_policy::snapshot(path, component);
        if let Err(message) = snapshot {
            if opts.json {
                eprintln!(
                    "{}",
                    diagnostic_json(path, &Diagnostic::new("SHK-I005", Span::default(), message))
                );
            } else {
                eprintln!("SHK-I005 {message}");
            }
            return ExitCode::FAILURE;
        }
    }
    if opts.arrays {
        return bench_arrays(&opts);
    }
    if cmd == "explain" {
        let Some(code) = opts.file else {
            return usage();
        };
        let Some(advice) = explain(&code) else {
            // Codes are SHK- plus a category letter and three digits.
            let known: Vec<String> = ('A'..='Z')
                .flat_map(|c| (0..=99).map(move |n| format!("SHK-{c}{n:03}")))
                .filter(|c| explain(c).is_some())
                .collect();
            let hint = shiki_syntax::suggest::did_you_mean(&code, known.iter().map(String::as_str));
            let message = format!("unknown diagnostic code {code}{hint}");
            if opts.json {
                println!("{}", json!({"code":code,"error":message}));
            } else {
                eprintln!("{message}");
            }
            return ExitCode::FAILURE;
        };
        if opts.json {
            println!("{}", json!({"code":code,"advice":advice}));
        } else {
            println!("{code}  {advice}");
        }
        return ExitCode::SUCCESS;
    }
    if matches!(cmd.as_str(), "lint" | "doc") {
        let explicit_ws = opts.workspace || !opts.packages.is_empty();
        if explicit_ws {
            if let Some(path) = opts.file.as_deref()
                && !Path::new(path).is_dir()
            {
                return usage_error_maybe_json(
                    "--workspace and -p/--package cannot be combined with a file path",
                    opts.json,
                );
            }
            return run_workspace_dev(&cmd, &opts, true);
        }
        let implicit_ws = match opts.file.as_deref() {
            None => package::workspace::is_in_virtual_workspace(None),
            Some(dir) if Path::new(dir).is_dir() => {
                package::workspace::is_virtual_workspace_dir(Path::new(dir))
            }
            _ => false,
        };
        if implicit_ws {
            return run_workspace_dev(&cmd, &opts, false);
        }
    }
    // lint and doc cover every module: all files of a plain directory, or
    // the entry and the other modules under a package's src/.
    let projects = match opts.file.as_deref() {
        Some(path)
            if cmd == "doc"
                && !Path::new(path).exists()
                && let Some(source) = shiki_interpreter::standard_module(path) =>
        {
            if path.starts_with("std.plot.export.") {
                return report(
                    path,
                    "",
                    Diagnostic::new(
                        "SHK-I001",
                        Span::default(),
                        format!("private module '{path}'"),
                    ),
                    opts.json,
                );
            }
            let mut project = Project::file(path);
            let mut canonical = source.to_owned();
            if let Some(ext) = shiki_interpreter::standard_extension(path) {
                canonical.push_str(ext);
            }
            project.source = Some(canonical);
            vec![project]
        }
        Some(path) if !Path::new(path).is_dir() => {
            if matches!(cmd.as_str(), "lint" | "doc")
                && let Some(root) = frontend::owning_package_dir(Path::new(path))
            {
                match package::resolve_file(&root, Path::new(path), &opts.pkg_opts, &cmd) {
                    Ok(project) => vec![project],
                    Err(e) if cmd == "lint" || e.mandatory => return package_error(e, opts.json),
                    Err(_) => vec![Project::file(path)],
                }
            } else if cmd == "lint"
                && let Some(root) = tests_root(Path::new(path))
            {
                match open_tests_file(&root, path.into(), &opts.pkg_opts) {
                    Ok(project) => vec![project],
                    Err(e) => return package_error(e, opts.json),
                }
            } else {
                vec![Project::file(path)]
            }
        }
        path if matches!(cmd.as_str(), "lint" | "doc") => match modules(&cmd, path, &opts.pkg_opts)
        {
            Ok(projects) => projects,
            Err(e) => return package_error(e, opts.json),
        },
        path if cmd == "bench" => match open_project(path, &package::Options::default(), "bench") {
            Ok(project) => vec![project],
            Err(e) => return package_error(e, opts.json),
        },
        path => match package::open(path.map(Path::new)) {
            Ok(project) => vec![project],
            Err(e) => return package_error(e, opts.json),
        },
    };
    let directory = opts.file.as_deref().is_none_or(|p| Path::new(p).is_dir());
    let all_warnings = package::dedup_warnings(projects.iter().flat_map(|p| p.warnings.clone()));
    package::emit_warnings(&all_warnings, opts.json);
    let several = projects.len() > 1;
    let lint_json_dir = cmd == "lint" && opts.json && directory;
    let mut docs = Docs::default();
    let mut lint_reports = Vec::new();
    let mut reported = Reported::default();
    let mut status = ExitCode::SUCCESS;
    #[cfg(not(target_family = "wasm"))]
    let mut views = if matches!(cmd.as_str(), "lint" | "doc") {
        PackageViews::collect(&projects)
    } else {
        PackageViews::default()
    };
    for project in &projects {
        let mut sources = vec![(project.entry.display().to_string(), String::new())];
        let result = read_entry(project).and_then(|original| {
            #[cfg(not(target_family = "wasm"))]
            if matches!(cmd.as_str(), "lint" | "doc")
                && crate::frontend::primary() == "stage2"
                && !crate::stage2_detect::uses_parallel_chunks(&project.entry, false)
            {
                sources[0].1 = original.clone();
                return match cmd.as_str() {
                    "lint" => lint_stage2(
                        project,
                        &original,
                        &opts,
                        lint_json_dir.then_some(&mut lint_reports),
                        &mut sources,
                        &mut views,
                    ),
                    "doc" => doc_stage2(
                        project,
                        &original,
                        &DocModule::new(project, several),
                        &mut docs,
                        &mut sources,
                        &mut views,
                    ),
                    _ => unreachable!(),
                };
            }
            let mut load_report = LoadReport::default();
            let program = load_entry(
                project,
                &mut sources,
                false,
                original.clone(),
                (cmd == "lint").then_some(&mut load_report),
            )?;
            let checked = shiki_interpreter::check(&program)?;
            let src = &sources[0].1;
            match cmd.as_str() {
                "lint" => lint(
                    project,
                    (src, &original),
                    &load_report,
                    &program,
                    &checked,
                    &opts,
                    lint_json_dir.then_some(&mut lint_reports),
                ),
                "doc" => {
                    let module = DocModule::new(project, several);
                    docs.add(src, &program, &checked, &module);
                    docs.reexports(&sources, &program, &module);
                    Ok(true)
                }
                "fuzz" => fuzz(src, &opts),
                "bench" => bench(project, &checked, &opts),
                "debug" => debug(&sources, &checked, &opts),
                _ => unreachable!(),
            }
        });
        match result {
            Ok(true) => {}
            Ok(false) => status = ExitCode::FAILURE,
            Err(mut e) => {
                project.explain_import(&mut e, &mut sources);
                e.message = project.user_names(&e.message);
                let (path, src) = &sources[e.span.file];
                if !reported.first(path, &e) {
                    status = ExitCode::FAILURE;
                } else if lint_json_dir {
                    let lines = super::Lines::new(src);
                    let mut entry = warning(&lines, e.span, e.code, e.message);
                    entry["severity"] = json!("error");
                    lint_reports.push(json!({
                        "path": path,
                        "diagnostics": [entry],
                        "suppressed": [],
                    }));
                    status = ExitCode::FAILURE;
                } else {
                    status = report(path, src, e, opts.json);
                }
            }
        }
    }
    if lint_json_dir {
        println!("{}", json!({"files": lint_reports}));
    }
    if cmd == "doc" && status == ExitCode::SUCCESS {
        docs.print(opts.json);
    }
    status
}

fn run_workspace_dev(cmd: &str, opts: &Options, explicit_ws: bool) -> ExitCode {
    let ws_root = match package::workspace::find_root(opts.file.as_deref().map(Path::new)) {
        Ok(Some(r)) => r,
        Ok(None) => {
            let msg = if explicit_ws {
                "no [workspace] found in shiki.toml; --workspace and -p/--package require a workspace"
            } else {
                "no [workspace] found in shiki.toml"
            };
            return usage_error_maybe_json(msg, opts.json);
        }
        Err(e) => return package_error(e, opts.json),
    };
    let ws = match package::workspace::Workspace::load(&ws_root) {
        Ok(ws) => ws,
        Err(e) => return package_error(e, opts.json),
    };
    let selected = match ws.select(&opts.packages) {
        Ok(selected) => selected,
        Err(msg) => return usage_error_maybe_json(&msg, opts.json),
    };
    let drifts = ws.version_drift(&opts.pkg_opts);
    let mut seen_warnings: HashSet<package::ManifestWarning> = HashSet::new();
    if !opts.json {
        for w in &ws.warnings {
            if seen_warnings.insert(w.clone()) {
                eprintln!("{}", w.display_line());
            }
        }
        package::workspace::emit_version_drift(&drifts, false);
    }

    let mut member_json: Vec<serde_json::Value> = Vec::new();
    let mut all_lint_files: Vec<serde_json::Value> = Vec::new();
    let mut combined_docs = Docs::default();
    let mut failed_members: Vec<String> = Vec::new();
    let mut reported = Reported::default();

    for member in selected {
        if !opts.json {
            eprintln!("==> workspace {cmd}: {} ({})", member.name, member.rel_path);
        }
        let dir_str = member.dir.to_string_lossy().into_owned();
        let projects = match modules(cmd, Some(&dir_str), &opts.pkg_opts) {
            Ok(projects) => projects,
            Err(e) => {
                let err_msg = e.message.clone();
                if !opts.json {
                    let _ = package_error(e, false);
                }
                failed_members.push(member.name.clone());
                if opts.json {
                    if cmd == "lint" {
                        member_json.push(json!({
                            "name": member.name,
                            "path": member.rel_path,
                            "status": "failed",
                            "error": err_msg,
                            "files": [],
                        }));
                    } else {
                        member_json.push(json!({
                            "name": member.name,
                            "path": member.rel_path,
                            "status": "failed",
                            "error": err_msg,
                            "functions": [],
                            "types": [],
                            "constants": [],
                            "theorems": [],
                            "reexports": [],
                        }));
                    }
                }
                continue;
            }
        };
        if !opts.json {
            for w in package::dedup_warnings(projects.iter().flat_map(|p| p.warnings.clone())) {
                if seen_warnings.insert(w.clone()) {
                    eprintln!("{}", w.display_line());
                }
            }
        }
        let several = projects.len() > 1;
        let mut member_lint_reports = Vec::new();
        let mut member_docs = Docs::default();
        let mut member_ok = true;
        let mut member_error: Option<String> = None;
        #[cfg(not(target_family = "wasm"))]
        let mut views = PackageViews::collect(&projects);

        for project in &projects {
            let mut sources = vec![(project.entry.display().to_string(), String::new())];
            let result = read_entry(project).and_then(|original| {
                #[cfg(not(target_family = "wasm"))]
                if matches!(cmd, "lint" | "doc")
                    && crate::frontend::primary() == "stage2"
                    && !crate::stage2_detect::uses_parallel_chunks(&project.entry, false)
                {
                    sources[0].1 = original.clone();
                    return match cmd {
                        "lint" => lint_stage2(
                            project,
                            &original,
                            opts,
                            opts.json.then_some(&mut member_lint_reports),
                            &mut sources,
                            &mut views,
                        ),
                        "doc" => doc_stage2(
                            project,
                            &original,
                            &DocModule::new(project, several),
                            &mut member_docs,
                            &mut sources,
                            &mut views,
                        ),
                        _ => unreachable!(),
                    };
                }
                let mut load_report = LoadReport::default();
                let program = load_entry(
                    project,
                    &mut sources,
                    false,
                    original.clone(),
                    (cmd == "lint").then_some(&mut load_report),
                )?;
                let checked = shiki_interpreter::check(&program)?;
                let src = &sources[0].1;
                match cmd {
                    "lint" => lint(
                        project,
                        (src, &original),
                        &load_report,
                        &program,
                        &checked,
                        opts,
                        opts.json.then_some(&mut member_lint_reports),
                    ),
                    "doc" => {
                        let module = DocModule::new(project, several);
                        member_docs.add(src, &program, &checked, &module);
                        member_docs.reexports(&sources, &program, &module);
                        Ok(true)
                    }
                    _ => unreachable!(),
                }
            });
            match result {
                Ok(true) => {}
                Ok(false) => member_ok = false,
                Err(mut e) => {
                    project.explain_import(&mut e, &mut sources);
                    e.message = project.user_names(&e.message);
                    let (path, src) = &sources[e.span.file];
                    member_ok = false;
                    // A member that fails only because of another one still
                    // names the error in its own JSON for `doc`.
                    if !(cmd == "doc" && opts.json) && !reported.first(path, &e) {
                        continue;
                    }
                    if cmd == "lint" && opts.json {
                        let lines = super::Lines::new(src);
                        let mut entry = warning(&lines, e.span, e.code, e.message);
                        entry["severity"] = json!("error");
                        member_lint_reports.push(json!({
                            "path": path,
                            "diagnostics": [entry],
                            "suppressed": [],
                        }));
                    } else if cmd == "doc" && opts.json {
                        member_error = Some(format!("{path}: {}: {}", e.code, e.message));
                    } else {
                        let _ = report(path, src, e, opts.json);
                    }
                }
            }
        }
        if !member_ok {
            failed_members.push(member.name.clone());
        }
        if cmd == "lint" && opts.json {
            all_lint_files.extend(member_lint_reports.iter().cloned());
            member_json.push(json!({
                "name": member.name,
                "path": member.rel_path,
                "status": if member_ok { "ok" } else { "failed" },
                "files": member_lint_reports,
            }));
        } else if cmd == "doc" {
            if !opts.json {
                combined_docs.markdown.push(format!(
                    "# Member `{}` ({})\n",
                    member.name, member.rel_path
                ));
                combined_docs.markdown.extend(member_docs.markdown);
            } else {
                let mut obj = json!({
                    "name": member.name,
                    "path": member.rel_path,
                    "status": if member_ok { "ok" } else { "failed" },
                    "functions": member_docs.functions,
                    "types": member_docs.types,
                    "constants": member_docs.constants,
                    "theorems": member_docs.theorems,
                    "reexports": member_docs.reexports,
                });
                if let Some(err) = member_error {
                    obj["error"] = json!(err);
                }
                member_json.push(obj);
            }
            combined_docs.functions.extend(member_docs.functions);
            combined_docs.types.extend(member_docs.types);
            combined_docs.constants.extend(member_docs.constants);
            combined_docs.theorems.extend(member_docs.theorems);
            combined_docs.reexports.extend(member_docs.reexports);
        }
    }

    if opts.json {
        if cmd == "lint" {
            println!(
                "{}",
                json!({
                    "schemaVersion": 1,
                    "workspace": true,
                    "status": if failed_members.is_empty() { "ok" } else { "failed" },
                    "members": member_json,
                    "files": all_lint_files,
                    "versionDrift": package::workspace::version_drift_json(&drifts),
                })
            );
        } else {
            println!(
                "{}",
                json!({
                    "schemaVersion": DOC_SCHEMA,
                    "workspace": true,
                    "status": if failed_members.is_empty() { "ok" } else { "failed" },
                    "members": member_json,
                    "functions": combined_docs.functions,
                    "types": combined_docs.types,
                    "constants": combined_docs.constants,
                    "theorems": combined_docs.theorems,
                    "reexports": combined_docs.reexports,
                    "versionDrift": package::workspace::version_drift_json(&drifts),
                })
            );
        }
    } else {
        if cmd == "doc" && failed_members.is_empty() {
            combined_docs.print(false);
        }
        if !failed_members.is_empty() {
            eprintln!(
                "error: workspace {cmd} failed for member(s): {}",
                failed_members.join(", ")
            );
        }
    }
    if failed_members.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The compile errors that a run has reported already. `lint` and `doc` load
/// each module with everything it imports, so one broken module stops every
/// importer with the same diagnostic (#1107).
#[derive(Default)]
struct Reported(HashSet<(PathBuf, usize, usize, &'static str, String)>);

impl Reported {
    /// Whether this is the first report of `d` in the file `path`.
    fn first(&mut self, path: &str, d: &Diagnostic) -> bool {
        // Two modules can reach one file by different spellings of its path.
        let file = fs::canonicalize(path).unwrap_or_else(|_| path.into());
        self.0
            .insert((file, d.span.start, d.span.end, d.code, d.message.clone()))
    }
}

/// Whether an unsuppressed finding makes `lint` exit with 1. A formatting
/// difference alone does not, unless `[lint]` or `--deny-warnings` says so:
/// `shiki fmt --check` is the format gate (#1137).
fn fails(code: &str, severity: Option<package::LintSeverity>, o: &Options) -> bool {
    match severity {
        Some(package::LintSeverity::Allow) => false,
        Some(package::LintSeverity::Deny) => true,
        Some(package::LintSeverity::Warn) => o.deny_warnings,
        None => o.deny_warnings || code != "SHK-W002",
    }
}

fn severity_name(severity: package::LintSeverity) -> &'static str {
    match severity {
        package::LintSeverity::Deny => "error",
        package::LintSeverity::Warn | package::LintSeverity::Allow => "warning",
    }
}

/// A project of one more file that shares the packages of `template`.
fn sibling(template: &Project, packages: Vec<super::Package>, entry: PathBuf) -> Project {
    Project {
        entry,
        packages,
        source: None,
        loose: false,
        extra: vec![],
        generated: Default::default(),
        lint: template.lint.clone(),
        warnings: template.warnings.clone(),
    }
}

/// The package root whose `tests/` directory holds `file` (ADR 0131).
#[cfg(not(target_family = "wasm"))]
fn tests_root(file: &Path) -> Option<PathBuf> {
    let (root, file) = frontend::test_package(file)?;
    file.starts_with(root.join("tests")).then_some(root)
}

/// The projects of `lint` and `doc` for a directory argument. `lint` also
/// covers the integration tests of a package; `doc` describes `src/` only.
fn modules(
    cmd: &str,
    path: Option<&str>,
    pkg_opts: &package::Options,
) -> Result<Vec<Project>, package::Error> {
    if let Some(dir) = path.map(Path::new)
        && !dir.join("shiki.toml").is_file()
    {
        let files = shiki_files(dir);
        if files.is_empty() {
            return Err(package::Error {
                file: dir.to_owned(),
                message: "directory has no shiki.toml and no .shiki files".into(),
                mandatory: false,
            });
        }
        let mut cache: std::collections::HashMap<PathBuf, Project> =
            std::collections::HashMap::new();
        let mut projects = Vec::with_capacity(files.len());
        for f in files {
            if let Some(root) = frontend::owning_package_dir(&f) {
                let template = match cache.get(&root) {
                    Some(p) => p,
                    None => {
                        let opened = package::resolve(Some(&root), pkg_opts, "check")?;
                        cache.insert(root.clone(), opened);
                        &cache[&root]
                    }
                };
                projects.push(sibling(template, template.packages.clone(), f));
            } else if cmd == "lint"
                && let Some(root) = tests_root(&f)
            {
                projects.push(open_tests_file(&root, f, pkg_opts)?);
            } else {
                projects.push(Project::file(&f.display().to_string()));
            }
        }
        return Ok(projects);
    }
    let project = package::resolve(path.map(Path::new), pkg_opts, "check")?;
    let src = project.packages[0].src.clone();
    let mut projects = vec![];
    for file in shiki_files(&src)
        .into_iter()
        .filter(|f| *f != project.entry)
    {
        projects.push(sibling(&project, project.packages.clone(), file));
    }
    if cmd == "lint"
        && let Some(root) = src.parent()
    {
        let base = root.join("tests");
        let files = shiki_files(&base);
        if !files.is_empty() {
            let mut packages = project.packages.clone();
            super::enter_tests(&mut packages, root, base);
            for file in files {
                projects.push(sibling(&project, packages.clone(), file));
            }
        }
    }
    projects.insert(0, project);
    Ok(projects)
}

/// One file below `tests/`, shown under the path the user wrote.
#[cfg(not(target_family = "wasm"))]
fn open_tests_file(
    root: &Path,
    file: PathBuf,
    pkg_opts: &package::Options,
) -> Result<Project, package::Error> {
    let path = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
    let mut project = super::open_test_path(root, &path, pkg_opts)?;
    project.entry = file;
    Ok(project)
}

/// The module path of a project's entry relative to its source directory.
fn module_name(project: &Project) -> String {
    // The entry of `shiki doc geo/src/a.shiki` is relative, the directory of
    // its package is not.
    let src = Some(project.packages[0].src.as_path());
    let src = src.filter(|p| !p.as_os_str().is_empty());
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (entry, src) = (real(&project.entry), real(src.unwrap_or(Path::new("."))));
    let relative = entry.strip_prefix(&src).unwrap_or(&project.entry);
    // `std.web` is a module, not a file with an extension.
    let path = match relative.extension() {
        Some(ext) if ext == "shiki" => relative.with_extension(""),
        _ => relative.to_owned(),
    };
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(".")
}

fn explain(code: &str) -> Option<&'static str> {
    Some(match code {
        "SHK-L001" | "SHK-L002" => "Check literal ranges, delimiters and escape sequences.",
        "SHK-F001" => "The formatter could not preserve the token stream. Check the syntax.",
        "SHK-P001" => "Check delimiters, separators and the syntax of the enclosing declaration.",
        "SHK-C001" => {
            "Use closed, pure expressions: literals, operators, immutable local bindings and, in a const initializer, other consts."
        }
        "SHK-C002" => {
            "Reduce the size or nesting of compile-time expressions and macro expansions."
        }
        "SHK-C003" => "Check compile-time division, shift counts and Int overflow.",
        "SHK-C004" => "Break the cycle between const initializers with a literal value.",
        "SHK-N001" => "Check the declaration, spelling, qualification and imports for the name.",
        "SHK-N002" => "Rename the duplicate declaration or binding.",
        "SHK-N004" => "Check the public visibility of the referenced item.",
        "SHK-N005" => "Check the notebook for cycles and unsupported declarations.",
        "SHK-I001" => "Check that the source path exists and contains UTF-8 text.",
        "SHK-I002" | "SHK-I003" => "Check module paths and cycles in the import graph.",
        "SHK-I004" => "Check the project manifest, dependency paths and lock file.",
        "SHK-I005" => "Check policy fields, paths and permitted operations.",
        "SHK-I006" => {
            "Check the database and statement names, parameters and row fields against the policy."
        }
        "SHK-T001" => "Compare the expected and inferred type. A trailing semicolon produces Unit.",
        "SHK-T002" => "Check argument counts and required fields.",
        "SHK-T003" => "Add an explicit type annotation where inference is ambiguous.",
        "SHK-T004" => "Use a mutable binding for reassignment.",
        "SHK-T005" => "Check early exits and the enclosing return type.",
        "SHK-T006" => "Closures capture `let mut` variables by value; return new values instead.",
        "SHK-T007" => "Check trait bounds and implementation signatures.",
        "SHK-T008" => "Check whether the type is a valid map key.",
        "SHK-T009" | "SHK-T010" => "Check tensor shape, precision and physical dimensions.",
        "SHK-T011" => "Check the field types accepted by this codec.",
        "SHK-T012" => "Use the checked constructor to enforce the record invariant.",
        "SHK-T013" => {
            "An affine value can only be moved once. A linear value must be consumed exactly once on every path: pass it to its owner, destructure it, or schedule it with `defer`."
        }
        "SHK-T014" => {
            "A @no_alloc function or one of its callees may allocate. Read the noted operation or call chain."
        }
        "SHK-T015" => {
            "Values never change in place: keep the result (`xs = xs.push(x)`), or discard it explicitly with `let _ = ...`."
        }
        "SHK-T016" => {
            "A `local` value, or one borrowed from it, escapes its scope. Return or store a copy (`v.to_string()`, `v.to_array()`), declare the receiving parameter `local`, or declare the target `let local mut`."
        }
        "SHK-M001" | "SHK-M002" => {
            "Check pattern coverage and unreachable alternatives; use let-else for a refutable let."
        }
        "SHK-M003" => "Simplify the match: pattern coverage analysis exceeded its limit.",
        "SHK-M005" => {
            "Check the state machine: state names, transition targets and temporal properties."
        }
        "SHK-N003" => "Start enum variant names with an uppercase letter.",
        "SHK-R006" => {
            "An input or output operation failed (console, files, sockets, processes). Check the message, paths and permissions."
        }
        "SHK-M004" => {
            "Bind the same names with matching mutability in every alternative of an or-pattern."
        }
        "SHK-K001" => "Check the proof goal and the types of its dependent indices.",
        "SHK-K002" => "Check the complete source revision and regenerate the certificate.",
        "SHK-H001" | "SHK-H002" => "Inspect unresolved holes and the patch revision.",
        "SHK-E001" => "Check the effects declared by the caller and callee.",
        "SHK-E002" => "Check the async context of the awaited expression.",
        "SHK-R001" => "Check integer overflow, narrowing conversions and shift counts.",
        "SHK-R002" => "Exclude zero before integer division or remainder.",
        "SHK-R003" | "SHK-R004" => {
            "Check assertions, contracts, loop invariants and decreasing measures."
        }
        "SHK-R005" => "Bound recursion and nesting depth.",
        "SHK-R007" | "SHK-R008" => "Check indices and container sizes.",
        "SHK-R009" | "SHK-R010" | "SHK-R011" => {
            "Check task cancellation, worker availability and async errors."
        }
        "SHK-R012" => {
            "The program called panic, todo or unreachable. Check the message and the code path that reached it."
        }
        "SHK-B001" => "Check supported features for the selected target.",
        "SHK-B002" => "Check the required compiler, runtime and linker.",
        "SHK-B004" => {
            "The note of build --explain names the route that generated the code, such as Cranelift for native code. It is not an error. An unsupported program stops with SHK-B001 and no other backend is tried. SHK-B005 notes report copies, and SHK-B008 notes report the runtime checks of refined types."
        }
        "SHK-B005" => {
            "The noted update copies a collection or struct because another binding, closure, loop iteration or caller still uses the old value. Values are never changed through an alias; drop the other use to update in place."
        }
        "SHK-B006" => {
            "The compiler generated invalid code. Report the whole message with the program; no other backend is tried in its place."
        }
        "SHK-B007" => {
            "Drop --pipeline legacy or SHIKI_PIPELINE=legacy. Native and WASI (`--target wasm`) builds then compile directly, and report SHK-B001 at what they cannot compile. shiki run uses the interpreter."
        }
        "SHK-B008" => {
            "The note tells whether the compiler removed the runtime check of a refined type. A retained check runs as written. Test the condition before the constructor call to let the compiler prove it."
        }
        "SHK-B009" => {
            "JavaScript cannot choose the type arguments of a generic pub fn, so --target js leaves it out of the exports. Add a concrete pub fn that calls it to export that instance."
        }
        "SHK-B003" => "Check the compatibility baseline and reported differences.",
        "SHK-W001" => "Remove unused parameters or prefix intentionally unused names with _.",
        "SHK-W002" => {
            "Run shiki fmt or shiki lint --fix and review the formatting. It fails shiki lint only with --deny-warnings or [lint] formatting = \"deny\"."
        }
        "SHK-W003" => "Remove the unused local binding or prefix its name with _.",
        "SHK-W004" => "Remove mut from a binding that is never reassigned.",
        "SHK-W005" => "Remove the unused import.",
        "SHK-W006" => "Remove the private function that nothing calls, or prefix its name with _.",
        "SHK-W007" => "Remove the code after return, break, continue or panic; it never runs.",
        "SHK-W008" => {
            "Write // shiki-allow with a lint code (SHK-W001 to SHK-W007, SHK-W009 to SHK-W013) and a reason on the line before the warning."
        }
        "SHK-W010" => {
            "Use group_by(f) for a map of all elements by key, or sort by the key before group_by_key."
        }
        "SHK-W011" => {
            "A Result return value was discarded. Handle it with `?` or `match`, bind it, or discard it explicitly with `let _ = ...`."
        }
        "SHK-W012" => {
            "Task.sleep returns Err at once, without waiting, for more than 10 seconds unless timeout_ms in the policy allows it. Handle the Result with `?` or `match`, or split a long wait."
        }
        "SHK-W013" => {
            "A prefix await stops before the first ?, so a later async call needs parentheses. Write .await after each async call, as in f().await?.g().await?, or run shiki lint --fix."
        }
        "SHK-W009" => {
            "Earlier integer ranges and literals already match every value; remove the arm, or merge it into them."
        }
        "SHK-D001" => {
            "The debugger stopped at its default limit. Pass --steps N to choose how long a trace to inspect."
        }
        "SHK-D002" => "Choose a --break line within the entry file.",
        "SHK-X000" => {
            "The self-hosted checker does not support this expression, statement or assignment target. Rewrite it at the reported position. If the code is valid Shiki, report the whole message with the program."
        }
        _ => return None,
    })
}

// Synthetic newtype functions point at the type name, not a source body,
// and generated layout code (ADR 0108) has no source text at all.
/// A declared name without the module prefix that linking adds
/// (`@::add`, `geo::shapes::Point`).
fn unqualified(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

fn source_functions(p: &Program) -> impl Iterator<Item = (Option<Span>, &shiki_syntax::Function)> {
    p.functions
        .iter()
        .filter(|f| !f.name.text.contains("@default$"))
        .map(|f| (None, f))
        .chain(
            p.impls
                .iter()
                .filter(|i| !i.derived)
                .flat_map(|i| i.methods.iter().map(|f| (Some(i.target.span), f))),
        )
        .filter(|(_, f)| {
            f.name.span.file == 0
                && !f.name.span.is_synthetic()
                && f.name.span.start < f.name.span.end
                && f.body.span.start >= f.name.span.end
        })
}

fn warning(lines: &super::Lines<'_>, span: Span, code: &str, message: String) -> serde_json::Value {
    let (line, column) = lines.line_column(span.start);
    let (end_line, end_column) = lines.line_column(span.end);
    json!({"code":code,"severity":"warning","line":line,"column":column,
        "endLine":end_line,"endColumn":end_column,
        "span":{"startByte":span.start,"endByte":span.end},"message":message})
}

/// The lint codes a `// shiki-allow` comment may name.
pub(crate) const LINT_CODES: &[&str] = &[
    "SHK-W001", "SHK-W002", "SHK-W003", "SHK-W004", "SHK-W005", "SHK-W006", "SHK-W007", "SHK-W009",
    "SHK-W010", "SHK-W011", "SHK-W012", "SHK-W013",
];

/// A `// shiki-allow` comment alone on its line: where it is, and the
/// code and reason it names or why it cannot suppress anything. Only
/// comment tokens count, not text inside a string literal.
struct Suppression<'s> {
    span: Span,
    parsed: Result<(&'s str, &'s str), String>,
}

/// Every `// shiki-allow` comment of `src`, read the same way for
/// suppressing (ADR 0132) and for SHK-W008: the code and the reason are
/// separated by any whitespace.
fn suppressions(src: &str) -> Vec<Suppression<'_>> {
    let Ok(tokens) = shiki_syntax::lex(src) else {
        return vec![];
    };
    let mut out = vec![];
    for t in tokens
        .iter()
        .filter(|t| t.kind == shiki_syntax::Kind::Trivia)
    {
        let text = t.text(src);
        let Some(rest) = text.strip_prefix("// shiki-allow") else {
            continue;
        };
        let line_start = src[..t.span.start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
        if !src[line_start..t.span.start].trim().is_empty() {
            continue;
        }
        let span = Span {
            file: 0,
            start: t.span.start,
            end: t.span.start + text.trim_end().len(),
        };
        let rest = rest.trim_end();
        let parsed = if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            Err("shiki-allow needs a lint code and a reason".to_owned())
        } else {
            let rest = rest.trim_start();
            let (code, reason) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(c, r)| (c, r.trim()));
            if code.is_empty() {
                Err("shiki-allow needs a lint code and a reason".to_owned())
            } else if !LINT_CODES.contains(&code) {
                let hint = shiki_syntax::suggest::did_you_mean(code, LINT_CODES.iter().copied());
                Err(format!("shiki-allow names unknown lint code {code}{hint}"))
            } else if reason.is_empty() {
                Err(format!("shiki-allow {code} needs a reason after the code"))
            } else {
                Ok((code, reason))
            }
        };
        out.push(Suppression { span, parsed });
    }
    out
}

/// Byte ranges `(start, end)` of each line in `src`, handling `\r\n`, `\n`,
/// and standalone `\r` line endings without including the terminator.
fn line_ranges(src: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push((start, i));
            i += usize::from(bytes.get(i + 1) == Some(&b'\n')) + 1;
            start = i;
        } else if bytes[i] == b'\n' {
            out.push((start, i));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push((start, bytes.len()));
    out
}

/// The reason of a valid `// shiki-allow CODE reason` above `span`, skipping
/// intervening attributes, doc comments, and other `// shiki-allow` lines.
fn allowed<'s>(
    src: &str,
    ranges: &[(usize, usize)],
    list: &[Suppression<'s>],
    span: Span,
    code: &str,
) -> Option<&'s str> {
    let line_idx = ranges
        .partition_point(|&(start, _)| start <= span.start)
        .saturating_sub(1);
    for &(start, end) in ranges[..line_idx].iter().rev() {
        if let Some(reason) = list
            .iter()
            .filter(|s| (start..end).contains(&s.span.start))
            .find_map(|s| match s.parsed {
                Ok((c, reason)) if c == code => Some(reason),
                _ => None,
            })
        {
            return Some(reason);
        }
        let trimmed = src[start..end].trim();
        if trimmed.starts_with('@')
            || trimmed.starts_with("///")
            || trimmed.starts_with("// shiki-allow")
        {
            continue;
        }
        break;
    }
    None
}

/// An unused import: where it is, the message, and the edits that remove it.
type UnusedImport = (Span, String, Vec<(Span, String)>);

/// Imports of the entry file whose alias is never used after the imports,
/// and names of `import a.{X, Y}` that are never used (#216), each with
/// the edits that remove it.
fn unused_imports(src: &str, program: &Program, checked: &Checked<'_>) -> Vec<UnusedImport> {
    // Linking resolves the imports away, so read them from the source.
    let Ok(parsed) = shiki_syntax::parse(src) else {
        return vec![];
    };
    let imports: Vec<_> = parsed.imports.iter().collect();
    let Some(after) = imports
        .iter()
        .flat_map(|i| std::iter::once(&i.alias).chain(&i.names))
        .map(|n| n.span.end)
        .max()
    else {
        return vec![];
    };
    let Ok(tokens) = shiki_syntax::lex(src) else {
        return vec![];
    };
    // Collect local declaration spans in file 0 and references resolved to file 0
    // so a same-named local variable or member access does not mask an unused import (#407).
    let mut local_spans: HashSet<Span> = HashSet::new();
    for (site, target) in checked.resolved_bindings() {
        if site.file == 0 && !site.is_synthetic() && target.file == 0 {
            local_spans.insert(site);
            local_spans.insert(target);
        }
    }
    let mut record_decl = |n: &shiki_syntax::Name| {
        if n.span.file == 0 && !n.span.is_synthetic() {
            local_spans.insert(n.span);
        }
    };
    for s in &program.structs {
        record_decl(&s.name);
        for (f, _) in &s.fields {
            record_decl(f);
        }
    }
    for e in &program.enums {
        record_decl(&e.name);
        for (v, _) in &e.variants {
            record_decl(v);
        }
    }
    for t in program.declared_traits() {
        record_decl(&t.name);
    }
    for a in &program.aliases {
        record_decl(&a.name);
    }
    for c in &program.consts {
        record_decl(&c.name);
    }
    for f in program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .filter(|f| f.name.span.file == 0)
    {
        record_decl(&f.name);
        for (n, _) in &f.params {
            record_decl(n);
        }
        f.body.any(&mut |e| {
            use shiki_syntax::{ExprKind, Statement};
            match &e.kind {
                ExprKind::Block(stmts, _) => {
                    for st in stmts {
                        match st {
                            Statement::Let { name, .. } => record_decl(name),
                            Statement::Bind(pat, ..) => {
                                for n in pat.bindings() {
                                    record_decl(n);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ExprKind::Match(_, arms) => {
                    for arm in arms.iter().filter(|a| !a.implicit) {
                        for n in arm.pattern.bindings() {
                            record_decl(n);
                        }
                    }
                }
                ExprKind::For(pat, ..) => {
                    for n in pat.bindings() {
                        record_decl(n);
                    }
                }
                ExprKind::Closure(c) => {
                    for (n, _) in &c.params {
                        record_decl(n);
                    }
                }
                _ => {}
            }
            false
        });
    }
    let words: Vec<_> = tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.kind,
                shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
            )
        })
        .copied()
        .collect();
    let used = |text: &str| {
        words.iter().enumerate().any(|(idx, t)| {
            t.span.start >= after
                && t.identifier(src).as_deref() == Some(text)
                && !local_spans.contains(&t.span)
                && idx.checked_sub(1).is_none_or(|p| {
                    words[p].text(src) != "."
                        || p > 0 && words[p - 1].text(src).starts_with(crate::bindings::ALIAS)
                })
        })
    };
    let mut found = vec![];
    for i in imports {
        if i.names.is_empty() {
            if !used(&i.alias.text) {
                found.push((
                    i.alias.span,
                    format!("unused import {}", i.path),
                    import_line(src, i.alias.span),
                ));
            }
            continue;
        }
        // A re-exported name (`pub import`, ADR 0167) is used by importers.
        let unused: Vec<_> = i
            .names
            .iter()
            .filter(|n| !n.public && !used(&n.text))
            .collect();
        if unused.len() == i.names.len() {
            // Nothing selected is used: remove the whole import.
            let fix = import_line(src, unused[0].span);
            for n in unused {
                found.push((
                    n.span,
                    format!("unused import {}.{}", i.path, n.text),
                    fix.clone(),
                ));
            }
            continue;
        }
        for n in unused {
            found.push((
                n.span,
                format!("unused import {}.{}", i.path, n.text),
                selected_name_edits(src, &tokens, n.span),
            ));
        }
    }
    found
}

/// The line of a single-line import, for deleting it.
fn import_line(src: &str, span: Span) -> Vec<(Span, String)> {
    let start = src[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let end = src[span.end..]
        .find('\n')
        .map_or(src.len(), |i| span.end + i + 1);
    let line = &src[start..end];
    let whole = line.trim_start().starts_with("import ")
        && !line.contains(';')
        && line.contains('{') == line.contains('}');
    if whole {
        vec![(
            Span {
                file: 0,
                start,
                end,
            },
            String::new(),
        )]
    } else {
        vec![]
    }
}

/// Edits removing `X` in `import a.{X, Y}` along with the comma separating
/// it from a neighbour, skipping any comments between the name and comma (#394).
fn selected_name_edits(
    src: &str,
    tokens: &[shiki_syntax::Token],
    span: Span,
) -> Vec<(Span, String)> {
    let trailing_ws = |at: usize| {
        let rest = &src[at..];
        at + rest.len() - rest.trim_start_matches([' ', '\t']).len()
    };
    if let Some(comma) = tokens
        .iter()
        .find(|t| {
            t.span.start >= span.end
                && !matches!(
                    t.kind,
                    shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
                )
        })
        .filter(|t| t.text(src) == ",")
    {
        let end = trailing_ws(comma.span.end);
        let between = &src[span.end..comma.span.start];
        if between.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            return vec![(Span { end, ..span }, String::new())];
        }
        return vec![
            (span, String::new()),
            (
                Span {
                    start: comma.span.start,
                    end,
                    ..span
                },
                String::new(),
            ),
        ];
    }
    // The last name: remove the comma before it.
    if let Some(comma) = tokens
        .iter()
        .rev()
        .find(|t| {
            t.span.end <= span.start
                && !matches!(
                    t.kind,
                    shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
                )
        })
        .filter(|t| t.text(src) == ",")
    {
        let between = &src[comma.span.end..span.start];
        if between
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            return vec![(
                Span {
                    start: comma.span.start,
                    ..span
                },
                String::new(),
            )];
        }
        return vec![
            (
                Span {
                    start: comma.span.start,
                    end: trailing_ws(comma.span.end),
                    ..span
                },
                String::new(),
            ),
            (span, String::new()),
        ];
    }
    vec![(span, String::new())]
}

/// One lint warning with the span to suppress it at and the edits that
/// fix it (byte ranges of the linted file and their replacements).
#[derive(Clone)]
pub(crate) struct Finding {
    pub anchor: Span,
    pub span: Span,
    pub code: &'static str,
    pub message: String,
    pub fix: Vec<(Span, String)>,
    /// The reason of a `// shiki-allow` comment that suppresses it.
    pub suppressed: Option<String>,
    /// When set, `--fix` MUST refuse to apply edits for this finding and report
    /// this reason instead of corrupting transformed/synthetic source spans.
    pub fix_refused: Option<String>,
}

#[derive(Clone, Debug)]
struct SkippedFix {
    code: &'static str,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    start_byte: usize,
    end_byte: usize,
    reason: String,
}

impl SkippedFix {
    fn from_span(lines: &super::Lines<'_>, code: &'static str, span: Span, reason: String) -> Self {
        let (line, column) = lines.line_column(span.start);
        let (end_line, end_column) = lines.line_column(span.end);
        Self {
            code,
            line,
            column,
            end_line,
            end_column,
            start_byte: span.start,
            end_byte: span.end,
            reason,
        }
    }
}

/// The span of the source text from `start` to the end of its statement:
/// the first token, which is enough to point at.
fn statement_span(stmt: &shiki_syntax::Statement) -> Span {
    use shiki_syntax::Statement::*;
    match stmt {
        Bind(p, _, value) => Span {
            end: value.span.end,
            ..p.span
        },
        Let { name, value, .. } => Span {
            end: value.span.end,
            ..name.span
        },
        Assign(name, _, _, value) => Span {
            end: value.span.end,
            ..name.span
        },
        Assert(e) | Discard(e) => e.span,
    }
}

/// Whether renaming the binding `name` to `_name` could capture a reference:
/// `_name` is written somewhere in a function around it, be it a parameter,
/// a local, a global or an interpolation. Only text is compared, so a comment
/// withholds a fix too, but no reference is missed.
fn captures(src: &str, p: &Program, name: &shiki_syntax::Name) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let renamed = format!("_{}", name.text);
    source_functions(p)
        .map(|(_, f)| f.name.span.start..f.body.span.end)
        .filter(|range| range.contains(&name.span.start))
        .any(|range| {
            let text = &src[range];
            text.match_indices(&renamed).any(|(at, _)| {
                !text[..at].ends_with(word) && !text[at + renamed.len()..].starts_with(word)
            })
        })
}

/// Local bindings that are never read (`let`, patterns of `match`,
/// `let ... else`, `if let`, `for` and destructuring `let`), `let mut`
/// bindings that are never assigned, and code after an expression that
/// never completes (`return`, `break`, `continue`, `panic`).
fn locals(p: &Program, checked: &Checked<'_>, src: &str) -> Vec<Finding> {
    use shiki_syntax::{ExprKind, PatKind, Pattern, Statement};
    let mut lets = vec![];
    let mut bound: Vec<(shiki_syntax::Name, bool)> = vec![];
    let mut assigned = vec![];
    let mut unreachable = vec![];
    let never = |e: &shiki_syntax::Expr| {
        matches!(
            e.kind,
            ExprKind::Return(_) | ExprKind::Break(..) | ExprKind::Continue(_)
        ) || checked.type_at(e.span) == Some(&shiki_interpreter::Ty::Never)
    };
    fn shorthand(p: &Pattern, out: &mut Vec<Span>) {
        if let PatKind::Struct(_, fields, _) = &p.kind {
            for (field, inner) in fields {
                if let PatKind::Bind(n) = &inner.kind
                    && n.span == field.span
                {
                    out.push(n.span);
                }
            }
        }
        for child in p.children() {
            shorthand(child, out);
        }
        if let PatKind::Or(alts) = &p.kind {
            alts.iter().for_each(|a| shorthand(a, out));
        }
    }
    /// The bindings of the later alternatives of an or-pattern that bind
    /// the same name as one of the first alternative: a fix renames all.
    fn twins(p: &Pattern, out: &mut Vec<(Span, Vec<shiki_syntax::Name>)>) {
        if let PatKind::Or(alts) = &p.kind {
            if let Some((first, rest)) = alts.split_first() {
                for n in first.bindings() {
                    let same = rest
                        .iter()
                        .flat_map(|a| a.bindings())
                        .filter(|m| m.text == n.text)
                        .cloned()
                        .collect();
                    out.push((n.span, same));
                }
            }
            alts.iter().for_each(|a| twins(a, out));
        }
        for child in p.children() {
            twins(child, out);
        }
    }
    let mut short = vec![];
    let mut alternatives = vec![];
    let mut pattern = |pat: &Pattern| {
        shorthand(pat, &mut short);
        twins(pat, &mut alternatives);
        for name in pat.bindings() {
            bound.push((name.clone(), false));
        }
    };
    for (_, f) in source_functions(p) {
        f.body.any(&mut |e| {
            match &e.kind {
                ExprKind::Block(stmts, tail) => {
                    for stmt in stmts {
                        match stmt {
                            Statement::Let { mutable, name, .. } => {
                                lets.push((*mutable, name.clone()))
                            }
                            Statement::Bind(pat, ..) => pattern(pat),
                            Statement::Assign(name, ..) => assigned.push(name.span),
                            _ => {}
                        }
                    }
                    let mut after = stmts
                        .iter()
                        .map(statement_span)
                        .chain(tail.as_deref().map(|t| t.span));
                    for stmt in stmts {
                        after.next();
                        if let Statement::Discard(value) = stmt
                            && never(value)
                        {
                            if let Some(next) = after.next() {
                                unreachable.push(next);
                            }
                            break;
                        }
                    }
                }
                ExprKind::Match(_, arms) => {
                    for arm in arms.iter().filter(|a| !a.implicit) {
                        pattern(&arm.pattern);
                    }
                }
                ExprKind::For(pat, ..) => pattern(pat),
                _ => {}
            }
            false
        });
    }
    let mut out = vec![];
    let finding = |span: Span, code, message: String, fix: Vec<(Span, String)>| Finding {
        anchor: span,
        span,
        code,
        message,
        fix,
        suppressed: None,
        fix_refused: None,
    };
    // `self` is a method's receiver, also as `mut self`, which the parser
    // rebinds: renaming it would turn the method into an associated function.
    let unused = |n: &shiki_syntax::Name| n.text != "self" && checked.references(n.span).is_empty();
    let local = |n: &shiki_syntax::Name| {
        !n.text.starts_with('_')
            && !n.text.starts_with('$')
            && n.span.file == 0
            && !n.span.is_synthetic()
            && n.span.start < n.span.end
    };
    let prefix = |n: &shiki_syntax::Name| {
        vec![(
            Span {
                end: n.span.start,
                ..n.span
            },
            "_".to_owned(),
        )]
    };
    let tokens = shiki_syntax::lex(src).unwrap_or_default();
    bound.sort_by_key(|(n, _)| n.span);
    bound.dedup_by_key(|(n, _)| n.span);
    for (mutable, name) in lets.into_iter().filter(|(_, n)| local(n)) {
        let uses = checked.references(name.span);
        if unused(&name) {
            // The parser rebinds `mut x` in a pattern with `let mut x = x` at
            // the same span: the loop over patterns below reports it.
            if bound.iter().any(|(n, _)| n.span == name.span) {
                continue;
            }
            let fix = if captures(src, p, &name) {
                vec![]
            } else {
                prefix(&name)
            };
            out.push(finding(
                name.span,
                "SHK-W003",
                format!("unused variable {}", name.text),
                fix,
            ));
        } else if mutable && !uses.is_empty() && !uses.iter().any(|u| assigned.contains(u)) {
            // Remove `mut` and the space after it.
            let fix = tokens
                .iter()
                .rev()
                .find(|t| t.span.end <= name.span.start && t.text(src) == "mut")
                .map(|t| {
                    vec![(
                        Span {
                            end: name.span.start,
                            ..t.span
                        },
                        String::new(),
                    )]
                })
                .unwrap_or_default();
            out.push(finding(
                name.span,
                "SHK-W004",
                format!("variable {} is never reassigned; remove mut", name.text),
                fix,
            ));
        }
    }
    for (name, _) in bound.into_iter().filter(|(n, _)| local(n)) {
        if unused(&name) {
            let rename = |n: &shiki_syntax::Name| {
                if !short.contains(&n.span) {
                    return prefix(n);
                }
                // `P { mut x }` abbreviates `P { x: mut x }`.
                let before = tokens.partition_point(|t| t.span.end <= n.span.start);
                let marker = tokens[..before].iter().rev().find(|t| {
                    !matches!(
                        t.kind,
                        shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
                    )
                });
                if let Some(marker) = marker.filter(|t| t.text(src) == "mut") {
                    let at = Span {
                        end: marker.span.start,
                        ..marker.span
                    };
                    let mut fix = vec![(at, format!("{}: ", n.text))];
                    fix.extend(prefix(n));
                    fix
                } else {
                    vec![(
                        Span {
                            start: n.span.end,
                            ..n.span
                        },
                        format!(": _{}", n.text),
                    )]
                }
            };
            let mut fix = vec![];
            if !captures(src, p, &name) {
                fix = rename(&name);
                for (_, same) in alternatives.iter().filter(|(s, _)| *s == name.span) {
                    fix.extend(same.iter().flat_map(rename));
                }
            }
            out.push(finding(
                name.span,
                "SHK-W003",
                format!("unused variable {}", name.text),
                fix,
            ));
        }
    }
    for span in unreachable
        .into_iter()
        .filter(|s| s.file == 0 && !s.is_synthetic())
    {
        out.push(finding(span, "SHK-W007", "unreachable code".into(), vec![]));
    }
    out
}

/// Private top-level functions that nothing calls (SHK-W006).
fn dead_functions(p: &Program, checked: &Checked<'_>) -> Vec<Finding> {
    let local = |f: &shiki_syntax::Function| {
        f.name
            .text
            .rsplit("::")
            .next()
            .unwrap_or(&f.name.text)
            .to_owned()
    };
    // A file with neither main nor tests is a library or a notebook whose
    // cells are zero-argument functions nobody calls (docs/guide/
    // notebook.md): nothing in it is known to be dead.
    let own = |f: &&shiki_syntax::Function| f.name.span.file == 0 && !f.name.span.is_synthetic();
    if !p
        .functions
        .iter()
        .filter(own)
        .any(|f| f.test || local(f) == "main")
    {
        return vec![];
    }
    let mut out = vec![];
    for f in &p.functions {
        let n = &f.name;
        if n.public
            || f.test
            || f.ghost
            || shiki_interpreter::is_c_import(f)
            || n.span.file != 0
            || n.span.is_synthetic()
            || n.span.start >= n.span.end
            || f.body.span.start < n.span.end
            || matches!(n.text.as_str(), "main" | "@::main")
            || local(f).starts_with('_')
            // An associated function is hoisted as `Type@name` (ADR 0132
            // leaves them out).
            || local(f).contains('@')
            || checked
                .references(n.span)
                .iter()
                .any(|site| !(f.body.span.start..f.body.span.end).contains(&site.start))
        {
            continue;
        }
        let name = n.text.rsplit("::").next().unwrap_or(&n.text);
        out.push(Finding {
            anchor: n.span,
            span: n.span,
            code: "SHK-W006",
            message: format!("function {name} is never used"),
            fix: vec![],
            suppressed: None,
            fix_refused: None,
        });
    }
    out
}

/// `group_by_key` makes a new group whenever the key changes, so a map of its
/// result keeps only the last run of each key (ADR 0359). A sort in the same
/// method chain makes equal keys adjacent. A method of the program with the
/// same name on another type is not reported.
fn lost_groups(p: &Program, checked: &Checked<'_>) -> Vec<Finding> {
    let sequence = |e: &Expr| {
        matches!(
            checked.type_at(e.span),
            Some(Ty::Array(_) | Ty::Iterator(_))
        )
    };
    let grouped = |mut e: &Expr| -> Option<Name> {
        while let ExprKind::Method(base, name, _) = &e.kind {
            if !sequence(base) {
                return None;
            }
            match name.text.as_str() {
                "iter" => e = base,
                "group_by_key" => {
                    let mut source = base;
                    while let ExprKind::Method(base, name, _) = &source.kind {
                        if name.text.starts_with("sort") {
                            return None;
                        }
                        source = base;
                    }
                    return Some(name.clone());
                }
                _ => return None,
            }
        }
        None
    };
    let mut found = vec![];
    for (_, f) in source_functions(p) {
        f.body.any(&mut |e| {
            let pairs = match &e.kind {
                ExprKind::Method(base, name, _)
                    if matches!(name.text.as_str(), "to_map" | "to_sorted_map")
                        && matches!(checked.type_at(base.span), Some(Ty::Iterator(_))) =>
                {
                    Some(&**base)
                }
                ExprKind::Call(name, args)
                    if matches!(name.text.as_str(), "Map.from" | "SortedMap.from") =>
                {
                    args.first()
                }
                _ => None,
            };
            if let Some(name) = pairs.and_then(grouped) {
                found.push(Finding {
                    anchor: name.span,
                    span: name.span,
                    code: "SHK-W010",
                    message: "group_by_key groups only adjacent elements, so this map keeps the last group of each key; use group_by(f) to group all elements".into(),
                    fix: vec![],
                    suppressed: None,
                    fix_refused: None,
                });
            }
            false
        });
    }
    found
}

/// The value of a constant duration: a literal, a `const` or their sums,
/// differences and products.
fn constant_int(p: &Program, e: &Expr) -> Option<i64> {
    use shiki_syntax::{Constant, Literal};
    match &e.kind {
        ExprKind::Lit(Literal::Int(n)) => Some(*n),
        ExprKind::Var(name) => p.consts.iter().find_map(|c| match c.value {
            Constant::Literal(Literal::Int(n)) if c.name.text == name.text => Some(n),
            _ => None,
        }),
        ExprKind::Binary(op, a, b) => {
            let (a, b) = (constant_int(p, a)?, constant_int(p, b)?);
            match op.as_str() {
                "+" => a.checked_add(b),
                "-" => a.checked_sub(b),
                "*" => a.checked_mul(b),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `Task.sleep` whose result nobody reads (SHK-W012). A refused sleep then
/// looks like a finished one, and a polling loop never waits (#1106). Stage 2
/// reports the same places, and not as SHK-W011, whose fix writes `let _ =`.
fn discarded_sleeps(p: &Program) -> Vec<Finding> {
    use shiki_syntax::{PatKind, Statement};
    fn sleep(e: &Expr) -> Option<(&Expr, &Expr)> {
        match &e.kind {
            ExprKind::Unary(op, inner) if op == "await" => sleep(inner),
            ExprKind::Call(name, args) if name.text == "Task.sleep" && args.len() == 1 => {
                Some((e, &args[0]))
            }
            _ => None,
        }
    }
    let mut found = vec![];
    // A type of the program can have the name of the module.
    let own = p.structs.iter().map(|s| &s.name);
    if own
        .chain(p.enums.iter().map(|e| &e.name))
        .any(|n| n.text == "Task")
    {
        return found;
    }
    // Linking replaces a generic trait by its instances, which share a body.
    let defaults = p.traits.iter().chain(&p.templates);
    let defaults = defaults
        .flat_map(|t| &t.defaults)
        .filter(|f| f.name.span.file == 0 && !f.name.span.is_synthetic());
    for f in source_functions(p).map(|(_, f)| f).chain(defaults) {
        f.body.any(&mut |e| {
            let ExprKind::Block(stmts, _) = &e.kind else {
                return false;
            };
            for stmt in stmts {
                let (anchor, value) = match stmt {
                    Statement::Let { name, value, .. } if name.text == "_" => (name.span, value),
                    Statement::Bind(pat, _, value) if matches!(pat.kind, PatKind::Wild) => {
                        (pat.span, value)
                    }
                    Statement::Discard(value) => (value.span, value),
                    _ => continue,
                };
                let Some((call, duration)) = sleep(value) else {
                    continue;
                };
                let mut message = "the result of Task.sleep is discarded, so a sleep that fails goes unnoticed; use `?` or `match`".to_owned();
                if let Some(ms) = constant_int(p, duration).filter(|&ms| ms > 10_000) {
                    message += &format!(
                        ". This sleep of {ms} ms is above the default limit of 10 seconds: it returns Err at once without waiting unless the policy raises timeout_ms"
                    );
                }
                found.push(Finding {
                    anchor,
                    span: call.span,
                    code: "SHK-W012",
                    message,
                    fix: vec![],
                    suppressed: None,
                    fix_refused: None,
                });
            }
            false
        });
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|f| seen.insert((f.span.start, f.span.end)));
    found
}

/// Every lint warning of the linted file except formatting (SHK-W002),
/// in source order, each with its suppression.
pub(crate) fn findings(src: &str, p: &Program, checked: &Checked<'_>) -> Vec<Finding> {
    let mut found = vec![];
    for (_, f) in source_functions(p) {
        for (name, _) in &f.params {
            // `self` is part of a method's calling convention. A pattern
            // parameter is the parser's `param$N` (ADR 0118), which nobody
            // wrote; `locals` reports the names it binds as SHK-W003.
            if name.text.starts_with('_')
                || name.text == "self"
                || name.text.starts_with("param$")
                || !checked.references(name.span).is_empty()
            {
                continue;
            }
            let fix = if captures(src, p, name) {
                vec![]
            } else {
                vec![(
                    Span {
                        end: name.span.start,
                        ..name.span
                    },
                    "_".into(),
                )]
            };
            // The reason sits on the line before the declaration.
            found.push(Finding {
                anchor: f.name.span,
                span: name.span,
                code: "SHK-W001",
                message: format!("unused parameter {}", name.text),
                fix,
                suppressed: None,
                fix_refused: None,
            });
        }
    }
    for (span, message, fix) in unused_imports(src, p, checked) {
        found.push(Finding {
            anchor: span,
            span,
            code: "SHK-W005",
            message,
            fix,
            suppressed: None,
            fix_refused: None,
        });
    }
    found.extend(locals(p, checked, src));
    found.extend(dead_functions(p, checked));
    // An arm after ranges that cover the whole integer type (ADR 0138).
    for &span in checked.redundant_arms() {
        if span.file == 0 && !span.is_synthetic() {
            found.push(Finding {
                anchor: span,
                span,
                code: "SHK-W009",
                message:
                    "unreachable match arm: earlier integer ranges and literals match every value"
                        .into(),
                fix: vec![],
                suppressed: None,
                fix_refused: None,
            });
        }
    }
    found.extend(lost_groups(p, checked));
    found.extend(discarded_sleeps(p));
    apply_suppressions(src, found)
}

pub(crate) fn apply_suppressions(src: &str, mut found: Vec<Finding>) -> Vec<Finding> {
    let ranges = line_ranges(src);
    let list = suppressions(src);
    for f in &mut found {
        f.suppressed = allowed(src, &ranges, &list, f.anchor, f.code).map(str::to_owned);
    }
    for (span, message) in list
        .into_iter()
        .filter_map(|s| Some((s.span, s.parsed.err()?)))
    {
        found.push(Finding {
            anchor: span,
            span,
            code: "SHK-W008",
            message,
            fix: vec![],
            suppressed: None,
            fix_refused: None,
        });
    }
    found.sort_by_key(|f| f.span.start);
    found
}

fn valid_edit_span(src: &str, s: Span) -> bool {
    s.file == 0
        && !s.is_synthetic()
        && s.start <= s.end
        && s.end <= src.len()
        && src.is_char_boundary(s.start)
        && src.is_char_boundary(s.end)
}

/// Apply non-overlapping `Finding.fix` edits from unsuppressed findings (#405).
/// Each finding's edit group is validated atomically (including UTF-8 char
/// boundaries) and applied all-or-nothing so multi-edit fixes never apply
/// partially or panic on multibyte UTF-8 text.
fn apply_lint_fixes(src: &str, list: &[Finding]) -> String {
    let mut groups: Vec<Vec<(Span, &str)>> = Vec::new();
    for f in list.iter().filter(|f| f.suppressed.is_none()) {
        if f.fix.is_empty() || !f.fix.iter().all(|(s, _)| valid_edit_span(src, *s)) {
            continue;
        }
        let mut group: Vec<(Span, &str)> =
            f.fix.iter().map(|(s, rep)| (*s, rep.as_str())).collect();
        group.sort_by_key(|(s, rep)| (s.start, s.end, *rep));
        group.dedup();
        if group.windows(2).any(|w| w[1].0.start < w[0].0.end) {
            continue;
        }
        groups.push(group);
    }
    if groups.is_empty() {
        return src.to_owned();
    }
    groups.sort_by_key(|g| (g[0].0.start, g[0].0.end));
    let mut chosen: Vec<(Span, &str)> = Vec::new();
    for group in groups {
        let overlaps = group.iter().any(|(s, _)| {
            chosen.iter().any(|(c, _)| {
                if s.start == s.end && c.start == c.end {
                    s.start == c.start
                } else {
                    s.start < c.end && c.start < s.end
                }
            })
        });
        if !overlaps {
            chosen.extend(group);
        }
    }
    if chosen.is_empty() {
        return src.to_owned();
    }
    chosen.sort_by_key(|(s, rep)| (s.start, s.end, *rep));
    let mut out = String::with_capacity(src.len());
    let mut prev = 0usize;
    for (s, rep) in chosen {
        out.push_str(&src[prev..s.start]);
        out.push_str(rep);
        prev = s.end;
    }
    out.push_str(&src[prev..]);
    out
}

fn apply_lint_config(found: &mut [Finding], config: &package::LintConfig) {
    for f in found {
        if f.suppressed.is_none() && config.get(f.code) == Some(package::LintSeverity::Allow) {
            f.suppressed = Some("allowed by [lint] in shiki.toml".to_owned());
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn static_error_code(code: &str) -> &'static str {
    match code {
        "SHK-L001" => "SHK-L001",
        "SHK-L002" => "SHK-L002",
        "SHK-F001" => "SHK-F001",
        "SHK-P001" => "SHK-P001",
        "SHK-C001" => "SHK-C001",
        "SHK-C002" => "SHK-C002",
        "SHK-C003" => "SHK-C003",
        "SHK-C004" => "SHK-C004",
        "SHK-N001" => "SHK-N001",
        "SHK-N002" => "SHK-N002",
        "SHK-N003" => "SHK-N003",
        "SHK-N004" => "SHK-N004",
        "SHK-N005" => "SHK-N005",
        "SHK-I001" => "SHK-I001",
        "SHK-I002" => "SHK-I002",
        "SHK-I003" => "SHK-I003",
        "SHK-I004" => "SHK-I004",
        "SHK-I005" => "SHK-I005",
        "SHK-I006" => "SHK-I006",
        "SHK-T001" => "SHK-T001",
        "SHK-T002" => "SHK-T002",
        "SHK-T003" => "SHK-T003",
        "SHK-T004" => "SHK-T004",
        "SHK-T005" => "SHK-T005",
        "SHK-T006" => "SHK-T006",
        "SHK-T007" => "SHK-T007",
        "SHK-T008" => "SHK-T008",
        "SHK-T009" => "SHK-T009",
        "SHK-T010" => "SHK-T010",
        "SHK-T011" => "SHK-T011",
        "SHK-T012" => "SHK-T012",
        "SHK-T013" => "SHK-T013",
        "SHK-T014" => "SHK-T014",
        "SHK-T015" => "SHK-T015",
        "SHK-T016" => "SHK-T016",
        "SHK-M001" => "SHK-M001",
        "SHK-M002" => "SHK-M002",
        "SHK-M003" => "SHK-M003",
        "SHK-M004" => "SHK-M004",
        "SHK-M005" => "SHK-M005",
        "SHK-K001" => "SHK-K001",
        "SHK-K002" => "SHK-K002",
        "SHK-H001" => "SHK-H001",
        "SHK-H002" => "SHK-H002",
        "SHK-E001" => "SHK-E001",
        "SHK-E002" => "SHK-E002",
        "SHK-B001" => "SHK-B001",
        "SHK-B002" => "SHK-B002",
        _ => "SHK-T007",
    }
}

/// Lint rules that have automatic `--fix` rewrites. Non-fixable rules
/// (`SHK-W006`, `SHK-W007`, `SHK-W009`, `SHK-W010`, `SHK-W012`) never emit `skippedFixes`
/// refusals just because their span is non-exact.
#[cfg(not(target_family = "wasm"))]
fn lint_code_supports_fix(code: &str) -> bool {
    matches!(
        code,
        "SHK-W001" | "SHK-W003" | "SHK-W004" | "SHK-W005" | "SHK-W011" | "SHK-W013"
    )
}

/// Validate Stage 2 `suggestedFixes` edits against exact authored source bytes
/// before `--fix` is allowed to touch the file (ADR 0407, #733).
/// Refuses synthetic/macro-expanded/transformed spans, out-of-bounds or
/// non-UTF-8 char-boundary edits, overlapping edits, and contextual source
/// offset mismatches so `--fix` can never corrupt user source.
#[cfg(not(target_family = "wasm"))]
fn validate_stage2_fix_edits(
    original: &str,
    code: &str,
    span_origin: Option<&str>,
    fixes: Vec<crate::stage2_query::SuggestedFix>,
) -> (Vec<(Span, String)>, Option<String>) {
    if !lint_code_supports_fix(code) && fixes.is_empty() {
        return (vec![], None);
    }
    match span_origin {
        Some("synthetic") => {
            return (
                vec![],
                Some(
                    "refusing to apply --fix on non-exact synthetic/macro-expanded span; original source positions cannot be preserved accurately"
                        .to_owned(),
                ),
            );
        }
        Some("transformed") => {
            return (
                vec![],
                Some(
                    "refusing to apply --fix on non-exact transformed/desugared span; original source positions cannot be preserved accurately"
                        .to_owned(),
                ),
            );
        }
        Some(other) if other != "exact" => {
            return (
                vec![],
                Some(format!(
                    "refusing to apply --fix on non-exact '{other}' span"
                )),
            );
        }
        _ => {}
    }
    let Some(first) = fixes.into_iter().next() else {
        return (vec![], None);
    };
    if first.edits.is_empty() {
        return (vec![], None);
    }
    let mut edits = Vec::with_capacity(first.edits.len());
    for e in first.edits {
        let s = Span {
            file: e.span.file,
            start: e.span.start,
            end: e.span.end,
        };
        if !valid_edit_span(original, s) {
            return (
                vec![],
                Some(
                    "refusing to apply --fix: edit span is out of bounds, synthetic, or not on UTF-8 char boundaries"
                        .to_owned(),
                ),
            );
        }
        // Contextual offset verification against verbatim original bytes.
        if code == "SHK-W004" && e.replacement.is_empty() {
            let slice = &original[s.start..s.end];
            if !slice.starts_with("mut") || !slice[3..].starts_with(|c: char| c.is_whitespace()) {
                return (
                    vec![],
                    Some(
                        "refusing to apply --fix: source bytes at span do not match 'mut ' (offset mismatch)"
                            .to_owned(),
                    ),
                );
            }
        }
        if code == "SHK-W011" && e.replacement == "let _ = " {
            if s.start != s.end {
                return (
                    vec![],
                    Some(
                        "refusing to apply --fix: SHK-W011 fix must be a zero-width insertion"
                            .to_owned(),
                    ),
                );
            }
            let line_start = original[..s.start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
            let before = original[line_start..s.start].trim();
            if !before.is_empty() && !before.ends_with('{') && !before.ends_with(';') {
                return (
                    vec![],
                    Some(
                        "refusing to apply --fix: SHK-W011 span is not at statement start (cannot safely insert 'let _ = ')"
                            .to_owned(),
                    ),
                );
            }
        }
        if matches!(code, "SHK-W001" | "SHK-W003") && e.replacement == "_" && s.start == s.end {
            let next_ch = original[s.start..].chars().next();
            if !next_ch.is_some_and(|c| c.is_alphabetic() || c == '_') {
                return (
                    vec![],
                    Some(
                        "refusing to apply --fix: span does not point to an identifier start (offset mismatch)"
                            .to_owned(),
                    ),
                );
            }
        }
        edits.push((s, e.replacement));
    }
    let mut sorted = edits.clone();
    sorted.sort_by_key(|(s, _)| (s.start, s.end));
    if sorted.windows(2).any(|w| w[1].0.start < w[0].0.end) {
        return (
            vec![],
            Some("refusing to apply --fix: suggested fix contains overlapping edits".to_owned()),
        );
    }
    (edits, None)
}

#[cfg(not(target_family = "wasm"))]
fn first_stage2_error(
    diagnostics: &[crate::stage2_query::AnalysisDiagnostic],
    sources: &[(String, String)],
) -> Option<Diagnostic> {
    for diag in diagnostics {
        if diag.severity != "error" {
            continue;
        }
        let span = diag
            .span
            .as_ref()
            .filter(|loc| {
                sources.get(loc.file).is_some_and(|(_, text)| {
                    loc.start <= loc.end
                        && loc.end <= text.len()
                        && text.is_char_boundary(loc.start)
                        && text.is_char_boundary(loc.end)
                })
            })
            .map(|loc| Span {
                file: loc.file,
                start: loc.start,
                end: loc.end,
            })
            .unwrap_or_default();
        let code = static_error_code(&diag.code);
        let message = if code == diag.code {
            diag.message.clone()
        } else {
            format!("{}: {}", diag.code, diag.message)
        };
        return Some(Diagnostic::new(code, span, message));
    }
    None
}

/// Results that one analysis gave for several modules of a package (ADR 0465).
/// A module is checked together with everything it imports, so analyzing each
/// module of a package on its own checks the shared ones again every time.
#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct PackageViews(
    std::collections::HashMap<
        String,
        (
            Vec<crate::stage2_query::AnalysisModuleInput>,
            crate::stage2_query::AnalysisView,
        ),
    >,
);

#[cfg(not(target_family = "wasm"))]
impl PackageViews {
    /// Any failure leaves the module out: its own analysis reports it.
    fn collect(projects: &[Project]) -> Self {
        let mut out = Self::default();
        if projects.len() < 2 || crate::frontend::primary() != "stage2" {
            return out;
        }
        let mut graphs = Vec::new();
        for project in projects.iter().filter(|p| p.source.is_none()) {
            let Ok(source) = read_entry(project) else {
                continue;
            };
            let path = project.entry.display().to_string();
            graphs.push(super::gather_analysis_modules(project, &path, source));
        }
        // An entry that imports every module needs one analysis. Modules that
        // cannot meet in one program, such as two scripts with the same
        // `impl`, still share the analysis of a module that imports them.
        if let Some(root) = Self::importer(projects) {
            graphs = out.analyze(root, graphs);
        }
        while graphs.len() > 1 {
            graphs.sort_by_key(|g| std::cmp::Reverse(g.len()));
            let root = graphs[0].clone();
            let path = root[0].path.clone();
            graphs = out.analyze(root, graphs);
            graphs.retain(|g| g[0].path != path);
        }
        out
    }

    /// The modules of an entry that imports each project by its path.
    fn importer(projects: &[Project]) -> Option<Vec<crate::stage2_query::AnalysisModuleInput>> {
        let host = projects.iter().find(|p| p.source.is_none())?;
        let mut source = String::new();
        for project in projects {
            let name = module_name(project);
            let line = format!("import {name} as module_{}\n", source.len());
            if project.packages[0].src == host.packages[0].src
                && host.module_file(0, &name) == project.entry
                && crate::imports::parse_imports(&line)
                    .is_ok_and(|found| found.len() == 1 && found[0].path == name)
            {
                source += &line;
            }
        }
        Some(super::gather_analysis_modules(host, "<package>", source))
    }

    /// Analyze `root` for each of `graphs` that it contains and return the others.
    fn analyze(
        &mut self,
        root: Vec<crate::stage2_query::AnalysisModuleInput>,
        graphs: Vec<Vec<crate::stage2_query::AnalysisModuleInput>>,
    ) -> Vec<Vec<crate::stage2_query::AnalysisModuleInput>> {
        let at: std::collections::HashMap<&str, usize> = root
            .iter()
            .enumerate()
            .map(|(i, m)| (m.path.as_str(), i))
            .collect();
        let (covered, mut rest): (Vec<_>, Vec<_>) = graphs.into_iter().partition(|g| {
            g.iter().all(|m| {
                at.get(m.path.as_str())
                    .is_some_and(|&i| root[i].source == m.source)
            })
        });
        if covered.len() < 2 {
            return [covered, rest].concat();
        }
        let files: Vec<_> = covered.iter().map(|g| at[g[0].path.as_str()]).collect();
        let request = crate::stage2_query::AnalysisRequest {
            document_version: 0,
            graph_generation: 0,
            modules: root,
        };
        let views = match crate::stage2_query::query_views(&request, &files) {
            Ok(response) => response.views,
            _ => vec![],
        };
        let mut views: std::collections::HashMap<usize, _> =
            views.into_iter().map(|view| (view.file, view)).collect();
        for (graph, file) in covered.into_iter().zip(files) {
            match views.remove(&file) {
                Some(view) => {
                    self.0.insert(graph[0].path.clone(), (graph, view));
                }
                None => rest.push(graph),
            }
        }
        rest
    }

    /// `--fix` may have changed a module since: then the result is stale.
    fn take(
        &mut self,
        modules: &[crate::stage2_query::AnalysisModuleInput],
    ) -> Option<crate::stage2_query::AnalysisView> {
        let (graph, view) = self.0.remove(&modules.first()?.path)?;
        (graph == modules).then_some(view)
    }
}

/// Collect lint warnings emitted directly by Stage 2 (`analysis` query API).
/// Rust handles only `// shiki-allow` suppression, `[lint]` severity config,
/// atomic UTF-8 fix span validation & refusal, and display — never lint rule
/// detection logic (ADR 0401, ADR 0407, #727 / #733).
#[cfg(not(target_family = "wasm"))]
fn stage2_warnings_from_modules(
    project: &Project,
    modules: Vec<crate::stage2_query::AnalysisModuleInput>,
    original: &str,
    sources: &mut Vec<(String, String)>,
    view: Option<crate::stage2_query::AnalysisView>,
) -> Fallible<(Vec<Finding>, Option<Diagnostic>)> {
    if modules.is_empty() {
        return Ok((vec![], None));
    }
    sources.clear();
    for m in &modules {
        sources.push((m.path.clone(), m.source.clone()));
    }
    let diagnostics = match view {
        Some(view) => view.diagnostics,
        None => {
            let req = crate::stage2_query::AnalysisRequest {
                document_version: 0,
                graph_generation: 0,
                modules,
            };
            crate::stage2_query::query_analysis(&req)
                .map_err(|err| {
                    Diagnostic::new(
                        "SHK-B001",
                        Span::default(),
                        format!("Stage 2 analysis query failed during `shiki lint`: {err}"),
                    )
                })?
                .diagnostics
        }
    };
    let mut first_error = first_stage2_error(&diagnostics, sources);
    if let Some(e) = &mut first_error {
        e.message = project.user_names(&e.message);
    }
    let ranges = line_ranges(original);
    let list = suppressions(original);
    let mut out = Vec::new();
    for diag in diagnostics {
        if diag.severity != "warning" {
            continue;
        }
        let Some(&code) = LINT_CODES.iter().find(|&&c| c == diag.code) else {
            continue;
        };
        let Some(loc) = diag.span else {
            continue;
        };
        if loc.file != 0
            || loc.start > loc.end
            || loc.end > original.len()
            || !original.is_char_boundary(loc.start)
            || !original.is_char_boundary(loc.end)
        {
            continue;
        }
        let span = Span {
            file: 0,
            start: loc.start,
            end: loc.end,
        };
        let anchor = diag
            .anchor
            .filter(|a| {
                a.file == 0
                    && a.start <= a.end
                    && a.end <= original.len()
                    && original.is_char_boundary(a.start)
                    && original.is_char_boundary(a.end)
            })
            .map(|a| Span {
                file: 0,
                start: a.start,
                end: a.end,
            })
            .unwrap_or(span);
        let (fix, fix_refused) = validate_stage2_fix_edits(
            original,
            code,
            diag.span_origin.as_deref(),
            diag.suggested_fixes,
        );
        let suppressed = allowed(original, &ranges, &list, anchor, code).map(str::to_owned);
        out.push(Finding {
            anchor,
            span,
            code,
            message: project.user_names(&diag.message),
            fix,
            suppressed,
            fix_refused,
        });
    }
    Ok((out, first_error))
}

#[cfg(not(target_family = "wasm"))]
fn format_stage2_source(src: &str) -> Option<String> {
    if src.is_empty() {
        return Some(String::new());
    }
    crate::frontend::format_host(src).or_else(|| format_host(src).ok())
}

fn skipped_fix_json(sf: &SkippedFix) -> serde_json::Value {
    json!({
        "code": sf.code,
        "line": sf.line,
        "column": sf.column,
        "endLine": sf.end_line,
        "endColumn": sf.end_column,
        "span": { "startByte": sf.start_byte, "endByte": sf.end_byte },
        "reason": sf.reason,
    })
}

fn emit_skipped_fixes_text(path: &Path, skipped: &[SkippedFix]) {
    for sf in skipped {
        eprintln!(
            "{}:{}:{}: note[lint-fix-skipped]: {}: {}",
            path.display(),
            sf.line,
            sf.column,
            sf.code,
            sf.reason
        );
    }
}

/// Extract a byte-offset-preserving masked copy of `src` containing only
/// top-level `axiom` and `theorem` declarations, or `None` if `src` has no
/// logical declarations. This allows the host proof kernel (`kernel::verify`)
/// to replay proofs even in files that also use Phase 17 syntax that the
/// frozen Stage 0 parser does not recognize.
#[cfg(not(target_family = "wasm"))]
fn extract_top_level_proofs_masked(src: &str) -> Option<String> {
    use shiki_syntax::Kind;
    let tokens = shiki_syntax::lex_recovering(src).0;
    let code: Vec<_> = tokens
        .iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .copied()
        .collect();
    let is_top_level_starter = |word: &str| {
        matches!(
            word,
            "pub"
                | "pkg"
                | "fn"
                | "async"
                | "generator"
                | "ghost"
                | "lemma"
                | "affine"
                | "linear"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "type"
                | "newtype"
                | "const"
                | "effect"
                | "import"
                | "module"
                | "macro"
                | "extern"
                | "axiom"
                | "theorem"
                | "@"
        )
    };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < code.len() {
        let word = code[i].text(src);
        if depth == 0 && matches!(word, "axiom" | "theorem") {
            let is_theorem = word == "theorem";
            let start = code[i].span.start;
            let mut j = i + 1;
            let mut d = 0usize;
            let mut saw_colon = false;
            let mut saw_by_brace = false;
            let mut end = src.len();
            while j < code.len() {
                let w = code[j].text(src);
                if d == 0 && is_theorem && saw_by_brace {
                    end = code[j - 1].span.end;
                    break;
                }
                if d == 0 && !is_theorem && saw_colon && is_top_level_starter(w) {
                    end = code[j - 1].span.end;
                    break;
                }
                match w {
                    "(" | "[" | "{" => {
                        if is_theorem && w == "{" && d == 0 {
                            saw_by_brace = true;
                        }
                        d += 1;
                    }
                    ")" | "]" | "}" => {
                        d = d.saturating_sub(1);
                        if is_theorem && w == "}" && d == 0 && saw_by_brace {
                            end = code[j].span.end;
                            j += 1;
                            break;
                        }
                    }
                    ":" if d == 0 => {
                        saw_colon = true;
                    }
                    _ => {}
                }
                j += 1;
            }
            if j >= code.len() && end == src.len() {
                end = code.last().map_or(start, |t| t.span.end);
            }
            ranges.push((start, end.min(src.len())));
            i = j;
            continue;
        }
        match word {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    if ranges.is_empty() {
        return None;
    }
    let mut masked: Vec<u8> = src
        .as_bytes()
        .iter()
        .map(|&b| if b == b'\n' || b == b'\r' { b } else { b' ' })
        .collect();
    for (s, e) in ranges {
        if s <= e && e <= masked.len() {
            masked[s..e].copy_from_slice(&src.as_bytes()[s..e]);
        }
    }
    String::from_utf8(masked).ok()
}

/// Replay all `axiom` and `theorem` declarations across loaded Stage 2 modules
/// through the host proof kernel (`shiki_interpreter::kernel::verify`).
/// Fails closed with `SHK-K001` on invalid, circular, or forward-referencing
/// proofs so Stage 2 `shiki lint` and `shiki doc` never accept unchecked
/// theorems (P0-1, ADR 0407).
#[cfg(not(target_family = "wasm"))]
fn verify_stage2_proofs(
    sources: &[(String, String)],
) -> Fallible<Vec<shiki_interpreter::kernel::Judgment>> {
    let mut judgments = Vec::new();
    for (file_id, (_, src)) in sources.iter().enumerate() {
        if !src.contains("theorem") && !src.contains("axiom") {
            continue;
        }
        let Some(masked) = extract_top_level_proofs_masked(src) else {
            continue;
        };
        let program = match shiki_syntax::parse(src) {
            Ok(p) => p,
            Err(_) => shiki_syntax::parse(&masked).map_err(|mut d| {
                d.span.file = file_id;
                Diagnostic::new("SHK-K001", d.span, d.message)
            })?,
        };
        if program.proofs.is_empty() {
            continue;
        }
        let file_judgments =
            shiki_interpreter::kernel::verify(&program, None).map_err(|mut d| {
                d.span.file = file_id;
                d
            })?;
        for mut j in file_judgments {
            j.file = file_id;
            judgments.push(j);
        }
    }
    Ok(judgments)
}

#[cfg(not(target_family = "wasm"))]
struct CanonicalStdSurface {
    spans: std::collections::HashMap<String, Span>,
    types: std::collections::HashMap<String, (&'static str, String, String)>,
    constants: std::collections::HashMap<String, (String, String)>,
    functions: std::collections::HashMap<String, (String, String)>,
    reexports: std::collections::HashSet<String>,
}

/// Extract the canonical public API surface (kinds, signatures, and doc
/// comments) of a bundled `std.*` module so Stage 2 `shiki doc std.*` can
/// type-check against `provider_source`/`native_source` without leaking
/// internal provider helpers (`native_*`, `csv_*`, etc.) or dropping canonical
/// public items.
#[cfg(not(target_family = "wasm"))]
fn canonical_std_surface(src: &str) -> Option<CanonicalStdSurface> {
    let p = shiki_syntax::parse(src).ok()?;
    let tokens = shiki_syntax::lex(src).unwrap_or_default();
    let ranges = line_ranges(src);
    let mut spans = std::collections::HashMap::new();
    let mut types_map = std::collections::HashMap::new();
    let mut consts_map = std::collections::HashMap::new();
    let mut funcs_map = std::collections::HashMap::new();
    let mut reexports_set = std::collections::HashSet::new();

    let public_types: std::collections::HashSet<&str> = p
        .structs
        .iter()
        .filter(|s| s.name.public && !s.name.text.contains('@'))
        .map(|s| s.name.text.as_str())
        .chain(
            p.enums
                .iter()
                .filter(|e| e.name.public)
                .map(|e| e.name.text.as_str()),
        )
        .collect();

    for s in &p.structs {
        if s.name.span.is_synthetic() {
            continue;
        }
        if let Some((owner, tag)) = s.name.text.split_once('@') {
            if !public_types.contains(owner) {
                continue;
            }
            let sig = braced_with(src, &tokens, s.name.span).to_owned();
            let own_line = src[..s.name.span.start]
                .rsplit(['\n', '\r'])
                .next()
                .is_some_and(|l| l.trim().is_empty());
            let comments = if own_line {
                doc_comment_with(src, &ranges, s.name.span)
            } else {
                String::new()
            };
            types_map.insert(format!("{owner}.{tag}"), ("variant", sig, comments));
            continue;
        }
        if !s.name.public {
            continue;
        }
        let sig = if s.fields.iter().any(|(f, _)| !f.public) {
            public_fields_with(src, &tokens, s.name.span, &s.fields)
        } else {
            declaration_with(src, &tokens, s.name.span).to_owned()
        };
        let comments = doc_comment_with(src, &ranges, s.name.span);
        spans.insert(s.name.text.clone(), s.name.span);
        types_map.insert(s.name.text.clone(), ("struct", sig, comments));
    }
    for e in &p.enums {
        if !e.name.public || e.name.span.is_synthetic() {
            continue;
        }
        spans.insert(e.name.text.clone(), e.name.span);
        types_map.insert(
            e.name.text.clone(),
            (
                "enum",
                declaration_with(src, &tokens, e.name.span).to_owned(),
                doc_comment_with(src, &ranges, e.name.span),
            ),
        );
    }
    for t in p.declared_traits() {
        if !t.name.public || t.name.span.is_synthetic() {
            continue;
        }
        spans.insert(t.name.text.clone(), t.name.span);
        types_map.insert(
            t.name.text.clone(),
            (
                "trait",
                declaration_with(src, &tokens, t.name.span).to_owned(),
                doc_comment_with(src, &ranges, t.name.span),
            ),
        );
    }
    for a in &p.aliases {
        if !a.name.public || a.name.span.is_synthetic() {
            continue;
        }
        spans.insert(a.name.text.clone(), a.name.span);
        types_map.insert(
            a.name.text.clone(),
            (
                "type",
                declaration_with(src, &tokens, a.name.span).to_owned(),
                doc_comment_with(src, &ranges, a.name.span),
            ),
        );
    }
    for op in &p.operations {
        if !op.name.public || op.name.span.is_synthetic() {
            continue;
        }
        types_map.insert(
            op.name.text.clone(),
            (
                "effect",
                declaration_with(src, &tokens, op.name.span).to_owned(),
                doc_comment_with(src, &ranges, op.name.span),
            ),
        );
    }
    for c in &p.consts {
        if !c.name.public || c.name.span.is_synthetic() {
            continue;
        }
        consts_map.insert(
            c.name.text.clone(),
            (
                declaration_with(src, &tokens, c.name.span).to_owned(),
                doc_comment_with(src, &ranges, c.name.span),
            ),
        );
    }
    for (owner, f) in source_functions(&p).filter(|(_, f)| !f.test) {
        let assoc_owner = unqualified(&f.name.text).split_once('@').map(|(o, _)| o);
        let is_pub = match owner {
            None if assoc_owner.is_some() => {
                f.name.public && assoc_owner.is_some_and(|o| public_types.contains(o))
            }
            None => f.name.public,
            Some(target) => {
                public_types.contains(&src[target.start..target.end])
                    && (f.name.public
                        || p.impls.iter().any(|i| {
                            i.interface.is_some()
                                && i.methods.iter().any(|m| m.name.span == f.name.span)
                        }))
            }
        };
        if !is_pub {
            continue;
        }
        let short = &src[f.name.span.start..f.name.span.end];
        let name = match (owner, assoc_owner) {
            (Some(target), _) => format!("{}.{short}", &src[target.start..target.end]),
            (None, Some(o)) => format!("{o}.{short}"),
            (None, None) => short.to_owned(),
        };
        let comments = doc_comment_with(src, &ranges, f.name.span);
        if f.name.text.starts_with("@const#") || f.name.text.contains("@@const#") {
            let hdr = src[f.name.span.start..f.body.span.start].trim_end();
            let hdr = hdr.strip_suffix('=').unwrap_or(hdr).trim_end();
            let sig = format!("{}const {hdr}", if f.name.public { "pub " } else { "" });
            consts_map.insert(name, (sig, comments));
        } else {
            let body = &src[f.name.span.start..f.body.span.start];
            let sig = format!(
                "{}{}{}{}fn {}",
                if f.no_alloc { "@no_alloc " } else { "" },
                if f.name.public { "pub " } else { "" },
                if f.lemma {
                    "lemma "
                } else if f.ghost {
                    "ghost "
                } else {
                    ""
                },
                if f.asynchronous { "async " } else { "" },
                body.trim_end()
            );
            spans.insert(name.clone(), f.name.span);
            funcs_map.insert(name, (sig, comments));
        }
    }
    for imp in &p.imports {
        for n in &imp.names {
            if n.public {
                reexports_set.insert(n.text.clone());
            }
        }
    }
    Some(CanonicalStdSurface {
        spans,
        types: types_map,
        constants: consts_map,
        functions: funcs_map,
        reexports: reexports_set,
    })
}

/// Map a checked provider declaration back to the same public surface as doc.
pub(super) fn canonical_std_item(
    src: &str,
    name: &str,
    callable: bool,
) -> Option<(Span, String, String)> {
    let mut api = canonical_std_surface(src)?;
    let span = api.spans.remove(name)?;
    let (signature, documentation) = if callable {
        api.functions.remove(name)?
    } else {
        let (_, sig, doc) = api.types.remove(name)?;
        (sig, doc)
    };
    Some((span, signature, documentation))
}

/// Merge `Bytes` and `ByteBuf` structs and their public methods from hidden
/// `std.octets` into `std.bytes` docs before canonical alignment (P1-1:
/// `providers/bytes.shiki` aliases `Bytes`/`ByteBuf` to `std.octets` and cuts
/// off the shared byte prelude).
#[cfg(not(target_family = "wasm"))]
fn merge_std_bytes_octets_docs(
    stage2_docs: &mut crate::stage2_query::AnalysisDocs,
) -> Fallible<()> {
    let octets_src =
        shiki_compiler::compiler_host::provider_source("std.octets").ok_or_else(|| {
            Diagnostic::new(
                "SHK-B001",
                Span::default(),
                "missing bundled `std.octets` provider source during `shiki doc std.bytes`",
            )
        })?;
    let req = crate::stage2_query::AnalysisRequest {
        document_version: 0,
        graph_generation: 0,
        modules: vec![crate::stage2_query::AnalysisModuleInput {
            key: "std.octets".to_owned(),
            path: "<std.octets>".to_owned(),
            source: octets_src.to_owned(),
        }],
    };
    let resp = crate::stage2_query::query_analysis(&req).map_err(|err| {
        Diagnostic::new(
            "SHK-B001",
            Span::default(),
            format!(
                "Stage 2 analysis query failed for `std.octets` during `shiki doc std.bytes`: {err}"
            ),
        )
    })?;
    let octets_sources = vec![("<std.octets>".to_owned(), octets_src.to_owned())];
    if let Some(err) = first_stage2_error(&resp.diagnostics, &octets_sources) {
        return Err(err);
    }
    let octets_docs = resp.docs.ok_or_else(|| {
        Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "Stage 2 analysis response omitted `docs` payload for `std.octets`",
        )
    })?;
    // Replace the `pub type Bytes/ByteBuf = octets.*` alias entries with the
    // real `struct` entries from `std.octets`.
    stage2_docs
        .types
        .retain(|t| t.name != "Bytes" && t.name != "ByteBuf");
    for ty in octets_docs.types {
        if ty.name == "Bytes" || ty.name == "ByteBuf" {
            stage2_docs.types.push(ty);
        }
    }
    let existing_fns: std::collections::HashSet<String> = stage2_docs
        .functions
        .iter()
        .map(|f| f.name.clone())
        .collect();
    for mut f in octets_docs.functions {
        if !(f.name.starts_with("Bytes.") || f.name.starts_with("ByteBuf.")) {
            continue;
        }
        // `std.octets` adds `Bytes.from_utf8` as an extra spelling not in
        // canonical `std/bytes.shiki`.
        if f.name == "Bytes.from_utf8" || existing_fns.contains(&f.name) {
            continue;
        }
        if let Some(ty) = &mut f.ty {
            *ty = ty
                .replace("std.octets.Bytes", "Bytes")
                .replace("std.octets.ByteBuf", "ByteBuf");
        }
        stage2_docs.functions.push(f);
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn align_std_docs_with_canonical(
    module_name: &str,
    stage2_docs: &mut crate::stage2_query::AnalysisDocs,
    canonical_src: &str,
) -> Fallible<()> {
    let surface = canonical_std_surface(canonical_src).ok_or_else(|| {
        Diagnostic::new(
            "SHK-B001",
            Span::default(),
            format!("failed to parse canonical surface for `{module_name}` during `shiki doc`"),
        )
    })?;
    stage2_docs.types.retain_mut(|t| {
        if let Some((kind, sig, doc)) = surface.types.get(&t.name) {
            t.kind = (*kind).to_owned();
            t.signature = sig.clone();
            t.documentation = doc.clone();
            true
        } else {
            false
        }
    });
    stage2_docs.constants.retain_mut(|c| {
        if let Some((sig, doc)) = surface.constants.get(&c.name) {
            c.signature = sig.clone();
            c.documentation = doc.clone();
            true
        } else {
            false
        }
    });
    stage2_docs.functions.retain_mut(|f| {
        if let Some((sig, doc)) = surface.functions.get(&f.name) {
            f.signature = sig.clone();
            f.documentation = doc.clone();
            true
        } else {
            false
        }
    });
    stage2_docs
        .reexports
        .retain(|r| surface.reexports.contains(&r.name));

    // Fail closed if any canonical public item/method is missing after alignment.
    let mut missing = Vec::new();
    let got_types: std::collections::HashMap<&str, &str> = stage2_docs
        .types
        .iter()
        .map(|t| (t.name.as_str(), t.kind.as_str()))
        .collect();
    for (name, (kind, _, _)) in &surface.types {
        if got_types.get(name.as_str()) != Some(kind) {
            missing.push(format!("type {name} ({kind})"));
        }
    }
    let got_consts: std::collections::HashSet<&str> = stage2_docs
        .constants
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    for name in surface.constants.keys() {
        if !got_consts.contains(name.as_str()) {
            missing.push(format!("const {name}"));
        }
    }
    let got_fns: std::collections::HashSet<&str> = stage2_docs
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    for name in surface.functions.keys() {
        if !got_fns.contains(name.as_str()) {
            missing.push(format!("fn {name}"));
        }
    }
    let got_reexports: std::collections::HashSet<&str> = stage2_docs
        .reexports
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    for name in &surface.reexports {
        if !got_reexports.contains(name.as_str()) {
            missing.push(format!("reexport {name}"));
        }
    }
    if !missing.is_empty() {
        missing.sort();
        return Err(Diagnostic::new(
            "SHK-B001",
            Span::default(),
            format!(
                "Stage 2 `shiki doc {module_name}` omitted canonical public item(s): {}",
                missing.join(", ")
            ),
        ));
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn apply_single_finding_edits(src: &str, edits: &[(Span, String)]) -> String {
    if edits.is_empty() {
        return src.to_owned();
    }
    let mut sorted = edits.to_vec();
    sorted.sort_by_key(|(s, _)| (s.start, s.end));
    let mut out = String::with_capacity(src.len());
    let mut at = 0usize;
    for (s, rep) in sorted {
        if s.start < at
            || s.end > src.len()
            || !src.is_char_boundary(s.start)
            || !src.is_char_boundary(s.end)
        {
            return src.to_owned();
        }
        out.push_str(&src[at..s.start]);
        out.push_str(&rep);
        at = s.end;
    }
    out.push_str(&src[at..]);
    out
}

#[cfg(not(target_family = "wasm"))]
fn recheck_stage2_candidate(
    project: &Project,
    entry_path: &str,
    candidate: &str,
) -> Fallible<Result<Vec<Finding>, Diagnostic>> {
    let step_modules = super::gather_analysis_modules(project, entry_path, candidate.to_owned());
    let mut step_sources = Vec::new();
    let (mut next_found, step_err) =
        stage2_warnings_from_modules(project, step_modules, candidate, &mut step_sources, None)?;
    if let Some(err) = step_err {
        return Ok(Err(err));
    }
    if let Err(proof_err) = verify_stage2_proofs(&step_sources) {
        return Ok(Err(proof_err));
    }
    next_found.sort_by_key(|f| f.span.start);
    apply_lint_config(&mut next_found, &project.lint);
    Ok(Ok(next_found))
}

/// Stage 2 analysis-backed lint route for all files and packages when Stage 2
/// is the active frontend. Semantic lint analysis lives strictly in Stage 2
/// (`compiler/query.shiki` / `compiler/infer.shiki`); Rust owns only
/// `// shiki-allow` suppression, `[lint]` severity config, host proof kernel
/// verification, safe `--fix` validation/application, formatting check, and
/// output (ADR 0407, #733).
#[cfg(not(target_family = "wasm"))]
fn lint_stage2(
    project: &Project,
    original: &str,
    o: &Options,
    collect: Option<&mut Vec<serde_json::Value>>,
    sources: &mut Vec<(String, String)>,
    views: &mut PackageViews,
) -> Fallible<bool> {
    let path = &project.entry;
    let entry_path = path.display().to_string();
    let modules = super::gather_analysis_modules(project, &entry_path, original.to_owned());
    let view = views.take(&modules);
    let (mut found, first_err) =
        stage2_warnings_from_modules(project, modules, original, sources, view)?;
    if let Some(err) = first_err {
        return Err(err);
    }
    verify_stage2_proofs(sources)?;
    found.sort_by_key(|f| f.span.start);
    apply_lint_config(&mut found, &project.lint);

    let format_allowed = project.lint.get("SHK-W002") == Some(package::LintSeverity::Allow);
    let mut current = original.to_owned();
    let mut cur_found = found;
    let mut recheck_skipped: Vec<SkippedFix> = Vec::new();

    if o.fix {
        let initial_formatted = format_stage2_source(&current).unwrap_or_else(|| current.clone());
        if !format_allowed
            && initial_formatted != current
            && let Ok(next_found) =
                recheck_stage2_candidate(project, &entry_path, &initial_formatted)?
        {
            current = initial_formatted;
            cur_found = next_found;
        }
        for _ in 0..8 {
            let patched = apply_lint_fixes(&current, &cur_found);
            if patched == current {
                break;
            }
            let candidate = if format_allowed {
                patched
            } else {
                format_stage2_source(&patched).unwrap_or(patched)
            };
            match recheck_stage2_candidate(project, &entry_path, &candidate)? {
                Ok(next_found) => {
                    current = candidate;
                    cur_found = next_found;
                    recheck_skipped.clear();
                }
                Err(_) => {
                    // P2-2: Batch re-analysis failed. Retry each candidate fix
                    // individually so safe exact fixes still apply while any
                    // fix that breaks re-analysis is recorded in `skippedFixes`.
                    let cur_lines = super::Lines::new(&current);
                    let mut seen_edits: Vec<Vec<(Span, String)>> = Vec::new();
                    let mut safe_findings: Vec<Finding> = Vec::new();
                    let mut failed_entries: Vec<SkippedFix> = Vec::new();
                    for f in cur_found
                        .iter()
                        .filter(|f| f.suppressed.is_none() && !f.fix.is_empty())
                    {
                        if seen_edits.iter().any(|e| e == &f.fix) {
                            continue;
                        }
                        seen_edits.push(f.fix.clone());
                        let single_patched = apply_single_finding_edits(&current, &f.fix);
                        if single_patched == current {
                            continue;
                        }
                        let single_candidate = if format_allowed {
                            single_patched
                        } else {
                            format_stage2_source(&single_patched).unwrap_or(single_patched)
                        };
                        match recheck_stage2_candidate(project, &entry_path, &single_candidate)? {
                            Ok(_) => safe_findings.push(f.clone()),
                            Err(err) => failed_entries.push(SkippedFix::from_span(
                                &cur_lines,
                                f.code,
                                f.span,
                                format!(
                                    "refusing to apply --fix: post-fix Stage 2 re-analysis failed ({}: {})",
                                    err.code, err.message
                                ),
                            )),
                        }
                    }
                    if safe_findings.is_empty() {
                        recheck_skipped = failed_entries;
                        break;
                    }
                    let subset_patched = apply_lint_fixes(&current, &safe_findings);
                    let subset_candidate = if format_allowed {
                        subset_patched
                    } else {
                        format_stage2_source(&subset_patched).unwrap_or(subset_patched)
                    };
                    match recheck_stage2_candidate(project, &entry_path, &subset_candidate)? {
                        Ok(next_found) => {
                            current = subset_candidate;
                            cur_found = next_found;
                            recheck_skipped.clear();
                        }
                        Err(_) => {
                            // Two individually-safe fixes interacted; apply the first safe one
                            // and let the next pass re-evaluate the rest.
                            let first_patched =
                                apply_single_finding_edits(&current, &safe_findings[0].fix);
                            let first_candidate = if format_allowed {
                                first_patched
                            } else {
                                format_stage2_source(&first_patched).unwrap_or(first_patched)
                            };
                            match recheck_stage2_candidate(project, &entry_path, &first_candidate)?
                            {
                                Ok(next_found) => {
                                    current = first_candidate;
                                    cur_found = next_found;
                                    recheck_skipped.clear();
                                }
                                Err(_) => {
                                    recheck_skipped = failed_entries;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        if current != original {
            if path.is_symlink() || fs::read_to_string(path).as_deref().ok() != Some(original) {
                return Err(Diagnostic::new(
                    "SHK-I001",
                    Span::default(),
                    "refusing to edit a symlink or changed file",
                ));
            }
            fs::write(path, &current)
                .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string()))?;
            if let Some(first) = sources.first_mut() {
                first.1 = current.clone();
            }
        }
    }

    for (span, message) in suppressions(&current)
        .into_iter()
        .filter_map(|s| Some((s.span, s.parsed.err()?)))
    {
        cur_found.push(Finding {
            anchor: span,
            span,
            code: "SHK-W008",
            message,
            fix: vec![],
            suppressed: None,
            fix_refused: None,
        });
    }
    cur_found.sort_by_key(|f| f.span.start);
    apply_lint_config(&mut cur_found, &project.lint);

    let lines = super::Lines::new(&current);
    let formatted = format_stage2_source(&current).unwrap_or_else(|| current.clone());
    let mut skipped_fixes: Vec<SkippedFix> = Vec::new();
    if o.fix {
        for f in cur_found.iter().filter(|f| f.suppressed.is_none()) {
            if let Some(reason) = &f.fix_refused {
                skipped_fixes.push(SkippedFix::from_span(
                    &lines,
                    f.code,
                    f.span,
                    reason.clone(),
                ));
            }
        }
        for sf in recheck_skipped {
            if !skipped_fixes.iter().any(|existing| {
                existing.code == sf.code
                    && existing.start_byte == sf.start_byte
                    && existing.end_byte == sf.end_byte
            }) {
                skipped_fixes.push(sf);
            }
        }
    }

    let mut warnings = vec![];
    let mut suppressed = vec![];
    let mut has_failure = false;
    for f in &cur_found {
        let span = f.span;
        let mut record = warning(&lines, span, f.code, f.message.clone());
        if let Some(why) = &f.suppressed {
            record["reason"] = json!(why);
            suppressed.push(record);
        } else {
            match project.lint.get(f.code) {
                Some(package::LintSeverity::Allow) => {
                    record["reason"] = json!("allowed by [lint] in shiki.toml");
                    suppressed.push(record);
                }
                severity => {
                    has_failure |= fails(f.code, severity, o);
                    if let Some(severity) = severity {
                        record["severity"] = json!(severity_name(severity));
                    }
                    warnings.push(record);
                }
            }
        }
    }
    if formatted != current {
        let all = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        let mut record = warning(&lines, all, "SHK-W002", "formatting differs".into());
        match project.lint.get("SHK-W002") {
            Some(package::LintSeverity::Allow) => {
                record["reason"] = json!("allowed by [lint] in shiki.toml");
                suppressed.push(record);
            }
            severity => {
                has_failure |= fails("SHK-W002", severity, o);
                if let Some(severity) = severity {
                    record["severity"] = json!(severity_name(severity));
                }
                warnings.push(record);
            }
        }
    }
    if o.json {
        let mut report = json!({"path":path,"diagnostics":warnings,"suppressed":suppressed});
        if !skipped_fixes.is_empty() {
            report["skippedFixes"] = json!(
                skipped_fixes
                    .iter()
                    .map(skipped_fix_json)
                    .collect::<Vec<_>>()
            );
        }
        if let Some(reports) = collect {
            reports.push(report);
        } else {
            println!("{report}");
        }
    } else {
        for w in &warnings {
            let code = w["code"].as_str().unwrap();
            let severity = w["severity"].as_str().unwrap_or("warning");
            let span = Span {
                file: 0,
                start: w["span"]["startByte"].as_u64().unwrap_or(0) as usize,
                end: w["span"]["endByte"].as_u64().unwrap_or(0) as usize,
            };
            let excerpt = if code == "SHK-W002" {
                String::new()
            } else {
                super::excerpt_in(&lines, span)
            };
            eprint!(
                "{}:{}:{}: {severity}[{code}]: {}\n{excerpt}",
                path.display(),
                w["line"],
                w["column"],
                w["message"].as_str().unwrap()
            );
        }
        emit_skipped_fixes_text(path, &skipped_fixes);
    }
    Ok(!has_failure)
}

/// Stage 2 query API-backed documentation extraction for `shiki doc`
/// (Markdown & JSON, ADR 0407, #733). Never falls back to legacy
/// `shiki_interpreter::check`.
#[cfg(not(target_family = "wasm"))]
fn doc_stage2(
    project: &Project,
    original: &str,
    module: &DocModule,
    docs: &mut Docs,
    sources: &mut Vec<(String, String)>,
    views: &mut PackageViews,
) -> Fallible<bool> {
    let entry_path = project.entry.display().to_string();
    let is_bundled_std = project.source.is_some() && entry_path.starts_with("std.");
    let analysis_source = if is_bundled_std {
        shiki_compiler::compiler_host::native_source(&entry_path)
            .map(str::to_owned)
            .unwrap_or_else(|| original.to_owned())
    } else {
        original.to_owned()
    };
    let patched_std = is_bundled_std && analysis_source != original;
    let modules = super::gather_analysis_modules(project, &entry_path, analysis_source);
    sources.clear();
    for m in &modules {
        sources.push((m.path.clone(), m.source.clone()));
    }
    let (diagnostics, docs_found) = match views.take(&modules) {
        Some(view) => (view.diagnostics, view.docs),
        None => {
            let req = crate::stage2_query::AnalysisRequest {
                document_version: 0,
                graph_generation: 0,
                modules,
            };
            let resp = crate::stage2_query::query_analysis(&req).map_err(|err| {
                Diagnostic::new(
                    "SHK-B001",
                    Span::default(),
                    format!("Stage 2 analysis query failed during `shiki doc`: {err}"),
                )
            })?;
            (resp.diagnostics, resp.docs)
        }
    };
    if let Some(err) = first_stage2_error(&diagnostics, sources) {
        return Err(err);
    }
    let judgments = verify_stage2_proofs(sources)?;
    let mut stage2_docs = docs_found.ok_or_else(|| {
        Diagnostic::new(
            "SHK-B001",
            Span::default(),
            "Stage 2 analysis response omitted `docs` payload during `shiki doc`",
        )
    })?;
    stage2_docs.theorems = judgments
        .into_iter()
        .map(|j| crate::stage2_query::DocTheorem {
            name: j.name,
            file: j.file,
            axioms: j.assumptions.iter().cloned().collect(),
            status: if j.assumptions.is_empty() {
                "kernel_checked".to_owned()
            } else {
                "assumed".to_owned()
            },
        })
        .collect();
    if patched_std {
        if entry_path == "std.bytes" {
            merge_std_bytes_octets_docs(&mut stage2_docs)?;
        }
        align_std_docs_with_canonical(&entry_path, &mut stage2_docs, original)?;
    }
    // The analysis names each module once. Write it as this package does.
    for ty in stage2_docs
        .functions
        .iter_mut()
        .filter_map(|f| f.ty.as_mut())
    {
        *ty = project.user_names(ty);
    }
    for r in &mut stage2_docs.reexports {
        r.declared_in = if project.resolve(0, &r.from) == project.resolve(0, &r.declared_in) {
            r.from.clone()
        } else {
            project.user_names(&r.declared_in)
        };
    }
    docs.add_stage2(stage2_docs, module);
    Ok(true)
}

fn lint(
    project: &Project,
    (src, original): (&str, &str),
    load_report: &LoadReport,
    p: &Program,
    checked: &Checked<'_>,
    o: &Options,
    collect: Option<&mut Vec<serde_json::Value>>,
) -> Fallible<bool> {
    let _ = load_report;
    let path = &project.entry;
    let mut warnings = vec![];
    let mut suppressed = vec![];
    let mut skipped_fixes = vec![];
    let mut has_failure = false;
    // Line starts found once for every warning (ADR 0213).
    let lines = super::Lines::new(original);
    let mut found = findings(src, p, checked);
    if original != src {
        for f in &mut found {
            f.span = host_source::original_span(src, original, f.span);
            if !f.fix.is_empty() {
                f.fix.clear();
                f.fix_refused = Some(
                    "refusing to apply --fix on transformed/rewritten source; original source positions cannot be preserved accurately"
                        .to_owned(),
                );
            }
        }
    }
    found.sort_by_key(|f| f.span.start);
    apply_lint_config(&mut found, &project.lint);
    for f in &found {
        let span = f.span;
        let mut record = warning(&lines, span, f.code, f.message.clone());
        if let Some(why) = &f.suppressed {
            record["reason"] = json!(why);
            suppressed.push(record)
        } else {
            if o.fix
                && let Some(reason) = &f.fix_refused
            {
                skipped_fixes.push(SkippedFix::from_span(&lines, f.code, span, reason.clone()));
            }
            match project.lint.get(f.code) {
                Some(package::LintSeverity::Allow) => {
                    record["reason"] = json!("allowed by [lint] in shiki.toml");
                    suppressed.push(record);
                }
                severity => {
                    has_failure |= fails(f.code, severity, o);
                    if let Some(severity) = severity {
                        record["severity"] = json!(severity_name(severity));
                    }
                    warnings.push(record);
                }
            }
        }
    }
    // Seed formatting and fix offsets are only valid for untranslated
    // source. Never diagnose or write the layout of generated helpers.
    let formatted = if original == src {
        format_host(src)?
    } else {
        src.to_owned()
    };
    let format_allowed = project.lint.get("SHK-W002") == Some(package::LintSeverity::Allow);
    if o.fix && original == src {
        // Iterate apply -> re-lint up to 8 passes so overlapping edits (e.g.
        // multiple unused items in one selected import list) finish in one run (#405).
        let mut current = src.to_owned();
        let mut cur_found = found;
        for _ in 0..8 {
            let patched = apply_lint_fixes(&current, &cur_found);
            if patched == current {
                break;
            }
            let formatted_step = if format_allowed {
                patched
            } else {
                let Ok(step) = format_host(&patched) else {
                    break;
                };
                step
            };
            let mut check_files = vec![(path.display().to_string(), String::new())];
            let mut step_report = LoadReport::default();
            let Ok(fresh) = super::load_source(
                project,
                &mut check_files,
                formatted_step,
                false,
                Some(&mut step_report),
            ) else {
                break;
            };
            let Ok(rechecked) = shiki_interpreter::check(&fresh) else {
                break;
            };
            current = check_files[0].1.clone();
            cur_found = findings(&current, &fresh, &rechecked);
            cur_found.sort_by_key(|f| f.span.start);
            apply_lint_config(&mut cur_found, &project.lint);
        }
        let next = if current != src {
            current
        } else if format_allowed {
            src.to_owned()
        } else {
            formatted.clone()
        };
        if next != src {
            // Check the complete replacement with the same package graph before writing.
            let mut again = vec![(path.display().to_string(), String::new())];
            let mut again_report = LoadReport::default();
            let fresh =
                super::load_source(project, &mut again, next, false, Some(&mut again_report))?;
            let rechecked = shiki_interpreter::check(&fresh)?;
            if path.is_symlink() || fs::read_to_string(path).as_deref().ok() != Some(src) {
                return Err(Diagnostic::new(
                    "SHK-I001",
                    Span::default(),
                    "refusing to edit a symlink or changed file",
                ));
            }
            fs::write(path, &again[0].1)
                .map_err(|e| Diagnostic::new("SHK-I001", Span::default(), e.to_string()))?;
            // Recompute line numbers and warnings after applying fixes and formatting.
            let opts = Options {
                json: o.json,
                deny_warnings: o.deny_warnings,
                ..Default::default()
            };
            return lint(
                project,
                (&again[0].1, &again[0].1),
                &again_report,
                &fresh,
                &rechecked,
                &opts,
                collect,
            );
        }
    } else if o.fix && original != src && skipped_fixes.is_empty() {
        skipped_fixes.push(SkippedFix::from_span(
            &lines,
            "SHK-W002",
            Span {
                file: 0,
                start: 0,
                end: 0,
            },
            "refusing to apply --fix on transformed/rewritten source; original source positions cannot be preserved accurately".to_owned(),
        ));
    } else if formatted != src {
        let all = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        let mut record = warning(&lines, all, "SHK-W002", "formatting differs".into());
        match project.lint.get("SHK-W002") {
            Some(package::LintSeverity::Allow) => {
                record["reason"] = json!("allowed by [lint] in shiki.toml");
                suppressed.push(record);
            }
            severity => {
                has_failure |= fails("SHK-W002", severity, o);
                if let Some(severity) = severity {
                    record["severity"] = json!(severity_name(severity));
                }
                warnings.push(record);
            }
        }
    }
    if o.json {
        let mut report = json!({"path":path,"diagnostics":warnings,"suppressed":suppressed});
        if !skipped_fixes.is_empty() {
            report["skippedFixes"] = json!(
                skipped_fixes
                    .iter()
                    .map(skipped_fix_json)
                    .collect::<Vec<_>>()
            );
        }
        if let Some(reports) = collect {
            reports.push(report);
        } else {
            println!("{report}");
        }
    } else {
        // The same shape as check: `file:line:column: warning[CODE]: message`.
        for w in &warnings {
            let code = w["code"].as_str().unwrap();
            let severity = w["severity"].as_str().unwrap_or("warning");
            let span = Span {
                file: 0,
                start: w["span"]["startByte"].as_u64().unwrap_or(0) as usize,
                end: w["span"]["endByte"].as_u64().unwrap_or(0) as usize,
            };
            // A formatting difference has no single position to show.
            let excerpt = if code == "SHK-W002" {
                String::new()
            } else {
                super::excerpt_in(&lines, span)
            };
            eprint!(
                "{}:{}:{}: {severity}[{code}]: {}\n{excerpt}",
                path.display(),
                w["line"],
                w["column"],
                w["message"].as_str().unwrap()
            );
        }
        emit_skipped_fixes_text(path, &skipped_fixes);
    }
    Ok(!has_failure)
}

/// The text of a declaration that starts on the line of `name`: up to the
/// end of the line, or the brace that closes the first block on it. Uses lexer
/// tokens so strings, multiline strings, char literals and comments never
/// confuse delimiters or newlines (#396).
fn declaration_with<'a>(src: &'a str, tokens: &[shiki_syntax::Token], name: Span) -> &'a str {
    let start = src[..name.start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let pos = tokens.partition_point(|t| t.span.start < name.end);
    let mut depth = 0usize;
    let mut end = src.len();
    for token in &tokens[pos..] {
        match token.kind {
            shiki_syntax::Kind::Newline if depth == 0 => {
                end = token.span.start;
                break;
            }
            shiki_syntax::Kind::Symbol => match token.text(src) {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && token.text(src) == "}" {
                        end = token.span.end;
                        break;
                    }
                }
                _ => {}
            },
            shiki_syntax::Kind::Eof => {
                end = token.span.start;
                break;
            }
            _ => {}
        }
    }
    src[start..end].trim()
}

/// The text from `name` to the brace that closes the first block after it:
/// a record variant `Rect { w: Int, h: Int }`.
fn braced_with<'a>(src: &'a str, tokens: &[shiki_syntax::Token], name: Span) -> &'a str {
    let pos = tokens.partition_point(|t| t.span.start < name.start);
    let mut depth = 0usize;
    for token in &tokens[pos..] {
        match token.kind {
            shiki_syntax::Kind::Newline if depth == 0 => {
                return src[name.start..token.span.start].trim_end();
            }
            shiki_syntax::Kind::Symbol => match token.text(src) {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && token.text(src) == "}" {
                        return &src[name.start..token.span.end];
                    }
                }
                "," if depth == 0 => {
                    return src[name.start..token.span.start].trim_end();
                }
                _ => {}
            },
            shiki_syntax::Kind::Eof => break,
            _ => {}
        }
    }
    &src[name.start..name.end]
}

/// A struct declaration that shows only its `pub` fields: the header as
/// written, each public field as written, and a `/* private fields */`
/// marker in place of the rest.
fn public_fields_with(
    src: &str,
    tokens: &[shiki_syntax::Token],
    name: Span,
    fields: &[(shiki_syntax::Name, shiki_syntax::Type)],
) -> String {
    let start = src[..name.start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let mut depth = 0usize;
    let mut open = src.len();
    for (i, c) in src[name.end..].char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '{' if depth == 0 => {
                open = name.end + i;
                break;
            }
            _ => {}
        }
    }
    let header = src[start..open.min(src.len())].trim_end();
    let multiline = declaration_with(src, tokens, name).contains(['\n', '\r']);
    // A field runs from `pub` to the separator that ends it. Use lexer tokens so
    // escaped strings, raw strings, char literals and comments never confuse delimiters.
    let field = |f: &shiki_syntax::Name| {
        let mut depth = 0usize;
        let mut end = src.len();
        let pos = tokens.partition_point(|t| t.span.start < f.span.end);
        for token in &tokens[pos..] {
            match token.kind {
                shiki_syntax::Kind::Newline if depth == 0 => {
                    end = token.span.start;
                    break;
                }
                shiki_syntax::Kind::Symbol => match token.text(src) {
                    "{" | "(" | "[" => depth += 1,
                    "}" if depth == 0 => {
                        end = token.span.start;
                        break;
                    }
                    "}" | ")" | "]" => depth = depth.saturating_sub(1),
                    "," if depth == 0 => {
                        end = token.span.start;
                        break;
                    }
                    _ => {}
                },
                shiki_syntax::Kind::Eof => {
                    end = token.span.start;
                    break;
                }
                _ => {}
            }
        }
        format!("pub {}", src[f.span.start..end].trim_end())
    };
    let mut items: Vec<String> = fields
        .iter()
        .filter(|(f, _)| f.public)
        .map(|(f, _)| field(f))
        .collect();
    items.push("/* private fields */".to_owned());
    if multiline {
        let body: String = items
            .iter()
            .map(|i| {
                if i.starts_with("/*") {
                    format!("  {i}\n")
                } else {
                    format!("  {i},\n")
                }
            })
            .collect();
        format!("{header} {{\n{body}}}")
    } else {
        format!("{header} {{ {} }}", items.join(", "))
    }
}

/// The `///` comment lines directly above the line of `span`, skipping
/// attribute lines directly above the item.
pub(crate) fn doc_comment(src: &str, span: Span) -> String {
    let ranges = line_ranges(src);
    doc_comment_with(src, &ranges, span)
}

fn doc_comment_with(src: &str, ranges: &[(usize, usize)], span: Span) -> String {
    let line_idx = ranges
        .partition_point(|&(start, _)| start <= span.start)
        .saturating_sub(1);
    let mut comments = ranges[..line_idx]
        .iter()
        .rev()
        .map(|&(start, end)| src[start..end].trim())
        .skip_while(|s| s.starts_with('@'))
        .map_while(|s| s.strip_prefix("///").map(str::trim))
        .collect::<Vec<_>>();
    comments.reverse();
    comments.join("\n")
}

/// The module that `doc` reads. The JSON names it for every item, so that a
/// second module in the package changes no row (#1177). The Markdown names it
/// only in a package of several modules.
struct DocModule {
    name: String,
    several: bool,
}

impl DocModule {
    fn new(project: &Project, several: bool) -> Self {
        Self {
            name: module_name(project),
            several,
        }
    }

    /// The name of `item` in a Markdown heading.
    fn title(&self, item: &str) -> String {
        if self.several {
            format!("{}.{item}", self.name)
        } else {
            item.to_owned()
        }
    }

    /// The JSON row of `item`, which declares the other fields in `row`.
    fn row(&self, item: &str, mut row: serde_json::Value) -> serde_json::Value {
        row["name"] = json!(item);
        row["module"] = json!(self.name);
        row["qualifiedName"] = json!(format!("{}.{item}", self.name));
        row
    }
}

/// The version of the JSON of `doc`. Version 2 has the module of an item in
/// fields of its own, never in `name` (ADR 0407).
const DOC_SCHEMA: u32 = 2;

/// The public API of every documented module, printed once at the end.
#[derive(Default)]
struct Docs {
    markdown: Vec<String>,
    functions: Vec<serde_json::Value>,
    types: Vec<serde_json::Value>,
    constants: Vec<serde_json::Value>,
    theorems: Vec<serde_json::Value>,
    /// Names re-exported with `pub import` (ADR 0167), each documented by
    /// its original declaration.
    reexports: Vec<serde_json::Value>,
}

impl Docs {
    fn add(&mut self, src: &str, p: &Program, checked: &Checked<'_>, module: &DocModule) {
        if module.several {
            self.markdown.push(format!("# Module `{}`\n", module.name));
        }
        let tokens = shiki_syntax::lex(src).unwrap_or_default();
        let ranges = line_ranges(src);
        let local = |n: &shiki_syntax::Name| n.span.file == 0 && !n.span.is_synthetic();
        let public_type = |name: &str| {
            p.structs
                .iter()
                .map(|s| &s.name)
                .chain(p.enums.iter().map(|e| &e.name))
                .any(|n| local(n) && n.public && src[n.span.start..n.span.end] == *name)
        };
        let mut kinds: Vec<(&str, &shiki_syntax::Name)> = vec![];
        kinds.extend(p.structs.iter().map(|s| ("struct", &s.name)));
        kinds.extend(p.enums.iter().map(|e| ("enum", &e.name)));
        kinds.extend(p.declared_traits().map(|t| ("trait", &t.name)));
        kinds.extend(p.aliases.iter().map(|a| ("type", &a.name)));
        kinds.sort_by_key(|(_, n)| n.span.start);
        for (kind, name) in kinds {
            if !local(name) || !name.public || name.span.start >= name.span.end {
                continue;
            }
            // The hidden payload struct `Shape@Rect` of a record variant
            // (ADR 0120) is documented as the variant `Shape.Rect`.
            // A linked name carries its module prefix (`@::Pair` in an
            // entry file with imports), which is not a payload marker (#249).
            if let Some((owner, tag)) = unqualified(&name.text).split_once('@') {
                if !public_type(owner) {
                    continue;
                }
                let signature = braced_with(src, &tokens, name.span);
                // Only a variant on a line of its own has `///` lines of
                // its own; above the enum's line they document the enum.
                let own_line = src[..name.span.start]
                    .rsplit(['\n', '\r'])
                    .next()
                    .is_some_and(|l| l.trim().is_empty());
                let comments = if own_line {
                    doc_comment_with(src, &ranges, name.span)
                } else {
                    String::new()
                };
                let text = format!("{owner}.{tag}");
                self.markdown
                    .push(section(&module.title(&text), &comments, signature));
                self.types.push(module.row(
                    &text,
                    json!({"kind":"variant","signature":signature,"documentation":comments}),
                ));
                continue;
            }
            let text = &src[name.span.start..name.span.end];
            let fields = p
                .structs
                .iter()
                .find(|s| s.name.span == name.span)
                .map(|s| &s.fields);
            let signature = match fields {
                Some(fields) if fields.iter().any(|(f, _)| !f.public) => {
                    public_fields_with(src, &tokens, name.span, fields)
                }
                _ => declaration_with(src, &tokens, name.span).to_owned(),
            };
            let signature = signature.as_str();
            let comments = doc_comment_with(src, &ranges, name.span);
            self.markdown
                .push(section(&module.title(text), &comments, signature));
            self.types.push(module.row(
                text,
                json!({"kind":kind,"signature":signature,"documentation":comments}),
            ));
        }
        for c in p.consts.iter().filter(|c| local(&c.name) && c.name.public) {
            let text = &src[c.name.span.start..c.name.span.end];
            let signature = declaration_with(src, &tokens, c.name.span);
            let comments = doc_comment_with(src, &ranges, c.name.span);
            self.markdown
                .push(section(&module.title(text), &comments, signature));
            self.constants.push(module.row(
                text,
                json!({"signature":signature,"documentation":comments}),
            ));
        }
        for (owner, f) in source_functions(p).filter(|(_, f)| !f.test) {
            // An associated function without self is hoisted to a function
            // named `P@make`: it is API as `P.make` when `P` is public.
            let associated = unqualified(&f.name.text)
                .split_once('@')
                .map(|(owner, _)| owner);
            // A method is API when it is pub or implements a trait for a
            // public type.
            let public = match owner {
                None if associated.is_some() => {
                    f.name.public && associated.is_some_and(public_type)
                }
                None => f.name.public,
                Some(target) => {
                    public_type(&src[target.start..target.end])
                        && (f.name.public
                            || p.impls.iter().any(|i| {
                                i.interface.is_some()
                                    && i.methods.iter().any(|m| m.name.span == f.name.span)
                            }))
                }
            };
            if !public {
                continue;
            }
            let name = &src[f.name.span.start..f.name.span.end];
            let name = match (owner, associated) {
                (Some(target), _) => format!("{}.{name}", &src[target.start..target.end]),
                (None, Some(owner)) => format!("{owner}.{name}"),
                (None, None) => name.to_owned(),
            };
            let title = module.title(&name);
            let comments = doc_comment_with(src, &ranges, f.name.span);
            if f.name.text.starts_with("@const#") || f.name.text.contains("@@const#") {
                let header = src[f.name.span.start..f.body.span.start].trim_end();
                let header = header.strip_suffix('=').unwrap_or(header).trim_end();
                let signature =
                    format!("{}const {header}", if f.name.public { "pub " } else { "" });
                self.markdown.push(section(&title, &comments, &signature));
                self.constants.push(module.row(
                    &name,
                    json!({"signature": signature, "documentation": comments}),
                ));
                continue;
            }
            let body = &src[f.name.span.start..f.body.span.start];
            let signature = format!(
                "{}{}{}{}fn {}",
                if f.no_alloc { "@no_alloc " } else { "" },
                if f.name.public { "pub " } else { "" },
                if f.lemma {
                    "lemma "
                } else if f.ghost {
                    "ghost "
                } else {
                    ""
                },
                if f.asynchronous { "async " } else { "" },
                body.trim_end()
            );
            let expr = |e: &shiki_syntax::Expr| src[e.span.start..e.span.end].to_string();
            let ty = checked.type_at(f.name.span).map(ToString::to_string);
            self.markdown.push(format!(
                "{}Status  `typed`\n",
                section(&title, &comments, &signature)
            ));
            self.functions.push(module.row(&name, json!({"signature":signature,"type":ty,"effects":f.effects.labels, "effectRow": f.effects.tail,"documentation":comments,
                 "requires":f.requires.iter().map(expr).collect::<Vec<_>>(),"ensures":f.ensures.iter().map(expr).collect::<Vec<_>>(),
                 "decreases":f.decreases.as_ref().map(expr),"status":"typed"})));
        }
        if let serde_json::Value::Array(proofs) = crate::logic::report(&checked.proofs) {
            self.theorems.extend(proofs);
        }
        for j in &checked.proofs {
            self.markdown.push(format!(
                "- `{}`  {}",
                j.name,
                if j.assumptions.is_empty() {
                    "kernel_checked"
                } else {
                    "assumed"
                }
            ));
        }
    }

    /// `pub import geo.{Shape}` of the documented module: a section named
    /// as importers write it, with the original declaration and its
    /// comments, and the module that declares it.
    fn reexports(&mut self, sources: &[(String, String)], p: &Program, module: &DocModule) {
        for r in p.reexports.iter().filter(|r| r.name.span.file == 0) {
            let Some((_, src)) = sources.get(r.file) else {
                continue;
            };
            let declared = |n: &shiki_syntax::Name| {
                n.span.file == r.file
                    && !n.span.is_synthetic()
                    && src.get(n.span.start..n.span.end) == Some(r.original.as_str())
            };
            let function = p.functions.iter().find(|f| declared(&f.name)).map(|f| {
                let start = src[..f.name.span.start]
                    .rfind(['\n', '\r'])
                    .map_or(0, |i| i + 1);
                (f.name.span, src[start..f.body.span.start].trim().to_owned())
            });
            let other = || {
                let fields = |span: Span| {
                    p.structs
                        .iter()
                        .find(|s| s.name.span == span)
                        .map(|s| &s.fields)
                        .filter(|fields| fields.iter().any(|(f, _)| !f.public))
                };
                // A generic trait is in `templates` (ADR 0161), even one
                // that nothing instantiates.
                p.type_names()
                    .chain(p.templates.iter().map(|t| &t.name))
                    .chain(p.consts.iter().map(|c| &c.name))
                    .find(|n| declared(n))
                    .map(|n| {
                        let tokens = shiki_syntax::lex(src).unwrap_or_default();
                        let signature = match fields(n.span) {
                            Some(fields) => public_fields_with(src, &tokens, n.span, fields),
                            None => declaration_with(src, &tokens, n.span).to_owned(),
                        };
                        (n.span, signature)
                    })
            };
            let Some((span, signature)) = function.or_else(other) else {
                continue;
            };
            let name = &r.name.text;
            let comments = doc_comment(src, span);
            let note = if r.module == r.path {
                format!("Re-exported from `{}`.", r.path)
            } else {
                format!("Re-exported from `{}`; declared in `{}`.", r.path, r.module)
            };
            let text = if comments.is_empty() {
                note.clone()
            } else {
                format!("{note}\n\n{comments}")
            };
            self.markdown
                .push(section(&module.title(name), &text, &signature));
            self.reexports.push(module.row(
                name,
                json!({"from":r.path,"declaredIn":r.module,
                    "signature":signature,"documentation":comments}),
            ));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn add_stage2(&mut self, data: crate::stage2_query::AnalysisDocs, module: &DocModule) {
        if module.several {
            self.markdown.push(format!("# Module `{}`\n", module.name));
        }
        for t in data.types {
            let mut md = section(&module.title(&t.name), &t.documentation, &t.signature);
            for inv in &t.invariants {
                md.push_str(&format!("Invariant  `{inv}`\n"));
            }
            self.markdown.push(md);
            let mut obj = module.row(
                &t.name,
                json!({
                    "kind": t.kind,
                    "signature": t.signature,
                    "documentation": t.documentation,
                }),
            );
            if !t.invariants.is_empty() {
                obj["invariants"] = json!(t.invariants);
            }
            self.types.push(obj);
        }
        for c in data.constants {
            let title = module.title(&c.name);
            self.markdown
                .push(section(&title, &c.documentation, &c.signature));
            self.constants.push(module.row(
                &c.name,
                json!({"signature": c.signature, "documentation": c.documentation}),
            ));
        }
        for f in data.functions {
            self.markdown.push(format!(
                "{}Status  `{}`\n",
                section(&module.title(&f.name), &f.documentation, &f.signature),
                f.status
            ));
            self.functions.push(module.row(
                &f.name,
                json!({
                    "signature": f.signature,
                    "type": f.ty,
                    "effects": f.effects,
                    "effectRow": f.effect_row,
                    "documentation": f.documentation,
                    "requires": f.requires,
                    "ensures": f.ensures,
                    "decreases": f.decreases,
                    "status": f.status,
                }),
            ));
        }
        for th in data.theorems {
            self.markdown
                .push(format!("- `{}`  {}", th.name, th.status));
            self.theorems.push(json!({
                "name": th.name,
                "file": th.file,
                "axioms": th.axioms,
                "status": th.status,
            }));
        }
        for r in data.reexports {
            let note = if r.declared_in == r.from {
                format!("Re-exported from `{}`.", r.from)
            } else {
                format!(
                    "Re-exported from `{}`; declared in `{}`.",
                    r.from, r.declared_in
                )
            };
            let text = if r.documentation.is_empty() {
                note
            } else {
                format!("{note}\n\n{}", r.documentation)
            };
            self.markdown
                .push(section(&module.title(&r.name), &text, &r.signature));
            self.reexports.push(module.row(
                &r.name,
                json!({
                    "from": r.from,
                    "declaredIn": r.declared_in,
                    "signature": r.signature,
                    "documentation": r.documentation,
                }),
            ));
        }
    }

    fn print(&self, as_json: bool) {
        if as_json {
            println!(
                "{}",
                json!({"schemaVersion":DOC_SCHEMA,"functions":self.functions,"types":self.types,
                    "constants":self.constants,"theorems":self.theorems,
                    "reexports":self.reexports})
            );
        } else {
            println!("# Shiki API\n");
            for part in &self.markdown {
                println!("{part}");
            }
        }
    }
}

fn section(name: &str, comments: &str, signature: &str) -> String {
    format!(
        "## `{name}`\n\n{comments}\n\n{}\n\n",
        signature
            .lines()
            .map(|line| format!("    {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

fn measure(
    checked: &Checked<'_>,
    count: usize,
    warmup: &mut dyn io::Write,
) -> Fallible<serde_json::Value> {
    let mut samples = Vec::with_capacity(count);
    checked.run(warmup)?;
    for _ in 0..count {
        let start = Instant::now();
        checked.run(&mut io::sink())?;
        samples.push(start.elapsed().as_nanos() as u64);
    }
    samples.sort_unstable();
    let median = samples[(count - 1) / 2].midpoint(samples[count / 2]);
    Ok(
        json!({"iterations":count,"warmup":1,"minNs":samples[0],"medianNs":median,"maxNs":samples[count-1]}),
    )
}

fn show_bench(name: &str, sample: &serde_json::Value) {
    println!(
        "{name}  {} iterations  median {} ns  min {} ns  max {} ns",
        sample["iterations"], sample["medianNs"], sample["minNs"], sample["maxNs"]
    );
}

mod benchmark;

fn bench(project: &Project, checked: &Checked<'_>, o: &Options) -> Fallible<bool> {
    let plan = checked.bench_plan()?;
    if !plan.is_empty()
        || o.filter.is_some()
        || o.targets.is_some()
        || o.baseline.is_some()
        || o.warmup.is_some()
    {
        return benchmark::run(project, checked, plan, o);
    }
    let sample = measure(checked, o.iterations.unwrap_or(10), &mut io::sink())?;
    if o.json {
        println!("{sample}");
    } else {
        show_bench("main", &sample);
    }
    Ok(true)
}

// Keep the workload available in an installed CLI without requiring a
// particular checkout or granting the program file system access.
const ARRAYS: [(&str, &str); 5] = [
    (
        "poisson",
        include_str!("../../../benchmarks/arrays/poisson.shiki"),
    ),
    (
        "diffusion",
        include_str!("../../../benchmarks/arrays/diffusion.shiki"),
    ),
    (
        "matmul",
        include_str!("../../../benchmarks/arrays/matmul.shiki"),
    ),
    (
        "dijkstra",
        include_str!("../../../benchmarks/arrays/dijkstra.shiki"),
    ),
    ("md", include_str!("../../../benchmarks/arrays/md.shiki")),
];

fn bench_arrays(o: &Options) -> ExitCode {
    let mut cases = vec![];
    for (name, source) in ARRAYS {
        let mut output = vec![];
        let mut sources = vec![(name.to_owned(), String::new())];
        let result = load_source(
            &Project::file(name),
            &mut sources,
            source.into(),
            false,
            None,
        )
        .and_then(|program| {
            let checked = shiki_interpreter::check(&program)?;
            measure(&checked, o.iterations.unwrap_or(1), &mut output)
        });
        let mut sample = match result {
            Ok(sample) => sample,
            Err(e) => return report(name, source, e, o.json),
        };
        if o.json {
            sample["name"] = name.into();
            sample["stdout"] = String::from_utf8_lossy(&output).into_owned().into();
            cases.push(sample);
        } else {
            show_bench(name, &sample);
        }
    }
    if o.json {
        println!(
            "{}",
            json!({"suite":"arrays","backend":"interpreter","cases":cases})
        );
    }
    ExitCode::SUCCESS
}

fn fuzz(src: &str, o: &Options) -> Fallible<bool> {
    let seed = o.seed.unwrap_or(42);
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state >> 32
    };
    let boundaries = src
        .char_indices()
        .map(|(i, _)| i)
        .chain([src.len()])
        .collect::<Vec<_>>();
    let choices = [
        "", "\n", "あ", "🙂", "[", "=", "/", "}", "0", "\"", "\0", "_", "\r", "fn ",
    ];
    let iterations = o.iterations.unwrap_or(100);
    let mut rejected = 0;
    for case in 0..iterations {
        let mut input = src.to_owned();
        let i = next() as usize % boundaries.len();
        let at = boundaries[i];
        let end = if next() % 2 == 0 {
            boundaries.get(i + 1).copied().unwrap_or(at)
        } else {
            at
        };
        input.replace_range(at..end, choices[next() as usize % choices.len()]);
        let (tree, diagnostics) = parse_recovering(&input, 0);
        if tree.text(&input) != input
            || diagnostics
                .iter()
                .any(|d| input.get(d.span.start..d.span.end).is_none())
        {
            return Err(Diagnostic::new(
                "SHK-F001",
                Span::default(),
                format!("CST or span mismatch for seed {seed} case {case}"),
            ));
        }
        rejected += usize::from(!diagnostics.is_empty());
    }
    if o.json {
        println!(
            "{}",
            json!({"seed":seed,"iterations":iterations,"rejected":rejected,"accepted":iterations-rejected})
        );
    } else {
        println!("seed {seed}  {iterations} cases  {rejected} with diagnostics");
    }
    Ok(true)
}

fn debug(sources: &[(String, String)], checked: &Checked<'_>, o: &Options) -> Fallible<bool> {
    let index = sources
        .iter()
        .map(|(name, text)| (name.clone(), line_starts(text).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    // Reaching a requested `--steps` is where the user asked to stop.
    // Reaching the default is a failure: it bounds a runaway program.
    let limit = o.steps.unwrap_or(10000);
    let requested = o.steps.is_some();
    let breakpoint = o.stop;
    let lines = index[0].1.len() - usize::from(sources[0].1.ends_with('\n'));
    if let Some(line) = breakpoint.filter(|&line| line > lines) {
        return Err(Diagnostic::new(
            "SHK-D002",
            Span::default(),
            format!(
                "line {line} is past the end of {} ({lines} lines)",
                sources[0].0
            ),
        ));
    }
    let interactive = o.interactive;
    let as_json = o.json;
    let state = Arc::new(Mutex::new((0usize, breakpoint.is_none(), false, 0usize)));
    let control = state.clone();
    let observer = Arc::new(
        move |span: Span, depth: usize, locals: &shiki_interpreter::Locals<'_>| {
            let mut guard = control.lock().unwrap();
            let (count, stepping, quit, last) = &mut *guard;
            if *count >= limit {
                if requested {
                    *quit = true;
                    // The records on stdout keep one shape.
                    if as_json {
                        eprintln!(
                            "{}",
                            json!({"event":"stopped","reason":"steps","steps":limit})
                        );
                    } else {
                        eprintln!("note: stopped after {limit} steps (--steps {limit})");
                    }
                }
                return false;
            }
            *count += 1;
            // Generated layout code (ADR 0108) has no line to stop at.
            if span.is_synthetic() {
                return true;
            }
            let (file, starts) = &index[span.file];
            let line = starts.partition_point(|offset| *offset <= span.start);
            let stop = span.file == 0 && Some(line) == breakpoint && *last != line;
            *last = if span.file == 0 { line } else { 0 };
            if !*stepping && !stop {
                return true;
            }
            if as_json {
                println!(
                    "{}",
                    json!({"step":count,"file":file,"line":line,"startByte":span.start,"endByte":span.end,"depth":depth,"locals":locals.json()})
                );
            } else {
                println!("#{count} {file}:{line}  depth {depth}  {:?}", locals.text());
            }
            if interactive {
                loop {
                    eprintln!("[s]tep  [c]ontinue  [q]uit");
                    let mut answer = String::new();
                    if io::stdin().read_line(&mut answer).unwrap_or(0) == 0 {
                        *quit = true;
                        return false;
                    }
                    match answer.trim() {
                        "" | "s" | "step" => {
                            *stepping = true;
                            break;
                        }
                        "c" | "continue" => {
                            *stepping = false;
                            break;
                        }
                        "q" | "quit" => {
                            *quit = true;
                            return false;
                        }
                        _ => continue,
                    }
                }
            }
            true
        },
    );
    let result = checked.debug(&mut io::sink(), observer);
    if !state.lock().unwrap().2 {
        result?;
    }
    Ok(true)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use crate::stage2_query::{SourceLoc, SuggestedFix, TextEdit};

    fn single_fix(start: usize, end: usize, replacement: &str) -> Vec<SuggestedFix> {
        vec![SuggestedFix {
            title: "test fix".into(),
            edits: vec![TextEdit {
                span: SourceLoc {
                    file: 0,
                    start,
                    end,
                },
                replacement: replacement.into(),
            }],
        }]
    }

    #[test]
    fn lint_fix_guard_refuses_synthetic_transformed_oob_non_utf8_and_mismatched_spans() {
        let src = "// 日本語\nfn main() {\n  let x = work()\n  let mut y = 1\n  let _ = y\n}\n";
        let work_at = src.find("work()").unwrap();
        let mut_at = src.find("mut ").unwrap();

        // 1. Synthetic (macro-expanded) span -> refused
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W011",
            Some("synthetic"),
            single_fix(work_at, work_at, "let _ = "),
        );
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("synthetic"));

        // 2. Transformed (rewrite/desugaring) span -> refused
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W004",
            Some("transformed"),
            single_fix(mut_at, mut_at + 4, ""),
        );
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("transformed"));

        // 3. Out-of-bounds byte offset -> refused
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W003",
            Some("exact"),
            single_fix(src.len() + 10, src.len() + 10, "_"),
        );
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("out of bounds"));

        // 4. Non-UTF-8 char boundary (inside '日' at byte 4) -> refused
        let (edits, refused) =
            validate_stage2_fix_edits(src, "SHK-W003", Some("exact"), single_fix(4, 4, "_"));
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("UTF-8"));

        // 5. SHK-W011 mid-expression (`let x = work()`) -> refused!
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W011",
            Some("exact"),
            single_fix(work_at, work_at, "let _ = "),
        );
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("statement start"));

        // 6. SHK-W004 offset mismatch (not pointing at `mut `) -> refused!
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W004",
            Some("exact"),
            single_fix(work_at, work_at + 4, ""),
        );
        assert!(edits.is_empty());
        assert!(refused.as_deref().unwrap().contains("mut"));

        // 7. Exact authored `mut ` span -> accepted!
        let (edits, refused) = validate_stage2_fix_edits(
            src,
            "SHK-W004",
            Some("exact"),
            single_fix(mut_at, mut_at + 4, ""),
        );
        assert!(refused.is_none());
        assert_eq!(edits.len(), 1);
        assert_eq!(&src[edits[0].0.start..edits[0].0.end], "mut ");

        // 8. Non-fixable lint codes (`SHK-W006`, `SHK-W007`, `SHK-W009`,
        // `SHK-W010`, `SHK-W012`) never emit bogus `skippedFixes` entries just because
        // their span is non-exact.
        for code in ["SHK-W006", "SHK-W007", "SHK-W009", "SHK-W010", "SHK-W012"] {
            for origin in ["synthetic", "transformed"] {
                let (edits, refused) = validate_stage2_fix_edits(src, code, Some(origin), vec![]);
                assert!(edits.is_empty());
                assert!(
                    refused.is_none(),
                    "{code} with {origin} span must not emit skippedFixes: {refused:?}"
                );
            }
        }
    }
}
