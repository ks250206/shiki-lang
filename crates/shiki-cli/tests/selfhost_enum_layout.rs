//! Issue #864. Exercise the real compiled artifacts, including their printers.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/wasm.rs"]
mod wasm;

use std::{fs, process::Command};
use wasmparser::{Operator, Parser, Payload};

fn compare(source: &str, codecs: bool) -> wasm::Outcome {
    let dir = wasm::project(source);
    let path = dir.path();
    let expected = wasm::interpret(path);
    for (target, name) in [("native", "app.exe"), ("js", "app.mjs")] {
        let args = ["build", "main.shiki", "--target", target, "-o", name];
        // JS document codecs live in the distribution's JS backend.
        let build = if codecs && target == "js" {
            Command::new(env!("CARGO_BIN_EXE_shiki"))
                .env("SHIKI_STAGE2_BIN", wasm::compiler())
                .current_dir(path)
                .args(args)
                .output()
                .unwrap()
        } else {
            wasm::stage2(path, &args)
        };
        assert!(build.status.success(), "{target}: {build:?}");
        let mut run = if target == "js" {
            let mut node = Command::new("node");
            node.arg(name);
            node
        } else {
            Command::new(path.join(name))
        };
        let output = run.current_dir(path).output().unwrap();
        assert_eq!(
            output.status.success(),
            expected.success,
            "{target}: {output:?}"
        );
        assert_eq!(output.stdout, expected.stdout.as_bytes(), "{target}");
        if let Some(message) = &expected.failure {
            assert!(
                wasm::text(&output.stderr).contains(message),
                "{target}: {output:?}"
            );
        }
    }
    wasm::compare("enum layout", path, &expected);
    expected
}

#[test]
fn named_fields_and_tags_at_dynamic_and_collection_boundaries() {
    let out = compare(include_str!("fixtures/enum-layout.shiki"), false);
    assert!(out.success, "{out:?}");
    assert!(out.stdout.contains("W { v: 11 }\n"));
    assert!(
        out.stdout
            .contains("[None, Some(Up), Some(Down)], -1, 0, 1, Ok(Up)")
    );
}

#[test]
fn errors_from_main_keep_the_variant_name() {
    for (decl, err, value, message) in [
        ("enum Dir { Up, Down }", "Dir", "Dir.Up", "Up"),
        (
            "enum Wrap { W { v: Int } }",
            "Wrap",
            "Wrap.W { v: 11 }",
            "W { v: 11 }",
        ),
    ] {
        let source = format!("{decl}\nfn main() -> Result[Unit, {err}] {{ Err({value}) }}\n");
        let out = compare(&source, false);
        assert!(
            out.failure
                .unwrap()
                .ends_with(&format!("SHK-R011]: {message}"))
        );
    }
}

#[test]
fn codecs_keep_the_record_wire_shape() {
    let out = compare(
        r#"
enum Dir { Up, Down }
enum Wrap { W { v: Int } }
struct Row { d: Dir, w: Wrap }
fn main() -> Result[Unit, String] effects { Console } {
  let w = Wrap.W { v: 11 }
  let r = Row { d: Dir.Down, w }
  let j = Json.encode(w)?
  let w2: Wrap = Json.decode(j)?
  println((j, w2))
  let a: Row = Json.decode(Json.encode(r)?)?
  let b: Row = Toml.decode(Toml.encode(r)?)?
  let c: Row = Yaml.decode(Yaml.encode(r)?)?
  println((a, b, c))
  Ok(())
}
"#,
        true,
    );
    assert!(out.success, "{out:?}");
    assert!(out.stdout.contains(r#"{\"W\":[{\"v\":11}]}"#));
}

#[test]
fn named_payloads_reach_core_in_declaration_order() {
    let dir = wasm::project(
        r#"
enum Cmd { Add { dx: Int, dy: Int }, Skip }
fn main() effects { Console } { println(Cmd.Add { dy: 2, dx: 1 }) }
"#,
    );
    let build = wasm::stage2(
        dir.path(),
        &[
            "build",
            "main.shiki",
            "--target",
            "native",
            "--emit",
            "core",
            "-o",
            "app.core",
        ],
    );
    assert!(build.status.success(), "{build:?}");
    let run = wasm::stage2(
        dir.path(),
        &["run", "main.shiki", "--target", "interpreter"],
    );
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"Add { dx: 1, dy: 2 }\n");
    let core = fs::read_to_string(dir.path().join("app.core")).unwrap();
    assert!(core.contains("field .0 \"dx\"") && core.contains("field .1 \"dy\""));
    assert!(!core.contains("Cmd@Add") && !core.contains(" = record "));
    assert!(
        core.lines()
            .any(|line| line.contains(" = variant #0(") && line.contains(", "))
    );
}

#[test]
fn unit_enum_switches_need_no_gc_objects() {
    let dir = wasm::project(
        r#"
enum Dir { Up, Down }
fn flip(d: Dir) -> Dir { match d { Dir.Up => Dir.Down, Dir.Down => Dir.Up } }
fn main() effects { Console } {
  let mut d = Dir.Up
  for i in 0..<100 { d = flip(d) }
  println(match d { Dir.Up => 1, Dir.Down => 2 })
}
"#,
    );
    let module = wasm::build(dir.path(), "wasm-gc");
    for payload in Parser::new(0).parse_all(&fs::read(module).unwrap()) {
        if let Payload::CodeSectionEntry(body) = payload.unwrap() {
            for op in body.get_operators_reader().unwrap() {
                assert!(!matches!(
                    op.unwrap(),
                    Operator::StructNew { .. } | Operator::StructNewDefault { .. }
                ));
            }
        }
    }
}
