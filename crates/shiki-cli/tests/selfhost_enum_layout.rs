//! Issue #864. Exercise the real compiled artifacts, including their printers.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/wasm.rs"]
mod wasm;

use std::{fs, process::Command};
use wasmparser::{Operator, Parser, Payload};

enum Js {
    Direct,
    Host,
    Skip,
}

fn compare(source: &str, js: Js) -> wasm::Outcome {
    compare_targets(source, js, wasm::targets())
}

fn compare_targets(source: &str, js: Js, targets: &[&str]) -> wasm::Outcome {
    let dir = wasm::project(source);
    let path = dir.path();
    let expected = wasm::interpret(path);
    for (target, name) in [("native", "app.exe"), ("js", "app.mjs")] {
        if target == "js" && matches!(js, Js::Skip) {
            continue;
        }
        let args = ["build", "main.shiki", "--target", target, "-o", name];
        // JS document codecs and EnumSet live in the distribution's JS backend.
        let build = if matches!(js, Js::Host) && target == "js" {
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
    for target in targets {
        let module = wasm::build(path, target);
        assert_eq!(wasm::execute(path, target, &module), expected, "{target}");
    }
    expected
}

#[test]
fn named_fields_and_tags_at_dynamic_and_collection_boundaries() {
    let out = compare(include_str!("fixtures/enum-layout.shiki"), Js::Direct);
    assert!(out.success, "{out:?}");
    assert!(out.stdout.contains("Add { dx: 1, dy: 2 }"));
    assert!(out.stdout.contains("W { v: 11 }\n"));
    assert!(out.stdout.contains("W { v: 12 }\nW { v: 13 }\n"));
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
        let out = compare(&source, Js::Direct);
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
        Js::Host,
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

#[test]
fn enum_set_uses_the_js_host_for_display_and_extensional_equality() {
    for source in [
        include_str!("fixtures/enum-set.shiki"),
        r#"
enum K { Z, A }
fn main() effects { Console } {
  let x = EnumSet.single(K.Z).insert(K.A)
  let y = EnumSet.single(K.A).insert(K.Z)
  println((x, y, x == y))
}
"#,
    ] {
        let out = compare(source, Js::Host);
        assert!(out.success && out.stdout.contains("EnumSet{"), "{out:?}");
    }
}

#[test]
fn named_keys_compare_in_field_name_order() {
    let out = compare(
        r#"
@derive(Eq, Ord, Hash)
enum V { P { b: Int, a: Int } }
fn main() effects { Console } {
  let x = V.P { b: 1, a: 9 }
  let y = V.P { b: 2, a: 0 }
  let s: Set[V] = Set.new()
  let m: Map[V, Int] = Map.new()
  println(s.insert(x).insert(y))
  println(m.insert(x, 1).insert(y, 2))
}
"#,
        Js::Direct,
    );
    assert!(out.success, "{out:?}");
    assert!(
        out.stdout
            .starts_with("Set{P { a: 0, b: 2 }, P { a: 9, b: 1 }}")
    );
}

#[test]
fn channel_limits_include_the_logical_payload_record() {
    let mut src = String::from(
        r#"
enum Dir { Up, Down }
struct S { d: Dir, n: Int }
enum Wrap { W { v: Int } }
enum Cmd { Add { dx: Int, dy: Int }, Skip }
async fn main() -> Result[Unit, String] effects { Async, Console } {
"#,
    );
    for (i, (ty, value, limit)) in [
        ("Dir", "Dir.Up", 65536),
        ("Option[Dir]", "Some(Dir.Up)", 32768),
        ("S", "S { d: Dir.Down, n: 1 }", 5957),
        ("Wrap", "Wrap.W { v: 1 }", 5957),
        ("Cmd", "Cmd.Add { dx: 1, dy: 2 }", 3276),
    ]
    .into_iter()
    .enumerate()
    {
        src += &format!(
            r#"
  let c{i} = (await Channel.new[Array[{ty}]](1))?
  let a{i} = Array.filled({limit}, {value})
  println((await Channel.send(c{i}, a{i})).is_ok())
  let _ = (await Channel.recv(c{i}))?
  println((await Channel.send(c{i}, a{i}.push({value}))).is_ok())
"#
        );
    }
    src += "  Ok(())\n}\n";
    let out = compare_targets(&src, Js::Skip, wasm::targets());
    assert!(out.success, "{out:?}");
    assert_eq!(out.stdout, "true\nfalse\n".repeat(5));
}

#[test]
fn value_depth_counts_named_payloads_and_unit_leaves() {
    // Print immediately before the first overflowing constructor.
    for (source, before) in [
        (
            r#"
enum L { Cons { h: Int, t: L }, Nil }
fn main() effects { Console } {
  let mut l = L.Nil
  for i in 0..<50001 {
    if i == 49999 { println(i) }
    l = L.Cons { h: i, t: l }
  }
  println(match l { L.Cons { h, .. } => h, _ => 0 })
}
"#,
            "49999\n",
        ),
        (
            r#"
enum Dir { Up, Down }
enum L { More(L), End(Dir) }
fn main() effects { Console } {
  let mut l = L.End(Dir.Up)
  for i in 0..<99999 {
    if i == 99998 { println(i) }
    l = L.More(l)
  }
  println(match l { L.More(_) => true, _ => false })
}
"#,
            "99998\n",
        ),
    ] {
        let out = compare_targets(source, Js::Direct, &["wasm-gc"]);
        assert_eq!(out.stdout, before);
        assert!(out.failure.unwrap().contains("SHK-R005"));
    }
}
