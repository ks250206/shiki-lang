//! Tiny std-only fault injector compiled into a temporary directory by the
//! integration test. The fixture uses single-file, URL-safe test snapshots.
use std::{
    fs::OpenOptions,
    io::{self, BufRead, Read, Write},
    process, thread,
    time::Duration,
};

fn number(body: &str, key: &str) -> i64 {
    body.split_once(&format!("\"{key}\":"))
        .unwrap()
        .1
        .split([',', '}'])
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn main() {
    assert_eq!(
        std::env::args().skip(1).collect::<Vec<_>>(),
        ["analysis", "--worker"]
    );
    assert_eq!(std::env::var("SHIKI_STAGE2_OFFLINE").unwrap(), "1");
    assert_eq!(std::env::var("SHIKI_NO_CACHE").unwrap(), "1");
    if std::path::Path::new("ignore-stdin").exists() {
        thread::sleep(Duration::from_secs(60));
    }
    let mut input = io::stdin().lock();
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap() == 0 {
            break;
        }
        let n = line
            .strip_prefix("Content-Length: ")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        input.read_line(&mut line).unwrap();
        let mut bytes = vec![0; n];
        input.read_exact(&mut bytes).unwrap();
        let body = String::from_utf8(bytes).unwrap();
        let id = number(&body, "requestId");
        let version = number(&body, "documentVersion");
        let generation = number(&body, "graphGeneration");
        let path = body
            .split_once("\"path\":\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        writeln!(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open("requests")
                .unwrap(),
            "{} {id} {version} {generation}",
            process::id()
        )
        .unwrap();
        if body.contains("crash")
            || (body.contains("fail-once")
                && OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open("failed")
                    .is_ok())
        {
            process::exit(7);
        }
        if body.contains("hang") {
            thread::sleep(Duration::from_secs(60));
        }
        if body.contains("late") {
            thread::sleep(Duration::from_millis(200));
        }
        let id = id + i64::from(body.contains("wrong-id"));
        let version = version + i64::from(body.contains("wrong-version"));
        let generation = generation + i64::from(body.contains("wrong-graph"));
        let diagnostics = if body.contains("lookup-missing") {
            r#"[{"code":"SHK-N001","severity":"error","message":"unknown name","span":{"file":0,"start":0,"end":5},"related":[],"suggestedFixes":[]}]"#
        } else if body.contains("spanless") {
            r#"[{"code":"SHK-X001","severity":"error","message":"spanless","span":null,"related":[],"suggestedFixes":[]},{"code":"SHK-X002","severity":"error","message":"unmapped","span":{"file":7,"start":0,"end":1},"related":[],"suggestedFixes":[]}]"#
        } else {
            "[]"
        };
        let reply = format!(
            r#"{{"requestId":{id},"result":{{"schemaVersion":1,"documentVersion":{version},"graphGeneration":{generation},"files":[{{"file":0,"key":"@","path":"{path}"}}],"diagnostics":{diagnostics},"symbols":[],"types":[],"references":[]}}}}"#
        );
        print!("Content-Length: {}\r\n\r\n{reply}", reply.len());
        io::stdout().flush().unwrap();
    }
}
