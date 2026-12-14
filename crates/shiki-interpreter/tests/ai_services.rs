#[path = "support/http.rs"]
mod http;

use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

fn run(src: &str, policy: &Policy) -> String {
    let program = parse(src).unwrap();
    let mut output = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut output, policy)
        .unwrap();
    String::from_utf8(output).unwrap()
}

fn listener() -> (TcpListener, SocketAddr) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    (socket, addr)
}

fn policy(addr: SocketAddr, permission: &str) -> Policy {
    serde_json::from_value(json!({
        "network":[addr], (permission):{"address":addr,"model":"fixture"}
    }))
    .unwrap()
}

const EMBED: &str = r#"
    async fn main() effects { Async, LLM, Network, Console } {
        let v: Result[Array[F64], String] = await Ai.embed("式")
        println(v)
    }
"#;
const RERANK: &str = r#"
    async fn main() effects { Async, LLM, Network, Console } {
        let ranked: Result[Array[(Int, F64)], String] = await Ai.rerank("book", ["tree", "paper"])
        println(ranked)
    }
"#;
const TOOL: &str = r#"
    struct Args { station: String, days: Int }
    fn forecast(args: Args) effects { Console } { println(args.station); println(args.days) }
    async fn main() effects { Async, LLM, Network, Console } {
        let request: Result[Args, String] = await Ai.tool("forecast", "weather")
        match request {
            Ok(args) => { println("approved"); forecast(args) },
            Err(reason) => println(reason)
        }
    }
"#;

fn tool_grant(addr: SocketAddr) -> Value {
    json!({
        "network":[addr],
        "ai_tools":{"address":addr, "model":"fixture", "tools":[{
            "name":"forecast",
            "arguments":[
                {"name":"station","type":"String","allowed":["Osaka"]},
                {"name":"days","type":"Int","allowed":[1,2]}
            ]
        }]}
    })
}

#[test]
fn new_services_require_independent_loopback_and_network_grants() {
    let (socket, addr) = listener();
    let all = r#"
        struct Args { station: String, days: Int }
        async fn main() effects { Async, LLM, Network, Console } {
            println(await Ai.embed("secret"))
            println(await Ai.embed_batch(["secret"]))
            println(await Ai.rerank("secret", ["paper"]))
            println(await Ai.stream("secret"))
            let v: Result[Args,String] = await Ai.tool("forecast","secret")
            println(v)
        }"#;
    let endpoint = json!({"address":addr,"model":"fixture"});
    let mut grants = tool_grant(addr);
    for key in ["ai_embed", "ai_rerank", "ai_stream"] {
        grants[key] = endpoint.clone();
    }
    grants["network"] = json!([]);
    let mut remote = grants.clone();
    remote["network"] = json!(["192.0.2.1:1234"]);
    for key in ["ai_embed", "ai_rerank", "ai_stream", "ai_tools"] {
        remote[key]["address"] = json!("192.0.2.1:1234");
    }
    for settings in [
        json!({}),
        json!({"network":[addr],"ai":endpoint}),
        grants.clone(),
        remote,
    ] {
        let policy = serde_json::from_value(settings).unwrap();
        assert_eq!(
            run(all, &policy),
            "Err(\"permission denied: Ai.embed\")\nErr(\"permission denied: Ai.embed_batch\")\nErr(\"permission denied: Ai.rerank\")\nErr(\"permission denied: Ai.stream\")\nErr(\"permission denied: Ai.tool\")\n"
        );
    }
    grants["network"] = json!([addr]);
    let settings = serde_json::from_value(grants).unwrap();
    assert_eq!(
        run(
            r#"async fn main() effects { Async,LLM,Network,Console } {
        println(await Ai.generate_int("test")) }"#,
            &settings
        ),
        "Err(\"permission denied: Ai.generate_int\")\n"
    );
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn one_finite_embedding_is_required() {
    let (socket, addr) = listener();
    let grant = policy(addr, "ai_embed");
    let replies = vec![
        r#"{"data":[{"index":0,"embedding":[0.125,-1.5,0]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[]}]}"#.into(),
        r#"{"data":[[0,[1]]]}"#.into(),
        r#"{"data":[{"index":1,"embedding":[1]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1e400]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":["secret"]}]}"#.into(),
        r#"{"data":[{"index":0,"index":0,"embedding":[1]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2]}]}"#.into(),
        json!({"data":[{"index":0,"embedding":vec![0;8193]}]}).to_string(),
    ];
    let count = replies.len();
    let server = http::serve(socket, replies, |path, body| {
        assert_eq!(path, "POST /v1/embeddings HTTP/1.1");
        assert_eq!(
            body,
            &json!({"model":"fixture","input":"式","encoding_format":"float"})
        );
    });
    assert_eq!(run(EMBED, &grant), "Ok([0.125, -1.5, 0])\n");
    for _ in 1..count {
        assert_eq!(run(EMBED, &grant), "Err(\"invalid AI embedding\")\n");
    }
    server.join().unwrap();
}

const EMBED_BATCH: &str = r#"
    async fn main() effects { Async, LLM, Network, Console } {
        let v: Result[Array[Array[F64]], String] = await Ai.embed_batch(["式", "雨", "rain"])
        println(v)
    }
"#;

#[test]
fn batch_embeddings_return_one_finite_row_per_input_in_input_order() {
    let (socket, addr) = listener();
    let grant = policy(addr, "ai_embed");
    let replies = vec![
        // Servers may answer out of order; rows follow the input order.
        r#"{"object":"list","data":[{"index":2,"embedding":[3,0.5]},{"index":0,"embedding":[1,-1]},{"index":1,"embedding":[0.25,2]}],"usage":{}}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":0,"embedding":[2]},{"index":2,"embedding":[3]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2,3]},{"index":2,"embedding":[3]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[1e400]},{"index":2,"embedding":[3]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[]},{"index":2,"embedding":[3]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2]},{"index":3,"embedding":[3]}]}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2]},{"index":2,"embedding":[3]}],"error":{}}"#.into(),
        r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2]},{"index":2,"embedding":[3]},{"index":3,"embedding":[4]}]}"#.into(),
    ];
    let count = replies.len();
    let server = http::serve(socket, replies, |path, body| {
        assert_eq!(path, "POST /v1/embeddings HTTP/1.1");
        assert_eq!(
            body,
            &json!({"model":"fixture","input":["式","雨","rain"],"encoding_format":"float"})
        );
    });
    assert_eq!(
        run(EMBED_BATCH, &grant),
        "Ok([[1, -1], [0.25, 2], [3, 0.5]])\n"
    );
    for _ in 1..count {
        assert_eq!(run(EMBED_BATCH, &grant), "Err(\"invalid AI embedding\")\n");
    }
    server.join().unwrap();
}

#[test]
fn batch_embedding_inputs_are_checked_before_connecting() {
    let (socket, addr) = listener();
    let embed = policy(addr, "ai_embed");
    let many = format!("[{}]", vec!["\"q\""; 257].join(", "));
    let big = format!("[\"{}\", \"{}\"]", "q".repeat(40000), "q".repeat(40000));
    for inputs in ["[]", r#"["a", ""]"#, many.as_str(), big.as_str()] {
        let source = EMBED_BATCH.replace(r#"["式", "雨", "rain"]"#, inputs);
        assert!(run(&source, &embed).starts_with("Err("), "{inputs:.40}");
    }
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn reranking_must_be_a_sorted_permutation_of_the_inputs() {
    let (socket, addr) = listener();
    let grant = policy(addr, "ai_rerank");
    let replies = [
        r#"{"results":[{"index":1,"relevance_score":0.9},{"index":0,"relevance_score":0.1}]}"#,
        r#"{"results":[{"index":0,"relevance_score":0.9}]}"#,
        r#"{"results":[{"index":0,"relevance_score":0.9},{"index":0,"relevance_score":0.1}]}"#,
        r#"{"results":[{"index":2,"relevance_score":1},{"index":1,"relevance_score":0}]}"#,
        r#"{"results":[{"index":0,"relevance_score":0},{"index":1,"relevance_score":1}]}"#,
        r#"{"results":[{"index":0,"relevance_score":1e400},{"index":1,"relevance_score":0}]}"#,
    ];
    let server = http::serve(socket, replies.map(String::from).into(), |path, body| {
        assert_eq!(path, "POST /v1/rerank HTTP/1.1");
        assert_eq!(
            body,
            &json!({"model":"fixture","query":"book","documents":["tree","paper"],"top_n":2,"return_documents":false})
        );
    });
    assert_eq!(run(RERANK, &grant), "Ok([(1, 0.9), (0, 0.1)])\n");
    for _ in 1..replies.len() {
        assert_eq!(run(RERANK, &grant), "Err(\"invalid AI ranking\")\n");
    }
    server.join().unwrap();
}

#[test]
fn inputs_and_tool_policy_are_checked_before_connecting() {
    let (socket, addr) = listener();
    let embed = policy(addr, "ai_embed");
    for input in ["".to_string(), "q".repeat(65537), "q".repeat(65530)] {
        assert!(run(&EMBED.replace("式", &input), &embed).starts_with("Err("));
    }
    let rerank = policy(addr, "ai_rerank");
    assert!(run(&RERANK.replace(r#"["tree", "paper"]"#, "[]"), &rerank).starts_with("Err("));
    let mut null = tool_grant(addr);
    null["ai_tools"]["tools"][0]["arguments"][1]["allowed"] = Value::Null;
    assert!(serde_json::from_value::<Policy>(null).is_err());
    let mut wrong_kind = tool_grant(addr);
    wrong_kind["ai_tools"]["tools"][0]["arguments"][1]["type"] = json!("String");
    let mut duplicate = tool_grant(addr);
    duplicate["ai_tools"]["tools"][0]["arguments"][1] =
        duplicate["ai_tools"]["tools"][0]["arguments"][0].clone();
    let mut extra = tool_grant(addr);
    extra["ai_tools"]["tools"][0]["arguments"][1]["name"] = json!("unrelated");
    let mut invalid = tool_grant(addr);
    invalid["ai_tools"]["tools"][0]["arguments"][1]["allowed"] = json!(["1"]);
    let mut name = tool_grant(addr);
    name["ai_tools"]["tools"][0]["name"] = json!("different");
    for grant in [wrong_kind, duplicate, extra, invalid, name] {
        assert_eq!(
            run(TOOL, &serde_json::from_value(grant).unwrap()),
            "permission denied: Ai.tool\n"
        );
    }
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

fn proposal(arguments: &str) -> Value {
    json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
        "tool_calls":[{"type":"function","id":"abc","function":{"name":"forecast","arguments":arguments}}]}}]})
}

#[test]
fn only_one_requested_tool_and_approved_typed_arguments_reach_the_guest() {
    let (socket, addr) = listener();
    let grant = serde_json::from_value(tool_grant(addr)).unwrap();
    let valid = proposal(r#"{"station":"Osaka","days":1}"#);
    let mut wrong_name = valid.clone();
    wrong_name["choices"][0]["message"]["tool_calls"][0]["function"]["name"] = json!("unapproved");
    let mut many = valid.clone();
    let calls = many["choices"][0]["message"]["tool_calls"]
        .as_array_mut()
        .unwrap();
    calls.push(calls[0].clone());
    let mut mixed = valid.clone();
    mixed["choices"][0]["message"]["content"] = json!("secret");
    let mut refused = valid.clone();
    refused["choices"][0]["message"]["refusal"] = json!("secret");
    let mut partial = valid.clone();
    partial["choices"][0]["finish_reason"] = json!("length");
    let replies = [
        valid,
        wrong_name,
        many,
        mixed,
        refused,
        partial,
        proposal(r#"{"station":"secret","days":1}"#),
        proposal(r#"{"station":"Osaka","days":3}"#),
        proposal(r#"{"station":"Osaka","days":1,"days":2}"#),
        proposal(r#"{"station":"Osaka","days":1,"extra":"secret"}"#),
        proposal(r#"{"station":"Osaka","days":"1"}"#),
        proposal(r#"{"station":"Osaka"}"#),
        proposal("not JSON"),
    ]
    .map(|value| value.to_string());
    let count = replies.len();
    let server = http::serve(socket, replies.into(), |path, body| {
        assert_eq!(path, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(
            body["messages"],
            json!([{"role":"user","content":"weather"}])
        );
        assert_eq!(body["tool_choice"]["function"]["name"], "forecast");
        assert_eq!(body["parallel_tool_calls"], false);
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
        let tool = &body["tools"][0]["function"];
        assert_eq!(tool["strict"], true);
        assert_eq!(tool["parameters"]["additionalProperties"], false);
        assert_eq!(tool["parameters"]["required"], json!(["days", "station"]));
        assert_eq!(tool["parameters"]["properties"]["days"]["type"], "integer");
        assert!(!body.to_string().contains("Osaka"));
    });
    assert_eq!(run(TOOL, &grant), "approved\nOsaka\n1\n");
    for _ in 1..count {
        let out = run(TOOL, &grant);
        assert!(
            !out.contains("approved") && !out.contains("secret"),
            "{out}"
        );
        assert!(
            out.starts_with("invalid AI") || out.starts_with("AI tool argument not allowed"),
            "{out}"
        );
    }
    server.join().unwrap();
}

// Read exactly one POST and leave the socket open for incremental responses.
fn post(listener: &TcpListener) -> (TcpStream, String, Value, bool) {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut method = String::new();
    reader.read_line(&mut method).unwrap();
    let mut length = None;
    let mut accepts_events = false;
    for header in reader.by_ref().lines() {
        let header = header.unwrap().to_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(n) = header.strip_prefix("content-length: ") {
            length = Some(n.parse().unwrap());
        }
        accepts_events |= header == "accept: text/event-stream";
    }
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    (stream, method.trim().to_owned(), body, accepts_events)
}

fn accept_stream(listener: &TcpListener) -> TcpStream {
    let (stream, method, body, accepts_events) = post(listener);
    assert_eq!(method, "POST /v1/chat/completions HTTP/1.1");
    assert!(accepts_events);
    assert_eq!(body["stream"], true);
    assert_eq!(body["model"], "fixture");
    assert_eq!(
        body["messages"],
        json!([{"role":"user","content":"question"}])
    );
    assert!(body.get("tools").is_none());
    stream
}

fn chunked(listener: &TcpListener) -> TcpStream {
    let mut stream = accept_stream(listener);
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
    stream
}

fn send_chunk(stream: &mut TcpStream, bytes: &[u8]) {
    write!(stream, "{:x}\r\n", bytes.len()).unwrap();
    stream.write_all(bytes).unwrap();
    stream.write_all(b"\r\n").unwrap();
}

fn event(delta: Value, reason: Value) -> String {
    let value = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    format!("data: {value}\r\n\r\n")
}

struct Output {
    bytes: Vec<u8>,
    first: Option<mpsc::Sender<()>>,
}
impl Write for Output {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(data);
        if self.bytes == "Ok(Some(\"式\"))\n".as_bytes()
            && let Some(tx) = self.first.take()
        {
            tx.send(()).unwrap();
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn guest_observes_each_token_before_the_server_sends_more() {
    let (socket, addr) = listener();
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let mut stream = chunked(&socket);
        send_chunk(&mut stream, b"\xef\xbb\xbf: heartbeat\r\n\r\n");
        let intro = event(json!({"role":"assistant"}), Value::Null);
        send_chunk(&mut stream, intro.as_bytes());
        let first = event(json!({"content":"式"}), Value::Null);
        let split = first.find('式').unwrap() + 1;
        send_chunk(&mut stream, &first.as_bytes()[..split]);
        send_chunk(&mut stream, &first.as_bytes()[split..first.len() - 1]);
        send_chunk(&mut stream, b"\n");
        // An implementation that waits for EOF or [DONE] deadlocks here.
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = event(json!({"content":"です"}), Value::Null)
            .replace(r#""choices":["#, "\"choices\":[\ndata: ");
        let stop = event(json!({}), json!("stop"));
        // The guest can close as soon as it sees [DONE]. Send the HTTP
        // terminator in the same write as the final event.
        let last = format!("{second}{stop}data: [DONE]\n\n");
        let tail = format!("{:x}\r\n{last}\r\n0\r\n\r\n", last.len());
        stream.write_all(tail.as_bytes()).unwrap();
    });
    let source = r#"
        async fn main() -> Result[Unit,String] effects { Async, LLM, Network, Console } {
            let stream: AiStream = (await Ai.stream("question"))?
            let same = stream
            println(await Ai.next(stream))
            println(await Ai.next(same))
            println(await Ai.next(stream))
            println(await Ai.next(same))
            Ok(())
        }"#;
    let mut output = Output {
        bytes: vec![],
        first: Some(tx),
    };
    let program = parse(source).unwrap();
    check(&program)
        .unwrap()
        .run_with(&mut output, &policy(addr, "ai_stream"))
        .unwrap();
    worker.join().unwrap();
    assert_eq!(
        String::from_utf8(output.bytes).unwrap(),
        "Ok(Some(\"式\"))\nOk(Some(\"です\"))\nOk(None)\nOk(None)\n"
    );
}

#[test]
fn invalid_sse_events_close_the_stream_and_never_echo_private_data() {
    let (socket, addr) = listener();
    let grant = policy(addr, "ai_stream");
    let bodies = vec![
        b"data: [DONE]\n\n".to_vec(),
        b"data: not-JSON-secret\n\n".to_vec(),
        b"data: \xff\n\n".to_vec(),
        b"data: {\"choices\":[]}\n\n".to_vec(),
        event(json!({"content":"secret"}), json!("length")).into_bytes(),
        event(json!({"tool_calls":[]}), Value::Null).into_bytes(),
        event(json!({"function_call":{}}), Value::Null).into_bytes(),
        event(json!({"refusal":"secret"}), Value::Null).into_bytes(),
        event(json!({}), json!("stop")).into_bytes(),
        event(json!({"content":"secret"}), Value::Null)
            .replace("\"index\":0", "\"index\":1")
            .into_bytes(),
        vec![b'x'; 65537],
    ];
    let count = bodies.len();
    let server = thread::spawn(move || {
        for body in bodies {
            let mut stream = accept_stream(&socket);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
        let mut stream = accept_stream(&socket);
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        )
        .unwrap();
    });
    let source = r#"
        async fn main() -> Result[Unit,String] effects { Async, Network, LLM, Console } {
            let s = (await Ai.stream("question"))?
            println(await Ai.next(s))
            println(await Ai.next(s))
            Ok(())
        }"#;
    for _ in 0..count {
        let out = run(source, &grant);
        assert!(out.starts_with("Err(") && !out.contains("secret"), "{out}");
        assert!(out.ends_with("Err(\"AI stream closed\")\n"), "{out}");
    }
    let open = r#"async fn main() effects { Async, LLM, Network, Console } { println(await Ai.stream("question")) }"#;
    assert_eq!(run(open, &grant), "Err(\"expected an AI event stream\")\n");
    server.join().unwrap();
}

#[test]
fn timeout_explicit_cancel_and_last_reference_release_the_socket() {
    let (socket, addr) = listener();
    let grant = policy(addr, "ai_stream");
    let server = thread::spawn(move || {
        for _ in 0..4 {
            let mut stream = chunked(&socket);
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        }
    });
    let source = r#"
        async fn reader(s: AiStream) -> Bool effects { Async,LLM,Network } {
            (await Ai.next(s)).is_err()
        }
        async fn stop(s: AiStream) -> Bool effects { Async,LLM,Network,Clock } {
            let _ = await Task.sleep(20)
            (await Ai.cancel(s)).is_ok()
        }
        async fn main() -> Result[Unit,String] effects { Async,LLM,Network,Clock,Console } {
            let first = (await Ai.stream("question"))?
            println(await Task.timeout(25,Ai.next(first)))
            println(await Ai.next(first))
            let second = (await Ai.stream("question"))?
            println(await Ai.cancel(second))
            println(await Ai.cancel(second))
            println(await Ai.next(second))
            let third = (await Ai.stream("question"))?
            println(await Task.join(reader(third),stop(third)))
            let _ = (await Ai.stream("question"))?
            Ok(())
        }"#;
    assert_eq!(
        run(source, &grant),
        "Err(\"timeout\")\nErr(\"AI stream closed\")\nOk(())\nOk(())\nErr(\"AI stream closed\")\n[true, true]\n"
    );
    server.join().unwrap();
}

#[test]
fn typed_services_are_opaque_and_require_both_effects() {
    for call in [
        r#"let _ = await Ai.embed("q")"#,
        r#"let _ = await Ai.embed_batch(["q"])"#,
        r#"let _ = await Ai.rerank("q",["a"])"#,
        r#"let _ = await Ai.stream("q")"#,
        r#"let _ = await Ai.next(s)"#,
        r#"let _ = await Ai.cancel(s)"#,
        r#"let a:Result[Args,String] = await Ai.tool("forecast","q")"#,
    ] {
        for effect in ["Network", "LLM"] {
            let source = format!(
                "struct Args {{ station: String }} async fn f(s: AiStream) effects {{Async,{effect}}} {{ {call} }}"
            );
            let program = parse(&source).unwrap();
            assert_eq!(check(&program).err().unwrap().code, "SHK-E001", "{source}");
        }
    }
    for source in [
        r#"fn f() -> Result[AiStream, String] { Json.decode("{}") }"#,
        r#"fn f(s: AiStream) -> Bool { s == s }"#,
        r#"async fn f() effects { Async,Network,LLM } { let _ = await Ai.next(42) }"#,
        r#"struct AiStream {} async fn f() effects { Async,Network,LLM } { let _ = await Ai.cancel(AiStream {}) }"#,
        r#"async fn f() -> Result[Int,String] effects {Async,LLM,Network} { await Ai.tool("t","q") }"#,
        r#"struct Args { stations: Array[Int] } async fn f() -> Result[Args,String] effects {Async,LLM,Network} { await Ai.tool("t","q") }"#,
        r#"struct Args { @json(rename = "s") station: String } async fn f() -> Result[Args,String] effects {Async,LLM,Network} { await Ai.tool("t","q") }"#,
        r#"struct Args { @json(default = "x") station: String } async fn f() -> Result[Args,String] effects {Async,LLM,Network} { await Ai.tool("t","q") }"#,
        r#"async fn f() effects {Async,LLM,Network} { let a = await Ai.tool("t","q") }"#,
    ] {
        let program = parse(source).unwrap();
        assert!(check(&program).is_err(), "{source}");
    }
}

#[test]
fn stream_slots_are_bounded_and_reusable() {
    let (socket, addr) = listener();
    let policy = policy(addr, "ai_stream");
    let server = thread::spawn(move || {
        // Keep all replies open. Reusing a released slot must not require EOF.
        let streams: Vec<_> = (0..33).map(|_| chunked(&socket)).collect();
        drop(streams);
    });
    let source = r#"
        async fn main() -> Result[Unit,String] effects { Async,Network,LLM,Console } {
            let mut live: Array[AiStream] = []
            for i in 0..<32 {
                live = live.push((await Ai.stream("question"))?)
            }
            println(await Ai.stream("question"))
            (await Ai.cancel(live[0]))?
            println((await Ai.stream("question")).is_ok())
            Ok(())
        }"#;
    assert_eq!(
        run(source, &policy),
        "Err(\"AI stream limit exceeded\")\ntrue\n"
    );
    server.join().unwrap();
}

#[test]
fn example_is_formatted_and_denied_without_policy() {
    let src = include_str!("../../../examples/ai-services.shiki");
    assert_eq!(shiki_syntax::format_source(src).unwrap(), src);
    assert_eq!(
        run(src, &Policy::default()),
        "permission denied: Ai.embed\nErr(\"permission denied: Ai.rerank\")\nErr(\"permission denied: Ai.stream\")\npermission denied: Ai.tool\n"
    );
    let _: Policy =
        serde_json::from_str(include_str!("../../../examples/ai-services-policy.json")).unwrap();
}

#[test]
fn shipped_example_uses_all_four_service_routes() {
    let (socket, addr) = listener();
    let grants = include_str!("../../../examples/ai-services-policy.json")
        .replace("127.0.0.1:8080", &addr.to_string());
    let policy = serde_json::from_str(&grants).unwrap();
    let server = thread::spawn(move || {
        let stream_body = format!(
            "{}{}data: [DONE]\n\n",
            event(json!({"content":"Rain falls."}), Value::Null),
            event(json!({}), json!("stop"))
        );
        for (path,model,mime,reply) in [
            ("/v1/embeddings","local-embedding","application/json",
                json!({"data":[{"index":0,"embedding":[1,2,3]}]}).to_string()),
            ("/v1/rerank","local-reranker","application/json",
                json!({"results":[{"index":1,"relevance_score":0.9},{"index":0,"relevance_score":0.1}]}).to_string()),
            ("/v1/chat/completions","local-chat","text/event-stream",stream_body),
            ("/v1/chat/completions","local-chat","application/json",
                proposal(r#"{"station":"Osaka","days":2}"#).to_string()),
        ] {
            let (mut stream,method,body,events) = post(&socket);
            assert_eq!(method,format!("POST {path} HTTP/1.1"));
            assert_eq!(body["model"],model);
            assert_eq!(events,mime == "text/event-stream");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n{reply}",reply.len()).unwrap();
        }
    });
    let source = include_str!("../../../examples/ai-services.shiki");
    let program = shiki_syntax::load(source, |_, _| Err(io::ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut output, &policy)
        .unwrap();
    assert_eq!(
        output,
        b"3\nOk([(1, 0.9), (0, 0.1)])\nRain falls.\nOk(())\nOsaka\n2\n"
    );
    server.join().unwrap();
}
