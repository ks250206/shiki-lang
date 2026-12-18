//! Sorting helpers (ADR 0091): binary search, partition, consecutive groups,
//! bounded top/bottom k, and ordered keys built from tuples and Reverse.
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn main(body: &str) -> Fallible<String> {
    run(&format!(
        "import std.order\nfn main() effects {{ Console }} {{\n{body}\n}}"
    ))
}

fn error(body: &str) -> Diagnostic {
    main(body).unwrap_err()
}

#[test]
fn conformance_fixture_agrees_with_its_golden_output() {
    assert_eq!(
        run(include_str!(
            "../../../tests/conformance/sorting-helpers.shiki"
        ))
        .unwrap(),
        include_str!("../../../tests/conformance/sorting-helpers.stdout")
    );
}

#[test]
fn negative_counts_fail_closed_like_take() {
    for (call, message) in [
        ("[1].top_k(-1)", "invalid top_k count"),
        ("[1].bottom_k(Int.MIN)", "invalid bottom_k count"),
        (
            "[1].top_k_by_key(-1, fn(x: Int) { x })",
            "invalid top_k_by_key count",
        ),
        ("[1].iter().bottom_k(-2)", "invalid bottom_k count"),
        (
            "(0..<3).bottom_k_by_key(-1, fn(x: Int) { x })",
            "invalid bottom_k_by_key count",
        ),
    ] {
        let e = error(&format!("let _ = {call}"));
        assert_eq!(
            (e.code, e.message.as_str()),
            ("SHK-R007", message),
            "{call}"
        );
    }
}

#[test]
fn zero_k_reads_no_input_and_calls_no_key() {
    assert_eq!(
        main(
            r#"
            let trap = fn(x: Int) { 1 / (x - x) }
            println(([1, 2].top_k_by_key(0, trap), [3].bottom_k_by_key(0, trap)))
            println((0..<5).map(trap).top_k(0))
            println([1, 2].top_k(Int.MAX))
            "#
        )
        .unwrap(),
        "([], [])\n[]\n[2, 1]\n"
    );
}

#[test]
fn binary_search_probes_only_logarithmically_many_keys() {
    // Only the probed midpoints call the key function: index 0 is never
    // probed while looking for a larger key, so its trap never fires.
    assert_eq!(
        main(
            r#"
            let xs = [0, 1, 2, 3, 4, 5, 6, 7]
            println(xs.binary_search_by_key(6, fn(x: Int) { 6 / x * x }))
            let e: Array[Int] = []
            println(e.binary_search_by_key(1, fn(x: Int) { 1 / 0 }))
            "#
        )
        .unwrap(),
        "Ok(6)\nErr(0)\n"
    );
    assert_eq!(
        error("let _ = [0, 1, 2].binary_search_by_key(0, fn(x: Int) { 1 / x })").code,
        "SHK-R002"
    );
}

#[test]
fn results_match_the_sort_they_replace() {
    // Pseudo-random keys with many ties exercise the heap's tie-breaking.
    assert_eq!(
        main(
            r#"
            let mut xs: Array[(Int, Int)] = []
            for i in 0..<4000 { xs = xs.push(((i * 7919) % 97, i)) }
            let key = fn(p: (Int, Int)) { p.0 }
            for k in [0, 1, 5, 96, 97, 1000, 4000, 5000] {
              assert xs.bottom_k_by_key(k, key) == xs.sort_by_key(key).take(k)
              assert xs.top_k_by_key(k, key) == xs.sort_by_key(fn(p: (Int, Int)) { order.Reverse(p.0) }).take(k)
              assert xs.iter().top_k_by_key(k, key) == xs.top_k_by_key(k, key)
              assert xs.bottom_k(k) == xs.sorted().take(k)
            }
            let s = xs.sort_by_key(key)
            for target in [-1, 0, 50, 96, 97] {
              let at = match s.binary_search_by_key(target, key) { Ok(i) => i, Err(i) => i }
              assert at == s.iter().position(fn(p: (Int, Int)) { p.0 >= target }).unwrap_or(s.len())
            }
            println("ok")
            "#
        )
        .unwrap(),
        "ok\n"
    );
}

#[test]
fn ordered_keys_are_checked_statically() {
    let check_error = |body: &str| {
        let e = error(body);
        assert_eq!(e.code, "SHK-T001", "{body}: {}", e.message);
        e.message
    };
    for (body, expected) in [
        (
            "let _ = [[Set.new().insert(1)]].top_k(1)",
            "Array[Set[Int]] does not implement Ord, which 'top_k' needs",
        ),
        (
            "let _ = [Set.new().insert(1)].binary_search(Set.new())",
            "Set[Int] does not implement Ord, which 'binary_search' needs",
        ),
        (
            "let _ = [1].sort_by_key(fn(x: Int) { (x, [Set.new().insert(x)]) })",
            "(Int, Array[Set[Int]]) does not implement Ord, which 'sort_by_key' needs",
        ),
        (
            "let _ = [1].iter().max_by_key(fn(x: Int) { order.Reverse(Some(Set.new().insert(x))) })",
            "does not implement Ord, which 'max_by_key' needs",
        ),
        (
            "let _ = [1].iter().binary_search(1)",
            "needs random access to a sorted Array; call .collect() first",
        ),
        // `<` compares tuples of comparable fields (ADR 0115), never Set.
        (
            "let _ = (1, Set.new().insert(1)) < (1, Set.new())",
            "operator '<' is not defined",
        ),
    ] {
        let message = check_error(body);
        assert!(message.contains(expected), "{body}: {message}");
    }
    // Arrays and options of ordered keys are ordered keys (ADR 0115).
    assert_eq!(
        main(
            "println([[2], [1, 5], [1]].top_k(2))
            println([[1], [1, 5], [2]].binary_search([1, 5]))
            println([3, 1].sort_by_key(fn(x: Int) { (Some(x), [x]) }))
            println((1, 2) < (1, 3))"
        )
        .unwrap(),
        "[[2], [1, 5]]\nOk(1)\n[1, 3]\ntrue\n"
    );
    // group_by_key compares keys with `==`.
    let e = error("let _ = [1].group_by_key(fn(x: Int) { fn(y: Int) { x + y } })");
    assert!(e.message.contains("equality"), "{}", e.message);

    // Deferred ordered-key checks catch unordered elements resolved after the call.
    for deferred in [
        "let xs = [None, None]\nlet r = xs.top_k(1)\nlet _: Array[Option[Set[Int]]] = r",
        "let xs = [(1, []), (1, [])]\nlet r = xs.binary_search((1, []))\nlet _: Array[(Int, Array[Set[Int]])] = xs",
        "let xs = [None, None]\nlet r = xs.bottom_k(1)\nlet _: Array[Option[Set[Int]]] = r",
    ] {
        let e = error(deferred);
        assert_eq!(e.code, "SHK-T001", "{deferred}: {}", e.message);
    }
    let bad_empty =
        shiki_syntax::parse("fn bad() -> Array[Set[Int]] { [].top_k(1) }\nfn main() {}").unwrap();
    let e = shiki_interpreter::check(&bad_empty).err().unwrap();
    assert_eq!(e.code, "SHK-T001", "{}", e.message);

    // Local user-defined Reverse is NOT treated as std.order.Reverse.
    let local_rev = shiki_syntax::parse(
        "enum Reverse[T] { Reverse(T) }\nfn main() { let _ = [Reverse(1)].top_k(1) }",
    )
    .unwrap();
    let e = shiki_interpreter::check(&local_rev).err().unwrap();
    assert_eq!(e.code, "SHK-T001", "{}", e.message);
}

#[test]
fn reverse_floats_nested_and_edge_cases() {
    assert!(shiki_syntax::is_reverse("std::order::Reverse"));
    assert!(shiki_syntax::is_reverse("#1::std::order::Reverse"));
    assert!(!shiki_syntax::is_reverse("Reverse"));
    assert!(!shiki_syntax::is_reverse("#x::std::order::Reverse"));

    let out = main(
        r#"
        let nan = 0.0 / 0.0
        let fs = [1.0, -0.0, nan, 0.0, -1.0]
        let rev = fs.sort_by_key(fn(x: F64) { order.Reverse(x) })
        assert rev[0] != rev[0]
        assert rev[1] == 1.0
        assert (1.0 / rev[2]) > 0.0
        assert (1.0 / rev[3]) < 0.0
        assert rev[4] == -1.0

        // Nested Reverse inside tuple inside Reverse.
        let pairs = [(1, 10), (1, 20), (2, 10), (2, 20)]
        assert pairs.sort_by_key(fn(p: (Int, Int)) { order.Reverse((p.0, order.Reverse(p.1))) }) == [(2, 10), (2, 20), (1, 10), (1, 20)]

        // Single-element binary_search: before, hit, after.
        assert [10].binary_search(5) == Err(0)
        assert [10].binary_search(10) == Ok(0)
        assert [10].binary_search(15) == Err(1)

        // Non-scalar tuple keys in group_by_key.
        let grouped = [(1, "a", 10), (1, "a", 20), (1, "b", 30)].group_by_key(fn(x: (Int, String, Int)) { (x.0, x.1) })
        assert grouped.len() == 2
        assert grouped[0].1.len() == 2
        assert grouped[1].1.len() == 1
        println("ok")
    "#,
    )
    .unwrap();
    assert_eq!(out, "ok\n");

    // Truly infinite generator with top_k(0) terminates without pulling any element.
    let inf = run(r#"
        generator fn naturals() -> Iterator[Int] {
          let mut i = 0
          while true {
            yield i
            i += 1
          }
        }
        fn main() effects { Console } {
          assert naturals().top_k(0) == []
          assert naturals().bottom_k(0) == []
          println("ok")
        }
    "#)
    .unwrap();
    assert_eq!(inf, "ok\n");
}
