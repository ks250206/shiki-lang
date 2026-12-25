use super::*;
use shiki_interpreter::wit_bindings;
use shiki_syntax::load;
use std::fs;

const WIT: &str = include_str!("../../../../examples/wit/labels.wit");
const WAT: &str = include_str!("../../../../examples/wit/labels.wat");

fn invoke(wit: &str, module: &str, exports: &[&str], body: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("labels.wit"), wit).unwrap();
    fs::write(dir.path().join("guest.wat"), module).unwrap();
    let policy = json!({"wit_modules":{"samples:labels/service":{
        "module":dir.path().join("guest.wat"),"interface":dir.path().join("labels.wit"),"exports":exports
    }}});
    run(body, policy)
}

#[test]
fn wit_generated_wrappers_resolve_relative_paths_and_validate_fields() {
    let generated = wit_bindings(WIT).unwrap();
    assert_eq!(
        generated,
        include_str!("../../../../examples/wit/labels.shiki")
    );
    let src = include_str!("../../../../examples/wit/main.shiki");
    let wrong = src.replace("42", "false");
    let bad = load(&wrong, |_, _| Ok(generated.clone())).unwrap();
    assert_eq!(check(&bad).err().unwrap().code, "SHK-T001");
    let missing = load(&src.replace("Unsafe, ", ""), |_, _| Ok(generated.clone())).unwrap();
    assert_eq!(check(&missing).err().unwrap().code, "SHK-E001");
    let p = load(src, |_, _| Ok(generated.clone())).unwrap();
    let checked = check(&p).unwrap();
    let policy = Policy::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/wit/policy.json"
    ))
    .unwrap();
    let mut out = vec![];
    checked.run_with(&mut out, &policy).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "測定\n42\n");
    let err = checked.run(&mut vec![]).unwrap_err();
    assert_eq!(err.message, "permission denied: Wit.call");
}

#[test]
fn wit_policy_and_schema_are_checked_independently_of_core_types() {
    let body = r#"
        let typed: Result[String,String] = await Wit.call("samples:labels/service", "make-label", "bad", 3)
        println(typed)
        let denied: Result[String,String] = await Wit.call("samples:labels/service", "caption", "x")
        println(denied)
    "#;
    assert_eq!(
        invoke(WIT, WAT, &["make-label"], body),
        "Err(\"WIT type mismatch\")\nErr(\"permission denied: Wit.call\")\n"
    );
    let body = r#"
        let result:Result[String,String] = await Wit.call("samples:labels/service","echo","test")
        println(result)"#;
    let wit = "package samples:labels; world service { export echo: func(s:string) -> string; }";
    assert_eq!(
        invoke(
            wit,
            r#"(module (func (export "echo") (param i64) (result i32) i32.const 0))"#,
            &["echo"],
            body
        ),
        "Err(\"WIT guest signature mismatch\")\n"
    );
    assert!(
        invoke(
            wit,
            r#"(module (func (export "echo") (param i32 i32) (result i32) i32.const 0))"#,
            &["echo"],
            body
        )
        .starts_with("Err(")
    );
}

#[test]
fn wit_rejects_invalid_memory_and_exhausted_fuel() {
    let wit = "package samples:labels; world service { export text: func() -> string; }";
    let body = r#"let value:Result[String, String] = await Wit.call("samples:labels/service","text")
        println(value)"#;
    for output in [
        "i32.const -4",
        "i32.const 3",
        "loop $again br $again end i32.const 0",
        "i32.const 4 i32.const -1 i32.store i32.const 0",
        "i32.const 4 i32.const 1 i32.store i32.const 0 i32.const 255 i32.store8 i32.const 0 i32.const 9 i32.store i32.const 9 i32.const 255 i32.store8 i32.const 0",
    ] {
        let wat = format!(
            "(module (memory (export \"memory\") 1) (func (export \"text\") (result i32) {output}))"
        );
        assert!(
            invoke(wit, &wat, &["text"], body).starts_with("Err("),
            "{output}"
        );
    }
}

#[test]
fn wit_scalar_options_lists_and_unit_use_canonical_signatures() {
    let wit = r#"package samples:labels;
        world service {
            export echo: func(names: list<string>) -> list<string>;
            export option-value: func(value: option<s64>) -> option<s64>;
            export noop: func();
            export twice: func(x: f64) -> f64;
            export flip: func(x: bool) -> bool;
            export scalar: func(c: char) -> char;
        }"#;
    let wat = r#"(module
        (memory (export "memory") 1)
        (global $p (mut i32) (i32.const 1024))
        (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
            global.get $p global.get $p i32.const 256 i32.add global.set $p)
        (func (export "echo") (param i32 i32) (result i32)
            i32.const 0 local.get 0 i32.store
            i32.const 4 local.get 1 i32.store
            i32.const 0)
        (func (export "option-value") (param i32 i64) (result i32)
            i32.const 0 local.get 0 i32.store8
            i32.const 8 local.get 1 i64.store
            i32.const 0)
        (func (export "noop"))
        (func (export "twice") (param f64) (result f64) local.get 0 f64.const 2 f64.mul)
        (func (export "flip") (param i32) (result i32) local.get 0 i32.eqz)
        (func (export "scalar") (param i32) (result i32) local.get 0)
    )"#;
    let names = ["echo", "option-value", "noop", "twice", "flip", "scalar"];
    let src = format!(
        r#"{}
        async fn main() effects {{ Async, Console, Unsafe }} {{
          println(await echo(["北","南"]))
          println(await option_value(Some(41)))
          println(await option_value(None))
          println(await noop())
          println(await twice(2.5))
          println(await flip(true))
          println(await scalar('夢'))
        }}"#,
        wit_bindings(wit).unwrap()
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("guest.wit"), wit).unwrap();
    fs::write(path.join("guest.wat"), wat).unwrap();
    let grants = json!({"wit_modules":{"samples:labels/service":{
        "module":path.join("guest.wat"), "interface":path.join("guest.wit"), "exports":names
    }}});
    let prog = parse(&src).unwrap();
    let mut out = vec![];
    check(&prog)
        .unwrap()
        .run_with(&mut out, &serde_json::from_value(grants).unwrap())
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "Ok([\"北\", \"南\"])\nOk(Some(41))\nOk(None)\nOk(())\nOk(5)\nOk(false)\nOk('夢')\n"
    );
}

#[test]
fn wit_f32_variant_result_tuple_and_nested_option_round_trip() {
    let wit = r#"package samples:extended;
        world service {
            enum color { red, green, blue }
            variant status { good, bad(s64), pair(tuple<s64, f32>) }
            export scale-f32: func(x: f32) -> f32;
            export next-color: func(c: color) -> color;
            export inspect-status: func(s: status) -> result<status, string>;
            export nested-opt: func(v: option<option<s64>>) -> option<option<s64>>;
            export swap-pair: func(p: tuple<s64, f32>) -> tuple<f32, s64>;
        }"#;
    let wat = r#"(module
        (memory (export "memory") 1)
        (global $p (mut i32) (i32.const 1024))
        (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
            global.get $p global.get $p i32.const 256 i32.add global.set $p)
        (func (export "scale-f32") (param f32) (result f32)
            local.get 0 f32.const 2.0 f32.mul)
        (func (export "next-color") (param i32) (result i32)
            local.get 0 i32.const 1 i32.add i32.const 3 i32.rem_u)
        ;; status flat params: [disc:i32, slot0:i64, slot1:f32] -> returns ptr to result<status, string>
        ;; layout of status: disc(1), pad(7), payload@8 (size 16: s64@0, f32@8, pad 4) => size 24, align 8
        ;; layout of result<status, string>: disc(1), pad(7), payload@8 (status:24) => size 32, align 8
        (func (export "inspect-status") (param i32 i64 f32) (result i32)
            ;; write Ok (disc 0) with the received status echoed back at offset 8
            i32.const 0 i32.const 0 i32.store8
            i32.const 8 local.get 0 i32.store8
            i32.const 16 local.get 1 i64.store
            i32.const 24 local.get 2 f32.store
            i32.const 0)
        ;; option<option<s64>> flat params: [outer:i32, inner:i32, val:i64] -> ptr to 24-byte layout
        (func (export "nested-opt") (param i32 i32 i64) (result i32)
            i32.const 64 local.get 0 i32.store8
            i32.const 72 local.get 1 i32.store8
            i32.const 80 local.get 2 i64.store
            i32.const 64)
        ;; tuple<s64, f32> flat params: [i64, f32] -> ptr to tuple<f32, s64> (f32@0, s64@8)
        (func (export "swap-pair") (param i64 f32) (result i32)
            i32.const 128 local.get 1 f32.store
            i32.const 136 local.get 0 i64.store
            i32.const 128)
    )"#;
    let names = [
        "scale-f32",
        "next-color",
        "inspect-status",
        "nested-opt",
        "swap-pair",
    ];
    let src = format!(
        r#"{}
        async fn main() effects {{ Async, Console, Unsafe }} {{
          println(await scale_f32(1.5f32))
          println(await next_color(Color.Green))
          println(await inspect_status(Status.Good))
          println(await inspect_status(Status.Bad(7)))
          println(await inspect_status(Status.Pair((9, 2.5f32))))
          println(await nested_opt(None))
          println(await nested_opt(Some(None)))
          println(await nested_opt(Some(Some(42))))
          println(await swap_pair((11, 3.5f32)))
        }}"#,
        wit_bindings(wit).unwrap()
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("guest.wit"), wit).unwrap();
    fs::write(path.join("guest.wat"), wat).unwrap();
    let grants = json!({"wit_modules":{"samples:extended/service":{
        "module":path.join("guest.wat"), "interface":path.join("guest.wit"), "exports":names
    }}});
    let prog = parse(&src).unwrap();
    let mut out = vec![];
    check(&prog)
        .unwrap()
        .run_with(&mut out, &serde_json::from_value(grants).unwrap())
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        concat!(
            "Ok(3)\n",
            "Ok(Blue)\n",
            "Ok(Ok(Good))\n",
            "Ok(Ok(Bad(7)))\n",
            "Ok(Ok(Pair((9, 2.5))))\n",
            "Ok(None)\n",
            "Ok(Some(None))\n",
            "Ok(Some(Some(42)))\n",
            "Ok((3.5, 11))\n",
        )
    );
}

#[test]
fn wit_lifted_variants_preserve_qualified_and_disambiguated_tags() {
    let wit = r#"package samples:tags;
        world service {
            enum color { red, green }
            enum light { red, amber }
            export echo-color: func(c: color, l: light) -> color;
        }"#;
    let wat = r#"(module
        (func (export "echo-color") (param i32 i32) (result i32) local.get 0)
    )"#;
    let bindings = wit_bindings(wit).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("guest.wit"), wit).unwrap();
    fs::write(path.join("guest.wat"), wat).unwrap();
    let grants = json!({"wit_modules":{"samples:tags/service":{
        "module":path.join("guest.wat"), "interface":path.join("guest.wit"), "exports":["echo-color"]
    }}});
    let policy: Policy = serde_json::from_value(grants).unwrap();

    // Case 1: Inline colliding enums (`Color@Red` vs `Light@Red`).
    let inline_src = format!(
        r#"{bindings}
        async fn main() effects {{ Async, Console, Unsafe }} {{
          let r = await echo_color(Color.Red, Light.Amber)
          println(r == Ok(Color.Red))
          let matched = match r {{
            Ok(Color.Red) => "red",
            _ => "other",
          }}
          println(matched)
        }}"#
    );
    let mut out = vec![];
    check(&parse(&inline_src).unwrap())
        .unwrap()
        .run_with(&mut out, &policy)
        .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "true\nred\n");

    // Case 2: Imported generated bindings module (`api.Color.Red`).
    let main_src = r#"import api
        async fn main() effects { Async, Console, Unsafe } {
          let r = await api.echo_color(api.Color.Red, api.Light.Amber)
          println(r == Ok(api.Color.Red))
          let matched = match r {
            Ok(api.Color.Red) => "red",
            _ => "other",
          }
          println(matched)
        }"#;
    let prog = load(main_src, |_, _| Ok(bindings.clone())).unwrap();
    let mut out2 = vec![];
    check(&prog).unwrap().run_with(&mut out2, &policy).unwrap();
    assert_eq!(String::from_utf8(out2).unwrap(), "true\nred\n");
}

#[test]
fn wit_rejects_unavailable_profiles() {
    for wit in [
        "package x:y; world w { import anything: func(); export ok: func(); }",
        "package x:y; world w { resource r; export big: func() -> r; }",
    ] {
        assert!(wit_bindings(wit).is_err());
    }
}

const STORE: &str = "package acme:app;
package acme:store@1.2.0 { interface kv { record entry { n: s64 } get: func(e: entry) -> s64; } }
package acme:store@2.0.0 { interface kv { record entry { n: s64 } get: func(e: entry) -> s64; } }
package acme:types { interface t { record size { n: s64 } } }
world other { export get: func() -> s64; }
world app {
  use acme:types/t.{size};
  export acme:store/kv@1.2.0;
  export acme:store/kv@2.0.0;
  export ops: interface { get: func() -> s64; }
  export measure: func(s: size) -> s64;
}";

const STORE_WAT: &str = r#"(module
    (func (export "acme:store/kv@1.2.0#get") (param i64) (result i64) local.get 0 i64.const 1 i64.add)
    (func (export "acme:store/kv@2.0.0#get") (param i64) (result i64) local.get 0 i64.const 2 i64.add)
    (func (export "ops#get") (result i64) i64.const 7)
    (func (export "measure") (param i64) (result i64) local.get 0)
    (func (export "get") (result i64) i64.const 99))"#;

#[test]
fn wit_interface_functions_need_a_grant_for_their_interface_and_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    // One package as a directory with several worlds.
    fs::create_dir(path.join("wit")).unwrap();
    fs::write(path.join("wit/app.wit"), STORE).unwrap();
    fs::write(path.join("guest.wat"), STORE_WAT).unwrap();
    let e = shiki_interpreter::wit_bindings_from(&path.join("wit"), None).unwrap_err();
    assert!(
        e.contains("acme:app/app") && e.contains("acme:app/other"),
        "{e}"
    );
    let bindings = shiki_interpreter::wit_bindings_from(&path.join("wit"), Some("app")).unwrap();
    // The two versions of `entry` are different types.
    assert!(
        bindings.contains("pub struct KvV1_2_0Entry {"),
        "{bindings}"
    );
    assert!(
        bindings.contains("pub async fn kv_v2_0_0_get(e: KvV2_0_0Entry)"),
        "{bindings}"
    );
    let run = |exports: &[&str]| {
        let grants = json!({"wit_modules":{"acme:app/app":{
            "module":path.join("guest.wat"), "interface":path.join("wit"), "exports":exports
        }}});
        let source = format!(
            "{bindings}
async fn main() effects {{ Async, Console, Unsafe }} {{
  println(await kv_v1_2_0_get(KvV1_2_0Entry {{ n: 10 }}))
  println(await kv_v2_0_0_get(KvV2_0_0Entry {{ n: 10 }}))
  println(await ops_get())
  println(await measure(Size {{ n: 5 }}))
}}"
        );
        let mut out = vec![];
        check(&parse(&source).unwrap())
            .unwrap()
            .run_with(&mut out, &serde_json::from_value(grants).unwrap())
            .unwrap();
        String::from_utf8(out).unwrap()
    };
    let denied = "Err(\"permission denied: Wit.call\")";
    assert_eq!(
        run(&[
            "acme:store/kv@1.2.0#get",
            "acme:store/kv@2.0.0#get",
            "ops#get",
            "measure"
        ]),
        "Ok(11)\nOk(12)\nOk(7)\nOk(5)\n"
    );
    // A grant names one version, and a bare name grants no interface.
    assert_eq!(
        run(&[
            "acme:store/kv@2.0.0#get",
            "acme:store/kv#get",
            "get",
            "kv#get"
        ]),
        format!("{denied}\nOk(12)\n{denied}\n{denied}\n")
    );
}

#[test]
fn a_policy_names_the_exact_world() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(
        path.join("store.wit"),
        "package acme:store@2.0.0; world service { export get: func() -> s64; }",
    )
    .unwrap();
    fs::write(
        path.join("guest.wat"),
        r#"(module (func (export "get") (result i64) i64.const 7))"#,
    )
    .unwrap();
    let call = |world: &str| {
        let policy = json!({"wit_modules":{world:{
            "module":path.join("guest.wat"), "interface":path.join("store.wit"), "exports":["get"]
        }}});
        run(
            &format!("let r: Result[Int, String] = await Wit.call({world:?}, \"get\")\nprintln(r)"),
            policy,
        )
    };
    assert_eq!(call("acme:store/service@2.0.0"), "Ok(7)\n");
    // The grant and the call agree on these names, but they would also match
    // another package or version later.
    for world in ["service", "acme:store/service", "acme:store/service@1.0.0"] {
        let out = call(world);
        assert!(
            out.starts_with("Err(") && out.contains(&format!("unknown WIT world '{world}'")),
            "{out}"
        );
    }
}

#[test]
fn wit_errors_have_positions_and_distinct_types_do_not_merge() {
    let error = |body: &str| wit_bindings(&format!("package a:b;\n{body}")).unwrap_err();
    for (body, parts) in [
        (
            "world w { resource r; export f: func(x: list<borrow<r>>); }",
            ["library.wit:2:", "unsupported WIT resource"],
        ),
        (
            "world w { import g: func(); export f: func(); }",
            ["library.wit:2:", "WIT imports are not supported"],
        ),
        (
            "world w { resource r; export f: func(x: r); }",
            [
                "library.wit:2:20: ",
                "WIT imports are not supported: resource 'r' of import",
            ],
        ),
        (
            "interface i { resource r; } world w { use i.{r}; export f: func() -> option<r>; }",
            [
                "library.wit:2:24: ",
                "WIT imports are not supported: resource 'r' of import a:b/i",
            ],
        ),
        (
            "world w { export i: interface { resource r; f: func() -> tuple<r, option<list<r>>>; } }",
            [
                "library.wit:2:",
                "unsupported WIT resource inside a list, record or variant",
            ],
        ),
        (
            "world w { export kv: interface { get: func(); } export kv-get: func(); }",
            [
                "library.wit:2:34: colliding WIT function names: 'export kv#get' and 'export kv-get' (library.wit:2:56)",
                "both become 'kv_get'",
            ],
        ),
        (
            "world w { export kv-get: func(); export kv: interface { get: func(); } }",
            [
                "library.wit:2:57: colliding WIT function names: 'export kv#get' and 'export kv-get' (library.wit:2:18)",
                "both become 'kv_get'",
            ],
        ),
        (
            "world w { record int { n: s64 } record wit-int { m: s64 } export f: func(a: int, b: wit-int); }",
            [
                "library.wit:2:40: colliding WIT type names: 'wit-int' of import world a:b/w and 'int' of import world a:b/w (library.wit:2:18)",
                "both become 'WitInt'",
            ],
        ),
    ] {
        let e = error(body);
        for part in parts {
            assert!(e.contains(part), "{e}");
        }
    }
}

/// The checks that come before the component helper starts.
#[test]
fn the_wasmtime_engine_is_explicit_and_never_a_fallback() {
    let grant = |extra: serde_json::Value| {
        let mut grant = json!({"module":"m.wasm", "interface":"w.wit", "exports":["f"]});
        grant
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<Policy>(json!({"wit_modules":{"a:b/w":grant}}))
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let absolute = std::env::temp_dir().join("helper");
    for ok in [
        json!({}),
        json!({"engine":"wasmi"}),
        json!({"engine":"wasmtime"}),
        json!({"engine":"wasmtime", "helper":absolute, "fuel":100_000_000_000u64}),
        json!({"engine":"wasmtime", "max_sessions":32, "max_resources":65535}),
        json!({"fuel":1, "memory_limit":1, "transfer_limit":1, "module_limit":1}),
        json!({"fuel":null, "memory_limit":null, "transfer_limit":null, "module_limit":null}),
        json!({"fuel":100_000_000_000u64, "memory_limit":268_435_456,
            "transfer_limit":8_388_608, "module_limit":16_777_216}),
        json!({"engine":"wasmtime", "max_sessions":0, "max_resources":null}),
    ] {
        grant(ok).unwrap();
    }
    for (bad, want) in [
        (json!({"engine":"auto"}), "unknown variant `auto`"),
        (json!({"helper":absolute}), "needs \"engine\": \"wasmtime\""),
        (
            json!({"engine":"wasmtime", "helper":"helper"}),
            "absolute path",
        ),
        (
            json!({"engine":"wasmtime", "helper":std::env::temp_dir().join("a").join("..").join("helper")}),
            "must not contain '..'",
        ),
        (json!({"engine":"wasmtime", "fuel":0}), "expected 'fuel'"),
        (
            json!({"engine":"wasmtime", "fuel":100_000_000_001u64}),
            "expected 'fuel'",
        ),
        (
            json!({"max_sessions":1}),
            "'max_sessions' and 'max_resources' of a WIT module need \"engine\": \"wasmtime\"",
        ),
        (
            json!({"engine":"wasmi", "max_resources":0}),
            "need \"engine\": \"wasmtime\"",
        ),
        (
            json!({"engine":"wasmtime", "max_sessions":33}),
            "max_sessions",
        ),
        (
            json!({"engine":"wasmtime", "max_sessions":-1}),
            "invalid value",
        ),
        (
            json!({"engine":"wasmtime", "max_resources":65536}),
            "max_resources",
        ),
        (json!({"engin":"wasmtime"}), "unknown field `engin`"),
        (
            json!({"memory_limit":0}),
            "expected 'memory_limit' of a WIT module in 1..=268435456",
        ),
        (
            json!({"memory_limit":268_435_457}),
            "expected 'memory_limit' of a WIT module in 1..=268435456",
        ),
        (
            json!({"transfer_limit":8_388_609}),
            "expected 'transfer_limit' of a WIT module in 1..=8388608",
        ),
        (
            json!({"module_limit":16_777_217}),
            "expected 'module_limit' of a WIT module in 1..=16777216",
        ),
        (json!({"fuel":-1}), "invalid value"),
        (json!({"transfer_limit":65536.5}), "invalid type"),
    ] {
        let e = grant(bad).unwrap_err();
        assert!(e.contains(want), "{e}");
    }

    let dir = tempfile::tempdir().unwrap();
    let wit = "package a:b; world w { enum e { x, y } export f: func(s: string, e: e) -> s64; }";
    fs::write(dir.path().join("w.wit"), wit).unwrap();
    let call = |n: usize| {
        // No module exists, so an error about the data comes before it is read.
        let policy = json!({"wit_modules":{"a:b/w":{
            "module":dir.path().join("none.wasm"), "interface":dir.path().join("w.wit"),
            "exports":["f"], "engine":"wasmtime", "helper":absolute,
        }}});
        let text = "a".repeat(n);
        let source = format!(
            "{}\nasync fn main() effects {{ Async, Console, Unsafe }} {{ println(await f({text:?}, E.Y)) }}",
            wit_bindings(wit).unwrap()
        );
        let mut out = vec![];
        check(&parse(&source).unwrap())
            .unwrap()
            .run_with(&mut out, &serde_json::from_value(policy).unwrap())
            .unwrap();
        String::from_utf8(out).unwrap()
    };
    // 8 for the string and 1 for the enum.
    let limit = 65_536 - 9;
    let too_much = "Err(\"WIT input exceeds its transfer limit of 65536 bytes\")\n";
    assert_eq!(call(limit + 1), too_much);
    let e = call(limit);
    assert!(e.starts_with("Err(") && e != too_much, "{e}");
}
