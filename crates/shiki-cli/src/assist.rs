//! Shared, in-memory compiler tools. MCP never opens paths or evaluates code.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::{Hole, Notebook, check, inspect};
use shiki_syntax::{Diagnostic, parse};
use std::{
    collections::BTreeSet,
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
fn holes(text: &str) -> Result<Vec<Hole>> {
    let p = parse(text).map_err(diagnostic)?;
    if !p.imports.is_empty() {
        return Err("this tool accepts one self-contained source file".into());
    }
    inspect(&p).map_err(diagnostic)
}
fn describe(text: &str) -> Result<Value> {
    let entries=holes(text)?.into_iter().map(|h|json!({
        "name":h.name,"expectedType":h.ty.to_string(),"startByte":h.span.start,"endByte":h.span.end
    })).collect::<Vec<_>>();
    Ok(json!({"schemaVersion":1,"revision":revision(text),"holes":entries}))
}

fn patch(text: &str, change: &Value) -> Result<String> {
    if change["schemaVersion"] != 1 {
        return Err("SHK-H002 unsupported patch version".into());
    }
    if change["revision"] != revision(text) {
        return Err("SHK-H002 stale revision".into());
    }
    let found = holes(text)?;
    let [hole] = found.as_slice() else {
        return Err("SHK-H002 expected a single hole".into());
    };
    if change["hole"] != hole.name {
        return Err("SHK-H002 unknown hole".into());
    }
    let expr = change["replacement"]
        .as_str()
        .ok_or("missing replacement")?;
    shiki_syntax::parse_expression(expr).map_err(diagnostic)?;
    let mut next = text.to_owned();
    next.replace_range(hole.span.start..hole.span.end, &format!("({expr})"));
    let p = parse(&next).map_err(diagnostic)?;
    check(&p).map_err(diagnostic)?;
    Ok(next)
}

fn cells(book: &mut Notebook, source: &str, approved: BTreeSet<String>) -> Result<Value> {
    let cells=book.update(source,&approved).map_err(diagnostic)?.into_iter().map(|c|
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
    cells(book, source, approved)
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
        Some("tools/list") => json!({"tools":[
            {"name":"shiki_inspect","description":"Check self-contained Shiki source and report typed holes","inputSchema":{
                "type":"object","properties":{"source":{"type":"string"}},"required":["source"]}},
            {"name":"shiki_patch","description":"Preview one revision-checked typed hole replacement","inputSchema":{
                "type":"object","properties":{"source":{"type":"string"},"patch":{"type":"object",
                "properties":{"schemaVersion":{"const":1},"revision":{"type":"string"},"hole":{"type":"string"},"replacement":{"type":"string"}},
                "required":["schemaVersion","revision","hole","replacement"]}},"required":["source","patch"]}}
        ]}),
        Some("tools/call") => {
            let args = &msg["params"]["arguments"];
            let Some(src) = args["source"].as_str() else {
                return Some(error(-32602, "expected source"));
            };
            let response = match msg["params"]["name"].as_str() {
                Some("shiki_inspect") => describe(src),
                Some("shiki_patch") => {
                    patch(src, &args["patch"]).map(|s| json!({"source":s,"revision":revision(&s)}))
                }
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
    match args {
        ["mcp"] | ["mcp", "--stdio"] => serve(true)?,
        ["notebook", "--stdio"] => serve(false)?,
        ["notebook", file, flags @ ..] => {
            let mut approved = BTreeSet::new();
            let html = flags.first() == Some(&"--html");
            let flags = if html { &flags[1..] } else { flags };
            for pair in flags.chunks(2) {
                let ["--approve", name] = pair else {
                    return Err("expected --approve NAME".into());
                };
                approved.insert(name.to_string());
            }
            let output = cells(&mut Notebook::default(), &read(file)?, approved)?;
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
            println!("{}", describe(&read(file)?)?)
        }
        ["patch", file, change] => {
            let patch_doc = serde_json::from_str(&read(change)?).map_err(|e| e.to_string())?;
            print!("{}", patch(&read(file)?, &patch_doc)?);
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
