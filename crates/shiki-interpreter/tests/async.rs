use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};
fn run(body: &str, policy: serde_json::Value) -> String {
    let program=parse(&format!("async fn main() effects {{ Async, Console, Clock, Process, Network, Database, Unsafe }} {{\n{body}\n}}")).unwrap();
    let checked = check(&program).unwrap();
    let mut out = vec![];
    let policy: Policy = serde_json::from_value(policy).unwrap();
    checked.run_with(&mut out, &policy).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn denied_by_default_and_exact_argv() {
    let body = r#"println(await Process.run("/bin/echo", ["ok"]))
println(await Process.run("/bin/echo", ["no"]))
println(await Http.get("127.0.0.1:80", "/"))
println(await Sql.query_int("SELECT 1", []))
println(await C.abs(-1))
println(await Wit.apply(1))"#;
    let denied = run(body, json!({}));
    assert_eq!(denied.matches("Err(permission denied").count(), 6);
    assert!(serde_json::from_str::<Policy>(r#"{"net":true}"#).is_err());
    #[cfg(unix)]
    assert!(
        run(body, json!({"processes":[["/bin/echo","ok"]]}))
            .starts_with("Ok(ok\n)\nErr(permission denied")
    );
}
#[test]
fn timeouts_do_not_leave_children_running() {
    let t = Instant::now();
    let output = run(
        r#"println(await Task.timeout(20, Task.sleep(5000)))
println(await Task.timeout(1000, Task.sleep(1)))"#,
        json!({}),
    );
    assert_eq!(output, "Err(timeout)\nOk(Ok(()))\n");
    #[cfg(target_os = "linux")]
    {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pid");
        let script = r#"echo $$ > "$1"; exec /bin/sleep 5"#;
        let args = json!(["-c", script, "sleep", path]);
        let output = run(
            &format!(r#"println(await Task.timeout(400, Process.run("/bin/sh", {args})))"#),
            json!({"processes":[["/bin/sh","-c",script,"sleep",path]]}),
        );
        assert_eq!(output, "Err(timeout)\n");
        let pid = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!std::path::Path::new(&format!("/proc/{}", pid.trim())).exists());
    }
    assert!(t.elapsed() < Duration::from_secs(4));
}
#[test]
fn trap_interrupts_sibling_and_timeouts_restore_vm() {
    let p = parse(
        r#"async fn fail() -> Int effects { Async } { assert false; 1 }
async fn busy() -> Int effects { Async } { while true {}; 0 }
async fn main() effects { Async, Console } {
    println(await Task.timeout(10,busy()))
    println(await Task.join(busy(),fail()))
}"#,
    )
    .unwrap();
    let mut out = vec![];
    let e = check(&p).unwrap().run(&mut out).unwrap_err();
    assert_eq!(e.code, "SHK-R003");
    assert_eq!(out, b"Err(timeout)\n");
}
#[test]
fn bound_sql_and_checked_ffi() {
    use wit_parser::{Resolve, Type, WorldItem};
    let mut resolve = Resolve::default();
    let pkg = resolve
        .push_str("apply.wit", include_str!("../../../examples/apply.wit"))
        .unwrap();
    let world = resolve.packages[pkg].worlds["scalar"];
    let WorldItem::Function(f) = resolve.worlds[world].exports.values().next().unwrap() else {
        panic!()
    };
    assert_eq!(
        (&*f.name, f.params.len(), f.params[0].ty, f.result),
        ("apply", 1, Type::S64, Some(Type::S64))
    );
    let policy = json!({"sqlite":true,"c_abs":true,"wit":concat!(env!("CARGO_MANIFEST_DIR"),"/../../examples/apply.wat")});
    let out = run(
        r#"println(await Wit.apply(21))
println(await C.abs(-42))
println(await Sql.query_int("SELECT ?1 * ?2",[6,7]))
println(await Sql.query_int("SELECT 'text'",[]))
println(await Sql.query_int("ATTACH ':memory:' AS db",[]))
println(await C.abs(Int.MIN))"#,
        policy,
    );
    assert!(out.starts_with("Ok(42)\nOk(42)\nOk(42)\n"), "{out}");
    assert_eq!(out.matches("Err(").count(), 3);
}

#[test]
fn network_calls_and_rpc_shape() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        for i in 0..5 {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            if i == 0 {
                let mut s = String::new();
                stream.read_to_string(&mut s).unwrap();
                assert_eq!(s, "ping");
                stream.write_all(b"pong").unwrap();
            } else if i == 1 {
                let mut ws = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                let msg = ws.read().unwrap();
                ws.send(msg).unwrap();
            } else {
                let mut reader = std::io::BufReader::new(&stream);
                let mut len = 0usize;
                for l in std::io::BufRead::lines(&mut reader) {
                    let l = l.unwrap().to_lowercase();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("content-length: ") {
                        len = v.parse().unwrap()
                    }
                }
                if i >= 3 {
                    let mut b = vec![0; len];
                    reader.read_exact(&mut b).unwrap();
                    let msg: serde_json::Value = serde_json::from_slice(&b).unwrap();
                    assert_eq!(
                        msg,
                        json!({"method":"add","params":[40,2],"id":1,"jsonrpc":"2.0"})
                    );
                }
                let reply = match i {
                    2 => "hello",
                    3 => r#"{"jsonrpc":"2.0","result":42,"id":1}"#,
                    _ => r#"{"jsonrpc":"2.0","result":"42","id":1}"#,
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        }
    });
    let out = run(
        &format!(
            r#"println(await Tcp.exchange("{addr}", "ping"))
println(await WebSocket.exchange("{addr}", "/", "echo"))
println(await Http.get("{addr}", "/"))
println(await Rpc.call_int("{addr}", "add", [40,2]))
println(await Rpc.call_int("{addr}", "add", [40,2]))"#
        ),
        json!({"network":[addr]}),
    );
    assert_eq!(
        out,
        "Ok(pong)\nOk(echo)\nOk(hello)\nOk(42)\nErr(expected RPC Int result)\n"
    );
    worker.join().unwrap();
}

#[test]
fn cancellation_preserves_left_index_failure() {
    let src = r#"async fn bad() -> Int effects { Async } { [1][9] }
async fn busy() -> Int effects { Async } { while true {}; 0 }
async fn main() effects { Async } { let _ = await Task.join(bad(), busy()) }"#;
    let program = parse(src).unwrap();
    let e = check(&program).unwrap().run(&mut vec![]).unwrap_err();
    assert_eq!(e.code, "SHK-R007");
    assert_eq!(&src[e.span.start..e.span.end], "9");
}

#[test]
fn an_outer_deadline_interrupts_nested_host_results_before_print() {
    let src = r#"async fn nested() effects { Async, Console, Clock } {
  println(await Task.timeout(2000, Task.sleep(1000)))
}
async fn main() effects { Async, Console, Clock } {
  println(await Task.timeout(30, nested()))
}"#;
    for code in [
        src.to_owned(),
        src.replace("Task.timeout(2000, Task.sleep(1000))", "Task.sleep(1000)"),
    ] {
        let program = parse(&code).unwrap();
        let mut output = vec![];
        check(&program).unwrap().run(&mut output).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "Err(timeout)\n");
    }
}

#[path = "support/http.rs"]
mod http;

fn program(src: &str, grants: serde_json::Value) -> String {
    let p = parse(src).unwrap();
    let checked = check(&p).unwrap();
    let mut out = vec![];
    checked
        .run_with(&mut out, &serde_json::from_value(grants).unwrap())
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn structured_rpc_checks_ids_shape_duplicates_and_nested_values() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let src = format!(
        r#"
struct Packet {{ samples: Array[Int], label: String }}
async fn main() effects {{ Async, Network, Console }} {{
    let p: Result[Packet, String] = await Rpc.call("{addr}", "samples", [4])
    println(p)
}}
"#
    );
    assert_eq!(
        program(&src, json!({})),
        "Err(permission denied: Rpc.call)\n"
    );
    let valid = r#"{"jsonrpc":"2.0","id":1,"result":{"samples":[4,7],"label":"V"}}"#;
    let replies = vec![
        valid.into(),
        valid.replace("2.0", "1.0"),
        valid.replace(":1,", ":2,"),
        valid.replace(":1,", r#":1,"error":null,"#),
        valid.replace(":1,", r#":2,"id":1,"#),
        valid.replace("[4,7]", r#"[4,"7"]"#),
        valid.replace(r#","label":"V""#, ""),
        valid.replace(r#""V""#, r#""V","unit":42"#),
        valid.replace(r#""V""#, r#""V","\u006cabel":"V""#),
    ];
    let count = replies.len();
    let worker = http::serve(listener, replies, |path, req| {
        assert_eq!(path, "POST / HTTP/1.1");
        assert_eq!(
            req,
            &json!({"jsonrpc":"2.0","id":1,"method":"samples","params":[4]})
        );
    });
    let grants = json!({"network":[addr]});
    assert_eq!(
        program(&src, grants.clone()),
        "Ok(Packet { label: V, samples: [4, 7] })\n"
    );
    for _ in 1..count {
        let s = program(&src, grants.clone());
        assert!(s.starts_with("Err("), "{s}");
    }
    worker.join().unwrap();
}

#[test]
fn structured_sql_checks_all_names_even_without_rows_and_rejects_the_whole_bad_batch() {
    let sql = |query: &str, granted: bool| {
        let src = format!(
            r#"
struct Row {{ id: Int, label: Char, voltage: F64, live: Bool, memo: Option[String] }}
async fn main() effects {{ Async, Database, Console }} {{
    let rows: Result[Array[Row], String] = await Sql.query("{query}", [42])
    println(rows)
}}
"#
        );
        program(&src, json!({"sqlite":granted}))
    };
    let base = "SELECT 1 AS live, '電' AS label, ?1 AS id, NULL AS memo, 0.25 AS voltage";
    assert_eq!(sql(base, false), "Err(permission denied: Sql.query)\n");
    assert_eq!(sql(&format!("{base} WHERE 0"), true), "Ok([])\n");
    assert_eq!(
        sql(&format!("{base} UNION ALL SELECT 0,'V',7,'ok',5.0"), true),
        "Ok([Row { id: 42, label: 電, live: true, memo: None, voltage: 0.25 }, Row { id: 7, label: V, live: false, memo: Some(ok), voltage: 5 }])\n"
    );
    for query in [
        format!("{base}, 2 AS id WHERE 0"),
        format!("{base}, 0 AS extra"),
        base.replace(", NULL AS memo", ""),
        base.replace("'電'", "'ab'"),
        base.replace("1 AS live", "2 AS live"),
        base.replace("0.25", "1e400"),
        base.replace("0.25", "7"),
        base.replace("NULL", "x'88'"),
        format!("{base} UNION ALL SELECT 0,'b',NULL,NULL,2.0"),
        format!("{base} UNION ALL SELECT 0,'b','4',NULL,2.0"),
        format!("{base}; SELECT ?1"),
        "ATTACH ':memory:' AS other".into(),
    ] {
        let out = sql(&query, true);
        assert!(out.starts_with("Err("), "{query} -> {out}");
    }
}

#[test]
fn host_output_types_are_checked_even_without_permissions() {
    for (src, code) in [
        (
            r#"async fn f() -> Result[Array[Int],String] effects { Async, Database } { await Sql.query("",[]) }"#,
            "SHK-T011",
        ),
        (
            r#"struct Row { x: Array[String] }
            async fn f() -> Result[Array[Row],String] effects { Async, Database } { await Sql.query("",[]) }"#,
            "SHK-T011",
        ),
        (
            r#"async fn f() -> Result[Option[Option[Bool]],String] effects { Async, Network } { await Rpc.call("","",[]) }"#,
            "SHK-T011",
        ),
        (
            r#"async fn f() -> Result[Bool,String] effects { Async } { await Rpc.call("","",[]) }"#,
            "SHK-E001",
        ),
    ] {
        let p = parse(src).unwrap();
        assert_eq!(check(&p).err().unwrap().code, code, "{src}");
    }
}

#[test]
fn join_in_argument_order_and_on_timeout_cancel_every_member() {
    let s = program(
        r#"
fn log(n: Int) -> Int effects { Console } { println(n); n }
async fn run(n: Int) -> Int effects { Async, Clock, Console } {
  let _ = await Task.sleep(n)
  println(n + 1)
  n
}
async fn main() effects { Async, Clock, Console } {
  println(await Task.join(run(log(40)),run(log(20)),run(log(0)),run(log(10))))
  println(await Task.timeout(50,Task.join(run(5000),run(5000),run(5000))))
  println(await Task.join(Task.sleep(-1),Task.sleep(0),Task.sleep(1)))
}"#,
        json!({}),
    );
    assert_eq!(
        s,
        "40\n20\n0\n10\n41\n21\n1\n11\n[40, 20, 0, 10]\nErr(timeout)\n[Err(negative duration), Ok(()), Ok(())]\n"
    );
}

#[test]
fn group_traps_cancel_earlier_and_later_tasks_and_keep_the_original_span() {
    let start = Instant::now();
    for tasks in [
        "bad(),wait(),wait()",
        "wait(),bad(),wait(),wait()",
        "wait(),wait(),bad()",
    ] {
        let src = format!(
            r#"
async fn bad() -> Int effects {{ Async }} {{ [0][9] }}
async fn wait() -> Int effects {{ Async, Clock, Console }} {{
   let _ = await Task.sleep(5000)
   println(999)
   0
}}
async fn main() effects {{ Async, Console, Clock }} {{
  println(await Task.timeout(4000, Task.join({tasks})))
}}"#
        );
        let p = parse(&src).unwrap();
        let mut out = vec![];
        let err = check(&p).unwrap().run(&mut out).unwrap_err();
        assert_eq!(err.code, "SHK-R007");
        assert_eq!(&src[err.span.start..err.span.end], "9");
        assert!(out.is_empty());
    }
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[test]
fn join_has_homogeneous_results_and_bounded_fanout() {
    for (calls, code) in [
        ("work()".into(), "SHK-T002"),
        (["work()"; 33].join(","), "SHK-T002"),
        ("work(),work(),other()".into(), "SHK-T001"),
    ] {
        let p = parse(&format!(
            r#"
async fn work() -> Int effects {{ Async }} {{ 1 }}
async fn other() -> Bool effects {{ Async }} {{ true }}
async fn f() effects {{ Async }} {{ let _ = await Task.join({calls}) }}
"#
        ))
        .unwrap();
        assert_eq!(check(&p).err().unwrap().code, code);
    }
    let six = ["leaf()"; 6].join(",");
    let p = parse(&format!(
        r#"
async fn leaf() -> Int effects {{ Async }} {{ 1 }}
async fn branch() -> Array[Int] effects {{ Async }} {{ await Task.join({six}) }}
async fn main() effects {{ Async }} {{ let _ = await Task.join({}) }}
"#,
        six.replace("leaf", "branch")
    ))
    .unwrap();
    assert_eq!(
        check(&p).unwrap().run(&mut vec![]).unwrap_err().code,
        "SHK-R005"
    );
}

#[test]
fn sql_caps_the_aggregate_across_individually_small_rows() {
    let src = format!(
        r#"
struct Row {{ text: String }}
async fn main() effects {{ Async, Database, Console }} {{
    let data: Result[Array[Row],String] = await Sql.query(
        "SELECT '{}' AS text FROM (SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4)", []
    )
    println(data)
}}"#,
        "x".repeat(17000)
    );
    assert_eq!(
        program(&src, json!({"sqlite":true})),
        "Err(SQL result exceeds 64 KiB)\n"
    );
}
