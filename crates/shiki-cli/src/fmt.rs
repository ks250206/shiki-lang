use shiki_syntax::{Fallible, format_source, lex};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

mod mask;

fn files(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_symlink() {
        return Err(io::Error::other("cannot format a symlink"));
    }
    if path.is_file() {
        if path.extension().is_none_or(|e| e != "shiki") {
            return Err(io::Error::other("expected a .shiki file"));
        }
        out.push(path.to_owned());
    } else {
        for child in fs::read_dir(path)? {
            let child = child?;
            let name = child.file_name();
            let path = child.path();
            let kind = child.file_type()?;
            if (kind.is_dir()
                && !name.to_string_lossy().starts_with('.')
                && name != "target"
                && name != "node_modules")
                || (kind.is_file() && path.extension().is_some_and(|e| e == "shiki"))
            {
                files(&path, out)?;
            }
        }
    }
    Ok(())
}

// The frozen formatter neither continues a line that ends in the `::` of a
// quantifier nor reads a sign after it as unary. It does both after `==>`, and
// `true ==> body` means `body`, so format that and take the prefix out again.
fn format_seed(source: &str) -> Fallible<String> {
    const PREFIX: &str = " true ==>";
    let bodies = |source: &str| -> Fallible<Vec<usize>> {
        let tokens = lex(source)?;
        let bodies = tokens.iter().filter(|t| t.text(source) == "::");
        Ok(bodies.map(|t| t.span.end).collect())
    };
    if !source.contains("::") {
        return format_source(source);
    }
    let mut masked = source.to_owned();
    for at in bodies(source)?.into_iter().rev() {
        masked.insert_str(at, PREFIX);
    }
    let Ok(mut output) = format_source(&masked) else {
        // Report an error at its place in the original source.
        return format_source(source);
    };
    for at in bodies(&output)?.into_iter().rev() {
        if output[at..].starts_with(PREFIX) {
            output.replace_range(at..at + PREFIX.len(), "");
        }
    }
    Ok(output)
}

// The frozen formatter knows compound assignment spacing. Mask each
// reassignment as += and restore by operator ordinal, so real += operators,
// comments and string literals stay intact even when whitespace changes.
fn format_stage0(source: &str) -> Fallible<String> {
    if crate::host_source::mentions_postfix_await(source) {
        return format_awaits(source);
    }
    format_reassignments(source, source)
}

// The frozen formatter lays out a member alike, so `.await` stands as a
// field of the same length whose name the source does not use.
fn format_awaits(source: &str) -> Fallible<String> {
    let name = (0..)
        .map(|n| format!("z{n:04}"))
        .find(|name| !source.contains(name.as_str()))
        .expect("a source has finitely many names");
    let masked = crate::host_source::mask_awaits(source, &name);
    if masked != source {
        // `.await()` is no method call, though the mask makes it one.
        shiki_syntax::module_info(&crate::host_source::seed_text(source))?;
    }
    Ok(format_reassignments(&masked, source)?.replace(&name, "await"))
}

fn format_reassignments(source: &str, written: &str) -> Fallible<String> {
    if !source.contains(".=") {
        return format_seed(source);
    }
    let mut masked = source.to_owned();
    let mut assignments = Vec::new();
    for t in lex(source)? {
        match t.text(source) {
            "+=" => assignments.push(false),
            "." if source[t.span.start..].starts_with(".=") => {
                assignments.push(true);
                masked.replace_range(t.span.start..t.span.end, "+");
            }
            _ => {}
        }
    }
    if !assignments.contains(&true) {
        return format_seed(source);
    }
    // A plain compound assignment would also accept a non-method RHS.
    shiki_syntax::module_info(&crate::host_source::seed_text(written))?;
    let mut output = format_seed(&masked)?;
    let mut restore = assignments.into_iter();
    for t in lex(&output)? {
        if t.text(&output) == "+=" && restore.next() == Some(true) {
            output.replace_range(t.span.start..t.span.end, ".=");
        }
    }
    Ok(output)
}

/// Format with the frozen formatter, also where only Stage 2 reads the
/// syntax. An error has its place in `source`.
pub fn format_host(source: &str) -> Fallible<String> {
    let Some(strings) = mask::Strings::mask(source)? else {
        return format_effects(source);
    };
    let output =
        format_effects(&strings.masked.text).map_err(|e| strings.masked.place(source, e))?;
    strings.restore(&output)
}

fn format_effects(source: &str) -> Fallible<String> {
    let Some(effects) = mask::Effects::mask(source, format_seed)? else {
        return format_imported(source);
    };
    let output =
        format_imported(&effects.masked.text).map_err(|e| effects.masked.place(source, e))?;
    let output = effects.restore(&output)?;
    Ok(if effects.declares {
        undeclare(output)
    } else {
        output
    })
}

fn format_imported(source: &str) -> Fallible<String> {
    match crate::bindings::declare_effects(source) {
        Some(declared) => format_modifiers(&declared).map(undeclare),
        None => format_modifiers(source),
    }
}

// Take out the declarations that a pass added at the end.
fn undeclare(mut output: String) -> String {
    let end = output
        .rfind(crate::bindings::DECLARED)
        .expect("the formatter keeps comments");
    output.truncate(end);
    output.truncate(output.trim_end().len());
    output.push('\n');
    output
}

// Stage 0 accepts either modifier alone. Preserve async as a unique inline
// comment while formatting the generator, without touching strings or trivia.
fn format_modifiers(source: &str) -> Fallible<String> {
    if !source.contains("generator") || !source.contains("async") {
        return format_stage0(source);
    }
    let tokens = shiki_syntax::lex(source)?
        .into_iter()
        .filter(|t| {
            !matches!(
                t.kind,
                shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
            )
        })
        .collect::<Vec<_>>();
    let mut marker = "/*async*/".to_owned();
    while source.contains(&marker) {
        marker.insert(2, '_');
    }
    let mut masked = source.to_owned();
    for trio in tokens.windows(3).rev() {
        if trio[0].text(source) == "async"
            && trio[1].text(source) == "generator"
            && trio[2].text(source) == "fn"
        {
            masked.replace_range(trio[0].span.start..trio[0].span.end, &marker);
        }
    }
    Ok(format_stage0(&masked)?.replace(&marker, "async"))
}

struct FmtResult {
    ok: bool,
    changed_files: Vec<String>,
}

fn format_one(path: &Path, source: &str) -> Result<String, String> {
    #[cfg(not(target_family = "wasm"))]
    if crate::frontend::primary() == "stage2" {
        if source.is_empty() {
            return Ok(String::new());
        }
        if let Some(formatted) = crate::frontend::format_host(source) {
            return Ok(formatted);
        }
        return match format_host(source) {
            Err(e) => {
                let (line, col) = crate::line_column(source, e.span.start);
                Err(format!(
                    "{}:{line}:{col}: error[{}]: {}",
                    path.display(),
                    e.code,
                    e.message
                ))
            }
            Ok(_) => Err(format!("{}: Stage 2 formatting failed", path.display())),
        };
    }
    format_host(source).map_err(|e| {
        let (line, col) = crate::line_column(source, e.span.start);
        format!(
            "{}:{line}:{col}: error[{}]: {}",
            path.display(),
            e.code,
            e.message
        )
    })
}

fn format_paths(
    mut paths: Vec<PathBuf>,
    check: bool,
    stdout: bool,
    json: bool,
) -> Result<FmtResult, String> {
    paths.sort();
    paths.dedup();
    if paths.is_empty() || (stdout && paths.len() != 1) {
        return Err("expected Shiki sources (one file for stdout)".into());
    }
    #[cfg(not(target_family = "wasm"))]
    if crate::frontend::primary() == "stage2" && !json {
        let mut flags = vec!["fmt".to_owned()];
        if check {
            flags.push("--check".into());
        } else if stdout {
            flags.push("--stdout".into());
        }
        flags.extend(
            paths
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned()),
        );
        return Ok(FmtResult {
            ok: crate::frontend::invoke(flags) == Some(ExitCode::SUCCESS),
            changed_files: vec![],
        });
    }
    // Parse every file first. An error in one file leaves the entire batch intact.
    let mut changes = vec![];
    for path in paths {
        let mut source = String::new();
        if path == Path::new("-") {
            io::stdin()
                .read_to_string(&mut source)
                .map_err(|e| e.to_string())?;
        } else {
            source = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let output = format_one(&path, &source)?;
        if stdout && !check {
            print!("{output}");
        } else if source != output {
            changes.push((path, output));
        }
    }
    let clean = changes.is_empty();
    let mut changed_files = Vec::with_capacity(changes.len());
    for (path, output) in changes {
        changed_files.push(path.display().to_string());
        if check {
            if !json {
                eprintln!("would format {}", path.display());
            }
        } else {
            fs::write(&path, output).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(FmtResult {
        ok: !check || clean,
        changed_files,
    })
}

#[cfg(not(target_family = "wasm"))]
fn collect_member_files(member_dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for sub in ["src", "tests"] {
        let dir = member_dir.join(sub);
        if dir.is_dir() && !dir.is_symlink() {
            files(&dir, out)?;
        }
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn run_workspace_fmt(
    root_dir: Option<&Path>,
    explicit_ws: bool,
    packages: &[String],
    pkg_opts: &crate::package::Options,
    check: bool,
    json: bool,
) -> ExitCode {
    let ws_root = match crate::package::workspace::find_root(root_dir) {
        Ok(Some(r)) => r,
        Ok(None) => {
            let msg = if explicit_ws {
                "no [workspace] found in shiki.toml; --workspace and -p/--package require a workspace"
            } else {
                "no [workspace] found in shiki.toml"
            };
            return super::usage_error_maybe_json(msg, json);
        }
        Err(e) => return super::package_error(e, json),
    };
    let ws = match crate::package::workspace::Workspace::load(&ws_root) {
        Ok(ws) => ws,
        Err(e) => return super::package_error(e, json),
    };
    let selected = match ws.select(packages) {
        Ok(selected) => selected,
        Err(msg) => return super::usage_error_maybe_json(&msg, json),
    };
    let drifts = ws.version_drift(pkg_opts);
    let mut seen_warnings = std::collections::HashSet::new();
    if !json {
        for w in &ws.warnings {
            if seen_warnings.insert(w.clone()) {
                eprintln!("{}", w.display_line());
            }
        }
        crate::package::workspace::emit_version_drift(&drifts, false);
    }

    let mut failed_members = Vec::new();
    let mut member_results = Vec::new();
    for member in selected {
        if !json {
            eprintln!("==> workspace fmt: {} ({})", member.name, member.rel_path);
        }
        if pkg_opts.locked || pkg_opts.offline {
            match crate::package::resolve(Some(&member.dir), pkg_opts, "check") {
                Ok(project) => {
                    if !json {
                        for w in project.warnings {
                            if seen_warnings.insert(w.clone()) {
                                eprintln!("{}", w.display_line());
                            }
                        }
                    }
                }
                Err(e) => {
                    let msg = e.message.clone();
                    if !json {
                        let _ = super::package_error(e, false);
                    }
                    failed_members.push(member.name.clone());
                    member_results.push(serde_json::json!({
                        "name": member.name,
                        "path": member.rel_path,
                        "status": "failed",
                        "changedFiles": [],
                        "error": msg,
                    }));
                    continue;
                }
            }
        }
        let mut member_paths = Vec::new();
        if let Err(e) = collect_member_files(&member.dir, &mut member_paths) {
            let msg = format!("{}: {e}", member.dir.display());
            if !json {
                eprintln!("error: {msg}");
            }
            failed_members.push(member.name.clone());
            member_results.push(serde_json::json!({
                "name": member.name,
                "path": member.rel_path,
                "status": "failed",
                "changedFiles": [],
                "error": msg,
            }));
            continue;
        }
        match format_paths(member_paths, check, false, json) {
            Ok(res) if res.ok => {
                member_results.push(serde_json::json!({
                    "name": member.name,
                    "path": member.rel_path,
                    "status": "ok",
                    "changedFiles": res.changed_files,
                }));
            }
            Ok(res) => {
                failed_members.push(member.name.clone());
                member_results.push(serde_json::json!({
                    "name": member.name,
                    "path": member.rel_path,
                    "status": "failed",
                    "changedFiles": res.changed_files,
                }));
            }
            Err(e) => {
                if !json {
                    if e.contains(": error[") {
                        eprintln!("{e}");
                    } else {
                        eprintln!("error: {e}");
                    }
                }
                failed_members.push(member.name.clone());
                member_results.push(serde_json::json!({
                    "name": member.name,
                    "path": member.rel_path,
                    "status": "failed",
                    "changedFiles": [],
                    "error": e,
                }));
            }
        }
    }
    if json {
        println!(
            "{}",
            serde_json::json!({
                "schemaVersion": 1,
                "command": "fmt",
                "workspace": true,
                "check": check,
                "status": if failed_members.is_empty() { "ok" } else { "failed" },
                "members": member_results,
                "versionDrift": crate::package::workspace::version_drift_json(&drifts),
            })
        );
    } else if !failed_members.is_empty() {
        eprintln!(
            "error: workspace fmt failed for member(s): {}",
            failed_members.join(", ")
        );
    }
    if failed_members.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub fn command(args: &[String]) -> ExitCode {
    let mut check = false;
    let mut stdout = false;
    #[cfg(not(target_family = "wasm"))]
    let mut stdin_dash = false;
    let mut json = false;
    #[cfg(not(target_family = "wasm"))]
    let mut workspace = false;
    #[cfg(not(target_family = "wasm"))]
    let mut packages: Vec<String> = Vec::new();
    #[cfg(not(target_family = "wasm"))]
    let mut pkg_opts = crate::package::Options::default();
    let mut positional: Vec<&str> = Vec::new();

    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--stdout" => stdout = true,
            "--format" => match iter.next().map(String::as_str) {
                Some("json") => json = true,
                value => return super::invalid_value("--format", value, &["json"]),
            },
            "--format=json" => json = true,
            "-" => {
                #[cfg(not(target_family = "wasm"))]
                {
                    stdin_dash = true;
                }
                stdout = true;
                positional.push("-");
            }
            #[cfg(not(target_family = "wasm"))]
            "--workspace" => workspace = true,
            #[cfg(not(target_family = "wasm"))]
            "-p" | "--package" => {
                let Some(val) = iter.next() else {
                    return super::usage_error(&format!("missing value for '{arg}'"));
                };
                match crate::package::workspace::parse_package_selector(val) {
                    Ok(mut names) => packages.append(&mut names),
                    Err(msg) => return super::usage_error(&msg),
                }
            }
            #[cfg(not(target_family = "wasm"))]
            s if s.starts_with("--package=") || s.starts_with("-p=") => {
                let val = s.split_once('=').unwrap().1;
                match crate::package::workspace::parse_package_selector(val) {
                    Ok(mut names) => packages.append(&mut names),
                    Err(msg) => return super::usage_error(&msg),
                }
            }
            #[cfg(not(target_family = "wasm"))]
            "--locked" if !pkg_opts.locked => pkg_opts.locked = true,
            #[cfg(not(target_family = "wasm"))]
            "--offline" if !pkg_opts.offline => pkg_opts.offline = true,
            #[cfg(not(target_family = "wasm"))]
            "--registry" if pkg_opts.registry.is_none() => {
                let Some(path) = iter.next().filter(|p| !p.is_empty() && !p.starts_with('-'))
                else {
                    return super::usage();
                };
                pkg_opts.registry = Some(PathBuf::from(path));
            }
            #[cfg(not(target_family = "wasm"))]
            s if s.starts_with("--registry=") && pkg_opts.registry.is_none() => {
                let path = s.strip_prefix("--registry=").unwrap();
                if path.is_empty() || path.starts_with('-') {
                    return super::usage();
                }
                pkg_opts.registry = Some(PathBuf::from(path));
            }
            s if s.starts_with('-') => return super::usage(),
            s => positional.push(s),
        }
    }
    if stdout && (check || json) {
        return super::usage();
    }
    #[cfg(not(target_family = "wasm"))]
    {
        if pkg_opts.registry.is_none() && !pkg_opts.offline {
            pkg_opts.registry = std::env::var_os("SHIKI_REGISTRY")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
        }
        pkg_opts.json = json;
        let explicit_ws = workspace || !packages.is_empty();
        if explicit_ws {
            if stdout || stdin_dash {
                return super::usage_error_maybe_json(
                    "--stdout and stdin '-' cannot be used with --workspace or -p/--package",
                    json,
                );
            }
            if positional.len() > 1 {
                return super::usage_error_maybe_json(
                    "at most one workspace directory may be passed with --workspace or -p/--package",
                    json,
                );
            }
            if let Some(&dir) = positional.first()
                && !Path::new(dir).is_dir()
            {
                return super::usage_error_maybe_json(
                    "--workspace and -p/--package cannot be combined with a file path",
                    json,
                );
            }
            return run_workspace_fmt(
                positional.first().map(Path::new),
                true,
                &packages,
                &pkg_opts,
                check,
                json,
            );
        }
        let implicit_ws = !stdout
            && !stdin_dash
            && match positional.as_slice() {
                [] => crate::package::workspace::is_in_virtual_workspace(None),
                [dir] if Path::new(dir).is_dir() => {
                    crate::package::workspace::is_virtual_workspace_dir(Path::new(dir))
                }
                _ => false,
            };
        if implicit_ws {
            return run_workspace_fmt(
                positional.first().map(Path::new),
                false,
                &[],
                &pkg_opts,
                check,
                json,
            );
        }
    }

    let mut paths = vec![];
    for &arg in &positional {
        if arg == "-" {
            paths.push(PathBuf::from("-"));
        } else if let Err(e) = files(Path::new(arg), &mut paths) {
            let msg = format!("{arg}: {e}");
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "schemaVersion": 1,
                        "command": "fmt",
                        "check": check,
                        "status": "failed",
                        "changedFiles": [],
                        "error": msg,
                    })
                );
            } else {
                eprintln!("error: {msg}");
            }
            return ExitCode::FAILURE;
        }
    }
    if positional.is_empty() {
        #[cfg(not(target_family = "wasm"))]
        {
            let project = match crate::package::resolve(None, &pkg_opts, "check") {
                Ok(project) => project,
                Err(e) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "schemaVersion": 1,
                                "command": "fmt",
                                "check": check,
                                "status": "failed",
                                "changedFiles": [],
                                "error": e.message,
                            })
                        );
                    } else {
                        eprintln!("error: {}", e.message);
                    }
                    return ExitCode::FAILURE;
                }
            };
            crate::package::emit_warnings(&project.warnings, json);
            if let Err(e) = files(&project.packages[0].src, &mut paths) {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "schemaVersion": 1,
                            "command": "fmt",
                            "check": check,
                            "status": "failed",
                            "changedFiles": [],
                            "error": e.to_string(),
                        })
                    );
                } else {
                    eprintln!("error: {e}");
                }
                return ExitCode::FAILURE;
            }
        }
    }
    match format_paths(paths, check, stdout, json) {
        Ok(res) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "schemaVersion": 1,
                        "command": "fmt",
                        "check": check,
                        "status": if res.ok { "ok" } else { "failed" },
                        "changedFiles": res.changed_files,
                    })
                );
            }
            if res.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "schemaVersion": 1,
                        "command": "fmt",
                        "check": check,
                        "status": "failed",
                        "changedFiles": [],
                        "error": e,
                    })
                );
            } else if e.contains(": error[") {
                eprintln!("{e}");
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}
