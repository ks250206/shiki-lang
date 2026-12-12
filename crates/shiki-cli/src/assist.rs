//! Shared, in-memory compiler tools. MCP never opens paths or evaluates code.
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
fn diagnostic(e: Diagnostic) -> String {
    format!("{} at byte {}: {}", e.code, e.span.start, e.message)
}
fn revision(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text))
}
type Modules = BTreeMap<String, String>;

fn modules(msg: &Value) -> Result<Modules> {
    msg.get("modules")
        .map(|v| serde_json::from_value(v.clone()).map_err(|_| "invalid modules".to_string()))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn cells(
    book: &mut Notebook,
    source: &str,
    modules: Modules,
    approved: BTreeSet<String>,
) -> Result<Value> {
    let cells=book.update_with_modules(source,modules,&approved).map_err(diagnostic)?.into_iter().map(|c|
        json!({"name":c.name,"type":c.ty,"dependencies":c.dependencies,"status":c.state,"value":c.value,"stdout":c.output})
    ).collect::<Vec<_>>();
    Ok(json!({"schemaVersion":1,"cells":cells}))
}
fn update(book: &mut Notebook, msg: &Value) -> Result<Value> {
    let source = msg["source"].as_str().ok_or("expected source")?;
    let approved = msg
        .get("approve")
        .map(|v| serde_json::from_value(v.clone()).map_err(|_| "invalid approvals"))
        .transpose()?
        .unwrap_or_default();
    cells(book, source, modules(msg)?, approved)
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
                Snapshot::open(src, |path| {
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
    let snapshot = |file: &str| {
        let project = crate::Project::file(file);
        Snapshot::open(&read(file)?, |module| {
            fs::read_to_string(project.module_file(0, module))
        })
    };
    match args {
        ["mcp"] | ["mcp", "--stdio"] => serve(true)?,
        ["notebook", "--stdio"] => serve(false)?,
        ["notebook", file, flags @ ..] => {
            let mut approved = BTreeSet::new();
            let html = flags.first() == Some(&"--html");
            let flags = if html { &flags[1..] } else { flags };
            let mut modules = None;
            for pair in flags.chunks(2) {
                if let ["--modules", path] = pair
                    && modules.is_none()
                {
                    modules =
                        Some(serde_json::from_str(&read(path)?).map_err(|_| "invalid modules")?);
                    continue;
                }
                let ["--approve", name] = pair else {
                    return Err("expected --approve NAME or --modules FILE".into());
                };
                approved.insert(name.to_string());
            }
            let output = cells(
                &mut Notebook::default(),
                &read(file)?,
                modules.unwrap_or_default(),
                approved,
            )?;
            if html {
                let data = output.to_string().replace('<', r"\u003c");
                println!(
                    r#"<!doctype html><html lang="ja"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Shiki Notebook</title><main id="book" style="max-width:940px;margin:auto;padding:16px;font:16px system-ui"><h1>Shiki Notebook</h1></main><script type="module">
{}
renderNotebook(document.getElementById("book"),{});
</script></html>"#,
                    include_str!("plot.mjs"),
                    data
                );
            } else {
                println!("{output}");
            }
        }
        ["inspect", file] | ["inspect", file, "--format", "json"] => {
            println!("{}", snapshot(file)?.describe())
        }
        ["patch", file, change] => {
            let patch_doc = serde_json::from_str(&read(change)?).map_err(|e| e.to_string())?;
            let result = snapshot(file)?.patch(&patch_doc)?;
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

pub fn command(args: &[String]) -> ExitCode {
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}
