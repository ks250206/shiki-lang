use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn success(dir: &Path, args: &[&str]) -> String {
    let out = cli(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn wit_bindings_generates_the_example_without_overwriting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for f in ["labels.wit", "labels.wat", "main.shiki", "policy.json"] {
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/wit")
                .join(f),
            dir.join(f),
        )
        .unwrap();
    }
    let source = success(dir, &["wit-bindings", "labels.wit"]);
    assert_eq!(source, include_str!("../../../examples/wit/labels.shiki"));
    let generate = ["wit-bindings", "labels.wit", "-o", "labels.shiki"];
    success(dir, &generate);
    assert_eq!(
        success(dir, &["run", "main.shiki", "--policy", "policy.json"]),
        "測定\n42\n"
    );
    assert!(!cli(dir, &["run", "main.shiki"]).status.success());
    fs::write(dir.join("labels.shiki"), "existing").unwrap();
    assert!(!cli(dir, &generate).status.success());
    assert_eq!(
        fs::read_to_string(dir.join("labels.shiki")).unwrap(),
        "existing"
    );
}

#[test]
fn shiki_component_round_trips_through_generated_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("guest.shiki"),
        "pub fn caption(a: String, b: String) -> String { a + b }",
    )
    .unwrap();
    success(dir, &["build", "guest.shiki", "--target", "wit"]);
    success(
        dir,
        &[
            "build",
            "guest.shiki",
            "--target",
            "component",
            "-o",
            "guest.component.wasm",
        ],
    );
    success(dir, &["wit-bindings", "guest.wit", "-o", "api.shiki"]);
    fs::write(dir.join("policy.json"), r#"{"wit_modules":{"shiki:library/library":{"interface":"guest.wit","module":"guest.component.wasm","exports":["caption"]}}}"#).unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import api
async fn main() effects { Async, Unsafe, Console } {
    println(await api.caption("north","🌙"))
}"#,
    )
    .unwrap();
    assert_eq!(
        success(dir, &["run", "main.shiki", "--policy", "policy.json"]),
        "Ok(\"north🌙\")\n"
    );
}

/// How many instructions of each kind the Core modules of a component have.
fn gc_operations(component: &[u8]) -> [usize; 2] {
    use wasmparser::{Operator, Parser, Payload};
    let [mut structs, mut arrays] = [0, 0];
    for payload in Parser::new(0).parse_all(component) {
        let Payload::CodeSectionEntry(body) = payload.unwrap() else {
            continue;
        };
        for operator in body.get_operators_reader().unwrap() {
            match operator.unwrap() {
                Operator::StructNew { .. } | Operator::StructGet { .. } => structs += 1,
                Operator::ArrayNew { .. }
                | Operator::ArrayNewDefault { .. }
                | Operator::ArrayGet { .. }
                | Operator::ArraySet { .. } => arrays += 1,
                _ => {}
            }
        }
    }
    [structs, arrays]
}

/// Records and lists on the ordinary Wasm GC path (#678). The test above only
/// covers string concatenation, which uses neither Wasm GC nor exceptions.
#[test]
fn a_gc_component_round_trips_records_and_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("guest.shiki"),
        "pub struct Reading { pub name: String, pub values: Array[Int], pub scale: F64 }
pub struct Total { pub name: String, pub sum: Int, pub scaled: Array[F64] }
pub fn totals(readings: Array[Reading]) -> Result[Array[Total], String] {
  let mut out = []
  for r in readings {
    if r.values.is_empty() { return Err(\"empty: \" + r.name) }
    let mut sum = 0
    for x in r.values { sum += x }
    out = out.push(Total { name: r.name + \"!\", sum, scaled: r.values.iter().map(fn(x) { x.to_f64() * r.scale }).collect() })
  }
  Ok(out)
}
pub fn echo(reading: Reading) -> Reading { reading }
",
    )
    .unwrap();
    fs::write(
        dir.join("text.shiki"),
        "pub fn caption(a: String, b: String) -> String { a + b }",
    )
    .unwrap();
    for name in ["guest", "text"] {
        let source = format!("{name}.shiki");
        let output = format!("{name}.component.wasm");
        let args = ["build", &source, "--target", "component", "-o", &output];
        success(dir, &args);
    }
    let component = fs::read(dir.join("guest.component.wasm")).unwrap();
    let [structs, arrays] = gc_operations(&component);
    assert!(structs > 0 && arrays > 0, "{structs} {arrays}");
    let text = fs::read(dir.join("text.component.wasm")).unwrap();
    assert_eq!(gc_operations(&text), [0, 0]);

    // The types return through generated bindings.
    success(dir, &["build", "guest.shiki", "--target", "wit"]);
    success(dir, &["wit-bindings", "guest.wit", "-o", "api.shiki"]);
    let api = fs::read_to_string(dir.join("api.shiki")).unwrap();
    for part in [
        "pub struct Reading {\n  pub name: String,\n  pub values: Array[Int],\n  pub scale: F64,\n}",
        "(readings: Array[Reading]) -> Result[Result[Array[Total], String], String]",
    ] {
        assert!(api.contains(part), "{api}");
    }
    fs::write(
        dir.join("main.shiki"),
        r#"import api
async fn main() effects { Async, Unsafe, Console } {
  println(await api.echo(api.Reading { name: "a", values: [1, 2], scale: 0.5 }))
}"#,
    )
    .unwrap();
    success(dir, &["check", "main.shiki"]);
    fs::write(dir.join("policy.json"), r#"{"wit_modules":{"shiki:library/library":{"interface":"guest.wit","module":"guest.component.wasm","exports":["echo"]}}}"#).unwrap();
    // Wasmi has no Wasm GC, so the call ends in an `Err` (see #674).
    let out = success(dir, &["run", "main.shiki", "--policy", "policy.json"]);
    assert!(
        out.starts_with("Err(") && (out.contains("exceptions") || out.contains("gc")),
        "{out}"
    );

    // The values return through a host that has Wasm GC.
    if Command::new("wasmtime").arg("--version").output().is_err() {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        eprintln!("Wasmtime unavailable");
        return;
    }
    for (call, want) in [
        (
            r#"totals([{name: "炉", values: [3, -5, 9007199254740993], scale: 0.5}, {name: "", values: [1], scale: -2}])"#,
            r#"ok([{name: "炉!", sum: 9007199254740991, scaled: [1.5, -2.5, 4503599627370496]}, {name: "!", sum: 1, scaled: [-2]}])"#,
        ),
        (
            r#"totals([{name: "a", values: [1], scale: 1}, {name: "b", values: [], scale: 1}])"#,
            r#"err("empty: b")"#,
        ),
        ("totals([])", "ok([])"),
        (
            r#"echo({name: "🌙", values: [], scale: 0.1})"#,
            r#"{name: "🌙", values: [], scale: 0.1}"#,
        ),
    ] {
        let out = Command::new("wasmtime")
            .current_dir(dir)
            .args(["run", "-C", "cache=n", "-W"])
            .arg("gc=y,function-references=y,exceptions=y")
            .args(["--invoke", call, "guest.component.wasm"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{call}: {out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim_end(),
            want,
            "{call}"
        );
    }
}

#[test]
fn wit_bindings_round_trips_shiki_build_wit_types_427() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("rt.shiki"),
        r#"pub enum Status {
  Good,
  Bad(Int),
  Pair(Int, F32),
}

pub fn check_f32(x: F32) -> Result[Status, String] {
  if x > 0.0f32 { Ok(Status.Good) } else { Ok(Status.Bad(1)) }
}

pub fn nested_opt(x: Option[Option[Int]]) -> Option[Option[Int]] {
  x
}

pub fn unit_results(flag: Bool) -> Result[Unit, String] {
  if flag { Ok(()) } else { Err("nope") }
}
"#,
    )
    .unwrap();
    success(
        dir,
        &["build", "--target", "wit", "-o", "rt.wit", "rt.shiki"],
    );
    let generated = success(dir, &["wit-bindings", "rt.wit", "-o", "client.shiki"]);
    assert!(generated.is_empty());
    let client = fs::read_to_string(dir.join("client.shiki")).unwrap();
    assert!(client.contains("pub enum Status"), "{client}");
    assert!(client.contains("x: F32"), "{client}");
    assert!(client.contains("Result[Status, String]"), "{client}");
    assert!(client.contains("Option[Option[Int]]"), "{client}");
    assert!(client.contains("Result[Unit, String]"), "{client}");
    success(dir, &["check", "client.shiki"]);
}

#[test]
fn wit_bindings_selects_a_world_from_a_directory_with_deps() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("wit/deps/types")).unwrap();
    for (path, text) in [
        (
            "wit/a.wit",
            "package acme:app@1.0.0;\nworld one { export f: func() -> s64; }",
        ),
        (
            "wit/b.wit",
            "world two { use acme:types/t@0.1.0.{size as extent}; export g: func(s: extent) -> s64; }",
        ),
        (
            "wit/deps/types/t.wit",
            "package acme:types@0.1.0; interface t { type unit = s64; record size { width: unit } }",
        ),
    ] {
        fs::write(dir.join(path), text).unwrap();
    }
    let failure = |args: &[&str]| {
        let out = cli(dir, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    let e = failure(&["wit-bindings", "wit"]);
    for part in [
        "--world",
        "acme:app/one@1.0.0",
        "acme:app/two@1.0.0",
        "b.wit:1:7",
    ] {
        assert!(e.contains(part), "{e}");
    }
    let e = failure(&["wit-bindings", "wit", "--world", "three"]);
    assert!(e.contains("unknown WIT world 'three'"), "{e}");

    let source = success(dir, &["wit-bindings", "wit", "--world", "two"]);
    assert!(source.contains("acme:app/two@1.0.0"), "{source}");
    // The alias of a `use` keeps the name of its definition.
    assert!(
        source.contains("pub struct Size {\n  pub width: Int,"),
        "{source}"
    );
    let qualified = [
        "wit-bindings",
        "--world",
        "acme:app/two@1.0.0",
        "-o",
        "api.shiki",
        "wit",
    ];
    assert!(success(dir, &qualified).is_empty());
    assert_eq!(fs::read_to_string(dir.join("api.shiki")).unwrap(), source);
    success(dir, &["check", "api.shiki"]);

    fs::remove_file(dir.join("wit/deps/types/t.wit")).unwrap();
    let e = failure(&["wit-bindings", "wit", "--world", "one"]);
    assert!(
        e.contains("b.wit:1:17: package 'acme:types@0.1.0' was not found"),
        "{e}"
    );

    for args in [
        &["wit-bindings"][..],
        &["wit-bindings", "wit", "--world"],
        &["wit-bindings", "wit", "--world", "one", "--world", "two"],
        &["wit-bindings", "wit", "-o"],
        &["wit-bindings", "wit", "wit"],
        &["wit-bindings", "wit", "--other", "x"],
    ] {
        assert_eq!(cli(dir, args).status.code(), Some(2), "{args:?}");
    }

    // The next option is not the value of this one.
    for (args, option) in [
        (
            &["wit-bindings", "wit", "--world", "-o", "x.shiki"][..],
            "--world",
        ),
        (&["wit-bindings", "wit", "--world", "--other"], "--world"),
        (&["wit-bindings", "wit", "--world"], "--world"),
        (&["wit-bindings", "wit", "-o", "--world", "one"], "-o"),
    ] {
        let out = cli(dir, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let e = String::from_utf8(out.stderr).unwrap();
        assert!(e.contains(&format!("missing value for '{option}'")), "{e}");
    }
    assert!(!dir.join("x.shiki").exists());
}

/// In Wasmi, `Wit.call` can call an exported interface of a core module, but
/// not one of a component. The component helper has its own tests, and this
/// one covers what happens before it starts.
#[test]
fn a_component_that_exports_an_interface_needs_the_helper() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let wit = "package acme:store@1.0.0;
interface kv { get: func(n: s64) -> s64; }
world service { export kv; export plain: func(n: s64) -> s64; }";
    fs::write(dir.join("kv.wit"), wit).unwrap();
    let mut core = wat::parse_str(
        r#"(module
            (func (export "acme:store/kv@1.0.0#get") (param i64) (result i64) local.get 0)
            (func (export "plain") (param i64) (result i64) local.get 0))"#,
    )
    .unwrap();
    fs::write(dir.join("core.wasm"), &core).unwrap();
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_str("kv.wit", wit).unwrap();
    let world = resolve.select_world(&[package], None).unwrap();
    wit_component::embed_component_metadata(
        &mut core,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .unwrap();
    let component = wit_component::ComponentEncoder::default()
        .module(&core)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    fs::write(dir.join("component.wasm"), component).unwrap();
    success(dir, &["wit-bindings", "kv.wit", "-o", "api.shiki"]);
    fs::write(
        dir.join("main.shiki"),
        "import api
async fn main() effects { Async, Unsafe, Console } {
  println(await api.kv_get(41))
}",
    )
    .unwrap();
    let run = |module: &str| {
        let policy = serde_json::json!({"wit_modules":{"acme:store/service@1.0.0":{
            "module":module, "interface":"kv.wit", "exports":["acme:store/kv@1.0.0#get"]
        }}});
        fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
        success(dir, &["run", "main.shiki", "--policy", "policy.json"])
    };
    assert_eq!(run("core.wasm"), "Ok(41)\n");
    let out = run("component.wasm");
    assert!(
        out.contains("interface exports of a WIT component are unsupported in Wasmi"),
        "{out}"
    );

    let helper = dir.join("no-helper");
    let wasmtime = |world: &str, module: &str, wit: &str, export: &str| {
        let policy = serde_json::json!({"wit_modules":{world:{
            "module":module, "interface":wit, "exports":[export],
            "engine":"wasmtime", "helper":helper,
        }}});
        fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
        fs::write(
            dir.join("direct.shiki"),
            format!(
                "async fn main() effects {{ Async, Unsafe, Console }} {{
  let r: Result[Int, String] = await Wit.call({world:?}, {export:?}, 41)
  match r {{ Ok(n) => println(n), Err(e) => println(e) }}
}}"
            ),
        )
        .unwrap();
        success(dir, &["run", "direct.shiki", "--policy", "policy.json"])
    };
    let (world, export) = ("acme:store/service@1.0.0", "acme:store/kv@1.0.0#get");
    // Only a component that matches the WIT gets as far as the helper.
    assert_eq!(
        wasmtime(world, "component.wasm", "kv.wit", export),
        format!("WIT component helper not found: {}\n", helper.display())
    );
    assert_eq!(
        wasmtime(world, "core.wasm", "kv.wit", export),
        "expected a WIT component, not a core module\n"
    );
    let changed = |from: &str, to: &str| {
        fs::write(dir.join("other.wit"), wit.replace(from, to)).unwrap();
    };
    changed("@1.0.0", "@1.2.0");
    let export2 = "acme:store/kv@1.2.0#get";
    let out = wasmtime(
        "acme:store/service@1.2.0",
        "component.wasm",
        "other.wit",
        export2,
    );
    assert!(
        out.starts_with("WIT component signature mismatch: ")
            && out.contains(&format!("missing export {export2}")),
        "{out}"
    );
    changed("get: func(n: s64)", "get: func(m: s64)");
    let out = wasmtime(world, "component.wasm", "other.wit", export);
    assert!(
        out.contains("expected the parameters (m), found (n)"),
        "{out}"
    );
}

/// All fixed-width integers through the command line: generated bindings,
/// `shiki check`, and calls into a core module and a component (#671).
#[test]
fn wit_bindings_call_fixed_width_integers_in_a_module_and_a_component() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let wit = "package acme:fixed;
world w {
  record all { a: u8, b: u16, c: u32, d: u64, e: s8, f: s16, g: s32 }
  export echo: func(x: all) -> all;
  export low: func(x: u32) -> u8;
  export words: func(x: list<u16>) -> list<u16>;
}";
    fs::write(dir.join("fixed.wit"), wit).unwrap();
    let mut core = wat::parse_str(
        r#"(module
            (memory (export "memory") 1)
            (global $p (mut i32) (i32.const 1024))
            (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
                global.get $p global.get $p i32.const 256 i32.add global.set $p)
            (func (export "echo") (param i32 i32 i32 i64 i32 i32 i32) (result i32)
                i32.const 0 local.get 0 i32.store8
                i32.const 2 local.get 1 i32.store16
                i32.const 4 local.get 2 i32.store
                i32.const 8 local.get 3 i64.store
                i32.const 16 local.get 4 i32.store8
                i32.const 18 local.get 5 i32.store16
                i32.const 20 local.get 6 i32.store
                i32.const 0)
            (func (export "low") (param i32) (result i32) local.get 0)
            (func (export "words") (param i32 i32) (result i32)
                i32.const 0 local.get 0 i32.store
                i32.const 4 local.get 1 i32.store
                i32.const 0))"#,
    )
    .unwrap();
    fs::write(dir.join("core.wasm"), &core).unwrap();
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_str("fixed.wit", wit).unwrap();
    let world = resolve.select_world(&[package], None).unwrap();
    wit_component::embed_component_metadata(
        &mut core,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .unwrap();
    let component = wit_component::ComponentEncoder::default()
        .module(&core)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    fs::write(dir.join("component.wasm"), component).unwrap();

    success(dir, &["wit-bindings", "fixed.wit", "-o", "api.shiki"]);
    let api = fs::read_to_string(dir.join("api.shiki")).unwrap();
    assert!(
        api.contains(
            "pub struct All {
  pub a: U8,
  pub b: U16,
  pub c: U32,
  pub d: U64,
  pub e: I8,
  pub f: I16,
  pub g: I32,
}"
        ),
        "{api}"
    );
    success(dir, &["check", "api.shiki"]);
    fs::write(
        dir.join("main.shiki"),
        "import api
async fn main() effects { Async, Unsafe, Console } {
  let x = api.All { a: U8.MAX, b: U16.MAX, c: U32.MAX, d: U64.MAX, e: I8.MIN, f: I16.MIN, g: I32.MIN }
  println(await api.echo(x) == Ok(x))
  println(await api.low(0x1FFu32))
  println(await api.words([0u16, 32768u16, 65535u16]))
}",
    )
    .unwrap();
    success(dir, &["check", "main.shiki"]);
    for module in ["core.wasm", "component.wasm"] {
        let policy = serde_json::json!({"wit_modules":{"acme:fixed/w":{
            "module":module, "interface":"fixed.wit", "exports":["echo", "low", "words"]
        }}});
        fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
        assert_eq!(
            success(dir, &["run", "main.shiki", "--policy", "policy.json"]),
            "true\nOk(255)\nOk([0, 32768, 65535])\n",
            "{module}"
        );
    }
}

/// WIT that Shiki generates from every fixed-width type can be imported.
#[test]
fn wit_bindings_accept_generated_fixed_width_integers() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("lib.shiki"),
        "pub fn f(a: U8, b: U16, c: U32, d: U64) -> (I8, I16, I32) { (1i8, 2i16, 3i32) }
pub fn g(a: I128) -> Array[U8] { [1u8] }",
    )
    .unwrap();
    success(
        dir,
        &["build", "lib.shiki", "--target", "wit", "-o", "lib.wit"],
    );
    success(dir, &["wit-bindings", "lib.wit", "-o", "api.shiki"]);
    let api = fs::read_to_string(dir.join("api.shiki")).unwrap();
    for part in [
        "(a: U8, b: U16, c: U32, d: U64) -> Result[(I8, I16, I32), String]",
        "(a: (U64, U64)) -> Result[Array[U8], String]",
    ] {
        assert!(api.contains(part), "{api}");
    }
    success(dir, &["check", "api.shiki"]);
}

/// Call `echo` with a policy that gives `wit` for a component with the types
/// and functions of `actual`.
fn echo_component(wit: &str, actual: &str, record: &str) -> String {
    let core = r#"(module
            (func (export "echo") (param i64) (result i64) local.get 0)
            (func (export "extra") (param i32) (result i32) local.get 0))"#;
    let call = format!("(await api.echo(api.{record} {{ n: 4 }})).map(fn(x) {{ x.n }})");
    call_component(wit, actual, core, &call)
}

/// Print `call` with a component made of the core module `core`.
fn call_component(wit: &str, actual: &str, core: &str, call: &str) -> String {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let world = |body: &str| format!("package acme:names;\nworld w {{ {body} }}");
    fs::write(dir.join("w.wit"), world(wit)).unwrap();
    let mut core = wat::parse_str(core).unwrap();
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_str("w.wit", &world(actual)).unwrap();
    let id = resolve.select_world(&[package], None).unwrap();
    wit_component::embed_component_metadata(
        &mut core,
        &resolve,
        id,
        wit_component::StringEncoding::UTF8,
    )
    .unwrap();
    let component = wit_component::ComponentEncoder::default()
        .module(&core)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap();
    fs::write(dir.join("w.wasm"), component).unwrap();
    success(dir, &["wit-bindings", "w.wit", "-o", "api.shiki"]);
    success(dir, &["check", "api.shiki"]);
    fs::write(
        dir.join("main.shiki"),
        format!(
            "import api
async fn main() effects {{ Async, Unsafe, Console }} {{
  println({call})
}}"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("policy.json"),
        r#"{"wit_modules":{"acme:names/w":{"module":"w.wasm","interface":"w.wit","exports":["echo"]}}}"#,
    )
    .unwrap();
    success(dir, &["run", "main.shiki", "--policy", "policy.json"])
}

/// The names of the policy's definition apply to a component, even if the
/// component also exports a function that uses `s32`. Types of the component
/// match by their WIT names, not by the Shiki names they would get.
#[test]
fn a_component_matches_types_by_their_wit_names() {
    let echo =
        |name: &str| format!("record {name} {{ n: s64 }} export echo: func(x: {name}) -> {name};");
    let extra = "export extra: func(x: s32) -> s32;";
    let both = "record int { n: s64 } record wit-int { n: s64 }";
    let mismatch = "Err(\"WIT component signature mismatch\")\n";
    for (wit, actual, record, want) in [
        (echo("i32"), echo("i32") + extra, "I32", "Ok(4)\n"),
        (
            echo("wit-i32"),
            echo("wit-i32") + extra,
            "WitI32",
            "Ok(4)\n",
        ),
        // Alone, each of these pairs would get one Shiki name.
        (echo("wit-i32"), echo("i32") + extra, "WitI32", mismatch),
        (
            echo("i32") + extra,
            echo("wit-i32") + extra,
            "WitI32",
            mismatch,
        ),
        (echo("wit-int"), echo("int") + extra, "WitInt", mismatch),
        // The definition has both types, and they share the name `WitInt`.
        (
            format!("{both} export echo: func(x: int) -> wit-int;"),
            echo("wit-int"),
            "WitInt",
            mismatch,
        ),
        (
            format!("{both} export echo: func(x: int) -> wit-int;"),
            format!("{both} export echo: func(x: wit-int) -> int;"),
            "WitInt",
            mismatch,
        ),
        (
            format!("{both} export echo: func(x: int) -> wit-int;"),
            format!("{both} export echo: func(x: int) -> wit-int;"),
            "WitInt",
            "Ok(4)\n",
        ),
        // The same holds for a type inside another one, and for its labels.
        (
            format!("{both} record o {{ n: int }} export echo: func(x: wit-int) -> o;"),
            format!("{both} record o {{ n: wit-int }} export echo: func(x: wit-int) -> o;"),
            "WitInt",
            mismatch,
        ),
        (echo("r"), echo("r").replace("n:", "N:"), "R", mismatch),
    ] {
        assert_eq!(
            echo_component(&wit, &actual, record),
            want,
            "{wit}\n{actual}"
        );
    }
}

/// A component stores its WIT types, so the labels of `flags` and `enum` must
/// agree as written and in order. A core module has no such information.
#[test]
fn a_component_matches_the_labels_of_flags_and_enums() {
    let core = r#"(module (func (export "echo") (param i32) (result i32)
        local.get 0 i32.const 0xfffffff8 i32.or))"#;
    let plain = r#"(module (func (export "echo") (param i32) (result i32) local.get 0))"#;
    let mismatch = "Err(\"WIT component signature mismatch\")\n";
    let world = |kind: &str, labels: &str| {
        format!("{kind} mode {{ {labels} }} export echo: func(x: mode) -> mode;")
    };
    let flags = world("flags", "read, write-all, exec");
    let call = "await api.echo(EnumSet.from_array([api.Mode.Exec, api.Mode.Read]))";
    for (actual, want) in [
        // The guest sets every bit without a label.
        (flags.clone(), "Ok(EnumSet{Read, Exec})\n"),
        (world("flags", "write-all, read, exec"), mismatch),
        (world("flags", "read, write-all"), mismatch),
        (world("flags", "read, write-all, exec, more"), mismatch),
        (world("flags", "read, write-some, exec"), mismatch),
        (world("flags", "READ, write-all, exec"), mismatch),
        (world("enum", "read, write-all, exec"), mismatch),
    ] {
        assert_eq!(
            call_component(&flags, &actual, core, call),
            want,
            "{actual}"
        );
    }
    let cases = world("enum", "read, write-all, exec");
    let call = "await api.echo(api.Mode.Exec)";
    for (actual, core, want) in [
        (cases.clone(), plain, "Ok(Exec)\n"),
        (cases.clone(), core, "Err(\"invalid WIT variant\")\n"),
        (world("enum", "write-all, read, exec"), plain, mismatch),
        // The same layout, but another WIT type.
        (world("variant", "read, write-all, exec"), plain, mismatch),
        (flags, plain, mismatch),
    ] {
        assert_eq!(
            call_component(&cases, &actual, core, call),
            want,
            "{actual}"
        );
    }
    let variant = world("variant", "read, write-all, exec");
    assert_eq!(
        call_component(&variant, &variant, plain, call),
        "Ok(Exec)\n"
    );
    assert_eq!(call_component(&variant, &cases, plain, call), mismatch);
    // Also inside another type.
    let nested = |kind: &str| {
        format!("{kind} mode {{ read, write }} export echo: func(x: option<mode>) -> s32;")
    };
    let core = r#"(module (func (export "echo") (param i32 i32) (result i32) local.get 1))"#;
    let call = "await api.echo(Some(api.Mode.Write))";
    for (wit, actual, want) in [
        ("enum", "enum", "Ok(1)\n"),
        ("enum", "variant", mismatch),
        ("variant", "enum", mismatch),
    ] {
        assert_eq!(
            call_component(&nested(wit), &nested(actual), core, call),
            want,
            "{wit} {actual}"
        );
    }
}

/// The WIT of a generated library gives bindings with the same names.
#[test]
fn wit_bindings_accept_generated_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("lib.shiki"),
        "pub enum OpenMode { Read, WriteAll }
pub struct Entry { pub modes: Array[EnumSet[OpenMode]] }
pub fn f(a: EnumSet[OpenMode], b: Entry) -> Option[EnumSet[OpenMode]] { b.modes.get(0) }",
    )
    .unwrap();
    success(
        dir,
        &["build", "lib.shiki", "--target", "wit", "-o", "lib.wit"],
    );
    success(dir, &["wit-bindings", "lib.wit", "-o", "api.shiki"]);
    let api = fs::read_to_string(dir.join("api.shiki")).unwrap();
    for part in [
        "pub enum OpenMode {\n  Read,\n  WriteAll,\n}\n",
        "  pub modes: Array[EnumSet[OpenMode]],\n",
        "(a: EnumSet[OpenMode], b: Entry) -> Result[Option[EnumSet[OpenMode]], String]",
    ] {
        assert!(api.contains(part), "{api}");
    }
    success(dir, &["check", "api.shiki"]);
}
