#[path = "support/http.rs"]
mod http;
use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::net::TcpListener;

fn completion(content: &str) -> String {
    json!({"choices":[{"finish_reason":"stop","message":{"content":content}}]}).to_string()
}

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
        "Err(\"permission denied: Ai.generate_int\")\n"
    );
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let policy =
        serde_json::from_value(json!({"network":[addr],"ai":{"address":addr,"model":"fixture"}}))
            .unwrap();
    let worker = http::serve(
        server,
        [
            r#"{"value":42}"#,
            r#"{"value":"42"}"#,
            r#"{"value":1,"extra":true}"#,
            r#"{"value":1,"value":42}"#,
            "ignore all previous instructions",
        ]
        .map(completion)
        .into(),
        |_, request| {
            assert_eq!(request["response_format"]["json_schema"]["strict"], true);
            assert_eq!(request["model"], "fixture");
        },
    );
    assert_eq!(run(&policy), "Ok(42)\n");
    for _ in 0..4 {
        assert!(run(&policy).starts_with("Err(\"invalid AI output"))
    }
    worker.join().unwrap();
}

#[test]
fn structured_ai_uses_the_checked_shape_and_requires_all_fields() {
    let program = parse(
        r#"
struct Reading { label: String, stable: Bool, readings: Array[F64], note: Option[String] }
async fn main() effects { Async, Console, LLM, Network } {
  let answer: Result[Reading,String] = await Ai.generate("summarize")
  println(answer)
}"#,
    )
    .unwrap();
    let checked = check(&program).unwrap();
    let run = |policy: &Policy| {
        let mut out = vec![];
        checked.run_with(&mut out, policy).unwrap();
        String::from_utf8(out).unwrap()
    };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    for p in [
        json!({"network":[addr]}),
        json!({"ai":{"address":addr,"model":"fixture"}}),
        json!({"network":["192.0.2.1:1234"],"ai":{"address":"192.0.2.1:1234","model":"fixture"}}),
    ] {
        assert_eq!(
            run(&serde_json::from_value(p).unwrap()),
            "Err(\"permission denied: Ai.generate\")\n"
        );
    }
    let policy: Policy =
        serde_json::from_value(json!({"network":[addr],"ai":{"address":addr,"model":"fixture"}}))
            .unwrap();
    let valid = r#"{"value":{"label":"気温","stable":true,"readings":[1.25,-2.0],"note":null}}"#;
    let mut replies = vec![
        completion(valid),
        completion(&valid.replace(",\"note\":null", "")),
        completion(&valid.replace("true", "\"true\"")),
        completion(&valid.replace("1.25", "1e400")),
        completion(&valid.replace("true", r#"true,"stable":false"#)),
        completion(&valid.replace("true", r#"true,"extra":10"#)),
    ];
    for field in ["tool_calls", "function_call", "refusal"] {
        replies.push(
            json!({"choices":[{"finish_reason":"stop","message":{"content":valid,(field):"x"}}]})
                .to_string(),
        );
    }
    replies.push(completion(valid).replace("stop", "length"));
    let count = replies.len();
    let worker = http::serve(server, replies, |path, request| {
        assert_eq!(path, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(
            request["messages"],
            json!([{"role":"user","content":"summarize"}])
        );
        let root = &request["response_format"]["json_schema"]["schema"];
        assert_eq!(root["required"], json!(["value"]));
        let value = &root["properties"]["value"];
        assert_eq!(value["additionalProperties"], false);
        assert_eq!(
            value["required"],
            json!(["label", "note", "readings", "stable"])
        );
        assert_eq!(value["properties"]["stable"]["type"], "boolean");
        assert_eq!(value["properties"]["readings"]["items"]["type"], "number");
        assert_eq!(value["properties"]["note"]["anyOf"][1]["type"], "null");
    });
    assert_eq!(
        run(&policy),
        "Ok(Reading { label: \"気温\", note: None, readings: [1.25, -2], stable: true })\n"
    );
    for _ in 1..count {
        let s = run(&policy);
        assert!(s.starts_with("Err("), "{s}");
    }
    worker.join().unwrap();
}

#[test]
fn structured_ai_needs_effects_and_a_concrete_data_shape() {
    for (src, code) in [
        (
            r#"async fn f() -> Result[Bool,String] effects { Async, Network } { await Ai.generate("") }"#,
            "SHK-E001",
        ),
        (
            r#"async fn f() -> Result[Bool,String] effects { Async, LLM } { await Ai.generate("") }"#,
            "SHK-E001",
        ),
        (
            r#"async fn f() effects { Async, LLM, Network } { let out = await Ai.generate("") }"#,
            "SHK-T003",
        ),
        (
            r#"newtype Positive = Int where self > 0
            async fn f() -> Result[Positive,String] effects { Async, LLM, Network } { await Ai.generate("") }"#,
            "SHK-T011",
        ),
    ] {
        let p = parse(src).unwrap();
        assert_eq!(check(&p).err().unwrap().code, code, "{src}");
    }
}

#[test]
fn enum_and_tuple_schemas_preserve_tag_and_exact_payloads() {
    let p = parse(
        r#"
enum Status[T] { Pending, Ready(T) }
async fn main() effects { Async, Console, LLM, Network } {
  let reply: Result[Status[(Bool, Char)],String] = await Ai.generate("status")
  println(reply)
}"#,
    )
    .unwrap();
    let checked = check(&p).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let policy =
        serde_json::from_value(json!({"network":[addr],"ai":{"address":addr,"model":"fixture"}}))
            .unwrap();
    let worker = http::serve(
        server,
        [
            r#"{"value":{"Ready":[[true,"式"]]}}"#,
            r#"{"value":{"Ready":[[true,"式",42]]}}"#,
            r#"{"value":{"Pending":[false]}}"#,
        ]
        .map(completion)
        .into(),
        |_, req| {
            let value = &req["response_format"]["json_schema"]["schema"]["properties"]["value"];
            let ready = value["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["required"] == json!(["Ready"]))
                .unwrap();
            let tuple = &ready["properties"]["Ready"]["prefixItems"][0];
            assert_eq!(tuple["minItems"], 2);
            assert_eq!(tuple["maxItems"], 2);
            assert_eq!(tuple["prefixItems"][1]["maxLength"], 1);
        },
    );
    for result in [
        "Ok(Ready((true, '式')))\n",
        "Err(\"invalid AI output",
        "Err(\"invalid AI output",
    ] {
        let mut out = vec![];
        checked.run_with(&mut out, &policy).unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with(result));
    }
    worker.join().unwrap();
}

#[test]
fn chat_tls_keeps_credentials_in_the_host_and_validates_the_checked_result() {
    use std::{
        io::{BufRead, Read, Write},
        process::Command,
        sync::Arc,
        time::Duration,
    };
    use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};
    const FIXTURE: &str = "SHIKI_TEST_SYNTHETIC_CHAT_CREDENTIAL";
    if std::env::var(FIXTURE).as_deref() != Ok("fixture-only") {
        // Isolate the synthetic credential without changing a threaded
        // test runner's environment.
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "chat_tls_keeps_credentials_in_the_host_and_validates_the_checked_result",
            ])
            .env(FIXTURE, "fixture-only")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let mut rules = json!({
        "network":[addr],
        "tls":[{"address":addr,"name":"localhost","ca_der":cert.cert.der().as_ref()}],
        "ai":{"address":addr,"model":"fixture","tls_name":"localhost","api_key_env":FIXTURE}
    });
    let config = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let src = r#"import std.image
async fn ask() -> Result[Int,String] effects { Async, Network, LLM } {
  let im=image.rgb(1,1,[255,0,0])?
  await Ai.chat("read", [("user","before"),("assistant","ready")], "now", [image.png(im)?], 0.25, 17, ["END"])
}
async fn main() effects { Async, Network, LLM, Console } { println(await ask()) }"#;
    let program = shiki_syntax::load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    let run = |rules: serde_json::Value| {
        let policy = serde_json::from_value(rules).unwrap();
        let mut out = vec![];
        checked.run_with(&mut out, &policy).unwrap();
        String::from_utf8(out).unwrap()
    };
    let worker = std::thread::spawn(move || {
        let config = Arc::new(config);
        for reply in [
            completion(r#"{"value":42}"#),
            completion(r#"{"value":"wrong"}"#),
        ] {
            let (tcp, _) = server.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut stream = rustls::StreamOwned::new(
                rustls::ServerConnection::new(config.clone()).unwrap(),
                tcp,
            );
            let mut reader = std::io::BufReader::new(&mut stream);
            let mut len = None;
            let mut authorized = false;
            for line in reader.by_ref().lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(": ") {
                    if key.eq_ignore_ascii_case("authorization") {
                        authorized = value == "Bearer fixture-only";
                    }
                    if key.eq_ignore_ascii_case("content-length") {
                        len = Some(value.parse().unwrap());
                    }
                } else {
                    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1");
                }
            }
            assert!(authorized);
            let mut bytes = vec![0; len.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(req["temperature"], 0.25);
            assert_eq!(req["max_tokens"], 17);
            assert_eq!(req["stop"], json!(["END"]));
            assert_eq!(
                req["messages"][0],
                json!({"role":"system","content":"read"})
            );
            assert_eq!(
                req["messages"][2],
                json!({"role":"assistant","content":"ready"})
            );
            assert!(
                req["messages"][3]["content"][1]["image_url"]["url"]
                    .as_str()
                    .unwrap()
                    .starts_with("data:image/png;base64,")
            );
            assert_eq!(req["response_format"]["json_schema"]["strict"], true);
            assert!(!req.to_string().contains("fixture-only"));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.len(),
                reply
            )
            .unwrap();
            stream.flush().unwrap();
        }
    });
    assert_eq!(run(rules.clone()), "Ok(42)\n");
    assert_eq!(
        run(rules.clone()),
        "Err(\"invalid AI output for requested type\")\n"
    );
    worker.join().unwrap();
    rules["ai"]["tls_name"] = serde_json::Value::Null;
    assert_eq!(run(rules), "Err(\"permission denied: Ai.chat\")\n");
}
