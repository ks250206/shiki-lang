//! `@bitfield` and `@packet` records and endian integers (ADR 0108).
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Width, parse};

fn run(src: &str) -> Result<String, Diagnostic> {
    let program = parse(src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn main(decls: &str, body: &str) -> Result<String, Diagnostic> {
    run(&format!(
        "{decls}\nfn main() effects {{ Console }} {{\n{body}\n}}"
    ))
}

fn rejected(src: &str, code: &str, message: &str) {
    let error = run(&format!("{src}\nfn main() {{}}")).unwrap_err();
    assert_eq!(error.code, code, "{src}: {error:?}");
    assert!(error.message.contains(message), "{src}: {}", error.message);
    // Every layout diagnostic points at source text.
    assert!(error.span.end > error.span.start, "{src}: {error:?}");
    assert!(
        !error.span.is_synthetic() && error.span.end <= src.len(),
        "{src}: {error:?}"
    );
}

const FLAGS: &str =
    "@bitfield(U8, lsb0)\nstruct Flags {\n  a: Bool,\n  @bits(3) b: U8,\n  @bits(2) c: U16,\n}";

#[test]
fn bit_orders_place_fields_from_either_end() {
    let lsb = main(
        FLAGS,
        "println(Flags.try_from(true, 5, 3).unwrap().to_bits())",
    )
    .unwrap();
    // a = bit 0, b = bits 1..3, c = bits 4..5: 1 + 5 * 2 + 3 * 16.
    assert_eq!(lsb, "59\n");
    let msb = main(
        &FLAGS.replace("lsb0", "msb0"),
        "println(Flags.try_from(true, 5, 3).unwrap().to_bits())",
    )
    .unwrap();
    // a = bit 7, b = bits 6..4, c = bits 3..2: 128 + 5 * 16 + 3 * 4.
    assert_eq!(msb, "220\n");
    // An explicit position leaves a gap; the next field follows it.
    let at = main(
        "@bitfield(U16, msb0)\nstruct H {\n  @bits(4, at = 4) x: U8,\n  @bits(4) y: U8,\n}",
        "println(H.try_from(15, 1).unwrap().to_bits())\nprintln(H.from_bits(61440u16))",
    )
    .unwrap();
    assert_eq!(
        at,
        "3856\nErr(\"H: unused bits must be zero (mask 0xf00f)\")\n"
    );
}

#[test]
fn reads_are_typed_and_writes_are_range_checked() {
    let out = main(
        FLAGS,
        r#"
        let f = Flags.try_from(false, 7, 3).unwrap()
        let b: U8 = f.b
        let c: U16 = f.c
        println(b + 1u8)
        println(c)
        println(Flags.try_from(false, 8, 0))
        println(f.with_b(8))
        println(f.with_c(4))
        println(f.with_a(true).unwrap().to_bits())
        println(Flags.from_bits(255u8))
        println(Flags.from_bits(63u8).unwrap() == Flags.try_from(true, 7, 3).unwrap())
        "#,
    )
    .unwrap();
    assert_eq!(
        out,
        "8\n3\nErr(\"Flags: a field does not fit in its bits (b: 3 bits, c: 2 bits)\")\n\
         Err(\"Flags.b: value does not fit in 3 bits\")\nErr(\"Flags.c: value does not fit in 2 bits\")\n\
         63\nErr(\"Flags: unused bits must be zero (mask 0xc0)\")\ntrue\n"
    );
    // Field assignment would skip the checks; a literal of constants is
    // checked at compile time (ADR 0165).
    for body in [
        "let f = Flags { a: true, b: 9, c: 0 }",
        "let mut f = Flags.try_from(true, 1, 1).unwrap()\nf.b = 9",
    ] {
        let error = main(FLAGS, body).unwrap_err();
        assert_eq!(error.code, "SHK-T012", "{body}: {error:?}");
    }
    // Other literals and updates run the checks when they build the value.
    let out = main(
        FLAGS,
        "let f = Flags.try_from(true, 1, 1).unwrap()\nlet n: U8 = 2\nprintln(Flags { b: n, ..f }.to_bits())\nlet g = Flags { b: n + 7u8, ..f }",
    );
    let error = out.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "SHK-R004",
            "Flags: a field does not fit in its bits (b: 3 bits, c: 2 bits)"
        )
    );
}

#[test]
fn bytes_follow_the_backing_byte_order_and_have_an_exact_length() {
    let decls = "@bitfield(U32Le, lsb0)\nstruct L { @bits(32) v: U32 }\n@bitfield(U32Be, lsb0)\nstruct B { @bits(32) v: U32 }";
    let out = main(
        decls,
        r#"
        println(L.try_from(16909060u32).unwrap().to_bytes())
        println(B.try_from(16909060u32).unwrap().to_bytes())
        println(L.from_bytes([4, 3, 2, 1]).unwrap().v)
        println(B.from_bytes([1, 2, 3]))
        println(B.from_bytes([1, 2, 3, 4, 5]))
        println(B.from_bytes([1, 2, -3, 4]))
        println(B.byte_len())
        "#,
    )
    .unwrap();
    assert_eq!(
        out,
        "[4, 3, 2, 1]\n[1, 2, 3, 4]\n16909060\nErr(\"B: expected 4 bytes, got 3\")\n\
         Err(\"B: expected 4 bytes, got 5\")\nErr(\"B: byte outside 0..255\")\n4\n"
    );
    // A U16 backing without a byte order has bits but no bytes.
    let error = main(
        "@bitfield(U16, lsb0)\nstruct N { a: Bool }",
        "println(N.try_from(true).unwrap().to_bytes())",
    )
    .unwrap_err();
    assert_eq!(error.code, "SHK-N001", "{error:?}");
    assert!(
        error.message.contains("did you mean 'to_bits'"),
        "{error:?}"
    );
}

#[test]
fn packets_round_trip_every_field_kind() {
    let decls = r#"
@bitfield(U8, msb0)
struct Vi { @bits(4) version: U8, @bits(4) ihl: U8 }
@packet
struct Tail { kind: U8, adjust: I8 }
@packet
struct P {
  vi: Vi,
  a: U16Be,
  b: U16Le,
  c: I32Be,
  d: I64Le,
  e: U64Be,
  f: I16Le,
  g: Bool,
  tail: Tail,
}"#;
    let out = main(
        decls,
        r#"
        let p = P { vi: Vi.try_from(4, 5).unwrap(), a: 258, b: 258, c: -2, d: -2, e: 18446744073709551614u64, f: -32768, g: true, tail: Tail { kind: 9, adjust: -1 } }
        let bytes = p.to_bytes()
        println(bytes)
        println(P.byte_len() == bytes.len())
        println(P.from_bytes(bytes).unwrap() == p)
        println(P.from_bytes(bytes.take(27).push(2).concat(bytes.skip(28))))
        println(P.from_bytes(bytes.take(27).push(0).concat(bytes.skip(28))).unwrap().g)
        "#,
    )
    .unwrap();
    assert_eq!(
        out,
        "[69, 1, 2, 2, 1, 255, 255, 255, 254, 254, 255, 255, 255, 255, 255, 255, 255, \
         255, 255, 255, 255, 255, 255, 255, 254, 0, 128, 1, 9, 255]\ntrue\ntrue\n\
         Err(\"P.g: expected byte 0 or 1\")\nfalse\n"
    );
}

#[test]
fn endian_integers_are_their_base_type() {
    let out = main(
        "",
        r#"
        let a: U16Be = 65535
        let b: U16 = a
        let c: I64Le = -1
        let d: Int = c
        let e: I32Be = -5
        println(b.checked_add(1u16))
        println(d)
        println(e * 2i32)
        "#,
    )
    .unwrap();
    assert_eq!(out, "None\n-1\n-10\n");
    // A user type of the same name keeps precedence everywhere but in a
    // layout, which needs the built-in one.
    let out = main("struct U16Be { v: Int }", "println(U16Be { v: 3 }.v)").unwrap();
    assert_eq!(out, "3\n");
    rejected(
        "struct U16Be { v: Int }\n@packet\nstruct P { a: U16Be }",
        "SHK-T001",
        "declares its own type 'U16Be'",
    );
}

#[test]
fn layouts_are_validated_at_compile_time() {
    for (src, code, message) in [
        (
            "@bitfield(U8, lsb0)\nstruct A { @bits(9) a: U16 }",
            "SHK-T001",
            "needs bits 0..8 but U8 has 8 bits",
        ),
        (
            "@bitfield(U16, lsb0)\nstruct A { @bits(9) a: U8 }",
            "SHK-T001",
            "holds 1 to 8 bits, not 9",
        ),
        (
            "@bitfield(U16, lsb0)\nstruct A { @bits(0) a: U8 }",
            "SHK-T001",
            "holds 1 to 8 bits, not 0",
        ),
        (
            "@bitfield(U16, lsb0)\nstruct A { @bits(2) a: Bool }",
            "SHK-T001",
            "holds 1 to 1 bits",
        ),
        (
            "@bitfield(U16, msb0)\nstruct A { @bits(8) a: U8, @bits(4, at = 4) b: U8 }",
            "SHK-T001",
            "field 'b' overlaps field 'a'",
        ),
        (
            "@bitfield(U8, lsb0)\nstruct A { a: I8 }",
            "SHK-T001",
            "found I8",
        ),
        (
            "@bitfield(I16, lsb0)\nstruct A { a: Bool }",
            "SHK-T001",
            "found I16",
        ),
        (
            "@bitfield(U8, lsb0)\nstruct A { a: Bool }\n@bitfield(A, lsb0)\nstruct B { b: Bool }",
            "SHK-T001",
            "found A",
        ),
        (
            "@bitfield(U8, lsb1)\nstruct A { a: Bool }",
            "SHK-P001",
            "expected the bit order lsb0",
        ),
        (
            "@bitfield(U8)\nstruct A { a: Bool }",
            "SHK-P001",
            "a backing type and a bit order",
        ),
        (
            "@bitfield(U8, lsb0)\nstruct A {}",
            "SHK-T001",
            "at least one field",
        ),
        (
            "@bitfield(U8, lsb0)\nstruct A { a: Bool, invariant a }",
            "SHK-P001",
            "cannot declare an invariant",
        ),
        (
            "@bitfield(U8, lsb0)\nstruct A[T] { a: Bool }",
            "SHK-P001",
            "no type parameters",
        ),
        (
            "@bitfield(U8, lsb0)\nfn f() {}",
            "SHK-P001",
            "expect a struct",
        ),
        (
            "struct A { @bits(3) a: U8 }",
            "SHK-P001",
            "@bits belongs to a field of a @bitfield",
        ),
        (
            "@packet\nstruct P { a: U32 }",
            "SHK-T001",
            "use U32Be or U32Le",
        ),
        (
            "@packet\nstruct P { a: Int }",
            "SHK-T001",
            "use I64Be or I64Le",
        ),
        (
            "@packet\nstruct P { a: String }",
            "SHK-T001",
            "found String",
        ),
        (
            "@bitfield(U16, lsb0)\nstruct A { a: Bool }\n@packet\nstruct P { a: A }",
            "SHK-T001",
            "has no byte order",
        ),
        (
            "@packet\nstruct P { a: Q }\n@packet\nstruct Q { b: U8 }",
            "SHK-T001",
            "an earlier @bitfield or @packet record",
        ),
        (
            "@packet(x)\nstruct P { a: U8 }",
            "SHK-P001",
            "@packet takes no arguments",
        ),
    ] {
        rejected(src, code, message);
    }
}

#[test]
fn generated_methods_cannot_be_redefined_and_names_stay_local() {
    rejected(
        "@bitfield(U8, lsb0)\nstruct A { a: Bool }\nimpl A { fn to_bits(self: Self) -> Int { 1 } }",
        "SHK-T007",
        "duplicate member 'to_bits'",
    );
    // `X.from_bits` is a static call only for a layout record; a local
    // value named like a type keeps its method calls.
    let error = main("", "let A = 1\nprintln(A.from_bits(3))").unwrap_err();
    assert!(error.message.contains("from_bits"), "{error:?}");
    // The widest backing keeps every bit of a full-width field.
    let out = main(
        "@bitfield(U64Be, lsb0)\nstruct W { @bits(64) v: U64 }",
        "println(W.from_bytes([255, 255, 255, 255, 255, 255, 255, 254]).unwrap().v)\nprintln(W.try_from(U64.MAX).unwrap().to_bits() == U64.MAX)",
    )
    .unwrap();
    assert_eq!(out, "18446744073709551614\ntrue\n");
}

#[test]
fn layout_metadata_records_shifts_from_the_least_significant_bit() {
    let program = parse(&format!("{FLAGS}\nfn main() {{}}").replace("lsb0", "msb0")).unwrap();
    let layout = program.structs[0].bitfield.as_ref().unwrap();
    assert_eq!(layout.backing, Width::U8);
    assert!(layout.msb0);
    assert_eq!(layout.big_endian, Some(true));
    let shifts: Vec<_> = layout
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.width, f.shift))
        .collect();
    assert_eq!(shifts, [("a", 1, 7), ("b", 3, 4), ("c", 2, 2)]);
    assert_eq!(layout.unused_mask(), 3);
    // Generated code has no source text: its spans are empty.
    let generated = program
        .functions
        .iter()
        .filter(|f| f.name.text.starts_with("Flags@from"));
    for f in generated {
        assert_eq!(f.name.span.start, f.name.span.end, "{}", f.name.text);
    }
}

#[test]
fn imported_layouts_keep_their_static_functions() {
    let net = r#"
@bitfield(U8, lsb0)
pub struct Flags {
  pub a: Bool,
  @bits(3) pub b: U8,
}
@packet
pub struct Header {
  pub kind: U8,
  pub flags: Flags,
  pub length: U16Be,
}
"#;
    let main = r#"import net
fn main() effects { Console } {
  let h = net.Header { kind: 1, flags: net.Flags.try_from(true, 5).unwrap(), length: 300 }
  println(h.to_bytes())
  println(net.Header.from_bytes(h.to_bytes()).unwrap().length)
  println(net.Header.byte_len())
  println(net.Flags.from_bits(16u8))
}"#;
    let program = shiki_syntax::load(main, |name, _| {
        assert!(name.ends_with("net.shiki") || name == "net", "{name}");
        Ok(net.to_owned())
    })
    .unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "[1, 11, 1, 44]\n300\n4\nErr(\"Flags: unused bits must be zero (mask 0xf0)\")\n"
    );
}

#[test]
fn shadowed_base_and_prelude_types_are_reported_at_the_layout() {
    for (src, message) in [
        // `U16Be` is generated as `U16`, and `I64Le` as `Int`.
        (
            "struct U16 { x: Int }\n@bitfield(U16Be, msb0)\nstruct H { @bits(4) v: U8 }",
            "declares its own type 'U16'; a layout field needs the built-in one",
        ),
        (
            "struct Int { x: Bool }\n@packet\nstruct P { a: I64Le }",
            "declares its own type 'Int'",
        ),
        // Types the generated conversions name.
        (
            "struct Result { x: Int }\n@bitfield(U8, msb0)\nstruct H { @bits(4) v: U8 }",
            "declares its own type 'Result'; the code generated for H needs the built-in one",
        ),
        (
            "struct String { x: Int }\n@packet\nstruct P { a: U8 }",
            "declares its own type 'String'; the code generated for P",
        ),
        (
            "struct Array { x: Int }\n@packet\nstruct P { a: U8 }",
            "declares its own type 'Array'; the code generated for P",
        ),
    ] {
        rejected(src, "SHK-T001", message);
    }
}

fn linked(module: &str, main: &str) -> Result<String, Diagnostic> {
    let program = shiki_syntax::load(main, |name, _| {
        assert!(name.ends_with("net.shiki") || name == "net", "{name}");
        Ok(module.to_owned())
    })?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn packet_diagnostics_name_types_as_written() {
    let error = run("@packet\nstruct P { a: U128 }\nfn main() {}").unwrap_err();
    assert!(
        error.message.contains("cannot be a 128-bit integer") && !error.message.contains("U128Be"),
        "{error:?}"
    );
    // Another module's record is spelled as the source spells it.
    let net = "@packet\npub struct Inner { pub a: U8 }";
    let error = linked(
        net,
        "import net\n@packet\nstruct Outer { inner: net.Inner }\nfn main() {}",
    )
    .unwrap_err();
    assert!(
        error.message.contains("found net.Inner") && !error.message.contains("::"),
        "{error:?}"
    );
}

#[test]
fn private_fields_have_no_public_setter() {
    let net = "@bitfield(U8, lsb0)\npub struct Flags {\n  pub a: Bool,\n  @bits(3) b: U8,\n}\npub fn flags() -> Flags { Flags.try_from(true, 5).unwrap() }";
    let out = linked(
        net,
        "import net\nfn main() effects { Console } {\n  println(net.flags().with_a(false).unwrap().to_bits())\n}",
    )
    .unwrap();
    assert_eq!(out, "10\n");
    let error = linked(
        net,
        "import net\nfn main() effects { Console } {\n  println(net.flags().with_b(1u8))\n}",
    )
    .unwrap_err();
    assert_eq!(error.code, "SHK-N004", "{error:?}");
    // The module itself may still write the private field.
    let out = main(
        "@bitfield(U8, lsb0)\npub struct Flags {\n  pub a: Bool,\n  @bits(3) b: U8,\n}",
        "println(Flags.try_from(true, 5).unwrap().with_b(1u8).unwrap().to_bits())",
    )
    .unwrap();
    assert_eq!(out, "3\n");
}

/// Compact layouts: fewer source bytes than generated nodes (ADR 0108).
const CHAIN: &str = "@packet struct P{a:U16Be}\n@packet struct Q{a:P}\n@packet struct R{a:Q}\n@packet pub struct S{a:R}";
const COMPACT: &str = "@packet pub struct A{a:U8,b:U16Be,c:U32Be,d:U64Be,e:I16Le,f:I32Le,g:I64Le}\n@bitfield(U8,lsb0) pub struct B{pub x:Bool,@bits(3) pub y:U8}\n@packet pub struct C{pub b:B,pub h:U16Le}";

#[test]
fn compact_modules_have_more_generated_nodes_than_bytes() {
    // Every generated node still gets a span, and so a type, of its own.
    let main = "import chain\nimport compact\nfn main() effects { Console } {\n  println(chain.S.from_bytes([1, 2]).unwrap().to_bytes())\n  println(chain.S.byte_len())\n  let bytes = [1, 0, 2, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 4, 251, 255, 250, 255, 255, 255, 249, 255, 255, 255, 255, 255, 255, 255]\n  let a = compact.A.from_bytes(bytes).unwrap()\n  println(a.to_bytes() == bytes)\n  println(compact.A.from_bytes(bytes.take(28)))\n  let c = compact.C { b: compact.B.try_from(true, 6).unwrap(), h: 258 }\n  println(c.to_bytes())\n  println(compact.C.from_bytes([13, 2, 1]).unwrap() == c)\n  println(compact.C.from_bytes([16, 2, 1]))\n}";
    let program = shiki_syntax::load(main, |name, _| {
        Ok(if name.contains("chain") {
            CHAIN
        } else {
            COMPACT
        }
        .to_owned())
    })
    .unwrap();
    let file = program
        .structs
        .iter()
        .find(|s| s.name.text.ends_with("::S"))
        .unwrap()
        .name
        .span
        .file;
    let generated: usize = program
        .synthetic
        .iter()
        .filter(|(range, _)| range.file == file)
        .map(|(range, _)| range.end - range.start)
        .sum();
    assert!(
        generated > CHAIN.len() + 1,
        "{generated} <= {}",
        CHAIN.len()
    );
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "[1, 2]\n2\ntrue\nErr(\"A: expected 29 bytes, got 28\")\n[13, 2, 1]\ntrue\nErr(\"B: unused bits must be zero (mask 0xf0)\")\n"
    );
}

#[test]
fn layouts_reject_derives_and_bitfield_defaults() {
    // ADR 0104 and ADR 0111 meet ADR 0108: a layout record's value is its
    // bits, so derives are rejected; a bitfield has no literal for defaults.
    for src in [
        "@derive(Eq)\n@packet\nstruct P { a: U8 }",
        "@bitfield(U8, lsb0)\n@derive(Eq)\nstruct F { a: Bool }",
    ] {
        rejected(
            src,
            "SHK-P001",
            "@derive cannot be combined with @bitfield or @packet",
        );
    }
    rejected(
        "@bitfield(U8, lsb0)\nstruct F {\n  a: Bool = true,\n}",
        "SHK-P001",
        "cannot declare default field values",
    );
    // A packet is an ordinary record, so its fields may have defaults.
    let out = main(
        "@packet\nstruct H {\n  kind: U8 = 1u8,\n  len: U16Be,\n}",
        "println(H { len: 3u16, .. }.to_bytes())",
    );
    assert_eq!(out.unwrap(), "[1, 0, 3]\n");
}
