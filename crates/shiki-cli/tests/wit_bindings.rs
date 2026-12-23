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
