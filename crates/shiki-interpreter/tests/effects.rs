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

const RUN: &str = "
    fn invoke[T](f: fn() -> T effects { | e }) -> T effects { | e } { f() }
    fn log() -> Int effects { Console } { println(7); 7 }
";

#[test]
fn example_exercises_both_handlers_and_generic_instantiation() {
    let src = include_str!("../../../examples/effects.shiki");
    let formatted = format_source(src).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    assert_eq!(run(&formatted).unwrap(), "step 40\nstep 41\n42\n");
}

#[test]
fn infer_fresh_rows_and_forward_symbolic_callbacks_across_modules() {
    let lib = "pub fn run[T](f: fn() -> T effects { | e }) -> T effects { | e } { f() }";
    let src = r#"import api
        fn forward(f: fn() -> Int effects { | outer }) -> Int effects { | outer } {
            let alias = f
            api.run(alias)
        }
        fn pure() -> Int { forward(fn() { 12 }) }
        fn main() effects { Console } {
            let count: fn() -> Int effects { Console } = fn() effects { Console } {
                print("value=")
                pure()
            }
            println(forward(count))
        }"#;
    let p = load(src, |_, _| Ok(lib.into())).unwrap();
    let checked = check(&p).unwrap();
    let mut out = vec![];
    checked.run(&mut out).unwrap();
    assert_eq!(out, b"value=12\n");
    let ty = checked.type_at(p.functions[0].name.span).unwrap();
    assert_eq!(
        ty.to_string(),
        "fn(fn() -> Int effects { | outer }) -> Int effects { | outer }"
    );
}

#[test]
fn union_and_subtraction_keep_unhandled_effects() {
    let defs = "
        fn both(a: fn() -> Int effects { | e }, b: fn() -> Int effects { | e }) -> Int effects { | e } { a() + b() }
        fn log() -> Int effects { Console } { println(2); 2 }
        fn tick() -> Int effects { Clock } { 3 }
        fn intercept(f: fn() -> Int effects { Console | e }) -> (Int, String) effects { | e } {
            Console.capture(f)
        }
    ";
    let body = r#"fn main() effects { Console, Clock } {
        println(both(log, tick))
        let (x, text) = intercept(log)
        assert x == 2 && text == "2\n"
        assert intercept(tick).0 == 3
    }"#;
    assert_eq!(run(&format!("{defs}{body}")).unwrap(), "2\n5\n");
    for bad in [
        "fn bad() effects { Console } { both(log, tick); }",
        "fn bad() effects { Clock } { both(log, tick); }",
        "fn bad() { intercept(tick); }",
        "fn bad() { Console.capture(tick); }",
        "fn bad() { Console.handle(tick, fn(s: String) {}); }",
        "fn bad() { Console.handle(log, fn(s: String) effects { Console } { print(s) }); }",
    ] {
        reject(&format!("{defs}{bad}"), "SHK-E001");
    }
}

#[test]
fn nested_scope_restores_the_previous_handler_after_early_return() {
    let src = r#"
        fn work() -> Int effects { Console } { print("b"); return 5 }
        fn main() effects { Console } {
            print("<")
            let (x, outer) = Console.capture(fn() effects { Console } {
                print("a")
                let (v, inner) = Console.capture(work)
                assert inner == "b"
                assert Console.handle(work, fn(s: String) { assert s == "b" }) == v
                println("c")
                v
            })
            assert x == 5 && outer == "ac\n"
            print(">")
        }"#;
    assert_eq!(run(src).unwrap(), "<>");
}

#[test]
fn callable_effects_cannot_escape_through_aliases_or_pure_contexts() {
    for bad in [
        "fn bad() { invoke(log); }",
        "fn bad() { let f = log; f(); }",
        "fn id[T](x:T) -> T { x } fn bad() { id(log)(); }",
        "fn bad() { let f = fn() effects { | e } { 3 } }",
        "fn bad() { let f: fn() -> Int = log }",
        "fn bad() effects { Console } { let f = fn() { log() } }",
        "fn bad() effects { Console } requires invoke(log) > 0\n{}",
        "fn bad() { let f: fn() -> Int = fn() effects { Console } { log() } }",
        "fn bad() { let ys = [1].iter().map(fn(x: Int) effects { Console } { log() }) }",
        "fn bad() { let f = invoke }",
        "fn bad() -> fn() -> Int { log }",
        "fn bad() { let f = [log]; f[0](); }",
        "fn bad() { let (f, _) = Console.capture(fn() { log }); f(); }",
        "fn bad() { let f = Console.handle(fn() { log }, fn(x: String) {}); f(); }",
        "fn bad(f: fn() -> Int effects { | e }) effects { | e } { let g = fn() { f() } }",
        "fn bad(f: fn() -> Int effects { | e }) effects { | e } { let g: fn() -> Int = f }",
        "fn bad(f: fn() -> Int effects { | e }) effects { | e } requires invoke(f) == 1\n{}",
        "fn bad(f: fn() -> Int effects { Console | e }) effects { | e } { f(); }",
        "fn bad() { let x = fn() effects { Clock } { log() } }",
        "fn bad() { let f = fn() effects { Console } { log() }; Console.capture(f()); }",
    ] {
        reject(&format!("{RUN}{bad}"), "SHK-E001");
    }
}

#[test]
fn malformed_rows_and_invalid_handler_types_are_diagnosed() {
    for src in [
        "fn wrong() effects { | e } {}",
        "fn wrong(f: fn() -> Unit effects { | e }) effects { | other } {}",
        "fn wrong(f: fn() -> Unit effects { | e }) {}",
        "fn wrong() effects { Console, Console } {}",
        "fn wrong() effects { Unknown } {}",
        "fn wrong() effects { | Console } {}",
        "type F = fn() -> Int effects { | unbound }",
    ] {
        reject(src, "SHK-E001");
    }
    for (bad, code) in [
        ("Console.capture()", "SHK-T002"),
        ("Console.handle(log)", "SHK-T002"),
        ("Console.handle(log, fn(x: Int) {})", "SHK-T001"),
        ("Console.handle(log, fn(x: String) { 1 })", "SHK-T001"),
        ("Console.capture(fn(x: Int) { x })", "SHK-T001"),
        ("Console.capture(1)", "SHK-T001"),
        (
            "Console.handle(log, fn(x: String) { assert false })",
            "SHK-R003",
        ),
    ] {
        let err = run(&format!("{RUN}fn main() {{ {bad}; }}")).unwrap_err();
        assert_eq!(err.code, code, "{bad}: {err:?}");
    }
}

#[test]
fn capture_is_bounded_in_utf8_bytes() {
    for (n, error) in [(32768, false), (32769, true)] {
        let src = format!(
            r#"
            fn main() {{
                let (_, s) = Console.capture(fn() effects {{ Console }} {{ print("{}") }})
                assert s.byte_len() == 65536
            }}"#,
            "é".repeat(n)
        );
        let output = run(&src);
        if error {
            assert_eq!(output.unwrap_err().code, "SHK-R006");
        } else {
            assert_eq!(output.unwrap(), "");
        }
    }
}

#[test]
fn effect_polymorphism_preserves_async_host_policy() {
    let src = r#"
        async fn read(f: fn() -> String effects { | e }) -> Result[String, String]
            effects { Async, FileSystem | e } { await Fs.read_text(f()) }
        async fn main() effects { Async, FileSystem, Console } {
            println(await read(fn() effects { Console } { print("read="); "x" }))
        }
    "#;
    assert_eq!(
        run(src).unwrap(),
        "read=Err(\"permission denied: Fs.read_text\")\n"
    );
    reject(
        &src.replace("Async, FileSystem, Console", "Async, Console"),
        "SHK-E001",
    );
    reject(
        "async fn task() effects { Async } {} fn main() { Console.capture(task); }",
        "SHK-E001",
    );
}

#[test]
fn scoped_rows_in_closures_and_methods_are_lexical() {
    let src = r#"
        trait Runner {
            fn run(self: Self, f: fn() -> Int effects { | e }) -> Int effects { | e }
        }
        struct Direct {}
        impl Runner for Direct {
            fn run(self: Self, f: fn() -> Int effects { | local }) -> Int effects { | local } {
                f()
            }
        }
        fn trace[R: Runner](runner: R, f: fn() -> Int effects { | work }) -> (Int, String) effects { | work } {
            Console.capture(fn() effects { Console | work } {
                print("start")
                runner.run(f)
            })
        }
        fn main() {
            let (n, text) = trace(Direct {}, fn() { 2 })
            assert n == 2 && text == "start"
        }"#;
    assert_eq!(run(src).unwrap(), "");
    reject(
        &src.replace("fn() { 2 }", "fn() effects { Clock } { 2 }"),
        "SHK-E001",
    );
    reject(
        &src.replace("Console | work", "Console | local"),
        "SHK-E001",
    );
    reject(
        &src.replace(
            "Int effects { | local } {",
            "Int effects { Console | local } {",
        ),
        "SHK-T007",
    );
}

#[test]
fn closed_rows_preserve_storage_and_allow_pure_callbacks_at_calls() {
    let src = r#"
        type Writer = fn(String) -> Unit effects { Console }
        struct Sink { write: Writer }
        fn send(write: Writer) effects { Console } { write("test") }
        fn main() effects { Console } {
            let sink = Sink { write: fn(s: String) effects { Console } { print(s) } }
            let (_, output) = Console.capture(fn() effects { Console } {
                sink.write("inner")
            })
            assert output == "inner"
            send(fn(s: String) { assert s == "test" })
            send(sink.write)
        }"#;
    assert_eq!(run(src).unwrap(), "test");
    reject(
        &src.replace("fn main() effects { Console }", "fn main()"),
        "SHK-E001",
    );
    reject(
        &src.replace(
            "fn(String) -> Unit effects { Console }",
            "fn(String) -> Unit",
        ),
        "SHK-E001",
    );
}

#[test]
fn each_effect_is_required_at_the_operation_and_through_an_async_wrapper() {
    // Each positive example is checked without executing any host operations.
    // Removing just one effect from either caller must fail at check time.
    let cases = [
        ("Async", "await Channel.new(1)", ""),
        ("Console", "println(1)", ""),
        ("Clock", "await Clock.now_millis()", ""),
        ("Network", r#"await Http.get("127.0.0.1:8080", "/")"#, ""),
        ("FileSystem", r#"await Fs.read_text("input")"#, ""),
        ("Environment", r#"await Env.get("MODE")"#, ""),
        ("Random", "await Uuid.v4()", ""),
        ("Process", r#"await Process.run("/bin/echo", ["ok"])"#, ""),
        ("Serial", r#"await Serial.open("COM1", 9600, 10)"#, ""),
        ("Database", r#"await Sql.query_int("SELECT 1", [])"#, ""),
        ("Unsafe", "await C.abs(1)", ""),
        ("State", "Cell.new(1)", ""),
        ("LLM", r#"await Ai.generate_int("question")"#, ", Network"),
        ("Network", r#"await Ai.generate_int("question")"#, ", LLM"),
    ];
    for effect in shiki_syntax::EFFECTS {
        assert!(cases.iter().any(|(name, ..)| name == effect), "{effect}");
    }
    for (name, op, extra) in cases {
        let (full, missing) = if name == "Async" {
            ("effects { Async }".to_string(), String::new())
        } else {
            (
                format!("effects {{ Async, {name}{extra} }}"),
                format!("effects {{ Async{extra} }}"),
            )
        };
        let source = |inner: &str, outer: &str| {
            format!(
                "async fn work() {inner} {{ let _ = {op} }}
             async fn main() {outer} {{ let _ = await Task.timeout(20, work()) }}"
            )
        };
        let valid = source(&full, &full);
        let program = parse(&valid).unwrap_or_else(|e| panic!("{valid}: {e:?}"));
        check(&program).unwrap_or_else(|e| panic!("{valid}: {e:?}"));
        reject(&source(&missing, &full), "SHK-E001");
        reject(&source(&full, &missing), "SHK-E001");
    }
}
