//! Fixed-width integers through `Wit.call` (#671, ADR 0364 section 3). The
//! guests are core modules that show the exact slots and bytes they receive.
use super::*;
use shiki_interpreter::wit_bindings;
use std::fs;

/// A bump allocator that honors the alignment, and memory that starts dirty.
const MEMORY: &str = r#"
    (memory (export "memory") 8)
    (global $p (mut i32) (i32.const 4096))
    (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) (local i32)
        global.get $p local.get 2 i32.add i32.const 1 i32.sub
        i32.const 0 local.get 2 i32.sub i32.and local.tee 4
        local.get 3 i32.add global.set $p local.get 4)
    (func $dirty i32.const 0 i32.const 0xAA i32.const 1024 memory.fill)
"#;

/// Print each expression, called on the generated bindings of `world`.
pub(super) fn outputs(world: &str, funcs: &str, body: &str) -> Vec<String> {
    let wit = format!("package t:fixed; world w {{ {world} }}");
    let bindings = wit_bindings(&wit).unwrap_or_else(|e| panic!("{e}\n{wit}"));
    run_bindings(&bindings, world, funcs, body)
}

/// The same with bindings that need not come from `world`.
pub(super) fn run_bindings(bindings: &str, world: &str, funcs: &str, body: &str) -> Vec<String> {
    let wit = format!("package t:fixed; world w {{ {world} }}");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("g.wit"), &wit).unwrap();
    fs::write(path.join("g.wat"), format!("(module {MEMORY} {funcs})")).unwrap();
    let exports = world
        .split("export ")
        .skip(1)
        .map(|s| s.split(':').next().unwrap())
        .collect::<Vec<_>>();
    let policy = json!({"wit_modules":{"t:fixed/w":{
        "module":path.join("g.wat"), "interface":path.join("g.wit"), "exports":exports
    }}});
    let calls = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("  println({l})\n"))
        .collect::<String>();
    let src =
        format!("{bindings}\nasync fn main() effects {{ Async, Console, Unsafe }} {{\n{calls}}}");
    let program = parse(&src).unwrap_or_else(|e| panic!("{}\n{src}", e.message));
    let checked = check(&program).unwrap_or_else(|e| panic!("{}\n{src}", e.message));
    let mut out = vec![];
    checked
        .run_with(&mut out, &serde_json::from_value(policy).unwrap())
        .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

const TYPES: [(&str, &str, i128, i128); 7] = [
    ("u8", "u8", 0, u8::MAX as i128),
    ("u16", "u16", 0, u16::MAX as i128),
    ("u32", "u32", 0, u32::MAX as i128),
    ("u64", "u64", 0, u64::MAX as i128),
    ("s8", "i8", i8::MIN as i128, i8::MAX as i128),
    ("s16", "i16", i16::MIN as i128, i16::MAX as i128),
    ("s32", "i32", i32::MIN as i128, i32::MAX as i128),
];

#[test]
fn wit_fixed_scalars_keep_every_boundary_value() {
    let (mut world, mut funcs, mut body, mut want) =
        (String::new(), String::new(), String::new(), vec![]);
    for (wit, suffix, min, max) in TYPES {
        let slot = if wit == "u64" { "i64" } else { "i32" };
        // The second function shows the slot that the guest receives.
        let bits = if wit == "u64" { "s64" } else { "u32" };
        world.push_str(&format!(
            "export echo-{wit}: func(x: {wit}) -> {wit}; export slot-{wit}: func(x: {wit}) -> {bits}; "
        ));
        for name in ["echo", "slot"] {
            funcs.push_str(&format!(
                "(func (export \"{name}-{wit}\") (param {slot}) (result {slot}) local.get 0)"
            ));
        }
        let mut values = vec![min, max, 0, 1, max / 2, max / 2 + 1];
        if min < 0 {
            values.push(-1);
        }
        for v in values {
            body.push_str(&format!(
                "await echo_{wit}({v}{suffix}) == Ok({v}{suffix})\nawait echo_{wit}({v}{suffix})\nawait slot_{wit}({v}{suffix})\n"
            ));
            want.push("true".into());
            want.push(format!("Ok({v})"));
            want.push(match wit {
                "u64" => format!("Ok({})", v as u64 as i64),
                // Zero-extended if unsigned, sign-extended if signed.
                _ => format!("Ok({})", v as i32 as u32),
            });
        }
    }
    assert_eq!(outputs(&world, &funcs, &body), want);
}

#[test]
fn wit_fixed_flat_results_drop_upper_bits() {
    let cases = [
        ("u8", 0x100_u32, 0_i64),
        ("u8", 0x80, 128),
        ("u8", 0xFFFF_FFFF, 255),
        ("u16", 0x1_0000, 0),
        ("u16", 0xABCD_8000, 0x8000),
        ("u32", 0xFFFF_FFFF, 4_294_967_295),
        ("s8", 0xFF, -1),
        ("s8", 0x80, -128),
        ("s8", 0x1FF, -1),
        ("s8", 0xFFFF_FF7F, 127),
        ("s16", 0x1_8000, -32768),
        ("s16", 0xFFFF, -1),
        ("s16", 0xFFFF_7FFF, 32767),
        ("s32", 0x8000_0000, -2_147_483_648),
    ];
    let mut world = String::from(
        "record inner { v: s8 } record outer { i: inner } export rec: func(b: u32) -> outer; ",
    );
    let mut funcs = String::from(r#"(func (export "rec") (param i32) (result i32) local.get 0)"#);
    for (wit, ..) in TYPES.iter().filter(|t| t.0 != "u64") {
        world.push_str(&format!("export f-{wit}: func(b: u32) -> {wit}; "));
        funcs.push_str(&format!(
            "(func (export \"f-{wit}\") (param i32) (result i32) local.get 0)"
        ));
    }
    let mut body = String::from("(await rec(0x1FFu32)) == Ok(Outer { i: Inner { v: -1i8 } })\n");
    let mut want = vec!["true".to_string()];
    for (wit, bits, value) in cases {
        body.push_str(&format!("await f_{wit}({bits}u32)\n"));
        want.push(format!("Ok({value})"));
    }
    assert_eq!(outputs(&world, &funcs, &body), want);
}

#[test]
fn wit_fixed_calls_never_convert_an_argument_or_result() {
    let dir = tempfile::tempdir().unwrap();
    let wit = dir.path().join("g.wit");
    fs::write(
        &wit,
        "package t:fixed; world w { export f: func(x: u8) -> u8; export l: func(x: list<u8>) -> u8;
         export n: func(x: s64) -> s64; }",
    )
    .unwrap();
    let wat = dir.path().join("g.wat");
    fs::write(
        &wat,
        r#"(module (func (export "f") (param i32) (result i32) local.get 0)
            (func (export "l") (param i32 i32) (result i32) unreachable)
            (func (export "n") (param i64) (result i64) local.get 0))"#,
    )
    .unwrap();
    let policy = json!({"wit_modules":{"t:fixed/w":{
        "module":wat, "interface":wit, "exports":["f", "l", "n"]
    }}});
    let call = |ty: &str, args: &str| {
        run(
            &format!(
                "let r: Result[{ty}, String] = await Wit.call(\"t:fixed/w\", {args})\nprintln(r)"
            ),
            policy.clone(),
        )
    };
    assert_eq!(call("U8", "\"f\", 5u8"), "Ok(5)\n");
    for (ty, args) in [
        ("U8", "\"f\", 5"),
        ("U8", "\"f\", 256"),
        ("U8", "\"f\", 1i8"),
        ("U8", "\"f\", 1u16"),
        ("U8", "\"f\", true"),
        ("Int", "\"f\", 5u8"),
        ("I8", "\"f\", 5u8"),
        ("U8", "\"l\", [1, 2]"),
        ("Int", "\"n\", 5u64"),
        ("U64", "\"n\", 5"),
    ] {
        assert_eq!(
            call(ty, args),
            "Err(\"WIT type mismatch\")\n",
            "{ty} {args}"
        );
    }
    // A generated binding rejects an `Int` before running, and WIT has no
    // 128-bit integers.
    let bindings =
        wit_bindings("package t:fixed; world w { export f: func(x: u8) -> u8; }").unwrap();
    for (call, code) in [
        ("let n = 5 println(await f(n))", "SHK-T001"),
        ("println(await f(256))", "SHK-T001"),
        (
            "let r: Result[U8, String] = await Wit.call(\"t:fixed/w\", \"f\", 5u128) println(r)",
            "SHK-T011",
        ),
    ] {
        let call = call.replace(" println", "\nprintln");
        let src = format!(
            "{bindings}\nasync fn main() effects {{ Async, Console, Unsafe }} {{\n{call}\n}}"
        );
        assert_eq!(
            check(&parse(&src).unwrap()).err().unwrap().code,
            code,
            "{call}"
        );
    }
}

#[test]
fn wit_fixed_lists_have_exact_bytes_and_padding() {
    let mut world = String::from(
        "type packed = tuple<u8, u16, u8, u32, u8, u64>;
         export packed-bytes: func(x: list<packed>) -> list<u8>;
         export packed-echo: func(x: list<packed>) -> list<packed>; ",
    );
    // Return the same memory, with another element size.
    let view = |name: &str, scale: &str| {
        format!(
            "(func (export \"{name}\") (param i32 i32) (result i32)
                i32.const 0 local.get 0 i32.store
                i32.const 4 local.get 1 {scale} i32.store
                i32.const 0)"
        )
    };
    let mut funcs = view("packed-bytes", "i32.const 24 i32.mul") + &view("packed-echo", "");
    let row = "(1u8, 0x2322u16, 3u8, 0x47464544u32, 5u8, 0x8786858483828180u64)";
    let mut body = format!(
        "await packed_bytes([{row}])\nawait packed_echo([{row}, {row}]) == Ok([{row}, {row}])\n"
    );
    let mut want = vec![
        format!(
            "Ok({:?})",
            [
                1, 0, 0x22, 0x23, 3, 0, 0, 0, 0x44, 0x45, 0x46, 0x47, 5, 0, 0, 0, 0x80, 0x81, 0x82,
                0x83, 0x84, 0x85, 0x86, 0x87
            ]
        ),
        "true".into(),
    ];
    for (wit, suffix, min, max) in TYPES {
        let size = wit[1..].parse::<usize>().unwrap() / 8;
        world.push_str(&format!(
            "export echo-{wit}: func(x: list<{wit}>) -> list<{wit}>;
             export bytes-{wit}: func(x: list<{wit}>) -> list<u8>; "
        ));
        funcs += &view(&format!("echo-{wit}"), "");
        funcs += &view(
            &format!("bytes-{wit}"),
            &format!("i32.const {size} i32.mul"),
        );
        let values = [min, max, 1, max / 2 + 1];
        let list = values.map(|v| format!("{v}{suffix}")).join(", ");
        body.push_str(&format!(
            "await echo_{wit}([{list}])\nawait echo_{wit}([])\nawait bytes_{wit}([{list}])\n"
        ));
        want.push(format!("Ok({values:?})"));
        want.push("Ok([])".into());
        let bytes = values
            .iter()
            .flat_map(|v| v.to_le_bytes()[..size].to_vec())
            .collect::<Vec<_>>();
        want.push(format!("Ok({bytes:?})"));
    }
    assert_eq!(outputs(&world, &funcs, &body), want);
}

#[test]
fn wit_fixed_compound_values_use_canonical_offsets() {
    // Each guest writes over dirty memory, so padding is never zero.
    let world = "
        record mixed { a: u8, b: u16, c: u32, d: u64, e: s8, f: s16, g: s32 }
        variant num { a(u8), b(s16), c(u32), d(u64), e(s8), f(s32), g(f32), h }
        record wide { a: u8, b: list<u16>, c: tuple<u8, s16, u32, u64, s8, s32>, d: mixed, e: u16 }
        export mix: func(m: mixed) -> mixed;
        export tup: func(t: tuple<u8, s16, u32, u64, s8, s32>) -> tuple<u8, s16, u32, u64, s8, s32>;
        export opt: func(o: option<u8>) -> option<u8>;
        export res: func(r: result<u16, s8>) -> result<u16, s8>;
        export var: func(v: num) -> num;
        export slot: func(v: num) -> u64;
        export spill: func(w: wide) -> wide;
        export spill-e: func(w: wide) -> u16;";
    let funcs = r#"
        (func (export "mix") (param i32 i32 i32 i64 i32 i32 i32) (result i32)
            call $dirty
            i32.const 64 local.get 0 i32.store8
            i32.const 66 local.get 1 i32.store16
            i32.const 68 local.get 2 i32.store
            i32.const 72 local.get 3 i64.store
            i32.const 80 local.get 4 i32.store8
            i32.const 82 local.get 5 i32.store16
            i32.const 84 local.get 6 i32.store
            i32.const 64)
        (func (export "tup") (param i32 i32 i32 i64 i32 i32) (result i32)
            call $dirty
            i32.const 64 local.get 0 i32.store8
            i32.const 66 local.get 1 i32.store16
            i32.const 68 local.get 2 i32.store
            i32.const 72 local.get 3 i64.store
            i32.const 80 local.get 4 i32.store8
            i32.const 84 local.get 5 i32.store
            i32.const 64)
        (func (export "opt") (param i32 i32) (result i32)
            call $dirty
            i32.const 65 local.get 0 i32.store8
            i32.const 66 local.get 1 i32.store8
            i32.const 65)
        (func (export "res") (param i32 i32) (result i32)
            call $dirty
            i32.const 66 local.get 0 i32.store8
            local.get 0
            if i32.const 68 local.get 1 i32.store8
            else i32.const 68 local.get 1 i32.store16 end
            i32.const 66)
        (func (export "var") (param i32 i64) (result i32)
            call $dirty
            i32.const 64 local.get 0 i32.store8
            i32.const 72 local.get 1 i64.store
            i32.const 64)
        (func (export "slot") (param i32 i64) (result i64) local.get 1)
        ;; 1 + 2 + 6 + 7 + 1 slots exceed 16, so one pointer arrives.
        (func (export "spill") (param i32) (result i32) local.get 0)
        ;; a@0 b@4 c@16 d@40 e@64
        (func (export "spill-e") (param i32) (result i32) local.get 0 i32.load16_u offset=64)
    "#;
    let tuple = "(255u8, -32768i16, 4294967295u32, 18446744073709551615u64, -128i8, -1i32)";
    let mixed = "Mixed { a: 128u8, b: 32768u16, c: 2147483648u32, d: 9223372036854775808u64, e: -1i8, f: -2i16, g: -2147483648i32 }";
    let wide =
        format!("Wide {{ a: 7u8, b: [1u16, 65535u16], c: {tuple}, d: {mixed}, e: 65534u16 }}");
    let same = |f: &str, v: &str| format!("await {f}({v}) == Ok({v})\n");
    let mut body = same("mix", mixed) + &same("tup", tuple);
    for v in ["Some(0u8)", "Some(255u8)", "None"] {
        body += &same("opt", v);
    }
    for v in ["Ok(65535u16)", "Ok(0u16)", "Err(-128i8)", "Err(127i8)"] {
        body += &same("res", v);
    }
    for v in [
        "Num.A(255u8)",
        "Num.B(-32768i16)",
        "Num.C(4294967295u32)",
        "Num.D(18446744073709551615u64)",
        "Num.E(-1i8)",
        "Num.F(-2147483648i32)",
        "Num.G(1.5f32)",
        "Num.H",
    ] {
        body += &same("var", v);
    }
    body += &same("spill", &wide);
    let equal = body.lines().count();
    // A 32-bit slot joined with 64-bit cases is zero-extended after the sign
    // extension to 32 bits.
    body += &format!(
        "await slot(Num.A(255u8))\nawait slot(Num.E(-1i8))\nawait slot(Num.D(9223372036854775808u64))\nawait spill_e({wide})\n"
    );
    let mut want = vec!["true".to_string(); equal];
    want.extend(
        [
            "Ok(255)",
            "Ok(4294967295)",
            "Ok(9223372036854775808)",
            "Ok(65534)",
        ]
        .map(String::from),
    );
    assert_eq!(outputs(world, funcs, &body), want);
}

#[test]
fn wit_fixed_lists_count_bytes_and_check_alignment() {
    let world = "
        export count8: func(x: list<u8>) -> u32;
        export count32: func(x: list<u32>) -> u32;
        export count-s32: func(x: list<s32>) -> u32;
        export count64: func(x: list<u64>) -> u32;
        export nested: func(x: list<list<u8>>) -> u32;
        export two: func(x: list<u8>, y: list<u32>) -> u32;
        export grid: func(n: u32) -> list<list<u8>>;
        export make8: func(at: u32, n: u32) -> list<u8>;
        export make16: func(at: u32, n: u32) -> list<s16>;
        export make32: func(at: u32, n: u32) -> list<u32>;
        export make-s32: func(at: u32, n: u32) -> list<s32>;
        export make64: func(at: u32, n: u32) -> list<u64>;";
    // `grid` returns two lists of `n` bytes, so the headers take 16 bytes.
    let mut funcs = String::from(
        r#"(func (export "two") (param i32 i32 i32 i32) (result i32)
            local.get 1 local.get 3 i32.add)
        (func (export "grid") (param i32) (result i32)
            i32.const 0 i32.const 8 i32.store i32.const 4 i32.const 2 i32.store
            i32.const 8 i32.const 1024 i32.store i32.const 12 local.get 0 i32.store
            i32.const 16 i32.const 1024 i32.store i32.const 20 local.get 0 i32.store
            i32.const 0)"#,
    );
    for name in ["count8", "count32", "count-s32", "count64", "nested"] {
        funcs += &format!("(func (export \"{name}\") (param i32 i32) (result i32) local.get 1)");
    }
    for name in ["make8", "make16", "make32", "make-s32", "make64"] {
        funcs += &format!(
            "(func (export \"{name}\") (param i32 i32) (result i32)
                i32.const 0 local.get 0 i32.store i32.const 4 local.get 1 i32.store i32.const 0)"
        );
    }
    let body = "
        await count8(Array.filled(65536, 1u8))
        await count8(Array.filled(65537, 1u8))
        await count32(Array.filled(16384, 1u32))
        await count32(Array.filled(16385, 1u32))
        await count_s32(Array.filled(16384, -1i32))
        await count_s32(Array.filled(16385, -1i32))
        await nested([Array.filled(32760, 1u8), Array.filled(32760, 1u8)])
        await nested([Array.filled(32760, 1u8), Array.filled(32761, 1u8)])
        await two(Array.filled(32768, 1u8), Array.filled(8192, 1u32))
        await two(Array.filled(32769, 1u8), Array.filled(8192, 1u32))
        await count64(Array.filled(8192, 1u64))
        await count64(Array.filled(8193, 1u64))
        (await make8(8u32, 65536u32)).map(fn(x) { x.len() })
        (await make8(8u32, 65537u32)).map(fn(x) { x.len() })
        (await make16(8u32, 32768u32)).map(fn(x) { x.len() })
        (await make16(8u32, 32769u32)).map(fn(x) { x.len() })
        (await make32(8u32, 16384u32)).map(fn(x) { x.len() })
        (await make32(8u32, 16385u32)).map(fn(x) { x.len() })
        (await make_s32(8u32, 16384u32)).map(fn(x) { x.len() })
        (await make_s32(8u32, 16385u32)).map(fn(x) { x.len() })
        (await grid(32760u32)).map(fn(x) { x[1].len() })
        (await grid(32761u32)).map(fn(x) { x[1].len() })
        (await make64(8u32, 8192u32)).map(fn(x) { x.len() })
        (await make64(8u32, 8193u32)).map(fn(x) { x.len() })
        await make8(9u32, 1u32)
        await make16(9u32, 1u32)
        await make64(12u32, 1u32)
        await make8(524288u32, 1u32)
        await make64(8u32, 4294967295u32)";
    let limit = "Err(\"WIT input exceeds its transfer limit of 65536 bytes\")";
    let over = "Err(\"WIT output exceeds its transfer limit of 65536 bytes\")";
    assert_eq!(
        outputs(world, &funcs, body),
        [
            "Ok(65536)",
            limit,
            "Ok(16384)",
            limit,
            "Ok(16384)",
            limit,
            "Ok(2)",
            limit,
            "Ok(40960)",
            limit,
            "Ok(8192)",
            limit,
            "Ok(65536)",
            over,
            "Ok(32768)",
            over,
            "Ok(16384)",
            over,
            "Ok(16384)",
            over,
            "Ok(32760)",
            over,
            "Ok(8192)",
            over,
            "Ok([0])",
            "Err(\"misaligned WIT pointer\")",
            "Err(\"misaligned WIT pointer\")",
            "Err(\"WIT data out of bounds\")",
            over,
        ]
    );
}

const SCALARS: &str = r#"
    (func (export "get") (param i32) (result i32) local.get 0)
    (func (export "raw") (param f32) (result f32) local.get 0)
    (func (export "echo") (param i64) (result i64) local.get 0)
    (func (export "other") (param i64) (result i64) local.get 0)"#;

/// Shiki allows `struct I32`. Bindings from before #671 use that name.
#[test]
fn wit_fixed_type_names_stay_if_no_function_uses_the_primitive() {
    let world = "record i32 { n: s64 } record wit-i32 { n: s64 } record unused { a: s32 }
        record %f32 { n: s64 } record %u8 { n: s64 } record f16 { n: s64 } record b-f16 { n: s64 } record i128 { n: s64 }
        export echo: func(x: i32) -> i32; export other: func(x: wit-i32) -> wit-i32;
        export a: func(x: %f32); export b: func(x: %u8); export c: func(x: f16);
        export d: func(x: i128); export e: func(x: b-f16);";
    let bindings = wit_bindings(&format!("package t:fixed; world w {{ {world} }}")).unwrap();
    for name in ["I32", "WitI32", "F32", "U8", "F16", "BF16", "I128"] {
        assert!(
            bindings.contains(&format!("pub struct {name} {{\n  pub n: Int,\n}}")),
            "{bindings}"
        );
    }
    let body = "
        await echo(I32 { n: 7 })
        await other(WitI32 { n: 8 })";
    assert_eq!(
        outputs(world, SCALARS, body),
        ["Ok(I32 { n: 7 })", "Ok(WitI32 { n: 8 })"]
    );
}

#[test]
fn wit_fixed_type_names_give_way_to_a_primitive_in_use() {
    let got = outputs(
        "record i32 { n: s32 } record i16 { n: s64 }
         variant v { i32(s32), %u8(u8) }
         export get: func(r: i32) -> s32;
         export echo: func(x: i16) -> i16; export pick: func(x: v) -> u8;",
        &format!(r#"{SCALARS} (func (export "pick") (param i32 i32) (result i32) local.get 1)"#),
        "await get(WitI32 { n: -7i32 })
         await echo(I16 { n: 9 })
         await pick(V.U8(200u8))
         await pick(V.I32(-1i32))",
    );
    assert_eq!(got, ["Ok(-7)", "Ok(I16 { n: 9 })", "Ok(200)", "Ok(255)"]);
}

/// Files with `f32` were accepted before #671, so `%f32` keeps its name.
#[test]
fn wit_fixed_type_names_leave_f32_and_bf16_unchanged() {
    let world = "record %f32 { n: s64 } record b-f16 { n: s64 }
        export echo: func(x: %f32) -> %f32; export other: func(x: b-f16) -> b-f16;
        export extra: func(x: f32) -> f32;";
    let bindings = wit_bindings(&format!("package t:fixed; world w {{ {world} }}")).unwrap();
    for part in ["pub struct F32 {", "pub struct BF16 {"] {
        assert!(bindings.contains(part), "{bindings}");
    }
    assert!(!bindings.contains("WitF32"), "{bindings}");
    assert_eq!(
        outputs(
            world,
            SCALARS,
            "await echo(F32 { n: 7 })
             await other(BF16 { n: 8 })"
        ),
        ["Ok(F32 { n: 7 })", "Ok(BF16 { n: 8 })"]
    );
}

#[test]
fn wit_fixed_renamed_types_never_merge_with_another_type() {
    for field in ["n", "m"] {
        for order in [
            "record i32 { n: s64 } record wit-i32 { F: s64 }",
            "record wit-i32 { F: s64 } record i32 { n: s64 }",
        ] {
            let world = format!(
                "{} export get: func(x: s32) -> s32; export echo: func(x: i32) -> i32;
                 export other: func(x: wit-i32) -> wit-i32;",
                order.replace('F', field)
            );
            let bindings =
                wit_bindings(&format!("package t:fixed; world w {{ {world} }}")).unwrap();
            for part in [
                "pub async fn get(x: I32)",
                "pub async fn echo(x: WitWitI32)",
                "pub async fn other(x: WitI32)",
            ] {
                assert!(bindings.contains(part), "{bindings}");
            }
            let body = format!(
                "await get(-3i32)\nawait echo(WitWitI32 {{ n: 1 }})\nawait other(WitI32 {{ {field}: 2 }})"
            );
            assert_eq!(
                outputs(&world, SCALARS, &body),
                [
                    "Ok(-3)".to_string(),
                    "Ok(WitWitI32 { n: 1 })".into(),
                    format!("Ok(WitI32 {{ {field}: 2 }})"),
                ]
            );
            let wrong = format!(
                "{bindings}\nasync fn main() effects {{ Async, Unsafe }} {{ let _ = await echo(WitI32 {{ {field}: 2 }}) }}"
            );
            assert_eq!(
                check(&parse(&wrong).unwrap()).err().unwrap().code,
                "SHK-T001"
            );
        }
    }
}

/// `@serde(skip)` belongs to data formats. `Wit.call` still moves the field,
/// so its declared type must match.
#[test]
fn wit_fixed_records_check_fields_that_serde_skips() {
    let wat = r#"(module (memory (export "memory") 1)
        (func (export "make") (result i32)
            i32.const 0 i32.const 5 i32.store8 i32.const 1 i32.const 1 i32.store8
            i32.const 8 i64.const 6 i64.store i32.const 0)
        (func (export "take") (param i32 WIDE) (result i32) local.get 0))"#;
    let call = |shiki: &str, wit: &str, wide: &str, value: &str| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        fs::write(
            path.join("g.wit"),
            format!(
                "package t:fixed; world w {{ record r {{ x: u8, y: {wit} }}
                 export make: func() -> r; export take: func(r: r) -> u8; }}"
            ),
        )
        .unwrap();
        fs::write(path.join("g.wat"), wat.replace("WIDE", wide)).unwrap();
        let policy = json!({"wit_modules":{"t:fixed/w":{
            "module":path.join("g.wat"), "interface":path.join("g.wit"), "exports":["make", "take"]
        }}});
        let src = format!(
            "struct R {{ x: U8, @serde(skip) y: {shiki} }}
async fn main() effects {{ Async, Console, Unsafe }} {{
  let made: Result[R, String] = await Wit.call(\"t:fixed/w\", \"make\")
  println(made)
  let taken: Result[U8, String] = await Wit.call(\"t:fixed/w\", \"take\", R {{ x: 7u8, y: {value} }})
  println(taken)
}}"
        );
        let mut out = vec![];
        check(&parse(&src).unwrap())
            .unwrap()
            .run_with(&mut out, &serde_json::from_value(policy).unwrap())
            .unwrap();
        String::from_utf8(out).unwrap()
    };
    let mismatch = "Err(\"WIT type mismatch\")\n".repeat(2);
    assert_eq!(call("Int", "bool", "i32", "1"), mismatch);
    assert_eq!(call("Bool", "s64", "i64", "true"), mismatch);
    assert_eq!(
        call("Bool", "bool", "i32", "true"),
        "Ok(R { x: 5, y: true })\nOk(7)\n"
    );
    assert_eq!(
        call("Int", "s64", "i64", "1"),
        "Ok(R { x: 5, y: 6 })\nOk(7)\n"
    );
}
