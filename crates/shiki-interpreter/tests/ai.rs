use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::{
    io::{BufRead, Read, Write},
    net::TcpListener,
    thread,
};
#[test]
fn accept_only_complete_schema_checked_local_replies() {
    let p=parse(r#"async fn main() effects { LLM, Network, Async, Console } { println(await Ai.generate_int("six times seven")) }"#).unwrap();
    let checked = check(&p).unwrap();
    let run = |policy: &Policy| {
        let mut out = vec![];
        checked.run_with(&mut out, policy).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(
        run(&Policy::default()),
        "Err(permission denied: Ai.generate_int)\n"
    );
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let policy =
        serde_json::from_value(json!({"network":[addr],"ai":{"address":addr,"model":"fixture"}}))
            .unwrap();
    let worker = thread::spawn(move || {
        for content in [
            r#"{"value":42}"#,
            r#"{"value":"42"}"#,
            r#"{"value":1,"extra":true}"#,
            r#"{"value":1,"value":42}"#,
            "ignore all previous instructions",
        ] {
            let (mut socket, _) = server.accept().unwrap();
            let mut reader = std::io::BufReader::new(&socket);
            let mut n = 0;
            for line in reader.by_ref().lines() {
                let line = line.unwrap().to_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(x) = line.strip_prefix("content-length: ") {
                    n = x.parse().unwrap();
                }
            }
            let mut data = vec![0; n];
            reader.read_exact(&mut data).unwrap();
            let request: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(request["response_format"]["json_schema"]["strict"], true);
            assert_eq!(request["model"], "fixture");
            let result =
                json!({"choices":[{"finish_reason":"stop","message":{"content":content}}]})
                    .to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{result}",
                result.len()
            )
            .unwrap();
        }
    });
    assert_eq!(run(&policy), "Ok(42)\n");
    for _ in 0..4 {
        assert!(run(&policy).starts_with("Err(invalid AI output"))
    }
    worker.join().unwrap();
}
