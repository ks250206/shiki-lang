use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn execute(source: &str) -> (Fallible<()>, String) {
    let mut output = vec![];
    let result = (|| check(&parse(source)?)?.run(&mut output))();
    (result, String::from_utf8(output).unwrap())
}

fn run(source: &str) -> String {
    let (result, output) = execute(source);
    result.unwrap();
    output
}

#[test]
fn infinite_source_is_reusable() {
    let source = include_str!("../../../examples/generator.shiki");
    assert_eq!(run(source), "[1, 4, 9, 16, 25]\nSome(1)\ndone\n");
}

#[test]
fn no_extra_pull_on_empty_or_short_circuiting_consumers() {
    let source = r#"
        generator fn unused() -> Iterator[Int] { assert false }
        generator fn two() -> Iterator[Int] {
            yield 1
            yield 2
            assert false
        }
        fn main() effects { Console } {
            let never = unused()
            println(never.take(0).count())
            let it = two()
            println(it.first())
            println(it.take(2).filter(fn(n: Int){ false }).count())
            println(it.skip(1).take(1).collect())
            println(it.find(fn(n: Int){ n == 2 }))
            println(it.take_while(fn(n: Int){ n < 2 }).collect())
            for n in it { if n == 2 { break }; println(n) }
        }"#;
    assert_eq!(run(source), "0\nSome(1)\n0\n[2]\nSome(2)\n[1]\n1\n");
    let forced = source.replace("it.first()", "it.last()");
    assert_eq!(execute(&forced).0.unwrap_err().code, "SHK-R003");
}

#[test]
fn nested_pipelines_resume_control_flow_and_lexical_scopes() {
    let source = r#"
        generator fn repeat[T](value: T) -> Iterator[T] {
            while true { yield value }
        }
        generator fn rows() -> Iterator[Int] {
            let mut total = 0
            for (i, n) in repeat(5).enumerate().skip(1).take(6) {
                defer { total += i }
                if i == 2 { continue }
                if i == 4 { break }
                match Some(n + i) {
                    Some(v) if v > 6 => { yield v; yield total },
                    Some(v) => { yield -v },
                    None => { return }
                }
            }
            yield total
            return
            assert false
        }
        fn main() effects { Console } {
            let it = rows().map(fn(n: Int) { n * 2 })
            println(it.collect())
            println(it.collect())
        }"#;
    assert_eq!(run(source), "[-12, 16, 6, 20]\n[-12, 16, 6, 20]\n");
}

#[test]
fn suspension_is_not_scope_exit_and_abandonment_closes_nested_sources() {
    let source = r#"
        generator fn inner() -> Iterator[Int] {
            let mut done = false
            defer { assert done }
            yield 4
            done = true
        }
        generator fn outer() -> Iterator[Int] {
            for v in inner() { yield v; yield v + 1 }
        }
        fn main() effects { Console } { println(outer().collect()) }
    "#;
    assert_eq!(run(source), "[4, 5]\n");
    for replacement in ["first()", "take(1).collect()", "take(2).count()"] {
        let partial = source.replace("collect()", replacement);
        assert_eq!(execute(&partial).0.unwrap_err().code, "SHK-R003");
    }
    let failed = source.replace("collect()", "map(fn(n: Int){ n / 0 }).collect()");
    assert_eq!(execute(&failed).0.unwrap_err().code, "SHK-R002");
}

#[test]
fn loop_and_function_contracts_are_checked_across_yields() {
    let source = r#"
        generator fn countdown(n: Int) -> Iterator[Int]
          requires n >= 0
        {
            let mut i = n
            while i > 0
              invariant i >= 0
              decreases i
            {
                yield i
                i -= 1
            }
        }
        fn main() effects { Console } { println(countdown(3).collect()) }
    "#;
    assert_eq!(run(source), "[3, 2, 1]\n");
    for failing in [
        source.replace("countdown(3)", "countdown(-1)"),
        source.replace("i -= 1", "i -= 0"),
        source.replace("i -= 1", "i -= 2"),
    ] {
        assert_eq!(execute(&failing).0.unwrap_err().code, "SHK-R004");
    }
}

#[test]
fn for_sources_and_shadowed_variables_remain_live() {
    let source = r#"
        generator fn values() -> Iterator[Int] {
            let mut sum = 0
            defer { assert sum == 9 }
            for n in [1, 2] {
                defer { sum += n }
                let n = 99
                yield n
            }
            let m = Map.new().insert(1, 3)
            for n in m { yield n }
            for n in m.values() { yield n }
            for n in Set.new().insert(8) { yield n }
            for n in 1..=3 { sum += n; yield sum }
        }
        fn main() effects { Console } { println(values().collect()) }
    "#;
    assert_eq!(run(source), "[99, 99, 1, 3, 8, 4, 6, 9]\n");
}

#[test]
fn cleanup_runs_at_block_exit_lifo_and_sees_the_original_binding() {
    let source = r#"
        fn normal() -> Int effects { Console } {
            let mut n = 1
            defer { println(n) }
            n += 1
            defer { n += 1; println(20) }
            let n = 99
            defer { println(n) }
            { defer { println(3) }; println(4) }
            n
        }
        fn main() effects { Console } {
            println(normal())
            for n in 0..=3 {
                defer { println(n) }
                if n == 1 { continue }
                if n == 2 { break }
                println(30)
            }
        }"#;
    assert_eq!(run(source), "4\n3\n99\n20\n3\n99\n30\n0\n1\n2\n");
}

#[test]
fn explicit_return_and_question_mark_evaluate_before_cleanup() {
    let source = r#"
        fn read(x: Option[Int]) -> Option[Int] effects { Console } {
            defer { println("outer") }
            if true {
                defer { println("inner") }
                let mut n = x?
                defer { n += 1 }
                return Some(n)
            }
            None
        }
        fn result(x: Result[Int, String]) -> Result[Int, String] effects { Console } {
            defer { println("result") }
            Ok(x?)
        }
        fn main() effects { Console } {
            println(read(Some(7)))
            println(read(None))
            println(result(Err("bad")))
        }"#;
    assert_eq!(
        run(source),
        "inner\nouter\nSome(7)\ninner\nouter\nNone\nresult\nErr(\"bad\")\n"
    );
}

#[test]
fn first_trap_survives_later_cleanup_traps() {
    let source = r#"
        fn fail() { let _ = 1 / 0 }
        fn main() effects { Console } {
            defer { println("outer") }
            {
                defer { println("inner") }
                defer { assert false }
                fail()
                defer { println("never registered") }
            }
        }"#;
    let (result, output) = execute(source);
    assert_eq!(result.unwrap_err().code, "SHK-R002");
    assert_eq!(output, "inner\nouter\n");
    let (result, output) = execute(&source.replace("fail()\n", "return\n"));
    assert_eq!(result.unwrap_err().code, "SHK-R003");
    assert_eq!(output, "inner\nouter\n");
}

#[test]
fn timeout_runs_async_cleanup_before_parent_resumes() {
    let source = r#"
        async fn worker(q: Channel) effects { Async, Console } {
            defer { println(await Channel.close(q)) }
            defer { println("cancelled") }
            while true {}
        }
        async fn main() -> Result[Unit, String] effects { Async, Console } {
            let q = (await Channel.new(1))?
            println(await Task.timeout(30, worker(q)))
            println(await Task.timeout(500, Channel.recv(q)))
            Ok(())
        }"#;
    assert_eq!(
        run(source),
        "cancelled\nOk(())\nErr(\"timeout\")\nOk(Ok(None))\n"
    );
}

#[test]
fn ill_typed_generators_and_escaping_cleanups_are_rejected() {
    for (source, expected) in [
        ("fn f() { yield 1 }", "SHK-T005"),
        ("generator fn f() { yield 1 }", "SHK-T001"),
        (
            "generator fn f() -> Iterator[Int] { yield false }",
            "SHK-T001",
        ),
        ("generator fn f() -> Iterator[Int] { return 1 }", "SHK-T001"),
        ("generator fn f() -> Iterator[Int] { 1 }", "SHK-T001"),
        (
            "generator fn f() -> Iterator[Int] { let x = {yield 2; 3} }",
            "SHK-T005",
        ),
        (
            "generator fn f() -> Iterator[Int] { let g = fn() {yield 1} }",
            "SHK-T005",
        ),
        (
            "generator fn f() -> Iterator[Int] { defer {yield 1} }",
            "SHK-T005",
        ),
        (
            "generator fn f() -> Iterator[Int] effects { Console } { yield 1 }",
            "SHK-E001",
        ),
        (
            "generator fn main() -> Iterator[Int] { yield 1 }",
            "SHK-T005",
        ),
        (
            "affine struct T {} generator fn f(x: T) -> Iterator[Int] {}",
            "SHK-T013",
        ),
        ("fn f() { defer { println(1) } }", "SHK-E001"),
        ("fn f() { defer { 1 } }", "SHK-T001"),
        ("fn f() { defer { return } }", "SHK-T005"),
        (
            "fn f(x: Option[Int]) -> Option[Int] { defer { let y = x? }; x }",
            "SHK-T005",
        ),
        ("fn f() { while true { defer { break } } }", "SHK-T005"),
        ("fn f() { while true { defer { continue } } }", "SHK-T005"),
        ("fn f() requires { defer {}; true }\n{}", "SHK-T005"),
        (
            "affine struct T {} fn f(x:T) { defer { let y = x }; let z = x }",
            "SHK-T013",
        ),
    ] {
        let p = parse(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(check(&p).err().unwrap().code, expected, "{source}");
    }
}

#[test]
fn formatting_round_trips_and_standalone_lowering() {
    let source = include_str!("../../../examples/generator.shiki");
    let formatted = shiki_syntax::format_source(source).unwrap();
    assert_eq!(formatted, source);
    assert_eq!(shiki_syntax::format_source(&formatted).unwrap(), formatted);
    assert_eq!(run(&formatted), run(source));
    for source in [source, "fn main() { defer {} }"] {
        let p = parse(source).unwrap();
        let checked = check(&p).unwrap();
        assert!(checked.runtime_features().is_empty());
        let lowered = checked.lower().unwrap();
        assert!(lowered.contains("portable::cleanup()"));
        assert!(!lowered.contains("struct Vm"));
    }
}

#[test]
fn marker_words_remain_ordinary_identifiers_and_repl_retains_bindings() {
    let source = r#"
        fn yield(generator: Int) -> Int { generator + 1 }
        fn defer(yield: Int) -> Int { yield }
        fn main() effects { Console } {
            yield(1)
            println(defer(yield(3)))
        }
    "#;
    assert_eq!(run(source), "4\n");
    let mut repl = shiki_interpreter::Session::default();
    let mut output = vec![];
    repl.submit(
        "let mut n = 1; defer { n += 1 }; let b = 10",
        false,
        &mut output,
    )
    .unwrap();
    assert_eq!(
        repl.submit("n + b", false, &mut output).unwrap().as_deref(),
        Some("12")
    );
}

#[test]
fn cancellation_checks_generator_loops_and_allows_in_progress_cleanup() {
    let source = r#"
        generator fn sparse() -> Iterator[Int] {
            for i in 0..<5000000 {}
            yield 1
        }
        async fn count() -> Int effects { Async } { sparse().count() }
        async fn finish() effects { Async, Clock, Console } {
            defer { let _ = await Task.sleep(70); println("closed") }
        }
        async fn main() effects { Async, Clock, Console } {
            println(await Task.timeout(20, count()))
            println(await Task.timeout(30, finish()))
        }"#;
    assert_eq!(run(source), "Err(\"timeout\")\nclosed\nErr(\"timeout\")\n");
}

#[test]
fn importing_a_generator_preserves_qualified_names() {
    let p = shiki_syntax::load(
        "import sample\nfn main() effects { Console } { println(sample.once(7).collect()) }",
        |_, _| {
            Ok("module sample\npub generator fn once[T](x: T) -> Iterator[T] { yield x }".into())
        },
    )
    .unwrap();
    let mut output = vec![];
    check(&p).unwrap().run(&mut output).unwrap();
    assert_eq!(&output, b"[7]\n");
}

#[test]
fn one_cleanup_grace_per_timeout_across_bindings_and_blocks() {
    let source = r#"
        async fn nested() effects { Async, Console } {
            defer { println("outer") }
            {
                defer { println("sibling") }
                defer { println("inner"); while true {} }
                while true {}
            }
        }
        async fn fresh() effects { Async, Console } {
            defer { println("fresh") }
            while true {}
        }
        async fn main() effects { Async, Console } {
            println(await Task.timeout(30, nested()))
            println(await Task.timeout(30, fresh()))
        }"#;
    assert_eq!(
        run(source),
        "inner\nErr(\"timeout\")\nfresh\nErr(\"timeout\")\n"
    );
}

#[test]
fn group_stop_is_shared_by_cleanup_and_an_inner_timeout_is_still_enforced() {
    let source = r#"
        async fn wait() effects { Async } { while true {} }
        async fn losing(q: Channel) effects { Async, Console } {
            defer { println("late") }
            defer { println("finishing"); while true {} }
            defer { println(await Task.timeout(10, wait())) }
            let _ = await Channel.send(q, "registered")
            while true {}
        }
        async fn winning(q: Channel) effects { Async } { let _ = await Channel.recv(q) }
        async fn main() -> Result[Unit, String] effects { Async, Console } {
            let q = (await Channel.new(1))?
            println(await Task.select(losing(q), winning(q)))
            Ok(())
        }"#;
    assert_eq!(run(source), "Err(\"timeout\")\nfinishing\n(1, ())\n");
}

#[test]
fn marker_words_do_not_steal_record_literals_or_macro_calls() {
    let src = r#"
        struct comptime { n: Int }
        struct defer { n: Int }
        struct yield { n: Int }
        // A statement may start with a record literal; calling a declared
        // method keeps its value from being a discarded pure expression.
        impl yield { fn get(self: Self) -> Int { self.n } }
        impl defer { fn get(self: Self) -> Int { self.n } }
        macro yield(x: Int) -> Int { x + 2 }
        fn ordinary(yield: Int) -> Int { yield + 1 }
        fn m() -> Int { yield!(5) }
        generator fn flags() -> Iterator[Bool] {
            yield !false
            yield { true }
        }
        fn main() effects { Console } {
            yield { n: 1 }.get();
            defer { n: 1 }.get();
            defer {}
            println(comptime { n: 1 }.n)
            println({ yield { /* field */
              n: 2 }.n })
            println({ defer { n /* comment */ : 3 }.n })
            println(comptime { let n = 3; n + 1 })
            println(ordinary(4))
            println(m())
            println(flags().collect())
            defer { println(8) }
        }
    "#;
    let expected = "1\n2\n3\n4\n5\n7\n[true, true]\n8\n";
    assert_eq!(run(src), expected);
    let formatted = shiki_syntax::format_source(src).unwrap();
    assert_eq!(run(&formatted), expected);
    let (cst, errors) = shiki_syntax::parse_recovering(src, 0);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(cst.text(src), src);
}

#[test]
fn empty_record_literals_can_precede_their_declarations() {
    for word in ["comptime", "defer", "yield"] {
        let src = format!(
            "fn make() -> {word} {{ {word} {{}} }} struct {word} {{}} fn main() {{ make(); }}"
        );
        assert_eq!(run(&src), "");
    }
}
