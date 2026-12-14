//! Bitwise complement, bit methods and fixed-width integer literals (#135).
use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let src = format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    let program = parse(&src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn error(body: &str) -> (&'static str, String) {
    let d = run(body).unwrap_err();
    (d.code, d.message)
}

// Compare every method with Rust's own integer operations at each width,
// including the modular rotation of negative and oversized counts.
macro_rules! agree_with_rust {
    ($($t:ty => $ty:literal, $suffix:literal;)+) => {$(
        let samples: [$t; 6] = [0, 1, <$t>::MIN, <$t>::MAX, 0x5au8 as $t, (0x81u8 as $t).wrapping_mul(3)];
        let width = <$t>::BITS as i64;
        let mut body = String::new();
        let mut expected = String::new();
        for x in samples {
            let v = format!("({x}{})", $suffix);
            for n in [-1i64, 0, 1, 3, width - 1, width, width + 5, -width - 2, i64::MIN, i64::MAX] {
                let k = n.rem_euclid(width) as u32;
                body.push_str(&format!(
                    "println(({v}.rotate_left({n}), {v}.rotate_right({n})))\n"
                ));
                expected.push_str(&format!("({}, {})\n", x.rotate_left(k), x.rotate_right(k)));
            }
            body.push_str(&format!(
                "println((~{v}, {v}.count_ones(), {v}.count_zeros(), {v}.leading_zeros(), {v}.trailing_zeros(), {v}.swap_bytes()))\n"
            ));
            expected.push_str(&format!(
                "({}, {}, {}, {}, {}, {})\n",
                !x,
                x.count_ones(),
                x.count_zeros(),
                x.leading_zeros(),
                x.trailing_zeros(),
                x.swap_bytes()
            ));
            for i in [0, 1, width / 2, width - 1] {
                let mask: $t = 1 << i;
                body.push_str(&format!(
                    "println(({v}.bit({i}), {v}.with_bit({i}, true), {v}.with_bit({i}, false)))\n"
                ));
                expected.push_str(&format!(
                    "({}, {}, {})\n",
                    x & mask != 0,
                    x | mask,
                    x & !mask
                ));
            }
        }
        assert_eq!(run(&body).unwrap(), expected, "{}", $ty);
        for index in ["-1".to_owned(), width.to_string(), "Int.MAX".into(), "Int.MIN".into()] {
            for call in [format!("bit({index})"), format!("with_bit({index}, true)")] {
                assert_eq!(
                    error(&format!("println(1{}.{call})", $suffix)),
                    ("SHK-R001", "bit index out of range".into()),
                    "{} {call}",
                    $ty
                );
            }
        }
    )+};
}

#[test]
fn bit_methods_match_the_twos_complement_width() {
    agree_with_rust! {
        i8 => "I8", "i8";
        i16 => "I16", "i16";
        i32 => "I32", "i32";
        i64 => "Int", "";
        i128 => "I128", "i128";
        u8 => "U8", "u8";
        u16 => "U16", "u16";
        u32 => "U32", "u32";
        u64 => "U64", "u64";
        u128 => "U128", "u128";
    }
}

#[test]
fn complement_requires_an_integer() {
    assert_eq!(
        run("println((~0, ~255u8, ~I8.MIN, ~~7u16))").unwrap(),
        "(-1, 0, 127, 7)\n"
    );
    for operand in ["true", "1.5", "'a'", "\"x\"", "1.0f32"] {
        let (code, message) = error(&format!("println(~{operand})"));
        assert_eq!(code, "SHK-T001", "{operand}");
        assert!(
            message.starts_with("operator '~' is not defined for"),
            "{message}"
        );
    }
    // `!` stays Bool-only.
    assert_eq!(error("println(!1)").0, "SHK-T001");
}

#[test]
fn unsuffixed_literals_take_an_expected_fixed_width() {
    let out = run(r#"
        let b: U8 = 200
        let i8min: I8 = -128
        let i16min: I16 = -32768
        let i32min: I32 = -2147483648
        let wide: I128 = -9223372036854775808
        let top: U64 = 18446744073709551615u64
        let xs: Array[U8] = [0, 255]
        let nested: Array[Array[U16]] = [[65535], []]
        let mut acc: U32 = 1
        acc = 4294967295
        let picked: I8 = if b > 100u8 { -1 } else { 1 }
        let matched: U8 = match picked { -1i8 => 255, _ => 0 }
        let mask: U8 = ~0x0f
        let f = fn(x: U16) -> U16 { x }
        println((b, i8min, i16min, i32min, wide, top))
        println((xs, nested, acc, picked, matched, mask, f(65535)))
        println((b.wrapping_add(100), b.checked_add(56), b.saturating_add(100)))
        assert b == 200u8 && i8min == I8.MIN && i16min == I16.MIN && i32min == I32.MIN
    "#)
    .unwrap();
    assert_eq!(
        out,
        "(200, -128, -32768, -2147483648, -9223372036854775808, 18446744073709551615)\n\
         ([0, 255], [[65535], []], 4294967295, -1, 255, 240, 65535)\n\
         (44, None, 255)\n"
    );
    for (body, message) in [
        (
            "let b: U8 = 256",
            "integer literal 256 is out of range for U8 (0..=255)",
        ),
        (
            "let b: U8 = -1",
            "integer literal -1 is out of range for U8 (0..=255)",
        ),
        (
            "let x: I8 = 128",
            "integer literal 128 is out of range for I8 (-128..=127)",
        ),
        (
            "let x: I8 = -129",
            "integer literal -129 is out of range for I8 (-128..=127)",
        ),
        (
            "let x: I16 = 32768",
            "integer literal 32768 is out of range for I16 (-32768..=32767)",
        ),
        (
            "let x: I32 = -2147483649",
            "integer literal -2147483649 is out of range for I32 (-2147483648..=2147483647)",
        ),
        (
            "let x: U64 = -1",
            "integer literal -1 is out of range for U64 (0..=18446744073709551615)",
        ),
        (
            "let xs: Array[U8] = [1, 300]",
            "integer literal 300 is out of range for U8 (0..=255)",
        ),
        (
            "let m: U8 = ~256",
            "integer literal 256 is out of range for U8 (0..=255)",
        ),
        (
            "println(1u8.wrapping_add(256))",
            "integer literal 256 is out of range for U8 (0..=255)",
        ),
        // Expressions of literals keep the Int type.
        ("let b: U8 = 1 + 2", "expected U8, found Int"),
        // A constructor payload takes the expected width (#184).
        (
            "let b: Option[U8] = Some(300)",
            "integer literal 300 is out of range for U8 (0..=255)",
        ),
        (
            "let t: (U8, I16) = (1, -40000)",
            "integer literal -40000 is out of range for I16 (-32768..=32767)",
        ),
        (
            "let v: U8 = 3\n match v { 256 => 1, _ => 0 }",
            "integer literal 256 is out of range for U8 (0..=255)",
        ),
        // A literal operand takes the other operand's width (ADR 0124).
        (
            "let b = 3u8 + 256",
            "integer literal 256 is out of range for U8 (0..=255)",
        ),
        ("let n = 1\n let b = 3u8 + n", "expected U8, found Int"),
    ] {
        assert_eq!(error(body), ("SHK-T001", message.into()), "{body}");
    }
}

#[test]
fn literals_reach_fixed_width_parameters_fields_and_results() {
    let src = r#"
        struct Header { tag: U8, length: U16 }
        fn low(x: U8) -> U8 { x & 15u8 }
        fn sign(neg: Bool) -> I8 { if neg { return -128 }; 127 }
        fn main() effects { Console } {
          let h = Header { tag: 255, length: 1500 }
          println((h.tag, h.length, low(0xab), sign(true), sign(false)))
        }
    "#;
    let mut out = vec![];
    check(&parse(src).unwrap()).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "(255, 1500, 11, -128, 127)\n"
    );
    let field = "struct H { tag: U8 }\nfn main() { let h = H { tag: 256 } }";
    let d = check(&parse(field).unwrap()).err().unwrap();
    assert_eq!(d.code, "SHK-T001");
    assert_eq!(&field[d.span.start..d.span.end], "256");
}

#[test]
fn macro_results_and_numeric_loops_keep_their_declared_types() {
    // A macro declares an Int result; its template literal stays Int even
    // where a U8 is expected, so the call is a type error, not a coercion.
    let src = "macro seven() -> Int { 7 }\n\
               fn main() effects { Console } { let a = seven!()\n let b: U8 = seven!()\n println((a, b)) }";
    let d = check(&parse(src).unwrap()).err().unwrap();
    assert_eq!(
        (d.code, d.message.as_str()),
        ("SHK-T001", "expected U8, found Int")
    );
    // A fixed-width literal inside a loop leaves the numeric fast path.
    let out = run(r#"
        let mut acc = 0
        let mut i = 0
        while i < 4 {
          let step: U8 = 250
          acc = acc + step.count_ones() + ~i
          i += 1
        }
        println(acc)
    "#)
    .unwrap();
    assert_eq!(out, "14\n");
}

#[test]
fn pattern_literals_and_payloads_take_the_matched_width() {
    // #184: literal patterns and range bounds are read at the width of the
    // value they match, constructor payloads at the expected width, and
    // intervals that cover MIN..=MAX make a match exhaustive.
    let out = run(r#"
        let v: U8 = 200
        let a = match v { 0..=99 => "lo", 200 => "200", _ => "hi" }
        let b = match v { 0..=127 => 0, 128..=255 => 1 }
        let s: I8 = -3
        let c = match s { -128..=-1 => "neg", 0 => "zero", 1..=127 => "pos" }
        let o: Option[U8] = Some(255)
        let t: (U8, I16) = (1, -2)
        let d = match (true, v) { (true, 0..<200) => 1, (true, 200..=255) => 2, (false, _) => 3 }
        println((a, b, c, o, t, d))
        let e = match o { Some(255) => "max", Some(_) => "other", None => "none" }
        println(e)
    "#)
    .unwrap();
    assert_eq!(out, "(\"200\", 1, \"neg\", Some(255), (1, -2), 2)\nmax\n");
    let (code, message) = error("let v: U8 = 3\n let x = match v { 0..=254 => 1 }");
    assert_eq!(code, "SHK-M001");
    assert!(message.contains("missing `255`"), "{message}");
    // An arm that only the interval analysis finds unreachable is the lint
    // SHK-W009, not an error: the program still checks and runs.
    let src = "fn main() effects { Console } {\n  let v: U8 = 3\n  println(match v { 0..=255 => 1, _ => 2 })\n}";
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.redundant_arms().len(), 1);
    let mut out = vec![];
    checked.run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "1\n");
}
