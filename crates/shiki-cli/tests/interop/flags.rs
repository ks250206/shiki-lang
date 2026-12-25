//! WIT `flags` and `enum` in generated components (#672, ADR 0364 section 3).
//! The importer has the same cases in `shiki-interpreter/tests/async`.
use super::contract::{command, failure, routes, write};
use super::*;

const FLAGS: [usize; 6] = [1, 8, 9, 16, 17, 32];
const ENUMS: [usize; 3] = [1, 256, 257];

/// Every container of ADR 0364 around `ty`. The bytes around the item show a
/// store of the wrong width.
fn containers(n: &str, ty: &str) -> String {
    format!(
        "pub struct R{n} {{ pub before: U8, pub item: {ty}, pub after: U8 }}
pub enum V{n} {{ Empty, Item({ty}), Num(F64) }}
pub struct N{n} {{ pub rec: R{n}, pub items: Array[{ty}], pub opt: Option[{ty}], pub res: Result[{ty}, U8], pub var: V{n}, pub tup: (U8, {ty}) }}
pub fn echo{n}(x: N{n}) -> N{n} {{ x }}
"
    )
}

fn source() -> String {
    let cases = |prefix: &str, n: usize| {
        let names = (0..n).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>();
        names.join(", ")
    };
    let mut out = String::new();
    for n in FLAGS {
        let ty = format!("EnumSet[P{n}]");
        out += &format!("pub enum P{n} {{ {} }}\n", cases("L", n));
        out += &containers(&n.to_string(), &ty);
        out += &format!(
            "fn not{n}(x: {ty}) -> {ty} {{ EnumSet.all().difference(x) }}
pub fn flip{n}(x: {ty}) -> {ty} {{ not{n}(x) }}
pub fn order{n}(x: {ty}) -> Array[{ty}] {{
  let mut out: Array[{ty}] = []
  for item in x {{ out = out.push(EnumSet.single(item)) }}
  out
}}
pub fn size{n}(xs: Array[{ty}]) -> Int {{
  let mut n = 0
  for x in xs {{ for _ in x {{ n += 1 }} }}
  n
}}
pub fn opt{n}(x: Option[{ty}]) -> Result[{ty}, {ty}] {{ match x {{ Some(s) => Ok(not{n}(s)), None => Err(EnumSet.all()) }} }}
pub fn var{n}(x: V{n}) -> V{n} {{ match x {{ V{n}.Item(s) => V{n}.Item(not{n}(s)), _ => x }} }}
"
        );
    }
    for n in ENUMS {
        out += &format!("pub enum T{n} {{ {} }}\n", cases("C", n));
        // `W` keeps the name of the case apart from the flags above.
        out += &containers(&format!("{n}e"), &format!("T{n}"));
        out += &format!(
            "pub enum W{n} {{ Item(T{n}), Num(F64) }}
pub fn id{n}(x: T{n}) -> T{n} {{ x }}
pub fn items{n}(xs: Array[T{n}]) -> Array[T{n}] {{ xs }}
pub fn var{n}e(x: W{n}) -> W{n} {{ x }}
"
        );
    }
    out + OPERATIONS
}

/// The operations of `EnumSet` (ADR 0110), which only library builds have in
/// Core. The interpreter prints the same numbers.
const OPERATIONS: &str = "
pub enum Step { One, Two, Three, Four }
fn code(s: EnumSet[Step]) -> Int {
  let mut n = 0
  for x in s { n = n * 10 + (match x { One => 1, Two => 2, Three => 3, Four => 4 }) }
  n
}
pub fn operations() -> Array[Int] {
  let e: EnumSet[Step] = EnumSet.empty()
  let all: EnumSet[Step] = EnumSet.all()
  let s = EnumSet.from_array([Step.Four, Step.Two, Step.Two])
  let t = EnumSet.single(Step.Two).insert(Step.One)
  let b = fn(x: Bool) { if x { 1 } else { 0 } }
  let mut m = s
  m = m.insert(Step.Three)
  m = m.remove(Step.Four)
  [code(e), code(all), code(s), code(t), code(m), code(s.union(t)), code(s.intersection(t)), code(s.difference(t)),
    code(s.symmetric_difference(t)), b(s.is_subset(all)), b(s.is_superset(t)), b(e.is_empty()), b(s.is_empty()),
    s.len(), b(s.contains(Step.Two)), b(s.contains(Step.One)), b(s == t), b(s != t),
    b(s == EnumSet.from_array([Step.Two, Step.Four])), s.to_array().len(),
    s.iter().filter(fn(p: Step) { p == Step.Four }).count(), code(EnumSet.from_array(s.iter().collect()))]
}
";

/// The WIT of a code-first build, with `enum` for the unit enums. A code-first
/// build writes those as `variant`.
fn first(dir: &Path) -> String {
    write(dir, &[("app.shiki", &source())]);
    success(cli(dir, &["app.shiki", "--target", "wit"]));
    let mut wit = fs::read_to_string(dir.join("app.wit")).unwrap();
    for n in ENUMS {
        let variant = format!("variant t{n} {{");
        assert!(wit.contains(&variant), "{wit}");
        wit = wit.replace(&variant, &format!("enum t{n} {{"));
    }
    wit
}

/// Components of the code-first and the WIT-first build on every route.
fn components(dir: &Path) -> Vec<(Vec<u8>, bool)> {
    fs::write(dir.join("first.wit"), first(dir)).unwrap();
    let mut out = Vec::new();
    for route in routes() {
        for args in [&[][..], &["--wit", "first.wit"]] {
            success(command(dir, &route, args).output().unwrap());
            let component = fs::read(dir.join("app.component.wasm")).unwrap();
            out.push((component, !args.is_empty()));
        }
    }
    out
}

fn core(component: &[u8]) -> &[u8] {
    for payload in wasmparser::Parser::new(0).parse_all(component) {
        if let wasmparser::Payload::ModuleSection {
            unchecked_range, ..
        } = payload.unwrap()
        {
            return &component[unchecked_range];
        }
    }
    panic!("no core module")
}

#[test]
fn enum_sets_become_flags_in_declaration_order() {
    let tmp = tempdir().unwrap();
    let wit = first(tmp.path());
    for part in [
        "  flags p1 {\n    l0,\n  }",
        "  flags p9 {\n    l0,\n    l1,\n    l2,\n    l3,\n    l4,\n    l5,\n    l6,\n    l7,\n    l8,\n  }",
        "export flip32: func(x: p32) -> p32;",
        "export size17: func(xs: list<p17>) -> s64;",
        "item: p16,",
        "tup: tuple<u8, p8>,",
        "res: result<p8, u8>,",
        "opt: option<p8>,",
        "item(p8),",
    ] {
        assert!(wit.contains(part), "{part} missing from {wit}");
    }
    let mut resolve = wit_parser::Resolve::default();
    resolve.push_str("app.wit", &wit).unwrap();
}

#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn wasmtime_round_trips_flags_and_enums() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let python = std::env::var("SHIKI_PYTHON").unwrap_or("python3".into());
    fs::write(dir.join("flags.py"), include_str!("flags.py")).unwrap();
    for (component, wit_first) in components(dir) {
        fs::write(dir.join("c.wasm"), component).unwrap();
        run(dir, &python, &["-B", "flags.py", "c.wasm", "flags"]);
        if wit_first {
            run(dir, &python, &["-B", "flags.py", "c.wasm", "enums"]);
        }
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn core_modules_mask_flags_and_trap_on_unknown_cases() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("raw.mjs"), include_str!("flags_raw.mjs")).unwrap();
    for (component, _) in components(dir) {
        fs::write(dir.join("core.wasm"), core(&component)).unwrap();
        run(dir, "node", &["raw.mjs", "core.wasm"]);
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn browser_round_trips_flags_and_enums() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    write(
        dir,
        &[
            ("app.shiki", &source()),
            ("probe.mjs", include_str!("flags.mjs")),
        ],
    );
    let mut broken = String::from("(module (memory (export \"memory\") 1)");
    for (name, value) in [
        ("flip1", -1),
        ("flip9", -1),
        ("id1", 1),
        ("id256", 256),
        ("id257", 257),
    ] {
        broken += &format!("(func (export \"{name}\") (param i32) (result i32) i32.const {value})");
    }
    fs::write(
        dir.join("broken.wasm"),
        wat::parse_str(broken + ")").unwrap(),
    )
    .unwrap();
    for (flags, stage) in routes() {
        let mut args = vec!["app.shiki", "--target", "browser"];
        args.extend(flags);
        let mut build = Command::new(env!("CARGO_BIN_EXE_shiki"));
        build.current_dir(dir).arg("build").args(args);
        if let Some(stage) = stage {
            build.env("SHIKI_STAGE2_BIN", stage);
        }
        success(build.output().unwrap());
        run(dir, "node", &["probe.mjs"]);
    }
}

#[test]
fn the_interpreter_agrees_on_enum_set_operations() {
    let tmp = tempdir().unwrap();
    let main = "fn main() effects { Console } { println(operations()) }\n";
    fs::write(tmp.path().join("app.shiki"), format!("{OPERATIONS}{main}")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    let out = command
        .current_dir(tmp.path())
        .args(["run", "app.shiki"])
        .output()
        .unwrap();
    // `flags.mjs` compares the component with the same list.
    let expected = include_str!("flags.mjs")
        .lines()
        .find_map(|l| l.strip_prefix("const operations = "))
        .unwrap()
        .trim_end_matches(';');
    assert_eq!(String::from_utf8(success(out)).unwrap().trim(), expected);
}

/// Standard error of a build that stops.
fn refused(
    dir: &Path,
    (flags, stage): &(Vec<&str>, Option<PathBuf>),
    target: &str,
    args: &[&str],
) -> String {
    let mut build = Command::new(env!("CARGO_BIN_EXE_shiki"));
    build
        .current_dir(dir)
        .args(["build", "app.shiki", "--target", target])
        .args(args)
        .args(flags);
    if let Some(stage) = stage {
        build.env("SHIKI_STAGE2_BIN", stage);
    }
    let out = build.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{target} {args:?}: {out:?}");
    String::from_utf8(out.stderr).unwrap()
}

/// The error of a code-first build, which is the same for every target and
/// route.
fn rejected(files: &[(&str, &str)]) -> String {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    write(dir, files);
    let mut errors = Vec::new();
    for route in routes() {
        for target in ["wit", "component", "browser"] {
            errors.push(refused(dir, &route, target, &[]));
        }
    }
    errors.dedup();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    errors.remove(0)
}

fn labels(n: usize) -> String {
    let names = (0..n).map(|i| format!("L{i}")).collect::<Vec<_>>();
    names.join(", ")
}

#[test]
fn code_first_flags_have_positioned_errors() {
    let use_ = "pub fn f(x: Array[EnumSet[Access]]) -> Int { x.len() }\n";
    let many = format!("{use_}pub enum Access {{ {} }}\n", labels(33));
    assert_eq!(
        rejected(&[("app.shiki", &many)]),
        "app.shiki:2:10: error[SHK-B001]: WIT flags Access has 33 labels, expected 1 to 32\n"
    );
    let private = format!("{use_}enum Access {{ Read, Write }}\n");
    assert_eq!(
        rejected(&[("app.shiki", &private)]),
        "app.shiki:2:6: error[SHK-B001]: private boundary enum Access\n"
    );
    // The declaration can be in another module.
    let module = format!("\npub enum Access {{ {} }}\n", labels(40));
    let text = rejected(&[
        (
            "app.shiki",
            "import types\npub fn f(x: EnumSet[types.Access]) -> Int { x.len() }\n",
        ),
        ("types.shiki", &module),
    ]);
    assert_eq!(
        text,
        "types.shiki:2:10: error[SHK-B001]: WIT flags Access has 40 labels, expected 1 to 32\n"
    );
    // The host rewrites `to_uppercase` for the frozen seed, and the first of
    // two equal modules is not the one with the error.
    let module = format!(
        "pub fn loud(s: String) -> String {{ s.to_uppercase() }}\npub enum Access {{ {} }}\n",
        labels(33)
    );
    let text = rejected(&[
        (
            "app.shiki",
            "import first\nimport second\npub fn f(x: EnumSet[second.Access]) -> Int { x.len() + first.loud(\"a\").len() }\n",
        ),
        ("first.shiki", &module),
        ("second.shiki", &module),
    ]);
    assert_eq!(
        text,
        "second.shiki:2:10: error[SHK-B001]: WIT flags Access has 33 labels, expected 1 to 32\n"
    );
    // One name cannot be both an enum and flags, in either order.
    for params in [
        "x: Access, y: EnumSet[Access]",
        "x: EnumSet[Access], y: Access",
    ] {
        let source =
            format!("pub enum Access {{ Read, Write }}\npub fn f({params}) -> Bool {{ y == y }}\n");
        assert_eq!(
            rejected(&[("app.shiki", &source)]),
            "app.shiki:1:10: error[SHK-B001]: ambiguous boundary type Access, which crosses both as an enum and as the flags of EnumSet[Access]\n"
        );
    }
}

#[test]
fn wit_first_flags_match_by_name_and_order() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let wit = "package a:b;
interface types { flags open-mode { read, write-all, none } }
world w { use types.{open-mode}; export f: func(m: open-mode) -> list<open-mode>; }";
    let source = |cases: &str, ty: &str| {
        format!("pub enum OpenMode {{ {cases} }}\npub fn f(m: {ty}) -> Array[{ty}] {{ [m] }}\n")
    };
    let good = source("Read, WriteAll, CaseNone", "EnumSet[OpenMode]");
    write(dir, &[("a.wit", wit), ("app.shiki", &good)]);
    for route in routes() {
        success(command(dir, &route, &["--wit", "a.wit"]).output().unwrap());
        fs::remove_file(dir.join("app.component.wasm")).unwrap();
    }
    let at = "app.shiki:2:8: error[SHK-B001]: Shiki function 'f', WIT export f, parameter 'm': ";
    for (cases, own) in [
        ("WriteAll, Read, CaseNone", "WriteAll, Read, CaseNone"),
        ("Read, WriteAll", "Read, WriteAll"),
        ("Read, WriteSome, CaseNone", "Read, WriteSome, CaseNone"),
        (
            "Read, WriteAll, CaseNone, More",
            "Read, WriteAll, CaseNone, More",
        ),
    ] {
        fs::write(dir.join("app.shiki"), source(cases, "EnumSet[OpenMode]")).unwrap();
        let text = failure(dir, &["--wit", "a.wit"]);
        let want = format!(
            "{at}Shiki type OpenMode has the cases {own}, and WIT type open-mode needs Read, WriteAll, CaseNone\n"
        );
        assert!(text.starts_with(&want), "{text}\n{want}");
    }
    let plain = source("Read, WriteAll, CaseNone", "OpenMode");
    fs::write(dir.join("app.shiki"), plain).unwrap();
    let text = failure(dir, &["--wit", "a.wit"]);
    let want = format!(
        "{at}Shiki type OpenMode does not match WIT type open-mode; WIT flags are 'EnumSet[OpenMode]' in Shiki\n"
    );
    assert!(text.starts_with(&want), "{text}\n{want}");
    // An enum of the WIT is not flags.
    write(
        dir,
        &[
            ("app.shiki", &good),
            ("a.wit", &wit.replace("flags", "enum")),
        ],
    );
    let text = failure(dir, &["--wit", "a.wit"]);
    let want = format!("{at}Shiki type EnumSet[OpenMode] does not match WIT type open-mode\n");
    assert!(text.starts_with(&want), "{text}\n{want}");
}

#[test]
fn wit_first_flags_have_1_to_32_labels() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    for n in [33, 64] {
        let names = (0..n).map(|i| format!("l{i}")).collect::<Vec<_>>();
        let wit = format!(
            "package a:b; world w {{\nflags many {{ {} }}\nexport f: func(x: many); }}",
            names.join(", ")
        );
        let source = format!(
            "pub enum Many {{ {} }}\npub fn f(x: EnumSet[Many]) {{ }}\n",
            labels(n)
        );
        write(dir, &[("a.wit", &wit), ("app.shiki", &source)]);
        let text = failure(dir, &["--wit", "a.wit"]);
        assert!(text.starts_with("a.wit:2:7: error[SHK-B001]: "), "{text}");
        assert!(
            text.contains(&format!(
                "'flags' with {n} labels is invalid, expected 1 to 32"
            )),
            "{text}"
        );
    }
}

/// Nothing constructs the set, so only the boundary can find the payload.
#[test]
fn flags_need_an_enum_without_payloads() {
    let enum_ = "pub enum Access { Read(Int), Write }\n";
    let message = "EnumSet requires a unit-only enum; 'Access' has payload variant 'Read'\n";
    let wit =
        |body: &str| format!("package a:b;\nworld w {{ flags access {{ read, write }}\n{body} }}");
    for (function, wit, nested) in [
        (
            "pub fn echo(x: EnumSet[Access]) -> EnumSet[Access] { x }\n",
            wit("export echo: func(x: access) -> access;"),
            "",
        ),
        (
            "pub fn echo(x: Array[Option[EnumSet[Access]]]) -> Int { x.len() }\n",
            wit("export echo: func(x: list<option<access>>) -> s64;"),
            "",
        ),
        (
            "pub struct Box { pub a: EnumSet[Access] }\npub fn echo(x: Box) -> Int { 1 }\n",
            wit("record box { a: access } export echo: func(x: box) -> s64;"),
            ", field 'Box.a'",
        ),
    ] {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let source = format!("{enum_}{function}");
        write(dir, &[("app.shiki", &source), ("a.wit", &wit)]);
        for route in routes() {
            for (target, args) in [
                ("component", &[][..]),
                ("wit", &[]),
                ("browser", &[]),
                ("component", &["--wit", "a.wit"]),
            ] {
                let text = refused(dir, &route, target, args);
                if !route.0.is_empty() {
                    // The seed reports the annotation.
                    assert!(text.starts_with("app.shiki:2:"), "{text}");
                    assert!(
                        text.ends_with(&format!("error[SHK-T002]: {message}")),
                        "{text}"
                    );
                } else if !args.is_empty() {
                    let line = source.lines().count();
                    let want = format!(
                        "app.shiki:{line}:8: error[SHK-B001]: Shiki function 'echo', WIT export echo, parameter 'x'{nested}: {message}"
                    );
                    assert!(text.starts_with(&want), "{text}\n{want}");
                } else {
                    let want = format!("app.shiki:1:10: error[SHK-T002]: {message}");
                    assert_eq!(text, want, "{target}");
                }
                assert!(!dir.join("app.component.wasm").exists());
            }
        }
    }
}

/// Filling in default arguments moves the declarations after them and adds a
/// function at the end. An error still has the position in the source as
/// written, also in a source which holds the marks of `compiler/origin.shiki`.
#[test]
fn errors_have_written_positions_after_default_arguments() {
    for first in ["// plain", "// \u{fdd0}7\u{fdd1}x\u{fdd2} \u{fdd4}"] {
        written_positions(first);
    }
}

fn written_positions(first: &str) {
    let source = format!(
        "{first}
fn helper(n: Int = 1) -> Int {{ n + 1 }}
enum Access {{ Read, Write }}
pub fn echo(x: EnumSet[Access]) -> EnumSet[Access] {{ x }}
pub fn two() -> Int {{ helper() }}
"
    );
    let source = source.as_str();
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let want = "app.shiki:3:6: error[SHK-B001]: private boundary enum Access\n";
    // The frozen seed has no default arguments. It reports the same position
    // for a source with the same layout.
    let plain = source
        .replace(" = 1", "    ")
        .replace("helper()", "helper(1)");
    write(dir, &[("app.shiki", &plain)]);
    for route in routes() {
        assert_eq!(refused(dir, &route, "component", &[]), want);
    }
    let wit = "package a:b; world w { flags access { read, wrote }
export echo: func(x: access) -> access; }";
    write(dir, &[("app.shiki", source), ("a.wit", wit)]);
    for route in routes().iter().filter(|r| r.0.is_empty()) {
        for target in ["component", "wit", "browser"] {
            assert_eq!(refused(dir, route, target, &[]), want);
            let json = refused(dir, route, target, &["--format", "json"]);
            let json: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
            let start = source.find("Access").unwrap();
            assert_eq!(json["line"], 3);
            assert_eq!(json["column"], 6);
            assert_eq!(json["endColumn"], 12);
            assert_eq!(json["span"]["startByte"], start);
            assert_eq!(json["span"]["endByte"], start + "Access".len());
        }
        // A contract error points to the function.
        let text = refused(dir, route, "component", &["--wit", "a.wit"]);
        assert!(
            text.starts_with("app.shiki:4:8: error[SHK-B001]: Shiki function 'echo'"),
            "{text}"
        );
    }
}

/// `--target component --wit` with `EnumSet` applies the 1 MiB Wasm
/// replacement limit on both `--frontend stage0` and Stage 2.
#[test]
fn wit_component_with_enum_set_enforces_wasm_replacement_limit() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let wit = "package a:b;\nworld w {\n  flags access { read, write }\n  export check: func(x: access, extra: bool) -> s64;\n}\n";
    let source = r#"pub enum Access { Read, Write }
pub fn check(x: EnumSet[Access], extra: Bool) -> Int {
  let mb = "0123456789abcdef".repeat(65536)
  let src = if extra { mb + "a" } else { mb }
  let out = src.replace("0", "1")
  out.byte_len() + x.len()
}
"#;
    write(dir, &[("app.shiki", source), ("a.wit", wit)]);
    let has_wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
    for route in routes() {
        success(command(dir, &route, &["--wit", "a.wit"]).output().unwrap());
        let component = fs::read(dir.join("app.component.wasm")).unwrap();
        let mut saw_1mib = false;
        let mut saw_16mib = false;
        for payload in wasmparser::Parser::new(0).parse_all(core(&component)) {
            if let wasmparser::Payload::CodeSectionEntry(body) = payload.unwrap() {
                for op in body.get_operators_reader().unwrap() {
                    match op.unwrap() {
                        wasmparser::Operator::I64Const { value: 1_048_576 } => saw_1mib = true,
                        wasmparser::Operator::I64Const { value: 16_777_216 } => saw_16mib = true,
                        _ => {}
                    }
                }
            }
        }
        assert!(
            saw_1mib && !saw_16mib,
            "{route:?}: expected 1 MiB limit constant without 16 MiB (saw_1mib={saw_1mib}, saw_16mib={saw_16mib})"
        );
        if has_wasmtime {
            let ok = Command::new("wasmtime")
                .current_dir(dir)
                .args([
                    "run",
                    "-W",
                    "gc=y,function-references=y,exceptions=y",
                    "--invoke",
                    "check({read}, false)",
                    "app.component.wasm",
                ])
                .output()
                .unwrap();
            assert!(
                ok.status.success(),
                "{route:?}: 1 MiB call failed: {}",
                String::from_utf8_lossy(&ok.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "1048577");
            let over = Command::new("wasmtime")
                .current_dir(dir)
                .args([
                    "run",
                    "-W",
                    "gc=y,function-references=y,exceptions=y",
                    "--invoke",
                    "check({read}, true)",
                    "app.component.wasm",
                ])
                .output()
                .unwrap();
            assert!(
                !over.status.success(),
                "{route:?}: 1 MiB + 1 call unexpectedly succeeded: {}",
                String::from_utf8_lossy(&over.stdout)
            );
        }
    }
}
