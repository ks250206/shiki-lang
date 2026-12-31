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
    assert_eq!(denied.matches("Err(\"permission denied").count(), 6);
    assert!(serde_json::from_str::<Policy>(r#"{"net":true}"#).is_err());
    #[cfg(unix)]
    assert!(
        run(body, json!({"processes":[["/bin/echo","ok"]]}))
            .starts_with("Ok(\"ok\\n\")\nErr(\"permission denied")
    );
}
/// ADR 0376: an embedder builds its policy without `Policy::load`, and the
/// rules for `starts` hold all the same.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn starts_are_checked_without_a_policy_file() {
    let valid = json!({"argv": ["/bin/sh", "-c", "exit 3"], "env": {"A": "b"}, "cwd": "/"});
    for (key, value, reason) in [
        ("argv", json!([]), "absolute path of a program"),
        ("argv", json!(["./tool"]), "absolute path of a program"),
        ("argv", json!(["tool"]), "absolute path of a program"),
        (
            "argv",
            json!([{"within": "/bin"}]),
            "absolute path of a program",
        ),
        ("argv", json!(["/bin/sh\0"]), "NUL"),
        ("argv", json!(["/bin/sh", "a\0b"]), "NUL"),
        ("cwd", json!("."), "cwd must be an absolute path"),
        ("cwd", json!("runs"), "cwd must be an absolute path"),
        ("cwd", json!("/\0"), "NUL"),
        ("env", json!({"A": "\0"}), "NUL"),
        ("env", json!({"A\0": ""}), "NUL"),
    ] {
        let mut grant = valid.clone();
        grant[key] = value;
        let policy = json!({"starts": [grant]});
        let text = policy.to_string();
        let error = serde_json::from_value::<Policy>(policy).err().expect(&text);
        assert!(error.to_string().contains(reason), "{text}: {error}");
        let error = serde_json::from_str::<Policy>(&text).err().expect(&text);
        assert!(error.to_string().contains(reason), "{text}: {error}");
    }
    let source = |program: &str, cwd: &str| {
        format!(
            r#"import std.process as process
async fn exit_code() -> Result[Int, String] effects {{ Async, FileSystem, Process }} {{
  let job = process.command("{program}").with_args(["-c", "exit 3"]).with_env("A", "b").with_cwd("{cwd}")
  let child = await process.start(job, process.discard())?
  await child.wait()
}}
async fn main() effects {{ Async, Console, FileSystem, Process }} {{ println(await exit_code()) }}"#
        )
    };
    let policy: Policy = serde_json::from_value(json!({"starts": [valid]})).unwrap();
    for (program, cwd, expected) in [
        ("/bin/sh", "/", "Ok(3)\n"),
        ("./tool", "/", "Err(\"permission denied: Process.start\")\n"),
        (
            "/bin/sh",
            ".",
            "Err(\"permission denied: Process.start\")\n",
        ),
    ] {
        let program_text = source(program, cwd);
        let loaded = shiki_syntax::load(&program_text, |_, _| {
            Err(std::io::ErrorKind::NotFound.into())
        })
        .unwrap();
        let checked = check(&loaded).unwrap();
        let mut out = vec![];
        checked.run_with(&mut out, &policy).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), expected, "{program} {cwd}");
    }
}
#[test]
fn timeouts_do_not_leave_children_running() {
    let t = Instant::now();
    let output = run(
        r#"println(await Task.timeout(20, Task.sleep(5000)))
println(await Task.timeout(1000, Task.sleep(1)))"#,
        json!({}),
    );
    assert_eq!(output, "Err(\"timeout\")\nOk(Ok(()))\n");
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
        assert_eq!(output, "Err(\"timeout\")\n");
        let pid = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!std::path::Path::new(&format!("/proc/{}", pid.trim())).exists());
    }
    assert!(t.elapsed() < Duration::from_secs(4));
}
#[test]
fn zip_returns_a_tuple_of_differently_typed_results() {
    let source = r#"async fn wait(n: Int) -> Int effects { Async, Clock } { let _ = await Task.sleep(n); n }
async fn text(s: String) -> String effects { Async } { s }
async fn fail() -> Bool effects { Async } { assert false; true }
async fn busy() -> Int effects { Async } { while true {}; 0 }
async fn main() effects { Async, Clock, Console } {
    let (n, s): (Int, String) = await Task.zip(wait(3), text("x"))
    println((n, s))
    println(await Task.timeout(5, Task.zip(busy(), text("y"))))
    println(await Task.timeout(500, Task.zip(wait(1), text("z"), wait(2))))
    println(await Task.zip(busy(), fail()))
}"#;
    let p = parse(source).unwrap();
    let mut out = vec![];
    let e = check(&p).unwrap().run(&mut out).unwrap_err();
    assert_eq!(e.code, "SHK-R003");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "(3, \"x\")\nErr(\"timeout\")\nOk((1, \"z\", 2))\n"
    );
    for (body, code) in [
        ("let _ = await Task.zip(text(\"a\"))", "SHK-T002"),
        (
            "let (a, b): (String, Int) = await Task.zip(text(\"a\"), text(\"b\"))",
            "SHK-T001",
        ),
    ] {
        let src = format!(
            "async fn text(s: String) -> String effects {{ Async }} {{ s }}\nasync fn main() effects {{ Async }} {{ {body} }}"
        );
        assert_eq!(
            check(&parse(&src).unwrap()).err().unwrap().code,
            code,
            "{body}"
        );
    }
}

#[test]
fn task_all_closures_name_one_task_per_item_and_keep_group_semantics() {
    // A closure worker is applied per group, just before it starts, in the
    // task that runs Task.all; its captures and arguments reach the task by
    // value (ADR 0170).
    let source = r#"fn log(n: Int) -> Int effects { Console } { println(("arg", n)); n }
async fn scaled(n: Int, k: Int) -> Int effects { Async, Console } { println(("task", n)); n * k }
async fn wait(n: Int) -> Int effects { Async, Clock, Console } { let _ = await Task.sleep(n); println(n); n }
async fn bad(n: Int) -> Int effects { Async } { [0][n] }
async fn main() effects { Async, Clock, Console } {
    let k = 3
    let mut m = 1
    m = m + 100
    println(await Task.all([1, 2, 3], 2, fn(i: Int) { scaled(log(i + 1), k + m) }))
    println(await Task.all([], 1, fn(i: Int) { scaled(i, k) }))
    println(await Task.timeout(30, Task.all([5000, 5000, 1], 2, fn(i) { wait(i) })))
    println(await Task.all([0, 9], 2, fn(i: Int) { bad(i * k) }))
}"#;
    let p = parse(source).unwrap();
    let mut out = vec![];
    let start = Instant::now();
    let e = check(&p).unwrap().run(&mut out).unwrap_err();
    assert_eq!(e.code, "SHK-R007");
    assert_eq!(&source[e.span.start..e.span.end], "n");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "(\"arg\", 2)\n(\"arg\", 3)\n(\"task\", 2)\n(\"task\", 3)\n(\"arg\", 4)\n(\"task\", 4)\n[208, 312, 416]\n[]\nErr(\"timeout\")\n"
    );
    assert!(start.elapsed() < Duration::from_secs(4));
    let limit = source.replace("[0, 9], 2", "[0, 9], 0");
    let e = check(&parse(&limit).unwrap())
        .unwrap()
        .run(&mut vec![])
        .unwrap_err();
    assert_eq!(
        (e.code, e.message.as_str()),
        ("SHK-R005", "Task.all limit must be 1..32")
    );
}

#[test]
fn task_all_rejects_worker_closures_that_are_not_one_async_call() {
    let shape = "SHK-E002: Task.all expects a named async fn or a closure literal whose body is one async call, as in fn(x) { work(x) }";
    for (worker, expected) in [
        ("fn(i: Int) { let j = i * k\n w(j) }", shape),
        ("fn(i: Int) { sq(i) }", shape),
        ("fn(i: Int) { i }", shape),
        ("fn(i: Int) { Task.join(w(i), w(i)) }", shape),
        ("sq", shape),
        (
            "fn(i: Int, j: Int) { w(i) }",
            "SHK-T002: Task.all expects a unary async worker",
        ),
        (
            "fn(i: Int) effects { Async } { w(i) }",
            "SHK-E002: a Task.all worker closure has no effects clause: the effects of the task it names count for the caller",
        ),
        (
            "fn(i: Int) { w(r(i)?) }",
            "SHK-T005: cannot return or propagate from a Task.all worker closure: its body is the task for one item; handle the error in the async fn it calls",
        ),
        (
            "fn(i: Int) { w(return Ok(())) }",
            "SHK-T005: cannot return or propagate from a Task.all worker closure: its body is the task for one item; handle the error in the async fn it calls",
        ),
        (
            "fn(i: Int) { w(await w(i)) }",
            "SHK-E002: a Task.all worker closure cannot await: Task.all starts the task its body names; await inside the async fn it calls",
        ),
        (
            "fn(i: Int) { w(g(i)) }",
            "SHK-T007: fn(Int) -> Int does not implement Send",
        ),
        (
            "fn(i: Int) { read(i) }",
            "SHK-E001: call requires the FileSystem effect; add effects { FileSystem } to the signature of fn main",
        ),
        (
            "fn(i: String) { w(1) }",
            "SHK-T001: expected Int, found String",
        ),
        (
            "fn(i: Int) -> String { w(i) }",
            "SHK-T001: expected String, found Int",
        ),
    ] {
        let source = format!(
            "async fn w(n: Int) -> Int effects {{ Async }} {{ n }}\n\
             async fn r(n: Int) -> Result[Int, String] effects {{ Async }} {{ Ok(n) }}\n\
             async fn read(n: Int) -> Int effects {{ Async, FileSystem }} {{ n }}\n\
             fn sq(n: Int) -> Int {{ n * n }}\n\
             async fn main() -> Result[Unit, String] effects {{ Async, Console }} {{\n\
             let k = 3\nlet g = fn(x: Int) {{ x * k }}\n\
             println(await Task.all([1], 1, {worker}))\nOk(())\n}}"
        );
        let error = check(&parse(&source).unwrap()).err().expect(worker);
        assert_eq!(
            format!("{}: {}", error.code, error.message),
            expected,
            "{worker}"
        );
    }
    // The closure is no value that holds a pending task.
    let stored = "async fn w(n: Int) -> Int effects { Async } { n }\n\
        async fn main() effects { Async } {\n\
        let f = fn(i: Int) { w(i) }\nlet _ = await Task.all([1], 1, f)\n}";
    assert_eq!(
        check(&parse(stored).unwrap()).err().unwrap().code,
        "SHK-E002"
    );
}

#[test]
fn task_all_worker_closures_destructure_pattern_parameters() {
    // A pattern parameter binds before the task's arguments are evaluated,
    // as in any other closure (ADR 0223).
    let source = r#"struct P { x: Int, y: Int }
fn log(n: Int) -> Int effects { Console } { println(("arg", n)); n }
async fn add(a: Int, b: Int) -> Int effects { Async, Console } { println(("task", a)); a + b }
async fn main() effects { Async, Console } {
    let k = 10
    println(await Task.all([(1, 2), (3, 4)], 1, fn((a, b)) { add(log(a * k), b) }))
    println(await Task.all([("s", (5, 6))], 1, fn((_, (mut a, b)): (String, (Int, Int))) { add(a, b) }))
    println(await Task.all([P { x: 7, y: 8 }], 1, fn(P { x, .. }) { add(x, k) }))
}"#;
    let mut out = vec![];
    check(&parse(source).unwrap())
        .unwrap()
        .run(&mut out)
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "(\"arg\", 10)\n(\"task\", 10)\n(\"arg\", 30)\n(\"task\", 30)\n[12, 34]\n(\"task\", 5)\n[11]\n(\"task\", 7)\n[17]\n"
    );
    for (worker, expected) in [
        (
            "fn(Some(x)) { w(x) }",
            "SHK-M001: let pattern must match every value; handle the other cases with let-else (`let pattern = value else { return }`) or match",
        ),
        (
            "fn((a, b)) { let c = a\n w(c) }",
            "SHK-E002: Task.all expects a named async fn or a closure literal whose body is one async call, as in fn(x) { work(x) }",
        ),
        ("fn((a, b, c)) { w(a) }", "SHK-T001"),
    ] {
        let items = if worker.contains("Some") {
            "[Some(1)]"
        } else {
            "[(1, 2)]"
        };
        let source = format!(
            "async fn w(n: Int) -> Int effects {{ Async }} {{ n }}\n\
             async fn main() effects {{ Async, Console }} {{\n\
             println(await Task.all({items}, 1, {worker}))\n}}"
        );
        let error = check(&parse(&source).unwrap()).err().expect(worker);
        let got = format!("{}: {}", error.code, error.message);
        assert!(got.starts_with(expected), "{worker}: {got}");
    }
}

/// The first diagnostic of `source`, as `code: message`.
fn rejected(source: &str) -> String {
    let error = match parse(source) {
        Ok(program) => check(&program).err().expect(source),
        Err(error) => error,
    };
    format!("{}: {}", error.code, error.message)
}

#[test]
fn async_closures_capture_transferable_values_and_run_as_tasks() {
    let p = parse(
        r#"async fn twice(f: async fn(Int) -> Int effects { Async }, n: Int) -> Int effects { Async } {
  await f(await f(n))
}
async fn main() effects { Async, Clock, Console } {
  let mut k = 2
  let add = async fn(x: Int) -> Int effects { Async, Clock } {
    let _ = await Task.sleep(1)
    x + k
  }
  k = 100
  println(await add(1))
  println(await Task.join(add(1), add(2)))
  let lock: Mutex[Int] = (await Mutex.new(0)).unwrap()
  let bump = async fn(n: Int) -> Int effects { Async } {
    (await Mutex.with(lock, fn(v: Int) { (v + n, v + n) })).unwrap()
  }
  println(await Task.all([1, 2, 3], 3, bump))
  println(await twice(async fn(x: Int) -> Int effects { Async } { x * 3 }, 2))
  println(await nested(4))
  async fn nested(n: Int) -> Int effects { Async } { if n == 0 { 0 } else { 1 + await nested(n - 1) } }
}"#,
    )
    .unwrap();
    let mut out = vec![];
    check(&p).unwrap().run(&mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "3");
    assert_eq!(lines[1], "[3, 4]");
    // The tasks of Task.all take the lock in some order; the last sees 6.
    assert!(lines[2].contains('6'), "{out}");
    assert_eq!(lines[3..], ["18", "4"]);
}

#[test]
fn async_closures_and_methods_reject_unsound_uses() {
    let method = "struct S {}\nimpl S { async fn f(self: Self) -> Int effects { Async } { 1 } fn g(self: Self) -> Int { 2 } }\n";
    for (source, expected) in [
        (
            "async fn main() effects { Async } { let g = async fn(x: Int) -> Int { x } }".to_owned(),
            "SHK-E001: an async closure requires the Async effect, as in async fn(x: Int) -> Int effects { Async } { ... }",
        ),
        (
            "async fn main() effects { Async } { let f = fn(x: Int) -> Int { x }\nlet g = async fn(x: Int) -> Int effects { Async } { f(x) }\nlet _ = await g(1) }".to_owned(),
            "SHK-T007: fn(Int) -> Int does not implement Send",
        ),
        (
            "async fn main() effects { Async } { let g = async fn(x: Int) -> Int effects { Async } { x }\nlet y = g(1) }".to_owned(),
            "SHK-E002: async callback requires await",
        ),
        (
            "async fn main() effects { Async } { let g = async fn(x: Int) -> Int effects { Async } { let h = fn() -> Int { await g(x) }\nx } }".to_owned(),
            "SHK-E002: await requires an async fn",
        ),
        (
            "async fn main() effects { Async } { let g = async fn(x: Int) -> Int effects { Async } { println(x)\nx }\nlet _ = await g(1) }".to_owned(),
            "SHK-E001: call requires the Console effect; declare it on the closure: async fn(...) effects { Async, Console } { ... }",
        ),
        (
            "async fn main() effects { Async } { let mut n = 1\nlet g = async fn(x: Int) -> Int effects { Async } { n = x\nx }\nlet _ = await g(1) }".to_owned(),
            "SHK-T004: a closure captures 'n' by value when it is created, so it cannot assign to it; return the new value from the closure and assign it outside (`n = f(n)`), use a for loop, or share the value through a Cell (`let n = Cell.new(...)`, effect State)",
        ),
        (
            format!("{method}async fn main() effects {{ Async }} {{ let s = S {{}}\nlet x = s.f() }}"),
            "SHK-E002: async method 'f' runs as a task: call it with await, as in await x.f(...), or pass the call to Task.join (ADR 0200)",
        ),
        (
            format!("{method}async fn main() effects {{ Async }} {{ let s = S {{}}\nlet x = await s.g() }}"),
            "SHK-E002: expected a direct async call",
        ),
        (
            "trait T { async fn f(self: Self) -> Int effects { Async } }\nstruct S {}\nimpl T for S { fn f(self: Self) -> Int effects { Async } { 1 } }\nfn main() {}".to_owned(),
            "SHK-T007: method 'f' must be an async fn, as the trait declares",
        ),
        (
            "trait T { fn f(self: Self) -> Int effects { Async } }\nstruct S {}\nimpl T for S { async fn f(self: Self) -> Int effects { Async } { 1 } }\nfn main() {}".to_owned(),
            "SHK-T007: method 'f' must not be async: the trait declares a synchronous fn",
        ),
        (
            "trait T { async fn make() -> Int effects { Async } }\nfn main() {}".to_owned(),
            "SHK-P001: an async fn in a trait takes self: Self; declare an associated async function in an inherent impl instead (ADR 0200)",
        ),
        (
            "fn main() { async fn local() -> Int { 1 } }".to_owned(),
            "SHK-E001: async fn requires the Async effect",
        ),
        (
            "fn main() { let k = 1\nasync fn local() -> Int effects { Async } { k } }".to_owned(),
            "SHK-N001: unknown name 'k'; a nested fn does not capture the local variables of main: pass k as a parameter, or use a closure",
        ),
    ] {
        assert_eq!(rejected(&source), expected, "{source}");
    }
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
    assert_eq!(out, b"Err(\"timeout\")\n");
}
#[test]
fn compiled_loops_in_tasks_stop_when_cancelled() {
    // The loops run as compiled code inside tasks and timeouts (ADR 0226):
    // they see the cancellation, and the cleanup reads the updated counter.
    let p = parse(
        r#"fn step(i: Int) -> Int { if i % 3 == 0 { i >> 1 } else { i + 1 } }
async fn spin(n: Int) -> Int effects { Async, Console } {
    let mut i = 0
    let mut s = 0
    defer { println(i > 1000) }
    while i < n { s += step(i) % 7
        i += 1 }
    s
}
async fn busy() -> Int effects { Async } {
    let mut s = 0
    for i in 0..<Int.MAX { s = (s + step(i)) % 1000 }
    s
}
async fn fail() -> Int effects { Async } { assert false; 1 }
async fn main() effects { Async, Console } {
    println(await Task.all([1000, 2000], 1, spin))
    println(await Task.timeout(20, spin(Int.MAX)))
    println(await Task.join(busy(), fail()))
}"#,
    )
    .unwrap();
    let t = Instant::now();
    let mut out = vec![];
    let e = check(&p).unwrap().run(&mut out).unwrap_err();
    assert_eq!(e.code, "SHK-R003");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "false\ntrue\n[3001, 5998]\ntrue\nErr(\"timeout\")\n"
    );
    assert!(t.elapsed() < Duration::from_secs(10));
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
        "Ok(\"pong\")\nOk(\"echo\")\nOk(\"hello\")\nOk(42)\nErr(\"expected RPC Int result\")\n"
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
        assert_eq!(String::from_utf8(output).unwrap(), "Err(\"timeout\")\n");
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
        "Err(\"permission denied: Rpc.call\")\n"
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
        "Ok(Packet { label: \"V\", samples: [4, 7] })\n"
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
    assert_eq!(sql(base, false), "Err(\"permission denied: Sql.query\")\n");
    assert_eq!(sql(&format!("{base} WHERE 0"), true), "Ok([])\n");
    assert_eq!(
        sql(&format!("{base} UNION ALL SELECT 0,'V',7,'ok',5.0"), true),
        "Ok([Row { id: 42, label: '電', live: true, memo: None, voltage: 0.25 }, Row { id: 7, label: 'V', live: false, memo: Some(\"ok\"), voltage: 5 }])\n"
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
        "40\n20\n0\n10\n41\n21\n1\n11\n[40, 20, 0, 10]\nErr(\"timeout\")\n[Err(\"negative duration\"), Ok(()), Ok(())]\n"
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
        "Err(\"SQL result exceeds 64 KiB\")\n"
    );
}

#[test]
fn file_queries_and_mutations_require_their_own_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("sample"), "ab").unwrap();
    std::fs::write(tmp.path().join("outside"), "secret").unwrap();
    let run = |body: &str, grant: serde_json::Value| {
        let policy = tmp.path().join("host.json");
        std::fs::write(&policy, grant.to_string()).unwrap();
        let policy = Policy::load(policy.to_str().unwrap()).unwrap();
        let program = parse(&format!(
            "async fn main() effects {{ Async, Console, FileSystem }} {{\n{body}\n}}"
        ))
        .unwrap();
        let mut out = vec![];
        check(&program)
            .unwrap()
            .run_with(&mut out, &policy)
            .unwrap();
        String::from_utf8(out).unwrap()
    };
    let actions = r#"println(await Fs.append_text("sample", "人"))
println(await Fs.rename("sample", "copy"))
println(await Fs.remove("copy"))"#;
    let denied = run(actions, json!({"read_root":"data","create_root":"data"}));
    assert_eq!(denied.matches("Err(\"permission denied:").count(), 3);
    assert_eq!(std::fs::read_to_string(root.join("sample")).unwrap(), "ab");
    let queries = r#"println(await Fs.exists("sample"))
println(await Fs.exists("missing"))
let stat: Result[FileMetadata, String] = await Fs.metadata("sample")
match stat { Ok(m) => println((m.kind,m.size,m.modified_ms > 0)), Err(e) => println(e) }"#;
    assert_eq!(
        run(queries, json!({"read_root":"data"})),
        "Ok(true)\nOk(false)\n(\"file\", 2, true)\n"
    );
    assert_eq!(
        run(queries, json!({"modify_root":"data"}))
            .matches("permission denied")
            .count(),
        3
    );
    let bad = run(
        r#"println(await Fs.remove("../outside"))
println(await Fs.rename("sample","../escaped"))
println(await Fs.append_text("../outside","x"))
println(await Fs.append_text("absent","x"))
println(await Fs.exists("../outside"))
println(await Fs.metadata("../outside"))
println(await Fs.remove("."))
println(await Fs.rename("sample","."))"#,
        json!({"modify_root":"data","read_root":"data"}),
    );
    assert_eq!(bad.matches("Err(").count(), 8, "{bad}");
    assert!(!tmp.path().join("escaped").exists());
    assert!(!root.join("absent").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("..", root.join("escape")).unwrap();
        let bad = run(
            r#"println(await Fs.append_text("escape/outside","x"))
println(await Fs.rename("sample","escape/escaped"))
println(await Fs.remove("escape/outside"))
println(await Fs.metadata("escape/outside"))"#,
            json!({"modify_root":"data","read_root":"data"}),
        );
        assert_eq!(bad.matches("Err(").count(), 4, "{bad}");
    }
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("outside")).unwrap(),
        "secret"
    );
    let grant = json!({"modify_root":"data","read_root":"data"});
    assert_eq!(
        run(
            r#"println(await Fs.append_text("sample","人"))
println(await Fs.rename("sample","copy"))
println(await Fs.read_text("copy"))
println(await Fs.remove("copy"))
println(await Fs.exists("copy"))"#,
            grant
        ),
        "Ok(())\nOk(())\nOk(\"ab人\")\nOk(())\nOk(false)\n"
    );
}

#[test]
#[cfg(unix)]
fn spawn_checks_all_options_and_keeps_nonzero_results() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let script = r#"read line; printf "%s" "$line/$LABEL"; pwd >&2; exit 7"#;
    let argv = json!(["/bin/sh", "-c", script]);
    let body = format!(
        r#"let result: Result[ProcessOutput,String] = await Process.spawn("/bin/sh", ["-c",{}], "input\n", [("LABEL","ok")], {})
match result {{
  Ok(output) => println((output.code, output.stdout, output.stderr.trim())),
  Err(e) => println(e),
}}"#,
        json!(script),
        json!(cwd)
    );
    let grant = json!({"argv":argv,"stdin":true,"cwd":cwd,"env":{"LABEL":"ok"}});
    let policy = json!({"spawns":[grant]});
    assert_eq!(
        run(&body, policy.clone()),
        format!("(7, \"input/ok\", \"{}\")\n", cwd.display())
    );
    assert_eq!(
        run(&body, json!({"processes":[argv]})),
        "permission denied: Process.spawn\n"
    );
    for denied in [
        json!({"argv":argv,"cwd":cwd,"env":{"LABEL":"ok"}}),
        json!({"argv":argv,"cwd":cwd,"stdin":true,"env":{"LABEL":"wrong"}}),
        json!({"argv":argv,"stdin":true,"env":{"LABEL":"ok"}}),
        json!({"argv":["/bin/sh","-c","exit 0"],"cwd":cwd,"stdin":true,"env":{"LABEL":"ok"}}),
    ] {
        assert_eq!(
            run(&body, json!({"spawns":[denied]})),
            "permission denied: Process.spawn\n"
        );
    }
    let old = format!(
        r#"println(await Process.run("/bin/sh", ["-c",{}]))"#,
        json!(script)
    );
    assert_eq!(
        run(&old, policy),
        "Err(\"permission denied: Process.run\")\n"
    );
    assert_eq!(
        run(&old, json!({"processes":[argv]})),
        "Err(\"nonzero exit status\")\n"
    );
}

#[test]
#[cfg(unix)]
fn process_limits_drain_both_streams_and_timeout() {
    let command = |script: &str, limit: usize| {
        run(
            &format!(
                r#"let result = await Process.spawn("/bin/sh",["-c",{}],"",[],"")
match result {{ Ok(x) => println((x.stdout.byte_len(),x.stderr.byte_len())), Err(e) => println(e) }}"#,
                json!(script)
            ),
            json!({"timeout_ms":5000,"receive_limit":limit,"spawns":[{"argv":["/bin/sh","-c",script]}]}),
        )
    };
    assert_eq!(command("printf 12345 >&2", 4), "output exceeds 4 bytes\n");
    assert_eq!(command("printf 12345", 4), "output exceeds 4 bytes\n");
    assert_eq!(
        command("printf '%080000d' 1 >&2; printf '%080000d' 1", 80000),
        "(80000, 80000)\n"
    );
    let policy = json!({"timeout_ms":25,"spawns":[{"argv":["/bin/sleep","3"]}]});
    let now = Instant::now();
    assert_eq!(
        run(
            r#"println(await Process.spawn("/bin/sleep",["3"],"",[],""))"#,
            policy
        ),
        "Err(\"timeout or cancellation\")\n"
    );
    assert!(now.elapsed() < Duration::from_secs(2));
}

#[test]
fn network_limits_bound_the_incoming_body_and_wait() {
    for invalid in [
        json!({"receive_limit":0}),
        json!({"receive_limit":524289}),
        json!({"timeout_ms":0}),
        json!({"timeout_ms":600001}),
        json!({"spawns":[{"argv":[],"unknown":true}]}),
    ] {
        assert!(serde_json::from_value::<Policy>(invalid).is_err());
    }
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream.write_all(b"12345").unwrap();
    });
    let body = format!(r#"println(await Tcp.exchange("{addr}",""))"#);
    assert_eq!(
        run(&body, json!({"network":[addr],"receive_limit":4})),
        "Err(\"output exceeds 4 bytes\")\n"
    );
    worker.join().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let body = format!(r#"println(await Http.get("{addr}","/"))"#);
    let now = Instant::now();
    assert_eq!(
        run(&body, json!({"network":[addr],"timeout_ms":25})),
        "Err(\"timeout or cancellation\")\n"
    );
    assert!(now.elapsed() < Duration::from_secs(2));
}

#[test]
#[cfg(unix)]
fn bridge_uses_the_new_grant_without_retrying_nonzero_commands() {
    let source = r#"import std.process
async fn main() effects { Async, Process, Console } {
    println(await process.checked("/bin/echo", ["ok"]))
    println(await process.checked("/bin/sh", ["-c", "exit 1"]))
}"#;
    let program =
        shiki_syntax::load(source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    for grant in [
        json!({"processes":[["/bin/echo","ok"],["/bin/sh","-c","exit 1"]]}),
        json!({"spawns":[{"argv":["/bin/echo","ok"]},{"argv":["/bin/sh","-c","exit 1"]}]}),
    ] {
        let policy: Policy = serde_json::from_value(grant).unwrap();
        let mut out = vec![];
        checked.run_with(&mut out, &policy).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Ok(\"ok\\n\")\nErr(\"nonzero exit status\")\n"
        );
    }
}

#[test]
fn rpc_call_json_uses_checked_input_and_output_schemas() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let src = format!(
        r#"
struct Request {{ station: String, values: Array[F64], enabled: Bool, note: Option[Int] }}
async fn main() effects {{ Async, Network, Console }} {{
    let row = Request {{ station:"北", values:[1.25,2.5], enabled:true, note:None }}
    let answer: Result[String,String] = await Rpc.call_json("{addr}", "submit", row)
    println(answer)
}}
"#
    );
    assert_eq!(
        program(&src, json!({})),
        "Err(\"permission denied: Rpc.call_json\")\n"
    );
    let grants = json!({"network":[addr]});
    assert!(program(&src.replace("1.25", "(-1.0).sqrt()"), grants.clone()).starts_with("Err("));
    let valid = r#"{"jsonrpc":"2.0","id":1,"result":"ok"}"#;
    let worker = http::serve(
        listener,
        vec![valid.into(), valid.replace("\"ok\"", "42"), valid.into()],
        |path, req| {
            assert_eq!(path, "POST / HTTP/1.1");
            let expected = if req["method"] == "scalar" {
                json!(["北"])
            } else {
                json!({"station":"北","values":[1.25,2.5],"enabled":true,"note":null})
            };
            assert_eq!(req["params"], expected);
        },
    );
    assert_eq!(program(&src, grants.clone()), "Ok(\"ok\")\n");
    assert!(program(&src, grants.clone()).starts_with("Err("));
    assert_eq!(
        program(
            &src.replace("\"submit\", row", "\"scalar\", row.station"),
            grants
        ),
        "Ok(\"ok\")\n"
    );
    worker.join().unwrap();
}

#[test]
fn c_imports_require_matching_types_and_unsafe_effects() {
    let src = r#"extern "C" fn twice(n: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } {
  println(await twice(21))
}"#;
    let formatted = shiki_syntax::format_source(src).unwrap();
    assert_eq!(
        program(&formatted, json!({"c_abs":true})),
        "Err(\"permission denied: C.twice\")\n"
    );
    assert!(parse(&src.replace("effects { Unsafe }", "effects { Console }")).is_err());
    for bad in [
        src.replace("n: Int", "n: String"),
        src.replace("-> Int", "-> Array[Int]"),
        src.replace("twice(21)", "twice(false)"),
        src.replace("Async, Unsafe, Console", "Async, Console"),
    ] {
        let p = parse(&bad).unwrap();
        assert!(check(&p).is_err(), "{bad}");
    }
}

#[cfg(unix)]
#[test]
fn allowlisted_c_symbols_receive_borrowed_arrays_and_exact_scalar_abis() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("fixture.c"),
        r#"
#include <stdint.h>
#include <stddef.h>
int64_t twice(int64_t x) { return 2*x; }
double total(const double *xs, size_t n, double bias) {
    for(size_t i=0; i<n; ++i) bias += xs[i];
    return bias;
}
float scale(float k, const float *xs, size_t n) { return n ? k*xs[n-1] : 0; }
uint8_t flip(uint8_t b) { return !b; }
uint8_t bad_bool(void) { return 2; }
int64_t selected(const int64_t *xs,size_t n,const uint8_t *flags,size_t m) {
    int64_t sum=0;
    for(size_t i=0; i<n && i<m; i++) if(flags[i]) sum+=xs[i];
    return sum;
}"#,
    )
    .unwrap();
    let lib = format!("fixture.{}", std::env::consts::DLL_EXTENSION);
    assert!(
        std::process::Command::new("cc")
            .current_dir(dir)
            .args(["-shared", "-fPIC", "fixture.c", "-o", &lib])
            .status()
            .unwrap()
            .success()
    );
    let grant =
        |params: &[&str], result: &str| json!({"library":lib,"params":params,"result":result});
    let grants = json!({"c_functions":{
        "twice":grant(&["Int"],"Int"),
        "total":grant(&["Array[F64]","F64"],"F64"),
        "scale":grant(&["F32","Array[F32]"],"F32"),
        "flip":grant(&["Bool"],"Bool"),
        "bad_bool":grant(&[],"Bool"),
        "selected":grant(&["Array[Int]","Array[Bool]"],"Int")
    }});
    let path = dir.join("host.json");
    fs::write(&path, grants.to_string()).unwrap();
    let policy = Policy::load(path.to_str().unwrap()).unwrap();
    let source = r#"
extern "C" fn twice(n: Int) -> Int effects { Unsafe }
extern "C" fn total(xs: Array[F64], bias: F64) -> F64 effects { Unsafe }
extern "C" fn scale(k: F32, xs: Array[F32]) -> F32 effects { Unsafe }
extern "C" fn flip(b: Bool) -> Bool effects { Unsafe }
extern "C" fn selected(xs: Array[Int], flags: Array[Bool]) -> Int effects { Unsafe }
extern "C" fn bad_bool() -> Bool effects { Unsafe }
extern "C" fn unknown() -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe, Console } {
    assert (await twice(21)) == Ok(42)
    assert (await total([1.5, 2.0], 0.25)) == Ok(3.75)
    assert (await total([], 1.5)) == Ok(1.5)
    assert (await scale(2.0f32, [1.5f32, 2.5f32])) == Ok(5.0f32)
    assert (await selected([10,20,32], [true,false,true])) == Ok(42)
    assert (await flip(false)) == Ok(true)
    assert (await bad_bool()).is_err()
    println(await unknown())
}"#;
    let run = |src: &str| {
        let p = shiki_syntax::load(src, |_, _| unreachable!()).unwrap();
        let mut out = Vec::new();
        check(&p).unwrap().run_with(&mut out, &policy).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(run(source), "Err(\"permission denied: C.unknown\")\n");
    for decl in ["twice(n: F64) -> Int", "twice(n: Int) -> F64"] {
        let input = if decl.contains("n: F64") { "1.0" } else { "1" };
        let src = format!(
            r#"extern "C" fn {decl} effects {{ Unsafe }}
async fn main() effects {{ Async, Unsafe, Console }} {{ println(await twice({input})) }}"#
        );
        assert_eq!(
            run(&src),
            "Err(\"C signature does not match the host grant\")\n"
        );
    }
}

#[path = "async/wit.rs"]
mod wit;
#[path = "async/wit_fixed.rs"]
mod wit_fixed;
#[path = "async/wit_flags.rs"]
mod wit_flags;

/// Issue #1125: an argument may read the variable that is also the receiver of
/// an awaited, joined or timed async method.
#[test]
fn async_method_arguments_reuse_the_receiver() {
    let program = parse(include_str!(
        "../../shiki-cli/tests/fixtures/v0143/receiver.shiki"
    ))
    .unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        include_str!("../../shiki-cli/tests/fixtures/v0143/receiver.txt")
    );
}
