use shiki_interpreter::check;
use shiki_syntax::{Fallible, format_source, load, parse};

fn run(src: &str) -> Fallible<String> {
    let program = parse(src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn reject(src: &str, expected: &str) {
    let err = parse(src)
        .and_then(|p| check(&p).map(|_| ()))
        .expect_err(src);
    assert_eq!(err.code, expected, "{src}: {err:?}");
}

#[test]
fn example_and_fallible_forwarding() {
    let src = include_str!("../../../examples/host-effects.shiki");
    assert_eq!(format_source(src).unwrap(), src);
    assert_eq!(run(src).unwrap(), "Ok((21, 123))\n");
    assert_eq!(
        run(&src.replace("== \"count\"", "== \"absent\"")).unwrap(),
        "Err(\"missing count\")\n"
    );
}

#[test]
fn operation_values_and_rows_cross_module_boundaries() {
    let lib = r#"
        pub fn twice(f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(f(2)) }
        pub fn calc() -> Int effects { Step } { twice(Step) }
        pub effect Step(n: Int) -> Int
        effect Secret()
    "#;
    let src = r#"
        import api
        effect Step(n: Int) -> Int
        fn call(f: fn() -> Int effects { api.Step | e }) -> Int effects { | e } {
            api.Step.handle(f, fn(n: Int) { n + 1 })
        }
        fn other() -> Int effects { Step } { Step(call(api.calc)) }
        fn main() effects { Console } {
            println(Step.handle(other, fn(n: Int) { n * 3 }))
        }
    "#;
    let p = load(src, |_, _| Ok(lib.into())).unwrap();
    let checked = check(&p).unwrap();
    let mut out = vec![];
    checked.run(&mut out).unwrap();
    assert_eq!(out, b"12\n");
    assert_eq!(
        checked
            .type_at(p.functions[0].name.span)
            .unwrap()
            .to_string(),
        "fn(fn() -> Int effects { api.Step | e }) -> Int effects { | e }"
    );
    for (label, expected) in [("api.Secret", "SHK-N004"), ("api.calc", "SHK-N001")] {
        let src = format!("import api\nfn f() effects {{ {label} }} {{}}");
        assert_eq!(
            load(&src, |_, _| Ok(lib.into())).unwrap_err().code,
            expected
        );
    }
}

#[test]
fn handlers_mask_only_their_own_operation_and_restore_after_return() {
    let src = r#"
        effect Get() -> Int
        effect Put(n: Int)
        fn effect() -> Int { 41 }
        fn query() -> Int effects { Get, Put } {
            defer { Put(Get()) }
            return Get()
        }
        fn inner() -> Int effects { Get, Put } {
            let effect = effect()
            let n = Get.handle(query, fn() effects { Get } { Get() + effect })
            Put(Get())
            n
        }
        fn trace() -> Int effects { Console, Get } {
            Put.handle(inner, fn(n: Int) effects { Console } { println(n) })
        }
        fn main() effects { Console } {
            println(Get.handle(trace, fn() { 1 }))
        }
    "#;
    assert_eq!(run(src).unwrap(), "42\n1\n42\n");
}

#[test]
fn operation_errors_cannot_escape_into_a_pure_scope() {
    let defs = "effect Get() -> Int\nfn read() -> Int effects { Get } { Get() }\n";
    for bad in [
        "fn bad() { Get(); }",
        "fn bad() { let get = Get; get(); }",
        "fn bad() { Get.handle(read, Get); }",
        "fn bad() { Get.handle(read, fn() effects { Console } { print(1); 2 }); }",
        "fn bad() { Get.handle(fn() effects { Get, Console } { print(Get()) }, fn() { 1 }); }",
        "fn bad() { let f = Get.handle(fn() { Get }, fn() { 0 }); f(); }",
        "fn bad() effects { Get } requires Get() > 0\n {}",
        "fn main() effects { Get } { Get(); }",
        "@test fn test() effects { Get } { Get(); }",
        "effect Get2() effects { Get }",
        "effect Console()",
        "effect bad()",
    ] {
        reject(&format!("{defs}{bad}"), "SHK-E001");
    }
    for (bad, code) in [
        ("fn bad() { Get.handle(read, fn() { false }); }", "SHK-T001"),
        (
            "fn bad() { Get.handle(read, fn(i: Int) { i }); }",
            "SHK-T001",
        ),
        ("fn bad() { Get.handle(read); }", "SHK-T002"),
        ("fn bad() effects { Get } { Get(1); }", "SHK-T002"),
        ("effect Get()", "SHK-N002"),
        ("fn Get() {}", "SHK-N002"),
    ] {
        reject(&format!("{defs}{bad}"), code);
    }
}

const HOST: &str = r#"
    fn now() -> Result[Int, String] { Ok(7) }
    fn nano() -> Result[Int, String] { Ok(8) }
    fn sleep(ms: Int) -> Result[Unit, String] { Err(ms.to_string()) }
    fn get(address: String, path: String) -> Result[String, String] { Ok(address + path) }
    fn uuid() -> Result[String, String] { Ok("fixture") }
    fn bytes(n: Int) -> Result[Array[Int], String] { Ok([n]) }
"#;

#[test]
fn substitutes_are_inherited_by_workers_and_restored() {
    let src = r#"
        async fn read() -> Array[Result[Int, String]] effects { Async, Clock } {
            await Task.join(Clock.now_millis(), Clock.monotonic_nanos())
        }
        async fn main() effects { Async, Console } {
            let n = 9
            println(await Clock.handle(read(), fn() { Ok(n) }, nano, sleep))
            println(await Clock.handle(Task.sleep(120000), now, nano, sleep))
            println(await Random.handle(Uuid.v4(), uuid, bytes))
            println(await Task.join(Clock.handle(Clock.now_millis(), now, nano, sleep), Clock.handle(Clock.now_millis(), nano, now, sleep)))
            println(await Clock.handle(Clock.handle(Clock.now_millis(), nano, now, sleep), now, nano, sleep))
        }"#;
    assert_eq!(
        run(&format!("{HOST}{src}")).unwrap(),
        "[Ok(9), Ok(8)]\nErr(\"120000\")\nOk(\"fixture\")\n[Ok(7), Ok(8)]\nOk(8)\n"
    );
}

#[test]
fn real_network_calls_remain_denied_inside_and_after_substitution() {
    let src = r#"
        async fn fetch() -> Result[String,String] effects { Async, Network, Console } {
            println(await Http.get("server", "/doc"))
            await Tcp.exchange("127.0.0.1:80", "test")
        }
        async fn main() effects { Async, Console, Network } {
            println(await Http.handle(fetch(), get))
            println(await Http.get("127.0.0.1:80", "/real"))
        }"#;
    assert_eq!(
        run(&format!("{HOST}{src}")).unwrap(),
        "Ok(\"server/doc\")\nErr(\"permission denied: Tcp.exchange\")\nErr(\"permission denied: Http.get\")\n"
    );
    reject(
        &format!(
            "{HOST}{}",
            src.replace("Async, Console, Network", "Async, Console")
        ),
        "SHK-E001",
    );
    let pure = r#"async fn main() effects { Async, Console } {
        println(await Http.handle(Http.get("fixture", "/doc"), get))
    }"#;
    assert_eq!(
        run(&format!("{HOST}{pure}")).unwrap(),
        "Ok(\"fixture/doc\")\n"
    );
}

#[test]
fn preparation_is_outside_the_scope_and_callbacks_must_be_transferable() {
    for bad in [
        "async fn main() effects { Async } { await Clock.handle(Task.sleep((await Clock.now_millis()).unwrap()), now, nano, sleep); }",
        "async fn main() effects { Async } { await Http.handle(Tcp.exchange(\"host\", \"\"), get); }",
        "async fn main() effects { Async } { await Random.handle(Clock.now_millis(), uuid, bytes); }",
    ] {
        reject(&format!("{HOST}{bad}"), "SHK-E001");
    }
    for (bad, code) in [
        ("await Clock.handle(Task.sleep(1), now, nano)", "SHK-T002"),
        (
            "await Clock.handle(Task.sleep(1), uuid, nano, sleep)",
            "SHK-T001",
        ),
        (
            "let alias = now; await Clock.handle(Task.sleep(1), alias, nano, sleep)",
            "SHK-T007",
        ),
        (
            "let alias = now; await Clock.handle(Task.sleep(1), fn() { alias() }, nano, sleep)",
            "SHK-T007",
        ),
    ] {
        reject(
            &format!("{HOST}async fn main() effects {{ Async }} {{ {bad}; }}"),
            code,
        );
    }
}

#[test]
fn file_read_substitution_does_not_grant_other_access() {
    let src = r#"
        async fn read() effects { Async, Console, FileSystem } {
            println(await Fs.read_text("foo"))
            println(await Fs.read_bytes("foo"))
        }
        fn trace(path: String) -> Result[String, String] { Ok("read " + path) }
        async fn main() effects { Async, Console, FileSystem } {
            await Fs.handle_read(read(), trace)
            println(await Fs.handle_read_bytes(Fs.read_bytes("foo"), fn(p: String) { Ok([1, 2]) }))
            println(await Fs.handle_read_bytes(Fs.read_bytes("foo"), fn(p: String) { Ok([256]) }))
        }"#;
    assert_eq!(
        run(src).unwrap(),
        "Ok(\"read foo\")\nErr(\"permission denied: Fs.read_bytes\")\nOk([1, 2])\nErr(\"byte outside 0..255\")\n"
    );
    reject(
        &src.replace(
            "main() effects { Async, Console, FileSystem }",
            "main() effects { Async, Console }",
        ),
        "SHK-E001",
    );
}

#[test]
fn timeout_keeps_substitutions_during_defer_and_unwinds_them_afterwards() {
    let src = r#"
        async fn busy() effects { Async, FileSystem, Console } {
            defer { println(await Fs.read_text("cleanup")) }
            while true {}
        }
        fn fake(path: String) -> Result[String, String] { Ok(path) }
        async fn main() effects { Async, FileSystem, Console } {
            println(await Task.timeout(25, Fs.handle_read(busy(), fake)))
            println(await Fs.read_text("outside"))
        }"#;
    assert_eq!(
        run(src).unwrap(),
        "Ok(\"cleanup\")\nErr(\"timeout\")\nErr(\"permission denied: Fs.read_text\")\n"
    );
}

#[test]
fn request_callback_preserves_headers_and_binary_body_types() {
    let src = r#"
        fn reply(address: String, method: String, path: String, headers: Array[(String, String)], body: Array[Int])
            -> Result[(Int, Array[(String, String)], Array[Int]), String] { Ok((200, headers, body)) }
        async fn main() effects { Async, Network, Console } {
            println(await Http.handle_request(Http.get("127.0.0.1:80", "/"), reply))
        }"#;
    assert_eq!(run(src).unwrap(), "Err(\"permission denied: Http.get\")\n");
    reject(
        &src.replace("Async, Network, Console", "Async, Console"),
        "SHK-E001",
    );
}

#[test]
fn async_handler_forwards_operation_values_and_residual_effects_across_workers() {
    let src = r#"
        effect Step(n: Int) -> Int
        fn twice(n: Int) -> Int effects { Step } { Step(Step(n)) }
        fn forward(n: Int) -> Int effects { Step } { Step(n) * 2 }
        async fn run(f: fn(Int) -> Int effects { | e }) -> Int effects { Async | e } { f(1) }
        async fn pair() -> Int effects { Async, Step } { twice(1) }
        async fn single() -> Int effects { Async, Step } { Step(1) }
        async fn main() effects { Async, Console } {
            let offset = 4
            let values = await Step.handle(Task.join(pair(), Step.handle(single(), forward)), fn(n: Int) { n + offset })
            println(values)
            let x = await Step.handle(Step.handle(run(Step), Step), fn(n: Int) { n + 1 })
            println(x)
        }"#;
    assert_eq!(run(src).unwrap(), "[9, 10]\n2\n");
    reject(
        &src.replace(
            "Step.handle(Step.handle(run(Step), Step), fn(n: Int) { n + 1 })",
            "Step.handle(run(Step), Step)",
        ),
        "SHK-E001",
    );
    reject(
        &src.replace(
            "fn(n: Int) { n + offset }",
            "fn(n: Int) effects { Network } { n + offset }",
        ),
        "SHK-E001",
    );
}

#[test]
fn repl_resolves_effect_rows_from_prior_submissions() {
    let mut repl = shiki_interpreter::Session::default();
    let mut out = vec![];
    for source in [
        "effect Temp() -> Int",
        "fn read() -> Int effects { Temp } { Temp() }",
        "println(Temp.handle(read, fn() { 9 }))",
    ] {
        repl.submit(source, false, &mut out).unwrap();
    }
    assert_eq!(out, b"9\n");
}

#[test]
fn async_handler_cannot_mask_argument_effects_or_worker_transfer_errors() {
    let definitions = r#"
        effect Read() -> Int
        async fn query(x: Int) -> Int effects { Async, Read } { x + Read() }
        async fn send_callback(f: fn() -> Int) -> Int effects { Async } { f() }
    "#;
    for (body, code) in [
        ("await Read.handle(query(Read()), fn() { 3 })", "SHK-E001"),
        ("await Read.handle(query(1), fn() { true })", "SHK-T001"),
        (
            "await Task.join(Read.handle(send_callback(fn() { 1 }), fn() { 1 }), Read.handle(query(2), fn() { 1 }))",
            "SHK-T007",
        ),
        (
            "await Read.handle(query(1), fn() effects { Console } { print(1); 3 })",
            "SHK-E001",
        ),
    ] {
        reject(
            &format!("{definitions}async fn main() effects {{ Async }} {{ {body}; }}"),
            code,
        );
    }
}

#[test]
fn pure_host_callbacks_and_nested_residual_rows_are_checked() {
    let declarations = r#"
        async fn fetch() -> Result[String, String] effects { Async, Random, Clock } {
            let n = (await Clock.now_millis())?
            await Uuid.v4()
        }
    "#;
    let src = format!(
        "{HOST}{declarations}async fn main() effects {{ Async, Console }} {{ println(await Clock.handle(Random.handle(fetch(), uuid, bytes), now, nano, sleep)) }}"
    );
    assert_eq!(run(&src).unwrap(), "Ok(\"fixture\")\n");
    reject(
        &src.replace("Random.handle(fetch(), uuid, bytes)", "fetch()"),
        "SHK-E001",
    );
    reject(
        &src.replace(
            "fn now() -> Result[Int, String]",
            "fn now() -> Result[Int, String] effects { Console }",
        ),
        "SHK-E001",
    );
}

#[test]
fn simulated_random_and_request_validate_results_without_host_grants() {
    let src = r#"fn uuid() -> Result[String, String] { Ok("unused") }
fn bytes(n: Int) -> Result[Array[Int], String] { Ok([7, 9]) }

fn reply(address: String, method: String, path: String, headers: Array[(String, String)], body: Array[Int]) -> Result[(Int, Array[(String, String)], Array[Int]), String] {
  assert address == "127.0.0.1:80" && method == "POST" && path == "/foo"
  Ok((201, headers, body))
}

async fn main() effects { Async, Console } {
  println(await Random.handle(Random.bytes(2), uuid, bytes))
  println(await Random.handle(Random.bytes(1), uuid, bytes))
  println(await Random.handle(Random.bytes(-1), uuid, bytes))
  println(await Http.handle_request(Http.request("127.0.0.1:80", "POST", "/foo", [("X-Tag", "hello")], [1, 2]), reply))
}"#;
    assert_eq!(
        run(src).unwrap(),
        "Ok([7, 9])\nErr(\"random byte count mismatch\")\nErr(\"expected a random byte count of 0..65536\")\nOk((201, [(\"X-Tag\", \"hello\")], [1, 2]))\n"
    );
}

#[test]
fn scoped_handlers_compose_with_guarded_workers_and_keep_transfer_checks() {
    let src = r#"
        effect Price() -> Int
        async fn quote() -> Int effects { Async, Price, Clock } {
            Price() + (await Clock.now_millis()).unwrap_or(0)
        }
        async fn send_callback(f: fn() -> Int) -> Int effects { Async } { f() }
        async fn main() -> Result[Unit, String] effects { Async, Console } {
            let m = (await Mutex.new())?
            let s = (await Semaphore.new(1))?
            let pair = await Task.join(
                Price.handle(Clock.handle(Mutex.with(m, quote()), now, nano, sleep), fn() { 2 }),
                Clock.handle(Semaphore.with(s, Price.handle(quote(), fn() { 3 })), now, nano, sleep)
            )
            println(pair)
            let (_, selected) = await Task.select(
                Price.handle(Mutex.with(m, Clock.handle(quote(), now, nano, sleep)), fn() { 5 }),
                Clock.handle(Price.handle(Semaphore.with(s, quote()), fn() { 5 }), now, nano, sleep)
            )
            println(selected)
            Ok(())
        }
    "#;
    let src = format!("{HOST}{src}");
    assert_eq!(run(&src).unwrap(), "[Ok(9), Ok(10)]\nOk(12)\n");
    reject(
        &src.replace(
            "Mutex.with(m, quote())",
            "Mutex.with(m, send_callback(fn() { 1 }))",
        ),
        "SHK-T007",
    );
    reject(&src.replace("fn() { 2 }", "fn() { Price() }"), "SHK-E001");
    reject(
        &src.replace("Mutex.with(m, quote())", "Task.join(quote(), quote())"),
        "SHK-E002",
    );
}
