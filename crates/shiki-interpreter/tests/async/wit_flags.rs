//! `flags` and `enum` through `Wit.call` (#672, ADR 0364 section 3). The
//! guests are core modules that show the exact slots and bytes they receive.
//! The generator has the same cases in `shiki-cli/tests/interop/flags.rs`.
use super::wit_fixed::{outputs, run_bindings};
use super::*;
use shiki_interpreter::wit_bindings;

const FLAGS: [usize; 6] = [1, 8, 9, 16, 17, 32];

fn width(labels: usize) -> usize {
    match labels {
        ..=8 => 1,
        9..=16 => 2,
        _ => 4,
    }
}

fn mask(labels: usize) -> u32 {
    u32::MAX >> (32 - labels)
}

fn names(prefix: &str, n: usize) -> String {
    let names = (0..n).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>();
    names.join(", ")
}

/// A function for every container of `ty`, which has `width` bytes. The guest
/// stores what it received and sets the bits of `dirt` in each item.
fn containers(ty: &str, n: usize, width: usize, dirt: u32) -> (String, String) {
    let store = ["", "i32.store8", "i32.store16", "", "i32.store"][width];
    let (item, end) = (64 + width, 64 + 2 * width);
    let dirty = format!("(i32.or (local.get 1) (i32.const {}))", dirt.cast_signed());
    let wide = if dirt == 0 {
        0
    } else {
        u64::from(dirt) | !0 << 32
    };
    let world = format!(
        "record r{n} {{ before: u8, item: {ty}, after: u8 }} variant v{n} {{ empty, item({ty}), num(f64) }}
export rec{n}: func(x: r{n}) -> r{n}; export tup{n}: func(x: tuple<u8, {ty}>) -> tuple<u8, {ty}>;
export opt{n}: func(x: option<{ty}>) -> option<{ty}>; export res{n}: func(x: result<{ty}, u8>) -> result<{ty}, u8>;
export var{n}: func(x: v{n}) -> v{n}; export many{n}: func(x: list<{ty}>) -> list<{ty}>;
export bytes{n}: func(x: list<{ty}>) -> list<u8>; "
    );
    let mut funcs = format!(
        r#"
(func (export "rec{n}") (param i32 i32 i32) (result i32) call $dirty
  (i32.store8 (i32.const 64) (local.get 0)) ({store} (i32.const {item}) {dirty})
  (i32.store8 (i32.const {end}) (local.get 2)) i32.const 64)
(func (export "var{n}") (param i32 i64) (result i32) call $dirty
  (i32.store8 (i32.const 64) (local.get 0))
  (i64.store (i32.const 72) (i64.or (local.get 1)
    (select (i64.const {}) (i64.const 0) (i32.eq (local.get 0) (i32.const 1))))) i32.const 64)"#,
        wide.cast_signed()
    );
    // Only an item gets the dirt, not the error of a result.
    for (name, item_tag) in [("tup", 253), ("opt", 1), ("res", 0)] {
        funcs += &format!(
            r#"
(func (export "{name}{n}") (param i32 i32) (result i32) call $dirty
  (i32.store8 (i32.const 64) (local.get 0))
  ({store} (i32.const {item}) (select {dirty} (local.get 1) (i32.eq (local.get 0) (i32.const {item_tag})))) i32.const 64)"#
        );
    }
    for (name, scale) in [("many", 1), ("bytes", width)] {
        funcs += &format!(
            r#"
(func (export "{name}{n}") (param i32 i32) (result i32)
  (i32.store (i32.const 64) (local.get 0))
  (i32.store (i32.const 68) (i32.mul (local.get 1) (i32.const {scale}))) i32.const 64)"#
        );
    }
    (world, funcs)
}

/// Echo `value`, and `other` in lists, through every container.
fn echoes(n: usize, value: &str, other: &str) -> String {
    [
        format!("(await rec{n}(R{n} {{ before: 255u8, item: {value}, after: 254u8 }})) == Ok(R{n} {{ before: 255u8, item: {value}, after: 254u8 }})"),
        format!("(await tup{n}((253u8, {value}))) == Ok((253u8, {value}))"),
        format!("(await opt{n}(Some({value}))) == Ok(Some({value}))"),
        format!("(await opt{n}(None)) == Ok(None)"),
        format!("(await res{n}(Ok({value}))) == Ok(Ok({value}))"),
        format!("(await res{n}(Err(9u8))) == Ok(Err(9u8))"),
        format!("(await var{n}(V{n}.Item({value}))) == Ok(V{n}.Item({value}))"),
        format!("(await var{n}(V{n}.Num(-1.5))) == Ok(V{n}.Num(-1.5))"),
        format!("(await var{n}(V{n}.Empty)) == Ok(V{n}.Empty)"),
        format!("(await many{n}([{value}, {other}, {value}])) == Ok([{value}, {other}, {value}])"),
        format!("(await many{n}([])) == Ok([])"),
    ]
    .join("\n")
        + "\n"
}

#[test]
fn wit_flags_keep_their_bits_in_every_position() {
    for n in FLAGS {
        let all = mask(n);
        let (mut world, mut funcs) = containers(&format!("p{n}"), n, width(n), !all);
        world.insert_str(
            0,
            &format!(
                "flags p{n} {{ {} }} export echo{n}: func(x: p{n}) -> p{n}; export slot{n}: func(x: p{n}) -> u32; export raw{n}: func(x: u32) -> p{n}; ",
                names("l", n)
            ),
        );
        for name in ["echo", "slot", "raw"] {
            funcs += &format!("(func (export \"{name}{n}\") (param i32) (result i32) local.get 0)");
        }
        let set = |bits: u32| {
            let on = (0..n).filter(|i| bits >> i & 1 == 1);
            let items = on.map(|i| format!("P{n}.L{i}")).collect::<Vec<_>>();
            if items.is_empty() {
                "EnumSet.empty()".into()
            } else {
                format!("EnumSet.from_array([{}])", items.join(", "))
            }
        };
        let text = |bits: u32| {
            let on = (0..n).filter(|i| bits >> i & 1 == 1);
            let items = on.map(|i| format!("L{i}")).collect::<Vec<_>>();
            format!("Ok(EnumSet{{{}}})", items.join(", "))
        };
        let mut body = String::new();
        let mut want = Vec::new();
        for bits in [0, all, 1, 1 << (n - 1), 0x5555_5555 & all] {
            let value = set(bits);
            body += &format!("await echo{n}({value})\nawait slot{n}({value})\n");
            want.extend([text(bits), format!("Ok({bits})")]);
            // Bits without a label are dropped.
            for dirty in [bits, bits | !all] {
                body += &format!("await raw{n}({dirty}u32)\n");
                want.push(text(bits));
            }
            let bytes = echoes(n, &value, &set(all & !bits));
            want.extend(bytes.lines().map(|_| "true".to_string()));
            body += &bytes;
            // Memory has exactly 1, 2 or 4 bytes for each set.
            body += &format!("await bytes{n}([{value}, {}])\n", set(all));
            let memory = [bits, all]
                .iter()
                .flat_map(|b| b.to_le_bytes()[..width(n)].to_vec())
                .collect::<Vec<_>>();
            want.push(format!("Ok({memory:?})"));
        }
        assert_eq!(outputs(&world, &funcs, &body), want, "{n} flags");
    }
}

/// Memory that the guest fills with ones gives full sets.
#[test]
fn wit_flags_in_dirty_memory_are_masked() {
    let (mut world, mut funcs, mut body, mut want) =
        (String::new(), String::new(), String::new(), vec![]);
    for n in FLAGS {
        world += &format!(
            "flags p{n} {{ {} }} export g{n}: func() -> list<p{n}>; ",
            names("l", n)
        );
        funcs += &format!(
            r#"(func (export "g{n}") (result i32)
  (memory.fill (i32.const 256) (i32.const 255) (i32.const 8))
  (i32.store (i32.const 64) (i32.const 256)) (i32.store (i32.const 68) (i32.const 2)) i32.const 64)"#
        );
        body += &format!("await g{n}()\n");
        let set = format!("EnumSet{{{}}}", names("L", n));
        want.push(format!("Ok([{set}, {set}])"));
    }
    assert_eq!(outputs(&world, &funcs, &body), want);
}

#[test]
fn wit_flags_count_toward_the_payload_limit() {
    let (mut world, mut funcs, mut body, mut want) =
        (String::new(), String::new(), String::new(), vec![]);
    for n in FLAGS {
        world += &format!(
            "flags p{n} {{ {} }} export g{n}: func(x: list<p{n}>) -> u32; ",
            names("l", n)
        );
        funcs += &format!("(func (export \"g{n}\") (param i32 i32) (result i32) local.get 1)");
        let most = (64 << 10) / width(n);
        for count in [most, most + 1] {
            body += &format!("await g{n}(Array.filled({count}, EnumSet.single(P{n}.L0)))\n");
        }
        want.push(format!("Ok({most})"));
        want.push("Err(\"WIT input exceeds its transfer limit of 65536 bytes\")".into());
    }
    assert_eq!(outputs(&world, &funcs, &body), want);
}

#[test]
fn wit_enums_use_the_smallest_discriminant() {
    for (n, width) in [(1, 1), (256, 1), (257, 2)] {
        let (mut world, mut funcs) = containers(&format!("t{n}"), n, width, 0);
        world.insert_str(
            0,
            &format!(
                "enum t{n} {{ {} }} export raw{n}: func(x: u32) -> t{n}; export slot{n}: func(x: t{n}) -> u32; export listed{n}: func(x: u32) -> list<t{n}>; export inner{n}: func(x: u32) -> r{n}; export some{n}: func(x: u32) -> option<t{n}>; ",
                names("c", n)
            ),
        );
        let store = ["", "i32.store8", "i32.store16"][width];
        funcs += &format!(
            r#"
(func (export "raw{n}") (param i32) (result i32) local.get 0)
(func (export "slot{n}") (param i32) (result i32) local.get 0)
(func (export "listed{n}") (param i32) (result i32)
  ({store} (i32.const 256) (local.get 0))
  (i32.store (i32.const 64) (i32.const 256)) (i32.store (i32.const 68) (i32.const 1)) i32.const 64)
(func (export "inner{n}") (param i32) (result i32)
  ({store} (i32.const {at}) (local.get 0)) i32.const 64)
(func (export "some{n}") (param i32) (result i32)
  (i32.store8 (i32.const 64) (i32.const 1)) ({store} (i32.const {at}) (local.get 0)) i32.const 64)"#,
            at = 64 + width
        );
        let last = n - 1;
        let mut body = String::new();
        let mut want = Vec::new();
        for i in [0, last / 2, last] {
            body += &format!("await raw{n}({i}u32)\nawait slot{n}(T{n}.C{i})\n");
            want.extend([format!("Ok(C{i})"), format!("Ok({i})")]);
            let lines = echoes(n, &format!("T{n}.C{i}"), &format!("T{n}.C{last}"));
            want.extend(lines.lines().map(|_| "true".to_string()));
            body += &lines;
        }
        body += &format!("await bytes{n}([T{n}.C{last}, T{n}.C0])\n");
        let bytes = [last as u16, 0].map(|v| v.to_le_bytes()[..width].to_vec());
        want.push(format!("Ok({:?})", bytes.concat()));
        for bad in [n as u32, n as u32 + 1, 65535, 65536, u32::MAX] {
            body += &format!("await raw{n}({bad}u32)\n");
            want.push("Err(\"invalid WIT variant\")".into());
        }
        // A byte has no invalid value for 256 cases.
        if n != 256 {
            for name in ["listed", "inner", "some"] {
                body += &format!("await {name}{n}({n}u32)\n");
                want.push("Err(\"invalid WIT variant\")".into());
            }
        }
        assert_eq!(outputs(&world, &funcs, &body), want, "{n} cases");
    }
}

#[test]
fn wit_flags_match_the_names_and_the_order_of_the_policy() {
    let world = "flags mode { read, write-all, none } export f: func(x: mode) -> mode;";
    let guest = "(func (export \"f\") (param i32) (result i32) local.get 0)";
    let bindings = wit_bindings(&format!("package t:fixed; world w {{ {world} }}")).unwrap();
    assert!(
        bindings.contains("pub enum Mode {\n  Read,\n  WriteAll,\n  CaseNone,\n}\n"),
        "{bindings}"
    );
    assert!(
        bindings.contains("pub async fn f(x: EnumSet[Mode]) -> Result[EnumSet[Mode], String]"),
        "{bindings}"
    );
    let cases = "  Read,\n  WriteAll,\n  CaseNone,\n";
    let mismatch = "Err(\"WIT type mismatch\")";
    for (own, want) in [
        (cases, "Ok(EnumSet{Read})"),
        ("  WriteAll,\n  Read,\n  CaseNone,\n", mismatch),
        ("  Read,\n  WriteSome,\n  CaseNone,\n", mismatch),
        ("  Read,\n  WriteAll,\n", mismatch),
        ("  Read,\n  WriteAll,\n  CaseNone,\n  More,\n", mismatch),
    ] {
        let bindings = bindings.replace(cases, own);
        let out = run_bindings(
            &bindings,
            world,
            guest,
            "await f(EnumSet.single(Mode.Read))",
        );
        assert_eq!(out, [want], "{own}");
    }
    // The enum itself, or a list of it, is not the flags.
    for ty in ["Mode", "Array[Mode]"] {
        let bindings = bindings.replace("EnumSet[Mode]", ty);
        let value = if ty == "Mode" {
            "Mode.Read"
        } else {
            "[Mode.Read]"
        };
        let out = run_bindings(&bindings, world, guest, &format!("await f({value})"));
        assert_eq!(out, [mismatch], "{ty}");
    }
}

#[test]
fn wit_flags_need_1_to_32_labels() {
    for n in [33, 64] {
        let wit = format!(
            "package t:fixed; world w {{\n  flags many {{ {} }}\n  export f: func(x: many);\n}}",
            names("l", n)
        );
        let error = wit_bindings(&wit).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("library.wit:2:9: 'flags' with {n} labels is invalid, expected 1 to 32")
        );
    }
}

/// A WIT type can become `EnumSet` in Shiki. It gives way to the builtin type
/// if the functions use flags.
#[test]
fn a_wit_type_does_not_hide_enum_set() {
    let world = |flags: &str| {
        format!(
            "package t:fixed; world w {{ record enum-set {{ n: s64 }} {flags} export g: func(x: enum-set); }}"
        )
    };
    let plain = wit_bindings(&world("")).unwrap();
    assert!(plain.contains("fn g(x: EnumSet) ->"), "{plain}");
    let mixed = wit_bindings(&world("flags mode { read } export f: func(x: mode);")).unwrap();
    for part in [
        "pub struct WitEnumSet {",
        "fn g(x: WitEnumSet) ->",
        "fn f(x: EnumSet[Mode]) ->",
    ] {
        assert!(mixed.contains(part), "{mixed}");
    }
    let program = parse(&mixed).unwrap();
    check(&program).unwrap();
}
