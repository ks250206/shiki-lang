use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let source = format!(
        "
        fn positive(x: Int) -> Bool {{ x > 0 }}
        fn add(x: Int, y: Int) -> Int {{ x + y }}
        fn reciprocal(x: Int) -> Int {{ 12 / x }}
        fn parse(s: String) -> Option[Int] {{ s.to_int() }}
        fn step(total: Int, x: Int) -> Result[Int, String] {{
            if x < 0 {{ Err(\"negative\") }} else {{ Ok(total + x) }}
        }}
        fn main() effects {{ Console }} {{ {body} }}
    "
    );
    let p = parse(&source)?;
    let mut output = vec![];
    check(&p)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn reusable_lazy_stages_keep_their_order() {
    let out = run(r#"
        let raw = ["0","-1","4","bad","-2","8"]
        let it = raw.iter().filter_map(parse).skip_while(fn(n: Int) { n <= 0 })
        println(it.collect())
        println(it.first())
        println(it.last())
        println(it.skip(1).count())
        println(it.take_while(positive).collect())
        println(it.enumerate().skip(1).first())
        println(it.skip(1).enumerate().first())
        println(it.position(fn(n: Int) { n < 0 }))
        println(it.find(fn(n: Int) { n < 0 }))
        println(it.reduce(fn(a: Int, b: Int) { a - b }))
        println(it.take(Int.MAX).skip(Int.MAX).first())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "[4, -2, 8]\nSome(4)\nSome(8)\n2\n[4]\nSome((1, -2))\nSome((0, -2))\nSome(1)\nSome(-2)\nSome(-2)\nNone\n"
    );
}

#[test]
fn short_circuiting_skips_traps_in_later_elements() {
    let out = run(r#"
        let it = [2,-3,0].iter().map(reciprocal)
        println(it.first())
        println(it.any(positive))
        println(it.all(positive))
        println(it.find(positive))
        println(it.position(positive))
        println(it.find_map(fn(n: Int) { Some(n.to_string()) }))
        println(it.take_while(positive).collect())
        println(it.try_fold(0,step))
        println(it.take(1).filter(fn(n:Int) { false }).first())
        println((1..=Int.MAX).find(fn(n: Int) { n == 7 }))
        println([1,0].iter().skip_while(fn(n:Int) { reciprocal(n) < 0 }).count())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "Some(6)\ntrue\nfalse\nSome(6)\nSome(0)\nSome(\"6\")\n[6]\nErr(\"negative\")\nNone\nSome(7)\n2\n"
    );
    assert_eq!(
        run("println([0].iter().map(reciprocal).skip(1).count())")
            .unwrap_err()
            .code,
        "SHK-R002"
    );
}

#[test]
fn empty_input_and_distinct_accumulator_and_error_types() {
    let out = run(r#"
        let it = (0..<0)
        println(it.any(positive))
        println(it.all(positive))
        println(it.find(positive))
        println(it.position(positive))
        println(it.first())
        println(it.last())
        println(it.reduce(add))
        println(it.try_fold(7,step))
        println(it.count())
        let r: Result[String, Int] = (1..=3).try_fold("",fn(s: String, n: Int) { Ok(s + n.to_string()) })
        println(r)
        println(["a","b"].iter().find_map(parse))
    "#).unwrap();
    assert_eq!(
        out,
        "false\ntrue\nNone\nNone\nNone\nNone\nNone\nOk(7)\n0\nOk(\"123\")\nNone\n"
    );
}

#[test]
fn callback_shapes_and_counts_are_checked() {
    for expr in [
        "filter_map(positive)",
        "find_map(positive)",
        "take_while(reciprocal)",
        "skip_while(reciprocal)",
        "position(add)",
        "any(reciprocal)",
        "reduce(positive)",
        "try_fold(0,add)",
        "all(parse)",
        "find(parse)",
    ] {
        assert_eq!(
            run(&format!("let x = (1..=2).{expr}")).unwrap_err().code,
            "SHK-T001",
            "{expr}"
        );
    }
    for name in ["take", "skip"] {
        assert_eq!(
            run(&format!("let x = (1..=2).{name}(-1)"))
                .unwrap_err()
                .code,
            "SHK-R007"
        );
    }
}

fn program(src: &str) -> Fallible<String> {
    let source = parse(src)?;
    let mut out = Vec::new();
    check(&source)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn stable_sorts_and_first_extreme_keep_the_original_rows() {
    let output = program(
        r#"
        struct Sample { id: String, v: F64 }
        fn key(r: Sample) -> F64 { r.v }
        fn label(r: Sample) -> String { r.id }
        fn cmp(a: Sample, b: Sample) -> Int {
            if a.v < b.v { -30 } else if a.v > b.v { 7 } else { 0 }
        }
        fn main() effects { Console } {
            let items = [Sample {id:"A",v:2.0}, Sample {id:"B",v:1.0},
                         Sample {id:"C",v:2.0}, Sample {id:"D",v:1.0}]
            println(items.sort_by_key(key).iter().map(label).collect())
            println(items.sort_by(cmp).iter().map(label).collect())
            println(items.iter().map(label).collect())
            assert items.iter().max_by_key(key) == Some(items[0])
            assert items.iter().min_by_key(key) == Some(items[1])
            assert items.sort_by(fn(a: Sample,b: Sample) { 0 }) == items
            let none: Array[Sample] = []
            assert none.sort_by_key(key) == none && none.sort_by(cmp) == none
            assert none.iter().min_by_key(key).is_none() && none.iter().max_by_key(key).is_none()
        }
    "#,
    )
    .unwrap();
    assert_eq!(
        output,
        "[\"B\", \"D\", \"A\", \"C\"]\n[\"B\", \"D\", \"A\", \"C\"]\n[\"A\", \"B\", \"C\", \"D\"]\n"
    );
}

#[test]
fn nan_sorts_last_for_either_sign_and_never_equals_itself() {
    let out = run(r#"
        let nan = 0.0 / 0.0
        let xs = [-nan, 1.0, 0.0, -0.0, nan, -2.0]
        println(xs.sorted())
        println(xs.iter().min())
        println(xs.iter().max())
        let indices = [0,1,2,3,4,5]
        println(indices.sort_by_key(fn(i: Int) { xs[i] }))
        println(indices.iter().max_by_key(fn(i: Int) { xs[i] }))
        println(xs.unique())
        assert !xs.contains(nan) && xs.index_of(nan).is_none()
        assert xs.index_of(-0.0) == Some(2)
    "#)
    .unwrap();
    assert_eq!(
        out,
        "[-2, -0, 0, 1, NaN, NaN]\nSome(-2)\nSome(NaN)\n[5, 3, 2, 1, 0, 4]\nSome(0)\n[NaN, 1, 0, NaN, -2]\n"
    );
}

#[test]
fn typed_numeric_identities_and_checked_reductions() {
    let out = run(r#"
        let it = (1..<1)
        let floats: Array[F64] = []
        let narrow: Array[F32] = []
        let bytes: Array[U8] = []
        assert floats.iter().sum() + 0.25 == 0.25
        assert floats.iter().product() * 2.5 == 2.5
        assert narrow.iter().sum() == 0.0f32
        assert bytes.iter().product() == 1u8
        println((it.sum(), it.product(), it.min(), it.max(), it.nth(0)))
        println(((1..=5).sum(), (1..=5).product(), [1.25,2.0].iter().product()))
        println((["z","a"].iter().min(), [false,true].iter().max()))
        assert [16777216.0f32, 1.0f32, -16777216.0f32].iter().sum() == 0.0f32
    "#)
    .unwrap();
    assert_eq!(
        out,
        "(0, 1, None, None, None)\n(15, 120, 2.5)\n(Some(\"a\"), Some(true))\n"
    );
    for body in ["[Int.MAX,1].iter().sum()", "[128u8,2u8].iter().product()"] {
        assert_eq!(
            run(&format!("let _ = {body}")).unwrap_err().code,
            "SHK-R001"
        );
    }
}

#[test]
fn lazy_branches_resume_only_on_demand_and_are_reusable() {
    let output = run(r#"
        let bad = [0].iter().map(reciprocal)
        let first = [2,3].iter().map(reciprocal)
        assert first.chain(bad).nth(1) == Some(4)
        assert bad.zip((1..<1)).count() == 0
        assert bad.zip((1..=5).take(0)).first().is_none()
        assert [3,0].iter().map(reciprocal).zip(first.take(1)).count() == 1
        assert bad.rev().take(0).count() == 0
        assert [0,2].iter().map(reciprocal).rev().first() == Some(6)
        let combined = (1..=Int.MAX).flat_map(fn(n: Int) { [n,n+10].iter() })
        println(combined.take(5).collect())
        println(combined.step_by(2).take(4).collect())
        println(combined.take(3).rev().collect())
        println(first.flat_map(fn(n: Int) { [n,0].iter().map(reciprocal) }).first())
        println((0..<3).flat_map(fn(n: Int) { (0..<n) }).collect())
        println(first.flat_map(fn(n: Int) { [n,n] }).collect())
        assert (0..=3).step_by(Int.MAX).count() == 1
        assert first.nth(Int.MAX).is_none()
    "#)
    .unwrap();
    assert_eq!(
        output,
        "[1, 11, 2, 12, 3]\n[1, 2, 3, 4]\n[2, 11, 1]\nSome(2)\n[0, 0, 1]\n[6, 6, 4, 4]\n"
    );
}

#[test]
fn short_circuit_closes_both_nested_generators() {
    for expression in [
        "checked(1).zip(checked(2)).first()",
        "checked(1).flat_map(checked).first()",
    ] {
        let code = format!(
            r#"
            generator fn checked(n: Int) -> Iterator[Int] {{
                defer {{ assert n != 2 }}
                yield n + 1
                assert false
            }}
            fn main() {{ let _ = {expression} }}
        "#
        );
        let err = program(&code).unwrap_err();
        assert_eq!(err.code, "SHK-R003");
        assert!(err.span.start < code.find("yield").unwrap(), "{err:?}");
    }
}

#[test]
fn array_operations_are_structural_and_map_entries_follow_keys() {
    let out = run(r#"
        let xs = [[1],[1],[2],[1]]
        assert xs.contains([2]) && xs.index_of([1]) == Some(0)
        assert xs.index_of([8]).is_none()
        assert xs.dedup() == [[1],[2],[1]] && xs.unique() == [[1],[2]]
        let empty: Array[Int] = []
        assert empty.chunks(2).is_empty() && empty.windows(1).is_empty()
        assert empty.iter().zip(empty.iter()).collect().is_empty()
        let ns = [1,2,3,4,5]
        println(ns.windows(3))
        println(ns.chunks(2))
        println(ns.reverse().concat([6]).extend([7]))
        assert ns.chunks(Int.MAX) == [ns] && ns.windows(Int.MAX).is_empty()
        let m: Map[String,Int] = Map.new()
        assert m.entries().first().is_none()
        let data = m.insert("c",3).insert("a",1).insert("b",2)
        for (k,v) in data.entries() { println((k,v)) }
        for key in data { print(key) }
    "#)
    .unwrap();
    assert_eq!(
        out,
        "[[1, 2, 3], [2, 3, 4], [3, 4, 5]]\n[[1, 2], [3, 4], [5]]\n[5, 4, 3, 2, 1, 6, 7]\n(\"a\", 1)\n(\"b\", 2)\n(\"c\", 3)\nabc"
    );
}

#[test]
fn invalid_key_types_counts_and_comparator_traps_are_diagnostics() {
    // Arrays and options of ordered keys are ordered keys (ADR 0115).
    for call in [
        "[1].sort_by_key(fn(x: Int) { [x] })",
        "[1].iter().max_by_key(fn(x: Int) { Some(x) })",
        "[[1]].iter().min()",
    ] {
        assert!(run(&format!("let _ = {call}")).is_ok(), "{call}");
    }
    for call in [
        "[1].sort_by(positive)",
        "[1].sort_by_key(fn(x: Int) { [positive] })",
        "[true].iter().sum()",
        "[add].unique()",
        "[positive].contains(positive)",
        "[1].iter().chain([true].iter())",
        "[1].iter().flat_map(positive)",
    ] {
        assert_eq!(
            run(&format!("let _ = {call}")).unwrap_err().code,
            "SHK-T001",
            "{call}"
        );
    }
    for call in [
        "chunks(-1)",
        "chunks(0)",
        "windows(0)",
        "iter().step_by(0)",
        "iter().step_by(-1)",
        "iter().nth(-1)",
    ] {
        assert_eq!(
            run(&format!("let _ = [1].{call}")).unwrap_err().code,
            "SHK-R007",
            "{call}"
        );
    }
    for call in [
        "sort_by_key(reciprocal)",
        "sort_by(fn(a:Int,b:Int) { a / b })",
    ] {
        assert_eq!(
            run(&format!("let _ = [1,0].{call}")).unwrap_err().code,
            "SHK-R002"
        );
    }
}

#[test]
fn conformance_fixture_covers_the_portable_iterator_surface() {
    assert_eq!(
        program(include_str!(
            "../../../tests/conformance/iterator-collections.shiki"
        ))
        .unwrap(),
        include_str!("../../../tests/conformance/iterator-collections.stdout")
    );
}

#[test]
fn deep_chains_are_bounded_even_when_a_callback_builds_fresh_recipes() {
    assert_eq!(
        run(r#"
        let mut xs = [1].iter()
        for i in 0..<500 { xs = xs.chain(0..<0) }
        println(xs.first())
    "#)
        .unwrap(),
        "Some(1)\n"
    );
    let error = program(
        r#"
        fn nested(n: Int) -> Iterator[Int] { [n].iter().flat_map(nested) }
        fn main() { let _ = nested(1).first() }
    "#,
    )
    .unwrap_err();
    assert_eq!(error.code, "SHK-R005");
}

#[test]
fn array_parity_fixture_agrees_with_its_golden_output() {
    assert_eq!(
        program(include_str!(
            "../../../tests/conformance/array-iterator-parity.shiki"
        ))
        .unwrap(),
        include_str!("../../../tests/conformance/array-iterator-parity.stdout")
    );
}

#[test]
fn array_take_and_skip_are_bounded_eager_copies() {
    assert_eq!(
        run(r#"
        let xs = [4, 5, 6]
        println((xs.take(2), xs.skip(2), xs.take(0), xs.skip(3), xs.take(Int.MAX), xs.skip(Int.MAX)))
        println((["a", "b"].skip(1), [[1], [2]].take(1), [0.5].skip(0)))
        let e: Array[Int] = []
        println((e.take(1), e.skip(1)))
        assert xs.skip(1).take(1) == xs.iter().skip(1).take(1).collect()
        println(xs)
    "#)
        .unwrap(),
        "([4, 5], [6], [], [], [4, 5, 6], [])\n([\"b\"], [[1]], [0.5])\n([], [])\n[4, 5, 6]\n"
    );
    // Same fail-closed count rule as Iterator.take/skip, after the receiver.
    for (call, message) in [
        ("[1].take(-1)", "invalid take count"),
        ("[1].skip(Int.MIN)", "invalid skip count"),
        ("[\"a\"].take(-1)", "invalid take count"),
        ("[1].iter().take(-1)", "invalid take count"),
    ] {
        let error = run(&format!("let _ = {call}")).unwrap_err();
        assert_eq!((error.code, error.message.as_str()), ("SHK-R007", message));
    }
}

#[test]
fn wrong_side_methods_name_the_explicit_conversion() {
    let diagnose = |call: &str| {
        let source =
            format!("fn main() {{ let xs = [3, 1, 2]; let it = xs.iter(); let _ = {call} }}");
        let error = check(&parse(&source).unwrap()).err().unwrap();
        assert_eq!(error.code, "SHK-T001", "{call}");
        error.message
    };
    for (call, expected) in [
        ("it.len()", "use .count() to traverse it, or .collect()"),
        ("it.sorted()", "call .collect() first"),
        ("it.sort_by_key(fn(x: Int) { x })", "call .collect() first"),
        (
            "it.sort_by(fn(a: Int, b: Int) { a - b })",
            "call .collect() first",
        ),
        ("it.windows(2)", "call .collect() first"),
        ("it.chunks(2)", "call .collect() first"),
        ("it.dedup()", "call .collect() first"),
        ("it.get(0)", "use .nth(i)"),
        ("it[0]", "use .nth(i), or .collect()"),
        ("it.is_empty()", ".first().is_none()"),
        ("it.reverse()", "use .rev()"),
        ("it.contains(1)", ".any(fn(x: Int) { x == item })"),
        ("it.index_of(1)", ".position(fn(x: Int) { x == item })"),
        ("it.concat(it)", ".chain(other)"),
        ("it.iter()", "remove .iter()"),
        (
            "xs.map(fn(x: Int) { x })",
            "call .iter() first, then .collect()",
        ),
        (
            "xs.filter(fn(x: Int) { x > 1 })",
            "call .iter() first, then .collect()",
        ),
        ("xs.enumerate()", "call .iter() first, then .collect()"),
        ("xs.step_by(2)", "call .iter() first, then .collect()"),
        ("xs.take_while(fn(x: Int) { x > 1 })", "call .iter() first"),
        ("xs.sum()", "sum is an Iterator method; call .iter() first"),
        (
            "xs.fold(0, fn(a: Int, x: Int) { a + x })",
            "call .iter() first",
        ),
        ("xs.any(fn(x: Int) { x > 1 })", "call .iter() first"),
        ("xs.min()", "call .iter() first"),
        (
            "xs.rev()",
            "use .reverse() for a reversed Array, or .iter().rev()",
        ),
        ("xs.count()", "use .len()"),
        ("xs.nth(0)", "use .get(i)"),
        ("xs.collect()", "remove .collect()"),
    ] {
        let message = diagnose(call);
        assert!(message.contains(expected), "{call}: {message}");
    }
    // Methods neither side defines keep the generic diagnostic.
    assert_eq!(
        diagnose("xs.frobnicate()"),
        "no method 'frobnicate' on Array[Int]"
    );
    assert_eq!(
        diagnose("[\"a\"].sum()"),
        "no method 'sum' on Array[String]"
    );
}

#[test]
fn skip_step_by_and_nth_jump_over_integer_ranges() {
    // Each line would visit 2^63 or 10^9 integers without the jump.
    let out = run(r#"
        println((0..=Int.MAX).step_by(Int.MAX).collect())
        println((Int.MIN..=Int.MAX).step_by(Int.MAX).collect())
        println((0..<1000000000).skip(999999997).collect())
        println((0..=Int.MAX).nth(Int.MAX))
        println((0..=Int.MAX).skip(Int.MAX).step_by(2).count())
        println((0..<10).skip(3).step_by(3).collect())
        println((0..<10).skip(3).step_by(3).rev().collect())
        println((0..<10).step_by(4).skip(1).collect())
        println((0..<10).skip(20).collect())
        println((0..<10).skip(2).sum())
        println((5..<10).nth(2))
        println((5..<10).nth(9))
        println((-5..=5).step_by(5).map(fn(x: Int) { x * 2 }).collect())
        let evens = (0..<10).step_by(2)
        println(evens.count())
        println(evens.collect())
        // All 2^64 integers, one more than the jump's u64 count holds.
        println((Int.MIN..=Int.MAX).step_by(1).rev().take(1).collect())
        println((Int.MIN..=Int.MAX).skip(0).rev().take(1).collect())
    "#)
    .unwrap();
    assert_eq!(
        out,
        "[0, 9223372036854775807]\n[-9223372036854775808, -1, 9223372036854775806]\n\
         [999999997, 999999998, 999999999]\nSome(9223372036854775807)\n1\n[3, 6, 9]\n\
         [9, 6, 3]\n[4, 8]\n[]\n44\nSome(7)\nNone\n[-10, 0, 10]\n5\n[0, 2, 4, 6, 8]\n\
         [9223372036854775807]\n[9223372036854775807]\n"
    );
}
