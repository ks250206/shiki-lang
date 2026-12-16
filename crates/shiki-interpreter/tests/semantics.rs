use shiki_interpreter::{Ty, check};
use shiki_syntax::{Fallible, parse};

fn run(source: &str) -> Fallible<String> {
    let program = parse(source)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn traps_in_both_build_profiles() {
    for (expr, code) in [
        ("Int.MAX + 1", "SHK-R001"),
        ("Int.MIN - 1", "SHK-R001"),
        ("Int.MIN / -1", "SHK-R001"),
        ("Int.MIN % -1", "SHK-R001"),
        ("-Int.MIN", "SHK-R001"),
        ("Int.MAX * 2", "SHK-R001"),
        ("1 << 64", "SHK-R001"),
        ("1 >> -1", "SHK-R001"),
        ("42 / 0", "SHK-R002"),
        ("42 % 0", "SHK-R002"),
    ] {
        let source = format!("fn main() {{ let x = {expr} }}");
        let d = run(&source).unwrap_err();
        assert_eq!(d.code, code);
        assert_eq!(&source[d.span.start..d.span.end], expr);
    }
    assert_eq!(run("fn main() { main() }").unwrap_err().code, "SHK-R005");
}

// The Int fast path of `/` and `%` (ADR 0215) keeps the general rules:
// truncation toward zero, the sign of the dividend, and the messages of the
// division and overflow traps.
#[test]
fn int_division_fast_path_keeps_the_general_rules() {
    let source = "fn main() effects { Console } {
  let (a, b, c) = (-7, 2, Int.MIN)
  println((a / b, a % b, 7 / -2, 7 % -2, c / 1, c % 1, c / 2, Int.MAX % c, 0 / -5))
}";
    assert_eq!(
        run(source).unwrap(),
        "(-3, -1, -3, 1, -9223372036854775808, 0, -4611686018427387904, 9223372036854775807, 0)\n"
    );
    for (expr, message) in [
        ("x / 0", "division by zero"),
        ("x % 0", "division by zero"),
        ("Int.MIN / -1", "integer overflow"),
        ("Int.MIN % -1", "integer overflow"),
    ] {
        let source = format!("fn main() {{ let x = 5\n let y = {expr} }}");
        let d = run(&source).unwrap_err();
        assert_eq!(d.message, message, "{expr}");
        assert_eq!(&source[d.span.start..d.span.end], expr);
    }
}

// `..base` replaces the named fields; a record shared with another binding
// keeps its values (ADR 0215).
#[test]
fn record_updates_leave_shared_records_unchanged() {
    let source = "struct P { x: Int, y: Int, tag: String }
fn bump(p: P) -> P { P { x: p.x + 1, ..p } }
fn main() effects { Console } {
  let a = P { x: 1, y: 2, tag: \"a\" }
  let b = P { y: 20, tag: \"b\", ..a }
  let c = bump(b)
  let d = bump(bump(c))
  println((a.x, a.y, a.tag, b.x, b.y, b.tag, c.x, c.y, d.x, d.tag))
}";
    assert_eq!(
        run(source).unwrap(),
        "(1, 2, \"a\", 1, 20, \"b\", 2, 20, 4, \"b\")\n"
    );
}

#[test]
fn checks_contracts_at_function_boundaries() {
    let source = "fn f(n: Int) -> Int\nrequires n > 0\nensures result > n\n{ n }\n";
    for (n, msg) in [(0, "precondition failed"), (1, "postcondition failed")] {
        let program = format!("{source}fn main() {{ f({n}); }}");
        let d = run(&program).unwrap_err();
        assert_eq!(d.code, "SHK-R004");
        assert_eq!(d.message, msg);
    }
    let early = "fn f(x: Option[Int]) -> Option[Int]\nensures result != None\n{ Some(x?) }\nfn main() { f(None); }";
    assert_eq!(run(early).unwrap_err().message, "postcondition failed");
    let effect = "fn f() effects { Console }\nrequires { println(1); true }\n{}";
    assert_eq!(run(effect).unwrap_err().code, "SHK-E001");
}

#[test]
fn unicode_and_line_endings() {
    let s = "\u{feff}fn main() effects { Console } {\r\nlet cafe\u{301} = '\\u{5f0f}'\r\nprintln(café)\r\n}";
    assert_eq!(run(s).unwrap(), "式\n");
    let bad = "fn f() { let 変数 = 1; 変数 = 2 }";
    let d = run(bad).unwrap_err();
    assert_eq!(d.span.start, bad.rfind("変数").unwrap());
    assert_eq!(&bad[d.span.start..d.span.end], "変数");
}

#[test]
fn mutual_recursion_and_value_branches() {
    let source = r#"
        fn odd(n: Int) -> Bool { if n == 0 { false } else { even(n-1) } }
        fn even(n: Int) -> Bool { if n == 0 { return true } ; odd(n-1) }
        fn main() effects { Console } {
          println(if even(42) { "even" } else { "odd" })
        }"#;
    assert_eq!(run(source).unwrap(), "even\n");
}

#[test]
fn nested_patterns_and_guards() {
    let source = r#"
        enum Pair { Both(Bool, Bool) }
        fn classify(p: Pair) -> Int {
          match p {
            Both(true, a) if a => 1,
            Pair.Both(true, _) => 2,
            Both(false, true) => 3,
            Both(false, false) => 4,
          }
        }
        fn main() effects { Console } {
          println(classify(Pair.Both(true, false)))
          println(classify(Both(false, true)))
        }"#;
    assert_eq!(run(source).unwrap(), "2\n3\n");
}

#[test]
fn solves_prelude_types_and_rejects_recursive_constraints() {
    let program =
        parse("fn f(b: Bool) -> Result[Int, String] { if b { Ok(42) } else { Err(\"no\") } }")
            .unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(
        checked.type_at(program.functions[0].body.span),
        Some(&Ty::Result(Box::new(Ty::Int), Box::new(Ty::String)))
    );
    assert_eq!(
        run("fn main() { let mut x = None; x = Some(x) }")
            .unwrap_err()
            .code,
        "SHK-T001"
    );
}

#[test]
fn failed_assertion_fails_test_without_running_main() {
    let program =
        parse("@test fn bad() { assert false } fn main() effects { Console } { println(1) }")
            .unwrap();
    let mut output = vec![];
    assert_eq!(
        check(&program)
            .unwrap()
            .tests(&mut output)
            .unwrap_err()
            .code,
        "SHK-R003"
    );
    assert!(output.is_empty());
}

#[test]
fn deep_values_trap_before_recursive_drop_overflows() {
    // Values may nest VALUE_DEPTH_LIMIT deep. Dropping, comparing and
    // printing them recurses, so hosts run on a large stack (ADR 0117).
    let source = "enum List { End, Next(List) }
        fn main() effects { Console } {
          let mut xs = End
          let mut i = 1
          while i < LIMIT {
            xs = Next(xs)
            i += 1
          }
          let ys = xs
          println(xs == ys)
          xs = Next(xs)
        }"
    .replace("LIMIT", &shiki_interpreter::VALUE_DEPTH_LIMIT.to_string());
    let result = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            let program = parse(&source).unwrap();
            let mut out = vec![];
            let code = check(&program).unwrap().run(&mut out).unwrap_err().code;
            (String::from_utf8(out).unwrap(), code)
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(result, ("true\n".to_owned(), "SHK-R005"));
}

#[test]
fn recursion_reaches_the_call_depth_limit() {
    // main is the first call, so sum can recurse LIMIT - 1 times.
    let source = "fn sum(n: Int) -> Int { if n == 0 { 0 } else { n + sum(n - 1) } }
        fn main() effects { Console } { println(sum(LIMIT - 2))\n println(sum(LIMIT - 1)) }"
        .replace("LIMIT", &shiki_interpreter::CALL_DEPTH_LIMIT.to_string());
    let program = parse(&source).unwrap();
    let mut out = vec![];
    let error = check(&program).unwrap().run(&mut out).unwrap_err();
    let n = shiki_interpreter::CALL_DEPTH_LIMIT as i64 - 2;
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("{}\n", n * (n + 1) / 2)
    );
    assert_eq!(error.code, "SHK-R005");
}

/// Comparing, hashing, showing and dropping a value recurse once per level
/// of it. At the bottom of a deep recursion the evaluator used to leave too
/// little stack for that in a debug build, and the process crashed (#234,
/// ADR 0159). This test runs on the test harness's small thread.
#[test]
fn deep_values_at_the_bottom_of_a_deep_recursion() {
    let source = "@derive(Eq, Hash)
enum List { Nil, Cons(Int, List) }
@derive(Eq, Hash)
struct Node { value: Int, next: Option[Node] }
fn build(n: Int) -> List {
  let mut l = List.Nil
  for i in 0..<n { l = List.Cons(i, l) }
  l
}
fn chain(n: Int) -> Option[Node] {
  let mut l: Option[Node] = None
  for i in 0..<n { l = Some(Node { value: i, next: l }) }
  l
}
fn bottom(n: Int, l: List) -> Int {
  if n > 0 { return bottom(n - 1, l) }
  let a = build(DEEP)
  let b = build(DEEP)
  let c = chain(DEEP / 2)
  let mut score = 0
  if l == l && a == b && c == chain(DEEP / 2) { score += 1 }
  if a.hash() == b.hash() && c.hash() == c.hash() { score += 2 }
  if a.to_string().len() > DEEP && c.to_string().len() > DEEP { score += 4 }
  if Set.new().insert(a).insert(b).len() == 1 { score += 8 }
  if Map.new().insert(c.unwrap(), 1).len() == 1 { score += 16 }
  score
}
fn main() effects { Console } {
  println(bottom(CALLS, build(9990)))
}
"
    .replace(
        "DEEP",
        &(shiki_interpreter::VALUE_DEPTH_LIMIT - 1000).to_string(),
    )
    .replace(
        "CALLS",
        &(shiki_interpreter::CALL_DEPTH_LIMIT - 1000).to_string(),
    );
    assert_eq!(run(&source).unwrap(), "31\n");
}

#[test]
fn eager_operands_propagate_never_but_short_circuits_can_skip_the_rhs() {
    for expr in [
        "{ return 42; } + 1",
        "1 + { return 42; }",
        "1 == { return 42; }",
        "{ return 42; } && false",
        "id({ return 42; })",
        "if { return 42; } { 1 } else { 2 }",
    ] {
        let source = format!(
            "fn id(n: Int) -> Int {{ n }}
            fn f() -> Int {{ let x = {expr} }}
            fn main() {{ assert f() == 42 }}"
        );
        run(&source).unwrap();
    }
    for expr in ["false && { return 42; }", "true || { return 42; }"] {
        let source = format!("fn f() -> Int {{ let x = {expr} }} fn main() {{}}");
        assert_eq!(run(&source).unwrap_err().code, "SHK-T001");
    }
}

#[test]
fn indices_check_bounds_including_after_rhs_rebinds_the_array() {
    for body in [
        "let a = [1][-1]",
        "let mut a = [1]; a[1] = 0",
        "let mut a = [1]; a[0] = { a = []; 1 }",
        "let xs = [1].iter().take(-1)",
    ] {
        assert_eq!(
            run(&format!("fn main() {{ {body} }}")).unwrap_err().code,
            "SHK-R007"
        );
    }
}

#[test]
fn closures_capture_only_free_values_and_return_to_their_own_caller() {
    let src = r#"
      fn make(x: Int) -> fn(Int) -> fn(Int) -> Int {
        fn(y: Int) { fn(z: Int) { return x + y + z } }
      }
      fn id[T](x: T) -> T { x }
      fn main() {
        let x = 2
        let f = make(x)
        let x = 4
        assert f(10)(30) == 42
        assert id(x) == 4
        assert id("hello") == "hello"
        let empty: Array[Int] = []
        assert empty.iter().fold(0, fn(x: Int, y: Int) { x + y }) == 0
        let opt = fn(a: Option[Int]) -> Option[Int] { Some(a? + 1) }
        assert opt(None) == None
        assert opt(Some(41)) == Some(42)
      }"#;
    run(src).unwrap();
}

#[test]
fn arrays_keep_snapshots_across_many_updates() {
    run("fn main() {
        let mut xs = [1, 2, 3]
        let mut i = 0
        while i < 5000 {
            let old = xs
            xs[0] += 1
            assert old[0] == i + 1
            i += 1
        }
        assert xs[0] == 5001
    }")
    .unwrap();
}

#[test]
fn direct_field_calls_apply_the_stored_function_once() {
    let src = "struct Ops { map: fn(Int) -> Int }
        fn make(n: Int) -> Ops effects { Console } {
            println(n)
            Ops { map: fn(x: Int) { x + n } }
        }
        fn main() effects { Console } {
            assert make(2).map(40) == 42
            let ops = make(1)
            assert ops.map(1) == (ops.map)(1)
        }";
    assert_eq!(run(src).unwrap(), "2\n1\n");
    let bad = "struct Ops { f: Int } fn main() { let ops = Ops { f: 0 }; ops.f(1) }";
    assert_eq!(run(bad).unwrap_err().code, "SHK-T001");
}

#[test]
fn collection_updates_are_values_and_keys_are_unique() {
    run(r#"
        fn main() {
          let old = Map.new().insert("a", 1)
          let new = old.insert("a", 2).insert("b", 3)
          assert old.get("a") == Some(1)
          assert old.get("b") == None
          assert new.get("a") == Some(2)
          assert new.contains_key("b")
          assert new.remove("a").len() == 1
          assert new.remove("absent") == new
          assert new == Map.new().insert("b", 3).insert("a", 2)
          let s = Set.new().insert('a').insert('b').insert('a')
          assert s.len() == 2
          assert s.remove('b') == Set.new().insert('a')
          assert s.contains('b')
          assert Set.new().insert(true).contains(true)
          assert new.values().fold(0, fn(n: Int, x: Int) { n + x }) == 5
          assert new.keys().collect().len() == 2
          assert s.iter().collect().len() == 2
        }
    "#)
    .unwrap();
}

#[test]
fn for_uses_a_snapshot_and_fresh_bindings() {
    run(r#"
        enum Pair { PairOf(Int, Int) }
        fn main() {
          let mut xs = [1,2]
          let mut sum = 0
          for i in xs {
            xs[1] = 99
            sum += i
          }
          assert sum == 3
          for PairOf(a,b) in [PairOf(2,3)] { sum += a * b }
          assert sum == 9
          let mut m = Map.new().insert(1, 5).insert(2, 6)
          let mut s = Set.new().insert(2).insert(3)
          for k in m { m = m.remove(k) }
          for k in s { s = s.remove(k) }
          assert m.len() == 0 && s.len() == 0
          let i = 10
          let mut f = fn() { 0 }
          for i in 0..<3 { f = fn() { i } }
          assert i == 10 && f() == 2
          for _ in 4..<4 { assert false }
          for _ in 5..<1 { assert false }
        }
    "#)
    .unwrap();
}

#[test]
fn ranges_and_for_are_lazy_and_reusable() {
    run(r#"
        fn first() -> Int {
          for n in [2,0].iter().map(fn(x: Int) { 6 / x }) { return n }
          0
        }
        fn main() {
          assert first() == 3
          let r = (0..<Int.MAX).take(4).filter(fn(n: Int) { n > 0 })
          assert r.collect() == [1,2,3]
          let mut total = 0
          for n in r { total += n }
          assert total == 6
          assert (-2..<2).collect() == [-2,-1,0,1]
          assert (Int.MAX - 1..<Int.MAX).collect().len() == 1
          assert (Int.MAX - 1..=Int.MAX).collect() == [Int.MAX - 1, Int.MAX]
          assert (1..=3).collect() == [1,2,3]
          assert (3..=2).collect().len() == 0
        }
    "#)
    .unwrap();
}

#[test]
fn invalid_keys_and_for_patterns_are_rejected_before_execution() {
    for (body, code) in [
        ("let m: Map[F64, Bool] = Map.new()", "SHK-T008"),
        ("let s = Set.new().insert(1.5)", "SHK-T008"),
        ("let m = Map.new().insert([1], 0)", "SHK-T008"),
        ("let m = Map.new()", "SHK-T003"),
        ("let m = Map.new().insert(1,true).get(false)", "SHK-T001"),
        ("let s = Set.new().insert(1).insert(true)", "SHK-T001"),
        (
            "let m = Map.new().insert(0,fn() { 1 }); assert m == m",
            "SHK-T001",
        ),
        ("for n in 1 { }", "SHK-T001"),
        ("for n in 1..<2..=3 {}", "SHK-P001"),
        ("for n in 0..<true { }", "SHK-T001"),
        ("for n in [1,2] { n }", "SHK-T001"),
        ("for Some(n) in [Some(1)] { }", "SHK-M001"),
        ("for n in [1] {} ; let x = n", "SHK-N001"),
    ] {
        assert_eq!(
            run(&format!("fn main() {{ {body} }}")).unwrap_err().code,
            code,
            "{body}"
        );
    }
}

#[test]
fn inferred_generic_records_enums_and_tuples() {
    let src = include_str!("../../../examples/readings.shiki");
    assert_eq!(
        run(src).unwrap(),
        "(0, \"x\", Some(30))\n(2, \"z\", Some(20))\n(10, 30)\n"
    );
    let code = r#"
struct Box[T] { value: T }
enum Chain[T] { End, Link(T, Chain[T]) }
fn read[T](b: Box[T]) -> T { b.value }
fn main() {
  let a = Box { value: Link(3, End) }
  let b = Box { value: ("hi", (1, false)) }
  assert read(a) == Link(3, End)
  let (s, (v, _)) = read(b)
  assert s == "hi" && v == 1
  assert match (true, v) { (true, 1) => true, _ => false }
}"#;
    run(code).unwrap();
}

#[test]
fn reject_mismatched_data_and_invalid_control() {
    for program in [
        "struct A[T,T] { n:T }",
        "struct A[T] { x:T, y:T } fn main() { let a = A{x:1,y:false} }",
        "enum E[T] { Nil, Got(T) } fn main() { let e = Nil }",
        "struct A[T] { n:T } fn bad(x:A) {}",
        "struct A[T] { n:T } fn bad(x:A[Int,String]) {}",
        "struct A[T] { n:T } fn bad(x:A[Int]) -> Bool { x.n }",
        "fn main(){ let (a,b) = (1,2,3) }",
        "fn main(){ let (a,a) = (1,2) }",
        "fn main(){ let (true,y) = (true,2) }",
        "fn main(){ let a = (1,2).2 }",
        "fn main(){ let a = [1].push(false) }",
        "fn main(){ break }",
        "fn main(){ continue }",
        "fn main(){ while true { let f = fn() -> Unit { break } } }",
        "fn main(){ for i in [1] invariant { continue } {} }",
    ] {
        assert!(run(program).is_err(), "{program}");
    }
}

#[test]
fn loop_control_keeps_scopes_and_checks_back_edges() {
    let src = include_str!("../../../tests/conformance/tuples.shiki");
    assert_eq!(
        run(src).unwrap(),
        "(2, \"式\")\n(0, 3, \"p\")\n[(0, (3, \"p\")), (1, (1, \"q\"))]\n(2, 0)\n(3, 0)\n"
    );
    let bad = "fn main(){ let mut n=0; while n<1 invariant n==0; { n+=1; continue } }";
    assert_eq!(run(bad).unwrap_err().code, "SHK-R004");
    run("fn main(){ let a=42; for v in [1,2] { let a=0; if v==1 { continue }; break }; assert a==42 }").unwrap();
}

#[test]
fn branching_conformance_output_and_short_circuit_callbacks() {
    let src = include_str!("../../../tests/conformance/branching.shiki");
    assert_eq!(
        run(src).unwrap(),
        concat!(
            "9\nNone\n7\n3\n8\n16\nSome(5)\nSome(\"bad\")\n3\n4\n",
            "3\n3\n3\n2\n1\n1\n0\ncleanup\n513\n8\n1\n-9223372036854775808\n-1\n"
        )
    );
    let src = r#"
        fn main() effects { Console } {
          let absent:Option[Int]=None
          let fail:Result[Int,String]=Err("missing")
          let good:Result[Int,String]=Ok(42)
          println(absent.map(fn(x:Int){x/0}).filter(fn(x:Int){x/0>0}))
          println(absent.and_then(fn(x:Int){Some(x/0)}))
          println(Some(9).or_else(fn(){Some(1/0)}).unwrap())
          println(Some(3).filter(fn(n:Int){n==3}).map(fn(n:Int){n>0}))
          println(fail.and_then(fn(n:Int){Ok(n/0)}).ok())
          println(good.err())
          println(good.unwrap_or_else(fn(e:String){e.len()/0}))
          println(fail.map(fn(x:Int){x>0}))
        }"#;
    assert_eq!(
        run(src).unwrap(),
        "None\nNone\n9\nSome(true)\nNone\nNone\n42\nErr(\"missing\")\n"
    );
}

#[test]
fn unwrap_and_expect_are_source_attributed_traps() {
    for (expr, msg) in [
        ("none.unwrap()", "called unwrap on None"),
        ("bad.unwrap()", "called unwrap on Err(false)"),
        ("none.expect(\"必要\")", "必要"),
        ("bad.expect(\"failed\")", "failed"),
    ] {
        let src = format!(
            "fn main(){{let none:Option[Int]=None; let bad:Result[Int,Bool]=Err(false); let n={expr}}}"
        );
        let d = run(&src).unwrap_err();
        assert_eq!((d.code, d.message.as_str()), ("SHK-R003", msg));
        assert_eq!(&src[d.span.start..d.span.end], expr);
    }
}

#[test]
fn pattern_scopes_value_break_and_safe_integer_power() {
    assert_eq!(
        run("macro square(x:Int)->Int { x**2 } fn main() effects {Console} {println(comptime {square!(2**3) + (-1)**9223372036854775807})}").unwrap(),
        "63\n"
    );
    let source = r#"
        fn search()->Int {
          let mut i=0
          loop {
            i+=1
            if i==1 { continue }
            for j in 0..<10 { if j==1 { break } }
            if i>3 { break 7 }
            if let Some(n) = [3,4,5].get(i) { break n }
          }
        }
        fn main() effects {Console} {
          let x=9
          if let Some((x,b))=Some((1,true)) { println(x); println(b) }
          println(x)
          println(if let (a,b)=(1,2) { a+b } else { 0 })
          println(search())
          println(3*2**3)
          println(0**0)
          println(Int.MIN**1)
          println(1**Int.MAX)
          println(0**Int.MAX)
          println(2.0**-2.0)
        }"#;
    assert_eq!(
        run(source).unwrap(),
        "1\ntrue\n9\n3\n5\n24\n1\n-9223372036854775808\n1\n0\n0.25\n"
    );
    for (expr, code) in [
        ("comptime { 2 ** -1 }", "SHK-C003"),
        ("comptime { 2 ** 63 }", "SHK-C003"),
        ("Int.MIN ** 2", "SHK-R001"),
        ("2 ** 63", "SHK-R001"),
        ("2 ** Int.MAX", "SHK-R001"),
        ("(-1) ** -1", "SHK-R007"),
        ("2.0 ** 3", "SHK-T001"),
        ("1i8 ** 2i8", "SHK-T001"),
        ("true ** true", "SHK-T001"),
        ("loop { if true { break 1 }; break false }", "SHK-T001"),
        ("loop { if true { break 1 }; break }", "SHK-T001"),
        ("loop { let f=fn(){break 4} }", "SHK-T005"),
        ("for i in 0..<5 { break 2 }", "SHK-T005"),
        ("while true { break 2 }", "SHK-T005"),
        ("while let Some(x)=Some(2) { break x }", "SHK-T005"),
        ("if let Some(x)=Some(2) { x }", "SHK-T001"),
        ("if let Some(x)=Some(2) { 0 } else { x }", "SHK-N001"),
        ("Some(1).and_then(fn(n:Int){n})", "SHK-T001"),
        ("Some(1).filter(fn(n:Int){n})", "SHK-T001"),
        ("Some(1).or_else(fn(){Some(true)})", "SHK-T001"),
        ("Some(1).expect(1)", "SHK-T001"),
    ] {
        let s = format!("fn main(){{let y={expr}}}");
        let d = run(&s).unwrap_err();
        assert_eq!(d.code, code, "{expr}: {d:?}");
    }
}

const RECORDS: &str = "
struct Cell { v: Int, f: F64 }
struct Grid { name: String, cells: Array[Cell], rows: Array[Array[Int]], origin: Cell }
fn grid() -> Grid {
    Grid { name: \"g\", cells: [Cell { v: 1, f: 0.5 }, Cell { v: 2, f: 1.5 }], rows: [[1, 2], [3]], origin: Cell { v: 0, f: 0.0 } }
}
fn at(label: String, i: Int) -> Int effects { Console } { println(label); i }
";

#[test]
fn field_assignment_copies_on_write_and_updates_in_place() {
    // Issue #114: a field write never reaches an alias, a snapshot, a value
    // held by an array, an iterator over the old value or a callee argument.
    let src = format!(
        "{RECORDS}
    fn bumped(g: Grid) -> Grid {{ let mut h = g; h.origin.v += 100; h }}
    fn main() effects {{ Console }} {{
        let mut g = grid()
        let alias = g
        let held = [g.origin]
        g.origin.v = 5
        g.origin.f *= 4.0
        g.cells[1].v -= 7
        g.rows[1][0] %= 2
        g.rows[0] = [9]
        for c in g.cells {{ g.cells[0].v += c.v }}
        let other = bumped(g)
        println(g)
        println(alias)
        println(held)
        println(other.origin.v)
        let renamed = Grid {{ name: \"h\", ..g }}
        let same = Grid {{ ..renamed }}
        println(renamed.name + g.name)
        println(same == renamed)
        println(Cell {{ f: 2.5, ..Cell {{ v: 3, f: 0.0 }} }})
    }}"
    );
    assert_eq!(
        run(&src).unwrap(),
        "Grid { cells: [Cell { f: 0.5, v: -3 }, Cell { f: 1.5, v: -5 }], name: \"g\", origin: Cell { f: 0, v: 5 }, rows: [[9], [1]] }
Grid { cells: [Cell { f: 0.5, v: 1 }, Cell { f: 1.5, v: 2 }], name: \"g\", origin: Cell { f: 0, v: 0 }, rows: [[1, 2], [3]] }
[Cell { f: 0, v: 0 }]
105
hg
true
Cell { f: 2.5, v: 3 }
"
    );
}

#[test]
fn field_assignment_evaluates_indices_then_the_old_value_then_the_rhs() {
    let order = format!(
        "{RECORDS}
    fn main() effects {{ Console }} {{
        let mut g = grid()
        g.cells[at(\"index\", 1)].v += {{ println(\"rhs\"); 10 }}
        let fields = Cell {{ v: at(\"v\", 4), ..{{ println(\"base\"); g.origin }} }}
        println(g.cells[1].v)
        println(fields.v)
        g.cells[at(\"bad\", 2)].v = {{ println(\"never\"); 0 }}
    }}"
    );
    let program = parse(&order).unwrap();
    let mut out = vec![];
    let d = check(&program).unwrap().run(&mut out).unwrap_err();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "index\nrhs\nv\nbase\n12\n4\nbad\n"
    );
    assert_eq!(d.code, "SHK-R007");
    assert_eq!(&order[d.span.start..d.span.end], "at(\"bad\", 2)");
    // A RHS that rebinds the variable is written into the new value, whose
    // bounds are checked again before the write.
    let rebind = format!(
        "{RECORDS}
    fn main() effects {{ Console }} {{
        let mut g = grid()
        g.cells[1].v = {{ g = Grid {{ cells: [], ..g }}; 1 }}
    }}"
    );
    assert_eq!(run(&rebind).unwrap_err().code, "SHK-R007");
    let overflow = format!(
        "{RECORDS} fn main() {{ let mut g = grid(); g.origin.v += Int.MAX; g.origin.v += 1 }}"
    );
    let d = run(&overflow).unwrap_err();
    assert_eq!(d.code, "SHK-R001");
}

#[test]
fn field_assignment_and_updates_follow_literal_rules() {
    let checked = "struct Interval { lo: Int, hi: Int, invariant lo <= hi }
        struct Wrap { i: Interval, n: Int }
        fn sample() -> Interval { match Interval.try_from(1, 2) { Ok(i) => i, Err(_) => sample() } }";
    for (body, code) in [
        ("let p = Cell { v: 1, f: 0.0 }; p.v = 2", "SHK-T004"),
        ("let mut p = Cell { v: 1, f: 0.0 }; p.w = 2", "SHK-N001"),
        ("let mut p = Cell { v: 1, f: 0.0 }; p.v = \"x\"", "SHK-T001"),
        ("let mut p = grid(); p.name -= \"x\"", "SHK-T001"),
        ("let mut t = (1, 2); t.0 = \"x\"", "SHK-T001"),
        ("let t = (1, 2); t.0 = 3", "SHK-T004"),
        ("let mut x = 1; x.v = 2", "SHK-T001"),
        (
            "let mut p = grid(); let f = fn() { p.origin.v = 1 }",
            "SHK-T004",
        ),
        ("let mut i = sample(); i.lo = 5", "SHK-T012"),
        (
            "let mut w = Wrap { i: sample(), n: 0 }; w.i.hi = -1",
            "SHK-T012",
        ),
        // An update checks the invariant of the new value (ADR 0166).
        ("let i = Interval { lo: 5, ..sample() }", "SHK-R004"),
        ("let c = Cell { v: 1, v: 2, ..grid().origin }", "SHK-N002"),
        ("let c = Cell { w: 1, ..grid().origin }", "SHK-N001"),
        ("let c = Cell { v: 1, ..grid() }", "SHK-T001"),
        ("let c: Grid = Cell { ..grid().origin }", "SHK-T001"),
    ] {
        let src = format!("{RECORDS}{checked}\nfn main() effects {{ Console }} {{ {body} }}");
        assert_eq!(run(&src).unwrap_err().code, code, "{body}");
    }
    // Writing a checked record inside another record is fine as a whole.
    let src = format!(
        "{RECORDS}{checked}
    fn main() effects {{ Console }} {{
        let mut w = Wrap {{ i: sample(), n: 0 }}
        w.n = 3
        w.i = match Interval.try_from(4, 9) {{ Ok(i) => i, Err(_) => w.i }}
        println(w.i.hi - w.i.lo + w.n)
    }}"
    );
    assert_eq!(run(&src).unwrap(), "8\n");
}

#[test]
fn generic_updates_keep_the_type_and_generators_assign_fields() {
    let src = "struct Pair[A, B] { a: A, b: B }
    generator fn counts() -> Iterator[Pair[Int, String]] {
        let mut p = Pair { a: 0, b: \"n\" }
        for i in 0..<3 {
            p.a += i
            yield p
        }
    }
    fn main() effects { Console } {
        let p = Pair { a: 1, b: \"x\" }
        let q = Pair { b: \"y\", ..p }
        println(q)
        println(counts().map(fn(p: Pair[Int, String]) { p.a }).collect())
    }";
    assert_eq!(run(src).unwrap(), "Pair { a: 1, b: \"y\" }\n[0, 1, 3]\n");
    let changed = "struct Pair[A, B] { a: A, b: B }
    fn main() { let p = Pair { a: 1, b: \"x\" }; let q = Pair { b: 2, ..p } }";
    assert_eq!(run(changed).unwrap_err().code, "SHK-T001");
}

// ADR 0099: the completed syntax runs in the interpreter with the semantics
// every backend shares (see tests/conformance/syntax-completion.shiki).
#[test]
fn labeled_exits_unwind_defers_and_carry_loop_values() {
    let src = "fn main() effects { Console } {
        'a: for i in 0..<3 {
            defer { println(format(\"leave {}\", i)) }
            for j in 0..<3 {
                if j == 1 { continue 'a }
                if i == 2 { break 'a }
                println(i * 10 + j)
            }
        }
        let mut n = 0
        let found = 'outer: loop {
            while true {
                n += 1
                if n == 4 { break 'outer n * 100 }
            }
        }
        println(found)
        // An inner label may shadow an outer one; the innermost wins.
        let mut hits = 0
        'x: for i in 0..<2 {
            'x: for j in 0..<5 { hits += 1
                if j == 1 { break 'x } }
        }
        println(hits)
    }";
    assert_eq!(
        run(src).unwrap(),
        "0\nleave 0\n10\nleave 1\nleave 2\n400\n4\n"
    );
}

#[test]
fn or_patterns_let_else_and_inferred_closures_run() {
    let src = "enum Shape { Circle(Int), Square(Int), Point }
    affine struct Key { id: Int }
    affine enum Slot { Full(Key), Empty }
    fn size(s: Shape) -> Int {
        match s { Shape.Circle(r) | Shape.Square(r) => r, Shape.Point => 0 }
    }
    fn open(s: Slot) -> Int {
        let Slot.Full(k) = s else { return -1 }
        k.id
    }
    fn evens(xs: Array[Option[Int]]) -> Int {
        let mut total = 0
        for x in xs {
            let Some(v) = x else { continue }
            if let 2 | 4 | 6 = v { total += v }
        }
        total
    }
    struct Holder { f: fn(Int) -> Int }
    fn apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int { f(a, b) }
    fn adder() -> fn(Int) -> Int { fn(x) { x + 100 } }
    fn main() effects { Console } {
        println([size(Shape.Circle(2)), size(Shape.Square(3)), size(Shape.Point)])
        println([open(Slot.Full(Key { id: 7 })), open(Slot.Empty)])
        println(evens([Some(2), None, Some(3), Some(4)]))
        println([1, 2, 3].iter().map(fn(x) { x * x }).filter(fn(x) { x > 1 }).collect())
        println([1, 2, 3].iter().fold(0, fn(acc, x) { acc + x }))
        println(apply(fn(a, b) { a * b }, 6, 7))
        let inc: fn(Int) -> Int = fn(x) { x + 1 }
        println(inc(1) + adder()(0))
        let fs: Array[fn(Int) -> Int] = [fn(x) { x }, fn(y) { y + 10 }]
        let h = Holder { f: fn(x) { x * 3 } }
        println((h.f)(fs[1](1)))
        println(\"\"\"
            a
              b
            \"\"\" + r#\"|\\n\"|\"#)
    }";
    assert_eq!(
        run(src).unwrap(),
        "[2, 3, 0]\n[7, -1]\n6\n[4, 9]\n6\n42\n102\n33\na\n  b|\\n\"|\n"
    );
}

#[test]
fn constants_are_literals_in_expressions_and_patterns() {
    let src = "const LIMIT: Int = 3 * WIDTH
    const WIDTH: Int = 4
    const NAME: String = \"shiki\"
    const RATE: F64 = 0.5
    const MASK: Int = (1 << WIDTH) - 1
    fn label(n: Int) -> String {
        match n { LIMIT => \"limit\", 0 | WIDTH => \"edge\", _ => \"other\" }
    }
    fn main() effects { Console } {
        println([label(12), label(4), label(0), label(5)])
        println(format(\"{} {} {} {}\", LIMIT, NAME, RATE * 4.0, MASK))
        let LIMIT = 1
        println(LIMIT)
    }";
    assert_eq!(
        run(src).unwrap(),
        "[\"limit\", \"edge\", \"edge\", \"other\"]\n12 shiki 2 15\n1\n"
    );
}

#[test]
fn nested_closures_infer_through_annotated_and_nullary_outer_closures() {
    let src = "const LIMIT: Int = 3
    fn f(n: Int) -> Int {
        let LIMIT = 0
        match n { LIMIT => 1, _ => LIMIT + 2 }
    }
    fn main() effects { Console } {
        let mk: fn(Int) -> fn(Int) -> Int = fn(a: Int) { fn(b) { a + b } }
        let zero: fn() -> fn(Int) -> Int = fn() { fn(x) { x + 1 } }
        println([mk(40)(2), zero()(41)])
        println([f(3), f(0)])
        println(\"\"\"  hi\"\"\" + \"|\")
    }";
    assert_eq!(run(src).unwrap(), "[42, 42]\n[1, 2]\n  hi|\n");
}

#[test]
fn long_flat_operator_chains_parse_check_and_run() {
    // Each operator of a left-associative chain adds a tree level; 10,000
    // terms stay within the syntax height limit (ADR 0117). The checker
    // and evaluator walk the tree, so run on a stack as large as the CLI's.
    let ints = vec!["1"; 10_000].join(" + ");
    let words = vec!["\"ab\""; 3_000].join(" + ");
    let tests = vec!["x > 0"; 2_000].join(" && ");
    let source = format!(
        "fn main() effects {{ Console }} {{\n  let x = {ints}\n  println(x)\n  println(({words}).len())\n  println({tests})\n}}"
    );
    let too_tall = format!(
        "fn main() {{ let x = {} }}",
        vec!["1"; shiki_syntax::SYNTAX_HEIGHT_LIMIT + 1].join(" + ")
    );
    let nested = format!(
        "fn main() {{ let x = {}1{} }}",
        "(".repeat(200),
        ")".repeat(200)
    );
    let (out, tall, deep) = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            (
                run(&source).unwrap(),
                parse(&too_tall).unwrap_err().message,
                parse(&nested).unwrap_err().message,
            )
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(out, "10000\n6000\ntrue\n");
    assert_eq!(tall, "syntax tree depth limit exceeded");
    assert_eq!(deep, "syntax nesting limit exceeded");
}
