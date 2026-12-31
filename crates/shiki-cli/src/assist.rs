//! In-memory compiler tools and notebook transport.
use crate::notebook::{diagnostic, modules, update};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
mod snapshot;
use shiki_interpreter::Notebook;
use shiki_syntax::Diagnostic;
use snapshot::Snapshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, Read, Write},
    process::ExitCode,
};

type Result<T, E = String> = std::result::Result<T, E>;
fn revision(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text))
}
fn mcp(msg: Value, ready: &mut bool) -> Option<Value> {
    let id = msg.get("id")?;
    let error = |code: i32, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    if msg["jsonrpc"] != "2.0" {
        return Some(error(-32600, "invalid request"));
    }
    let result = match msg["method"].as_str() {
        Some("initialize") => {
            *ready = true;
            json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":"shiki","version":env!("CARGO_PKG_VERSION")}})
        }
        Some("ping") => json!({}),
        _ if !*ready => return Some(error(-32002, "not initialized")),
        Some("tools/list") => {
            let sources = json!({"type":"object","additionalProperties":{"type":"string"}});
            json!({"tools":[
                {"name":"shiki_inspect","description":"Check supplied Shiki source and modules and report typed holes","inputSchema":{
                    "type":"object","properties":{"source":{"type":"string"},"modules":sources},"required":["source"]}},
                {"name":"shiki_patch","description":"Preview revision-checked typed hole replacements","inputSchema":{
                    "type":"object","properties":{"source":{"type":"string"},"modules":sources,"patch":{"type":"object",
                    "oneOf":[
                        {"properties":{"schemaVersion":{"const":1},"revision":{"type":"string"},"hole":{"type":"string"},"replacement":{"type":"string"}},
                        "required":["schemaVersion","revision","hole","replacement"]},
                        {"properties":{"schemaVersion":{"const":2},"revisions":sources,"edits":{"type":"array","minItems":1,
                            "items":{"type":"object","properties":{"file":{"type":"string"},"startByte":{"type":"integer","minimum":0},
                            "hole":{"type":"string"},"replacement":{"type":"string"}},"required":["file","startByte","hole","replacement"]}}},
                        "required":["schemaVersion","revisions","edits"]}]
                    }},"required":["source","patch"]}}
            ]})
        }
        Some("tools/call") => {
            let args = &msg["params"]["arguments"];
            let Some(src) = args["source"].as_str() else {
                return Some(error(-32602, "expected source"));
            };
            let snapshot = || {
                let mut files = modules(args)?;
                Snapshot::open_for("mcp", src, |path| {
                    files
                        .remove(path)
                        .ok_or_else(|| io::ErrorKind::NotFound.into())
                })
            };
            let response = match msg["params"]["name"].as_str() {
                Some("shiki_inspect") => snapshot().map(|s| s.describe()),
                Some("shiki_patch") => snapshot().and_then(|s| s.patch(&args["patch"])),
                _ => return Some(error(-32602, "unknown tool")),
            };
            let failed = response.is_err();
            let text = response.map(|v| v.to_string()).unwrap_or_else(|e| e);
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => return Some(error(-32601, "unknown method")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn serve(protocol: bool) -> Result<()> {
    let mut book = Notebook::default();
    let mut ready = false;
    let mut reader = io::stdin().lock();
    let mut out = io::stdout().lock();
    loop {
        let mut line = String::new();
        let n = reader
            .by_ref()
            .take(1_048_577)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if n > 1_048_576 {
            return Err("message exceeds 1 MiB".into());
        }
        let reply = match serde_json::from_str(&line) {
            Ok(msg) if protocol => mcp(msg, &mut ready),
            Ok(msg) => Some(update(&mut book, &msg).unwrap_or_else(|e| json!({"error":e}))),
            Err(_) if protocol => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}),
            ),
            Err(_) => Some(json!({"error":"invalid JSON"})),
        };
        if let Some(msg) = reply {
            writeln!(out, "{msg}")
                .and_then(|_| out.flush())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// A failure as the CLI reports it. Without a path it is a message only.
#[derive(Default)]
pub(crate) struct Problem {
    /// The arguments are wrong, not the files they name.
    usage: bool,
    path: String,
    /// The text that `start..end` lies in. Empty without a position.
    text: String,
    start: usize,
    end: usize,
    code: String,
    message: String,
}

impl<T: Into<String>> From<T> for Problem {
    fn from(message: T) -> Self {
        let text = message.into();
        let (_, code, _, message) = parts(&text);
        Self {
            code: code.unwrap_or("SHK-I001").to_owned(),
            message: message.to_owned(),
            ..Self::default()
        }
    }
}

/// Split `[module: ]CODE[ at byte N:] message` as the snapshot and the notebook
/// write it for their protocols.
fn parts(text: &str) -> (&str, Option<&str>, Option<usize>, &str) {
    let coded = |text: &str| text.starts_with("SHK-") && text.as_bytes().get(8) == Some(&b' ');
    let (place, rest) = if coded(text) {
        ("", text)
    } else {
        match text.split_once(": ") {
            Some((place, rest)) if coded(rest) => (place, rest),
            _ => return ("", None, None, text),
        }
    };
    let (code, message) = rest.split_at(8);
    let message = &message[1..];
    let at = message
        .strip_prefix("at byte ")
        .and_then(|m| m.split_once(": "))
        .and_then(|(at, m)| Some((at.parse().ok()?, m)));
    match at {
        Some((at, message)) => (place, Some(code), Some(at), message),
        None => (place, Some(code), None, message),
    }
}

/// The byte range of the nth `key` of a JSON text, or of its first byte. The
/// text is known to be valid, and a string cannot hold an unescaped quote.
fn key_span(text: &str, key: &str, nth: usize) -> (usize, usize) {
    let quoted = format!("\"{key}\"");
    text.match_indices(&quoted)
        .map(|(at, _)| (at, at + quoted.len()))
        .filter(|&(_, end)| text[end..].trim_start().starts_with(':'))
        .nth(nth)
        .unwrap_or_default()
}

impl Problem {
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self {
            usage: true,
            path: "<command line>".into(),
            code: "SHK-I001".into(),
            message: message.into(),
            ..Self::default()
        }
    }

    /// An argument that `shiki cmd` does not have.
    pub(crate) fn unexpected(cmd: &str, arg: &str) -> Self {
        Self::usage(if arg == "--json" {
            format!("--json is not supported by shiki {cmd}")
        } else if arg.starts_with('-') {
            format!("unexpected option '{arg}'; see shiki {cmd} --help")
        } else {
            format!("unexpected argument '{arg}'; see shiki {cmd} --help")
        })
    }

    fn file(path: &str, error: impl std::fmt::Display) -> Self {
        Self {
            path: path.to_owned(),
            code: "SHK-I001".into(),
            message: format!("cannot read the file: {error}"),
            ..Self::default()
        }
    }

    fn at(path: String, text: &str, start: usize, end: usize, code: &str, message: &str) -> Self {
        Self {
            path,
            text: text.to_owned(),
            start,
            end,
            code: code.to_owned(),
            message: message.to_owned(),
            ..Self::default()
        }
    }

    /// A message of a snapshot. `source` gives the path and text of a module.
    fn in_program(text: &str, source: impl Fn(&str) -> (String, String)) -> Self {
        let (module, code, at, message) = parts(text);
        let (path, text) = source(if module.is_empty() {
            snapshot::ENTRY
        } else {
            module
        });
        let start = at.unwrap_or(0);
        Self::at(
            path,
            &text,
            start,
            start,
            code.unwrap_or("SHK-I001"),
            message,
        )
    }

    fn report(&self, json: bool) {
        let place = (!self.text.is_empty()).then(|| {
            let end = self.end.max(self.start);
            [self.start, end].map(|at| crate::line_column(&self.text, at))
        });
        if json {
            let mut value = json!({
                "schemaVersion": 1, "severity": "error", "code": self.code,
                "message": self.message,
                "span": {"file": self.path, "startByte": self.start, "endByte": self.end.max(self.start)},
                "suggestedFixes": [],
            });
            if let Some([(line, column), (end_line, end_column)]) = place {
                value["line"] = json!(line);
                value["column"] = json!(column);
                value["endLine"] = json!(end_line);
                value["endColumn"] = json!(end_column);
            }
            eprintln!("{value}");
            return;
        }
        let (path, code, message) = (&self.path, &self.code, &self.message);
        match place {
            Some([(line, column), _]) => {
                eprintln!("{path}:{line}:{column}: error[{code}]: {message}")
            }
            None if !path.is_empty() => eprintln!("{path}: error[{code}]: {message}"),
            None if code == "SHK-I001" => eprintln!("error: {message}"),
            None => eprintln!("error[{code}]: {message}"),
        }
    }
}

fn run(args: &[&str]) -> Result<(), Problem> {
    let read = |path: &str| fs::read_to_string(path).map_err(|e| Problem::file(path, e));
    match args {
        ["mcp"] | ["mcp", "--stdio"] => serve(true)?,
        ["mcp", "--stdio", arg, ..] | ["mcp", arg, ..] => {
            return Err(Problem::unexpected("mcp", arg));
        }
        ["notebook", "--stdio"] => serve(false)?,
        ["notebook", "--stdio", arg, ..] => return Err(Problem::unexpected("notebook", arg)),
        ["notebook", "serve", rest @ ..] => crate::notebook::serve::command(rest)?,
        ["notebook", flag, ..] if flag.starts_with('-') => {
            return Err(Problem::unexpected("notebook", flag));
        }
        ["notebook", file, flags @ ..] => export(file, flags)?,
        ["notebook"] => {
            return Err(Problem::usage(
                "shiki notebook expects a FILE, serve FILE, or --stdio; see shiki notebook --help",
            ));
        }
        [cmd @ ("inspect" | "patch"), rest @ ..] => {
            let mut json = false;
            let mut files = vec![];
            let mut rest = rest.iter();
            while let Some(arg) = rest.next() {
                match *arg {
                    "--json" => json = true,
                    flag if flag == "--format" || flag.starts_with("--format=") => {
                        let value = flag.strip_prefix("--format=");
                        match value.or_else(|| rest.next().copied()) {
                            Some("json") => json = true,
                            value => {
                                let message = crate::value_message("--format", value, &["json"]);
                                return Err(Problem::usage(message));
                            }
                        }
                    }
                    flag if flag.starts_with('-') => return Err(Problem::unexpected(cmd, flag)),
                    file => files.push(file),
                }
            }
            let (file, change) = match (*cmd, files.as_slice()) {
                ("inspect", [file]) => (*file, None),
                ("patch", [file, change]) => (*file, Some(*change)),
                ("inspect", _) => {
                    return Err(Problem::usage(
                        "shiki inspect expects one FILE; see shiki inspect --help",
                    ));
                }
                _ => {
                    return Err(Problem::usage(
                        "shiki patch expects FILE and PATCH.json; see shiki patch --help",
                    ));
                }
            };
            let project = crate::Project::file(file);
            let path = |module: &str| {
                if module == snapshot::ENTRY {
                    return file.to_owned();
                }
                let path = project.module_file(0, module);
                if module.starts_with("std.") && !path.exists() {
                    format!("<{module}>")
                } else {
                    path.display().to_string()
                }
            };
            let source = read(file)?;
            let document = match change {
                Some(change) => Some((change, read(change)?)),
                None => None,
            };
            let mut snapshot = Snapshot::open_for(cmd, &source, |module| {
                fs::read_to_string(project.module_file(0, module))
            })
            .map_err(|e| {
                Problem::in_program(&e, |module| {
                    let text = if module == snapshot::ENTRY {
                        source.clone()
                    } else {
                        fs::read_to_string(project.module_file(0, module))
                            .ok()
                            .or_else(|| {
                                shiki_interpreter::standard_module(module).map(str::to_owned)
                            })
                            .unwrap_or_default()
                    };
                    (path(module), text)
                })
            })?;
            let Some((change, text)) = document else {
                if json {
                    println!("{}", snapshot.describe());
                } else {
                    print!("{}", snapshot.describe_text(path));
                }
                return Ok(());
            };
            let edits: Value = serde_json::from_str(&text).map_err(|e| {
                let start = crate::lines::line_starts(&text)
                    .nth(e.line().saturating_sub(1))
                    .map_or(text.len(), |at| at + e.column().saturating_sub(1))
                    .min(text.len());
                let reason = e.to_string();
                let reason = reason.split(" at line ").next().unwrap_or_default();
                let message = format!("invalid JSON: {reason}");
                Problem::at(change.into(), &text, start, start, "SHK-H002", &message)
            })?;
            let result = snapshot.apply(&edits).map_err(|e| {
                let Some((key, nth)) = e.at else {
                    // The position is in the preview, not in the file.
                    let mut p = Problem::in_program(&e.message, |module| {
                        let text = snapshot.source(module).unwrap_or_default();
                        (path(module), text.to_owned())
                    });
                    if p.start > 0 {
                        p.message += " (position in the patched source)";
                    }
                    return p;
                };
                let (place, code, at, message) = parts(&e.message);
                let message = match at {
                    Some(at) => format!(
                        "{}: {message} (byte {at} of the replacement)",
                        place.trim_start_matches(". ")
                    ),
                    None => message.to_owned(),
                };
                let (start, end) = key_span(&text, key, nth);
                let code = code.unwrap_or("SHK-H002");
                Problem::at(change.into(), &text, start, end, code, &message)
            })?;
            match result["source"].as_str() {
                Some(text) if !json => print!("{text}"),
                _ => println!("{result}"),
            }
        }
        _ => return Err(Problem::usage("invalid arguments; see shiki --help")),
    }
    Ok(())
}

/// The path and text of the file that a notebook diagnostic is in. Modules
/// have the number in which the loader read them.
fn notebook_file(
    file: &str,
    source: &str,
    modules: &BTreeMap<String, String>,
    number: usize,
) -> (String, String) {
    let entry = || (file.to_owned(), source.to_owned());
    if number == 0 {
        return entry();
    }
    let mut found = None;
    let _ = shiki_syntax::load_package(
        source,
        |_, path| (0, path.to_owned()),
        |_, path, id| {
            let (name, text) = match shiki_interpreter::standard_module(path) {
                Some(text) => (format!("<{path}>"), text.to_owned()),
                None => {
                    let text = modules.get(path).ok_or(io::ErrorKind::NotFound)?;
                    (path.to_owned(), text.clone())
                }
            };
            if id == number {
                found = Some((name, text.clone()));
            }
            Ok(text)
        },
    );
    found.unwrap_or_else(entry)
}

/// `shiki notebook FILE [--html | --ipynb] [-o OUT]` with the shared run flags.
fn export(file: &str, flags: &[&str]) -> Result<(), Problem> {
    use crate::notebook::{cell, document::split, ipynb, serve};
    let mut settings = serve::Settings::default();
    let (mut html, mut jupyter, mut out) = (false, false, None);
    let mut rest = flags.iter().copied();
    while let Some(flag) = rest.next() {
        match flag {
            "--html" if !html && !jupyter => html = true,
            "--ipynb" if !jupyter && !html => jupyter = true,
            "-o" if out.is_none() => {
                out = Some(
                    rest.next()
                        .ok_or_else(|| Problem::usage("-o expects a path"))?,
                )
            }
            _ if settings.flag(flag, &mut rest)? => {}
            _ => return Err(Problem::unexpected("notebook", flag)),
        }
    }
    let source = fs::read_to_string(file).map_err(|e| Problem::file(file, e))?;
    crate::notebook::guard_sources(&source, &settings.modules)
        .map_err(|e| Problem::in_program(&e, |_| (file.to_owned(), source.clone())))?;
    let mut options = settings.options(settings.approved.clone());
    // The JSON and HTML reports keep failing on the first runtime error.
    options.isolate_errors = jupyter;
    let cells = Notebook::default()
        .run(&source, options)
        .map_err(|mut d| {
            if d.code == "SHK-P001" && d.message.starts_with("expected a function, struct") {
                d.message += "; a notebook has no top-level statements: each cell is a function \
                    without parameters, such as fn total() -> Int { 1 + 2 }";
            }
            let (path, text) = notebook_file(file, &source, &settings.modules, d.span.file);
            Problem::at(path, &text, d.span.start, d.span.end, d.code, &d.message)
        })?
        .iter()
        .map(cell)
        .collect::<Vec<_>>();
    let segments = split(&source).unwrap_or_default();
    let text = if jupyter {
        let name = std::path::Path::new(file)
            .file_name()
            .map_or(file.into(), |n| n.to_string_lossy());
        let book = ipynb::export(&name, &segments, &cells);
        serde_json::to_string_pretty(&book).map_err(|e| e.to_string())?
    } else {
        let report = json!({"schemaVersion":1,"cells":cells,
            "segments":serve::segments_json(&segments, false)});
        if html {
            let data = report.to_string().replace('<', r"\u003c");
            format!(
                r#"<!doctype html><html lang="ja"><meta charset="utf-8"><meta name="referrer" content="no-referrer"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Shiki Notebook</title><main id="book" style="max-width:940px;margin:auto;padding:16px;font:16px system-ui"><h1>Shiki Notebook</h1></main><script type="module">
{}
{}
renderNotebook(document.getElementById("book"),{},renderBook);
</script></html>"#,
                include_str!("plot.mjs"),
                include_str!("notebook/ui.mjs"),
                data
            )
        } else {
            report.to_string()
        }
    };
    match out {
        Some(path) => fs::write(path, text + "\n").map_err(|e| e.to_string())?,
        None => println!("{text}"),
    }
    Ok(())
}

pub fn command(args: &[String]) -> ExitCode {
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            // The other commands have no JSON errors.
            let json = args
                .first()
                .is_some_and(|cmd| crate::help::accepts_format_json(cmd))
                && crate::asks_json(args);
            if !problem.usage {
                problem.report(json);
                return ExitCode::FAILURE;
            }
            if !json {
                return crate::usage_error(&problem.message);
            }
            problem.report(true);
            ExitCode::from(2)
        }
    }
}
