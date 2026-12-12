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
