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
        "Err(permission denied: Ai.generate_int)\n"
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
        assert!(run(&policy).starts_with("Err(invalid AI output"))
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
            "Err(permission denied: Ai.generate)\n"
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
        "Ok(Reading { label: 気温, note: None, readings: [1.25, -2], stable: true })\n"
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
        "Ok(Ready((true, 式)))\n",
        "Err(invalid AI output",
        "Err(invalid AI output",
    ] {
        let mut out = vec![];
        checked.run_with(&mut out, &policy).unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with(result));
    }
    worker.join().unwrap();
}
