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
fn wit_rejects_unavailable_profiles() {
    for wit in [
        "package x:y; world w { import anything: func(); export ok: func(); }",
        "package x:y; world w { export big: func() -> u64; }",
        "package x:y; world w { export nested: func() -> option<option<bool>>; }",
    ] {
        assert!(wit_bindings(wit).is_err());
    }
}
