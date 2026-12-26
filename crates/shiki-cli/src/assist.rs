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

type Result<T> = std::result::Result<T, String>;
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

fn run(args: &[&str]) -> Result<()> {
    let read = |path: &str| fs::read_to_string(path).map_err(|e| e.to_string());
    let snapshot = |cmd: &str, file: &str| {
        let project = crate::Project::file(file);
        Snapshot::open_for(cmd, &read(file)?, |module| {
            fs::read_to_string(project.module_file(0, module))
        })
    };
    match args {
        ["mcp"] | ["mcp", "--stdio"] => serve(true)?,
        ["notebook", "--stdio"] => serve(false)?,
        ["notebook", "serve", rest @ ..] => crate::notebook::serve::command(rest)?,
        ["notebook", file, flags @ ..] => export(file, flags)?,
        ["inspect", file]
        | ["inspect", file, "--format", "json"]
        | ["inspect", file, "--format=json"]
        | ["inspect", "--format", "json", file]
        | ["inspect", "--format=json", file] => {
            println!("{}", snapshot("inspect", file)?.describe())
        }
        ["patch", file, change] => {
            let patch_doc = serde_json::from_str(&read(change)?).map_err(|e| e.to_string())?;
            let result = snapshot("patch", file)?.patch(&patch_doc)?;
            if let Some(text) = result["source"].as_str() {
                print!("{text}");
            } else {
                println!("{result}");
            }
        }
        _ => return Err("invalid arguments, see shiki --help".into()),
    }
    Ok(())
}

/// `shiki notebook FILE [--html | --ipynb] [-o OUT]` with the shared run flags.
fn export(file: &str, flags: &[&str]) -> Result<()> {
    use crate::notebook::{cell, document::split, ipynb, serve};
    let mut settings = serve::Settings::default();
    let (mut html, mut jupyter, mut out) = (false, false, None);
    let mut rest = flags.iter().copied();
    while let Some(flag) = rest.next() {
        match flag {
            "--html" if !html && !jupyter => html = true,
            "--ipynb" if !jupyter && !html => jupyter = true,
            "-o" if out.is_none() => out = Some(rest.next().ok_or("-o expects a path")?),
            _ if settings.flag(flag, &mut rest)? => {}
            _ => {
                return Err(
                    "expected --approve NAME, --modules FILE, --policy FILE, --timeout-ms N, --html, --ipynb or -o FILE"
                        .into(),
                );
            }
        }
    }
    let source = fs::read_to_string(file).map_err(|e| e.to_string())?;
    crate::notebook::guard_sources(&source, &settings.modules)?;
    let mut options = settings.options(settings.approved.clone());
    // The JSON and HTML reports keep failing on the first runtime error.
    options.isolate_errors = jupyter;
    let cells = Notebook::default()
        .run(&source, options)
        .map_err(diagnostic)?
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

fn wants_json(args: &[String]) -> bool {
    args.iter().enumerate().any(|(i, arg)| {
        arg == "--format=json"
            || (arg == "--format" && args.get(i + 1).is_some_and(|v| v == "json"))
    })
}

fn format_json_error(msg: &str) -> String {
    if msg.trim_start().starts_with('{') {
        return msg.to_owned();
    }
    let code = msg
        .find("SHK-")
        .and_then(|idx| msg.get(idx..idx + 8))
        .unwrap_or("SHK-I001");
    json!({
        "schemaVersion": 1,
        "severity": "error",
        "code": code,
        "message": msg,
    })
    .to_string()
}

pub fn command(args: &[String]) -> ExitCode {
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            if wants_json(args) {
                eprintln!("{}", format_json_error(&msg));
            } else {
                eprintln!("{msg}");
            }
            ExitCode::FAILURE
        }
    }
}
