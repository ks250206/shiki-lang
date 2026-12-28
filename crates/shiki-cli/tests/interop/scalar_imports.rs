//! Imported functions with scalar types in `--target component --wit` builds
//! (ADR 0364, #675), on the same routes as `contract.rs`.
use super::contract::{case, command, copy, failure, routes, write};
use super::*;

const MATH: &str = "package acme:app@1.0.0;
interface math { add: func(a: u32, b: s16) -> u64; }
interface api { run: func(x: u32) -> u64; }
world app { import math; import tick: func(); export api; }
";

fn fixture() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop/scalar_imports"),
        dir.path(),
    );
    dir
}

fn build(dir: &Path, args: &[&str]) -> Vec<Vec<u8>> {
    let routes = routes();
    let components = routes.iter().map(|route| {
        success(command(dir, route, args).output().unwrap());
        fs::read(dir.join("app.component.wasm")).unwrap()
    });
    components.collect()
}

/// Every imported function of a component, by interface.
fn imports(component: &[u8]) -> Vec<String> {
    let wit_component::DecodedWasm::Component(resolve, world) =
        wit_component::decode(component).unwrap()
    else {
        panic!("expected a component");
    };
    let mut names = Vec::new();
    for (key, item) in &resolve.worlds[world].imports {
        let name = resolve.name_world_key(key);
        match item {
            wit_parser::WorldItem::Function(_) => names.push(name),
            wit_parser::WorldItem::Interface { id, .. } => {
                let functions = resolve.interfaces[*id].functions.keys();
                names.extend(functions.map(|f| format!("{name}#{f}")));
            }
            wit_parser::WorldItem::Type { .. } => {}
        }
    }
    names.sort();
    names
}

/// The code and the start of the source text of a frontend error. Only the
/// words of its message depend on the route.
fn rejected(files: &[(&str, &str)], code: &str, at: &str) {
    let dir = tempdir().unwrap();
    write(dir.path(), files);
    let entry = files.iter().find(|f| f.0 == "app.shiki").unwrap().1;
    for route in routes() {
        let args = ["--wit", "app.wit", "--format", "json"];
        let out = command(dir.path(), &route, &args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{route:?}: {text}");
        let line = text.lines().next().unwrap();
        let d: Value = serde_json::from_str(line).unwrap_or_else(|_| panic!("{route:?}: {text}"));
        assert_eq!(d["code"], code, "{route:?}: {text}");
        let file = d["span"]["file"].as_str().unwrap();
        assert!(file.ends_with("app.shiki"), "{route:?}: {text}");
        let start = d["span"]["startByte"].as_u64().unwrap() as usize;
        assert!(entry[start..].starts_with(at), "{route:?}: {text}");
        assert!(!dir.path().join("app.component.wasm").exists());
    }
}

#[test]
fn a_component_keeps_only_the_imports_with_a_caller() {
    let dir = fixture();
    for component in build(dir.path(), &["--wit", "wit"]) {
        let names = imports(&component);
        assert_eq!(names.len(), 21, "{names:?}");
        for name in [
            "echo-char",
            "wit-types",
            "tools#flip",
            "acme:app/rates@1.0.0#half",
            "acme:app/signed@1.0.0#echo-s8",
            "acme:clock/now@1.0.0#now",
            "acme:clock/now@2.0.0#now",
        ] {
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }
        assert!(!names.iter().any(|n| n == "never-called"), "{names:?}");
    }
}

#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn wasmtime_exchanges_every_scalar_with_its_host() {
    let dir = fixture();
    let python = std::env::var("SHIKI_PYTHON").unwrap_or("python3".into());
    for (i, component) in build(dir.path(), &["--wit", "wit"]).iter().enumerate() {
        let name = format!("route{i}.wasm");
        fs::write(dir.path().join(&name), component).unwrap();
        run(dir.path(), &python, &["-B", "check.py", &name]);
    }
}

/// C1. An import that the program does not call leaves no trace, whether the
/// program imports the module or not.
#[test]
fn unused_imports_do_not_change_the_core_module() {
    let core = |component: &[u8]| {
        let payloads = wit_component::decode(component);
        assert!(payloads.is_ok());
        // Section 1 of a component is its core module.
        let mut at = 8;
        loop {
            let kind = component[at];
            let (mut size, mut shift) = (0usize, 0);
            loop {
                at += 1;
                size |= usize::from(component[at] & 127) << shift;
                shift += 7;
                if component[at] < 128 {
                    break;
                }
            }
            at += 1;
            if kind == 1 {
                return component[at..at + size].to_vec();
            }
            at += size;
        }
    };
    let export = "export run: func(x: string) -> string; }";
    let plain = format!("package a:b; world w {{ {export}");
    let linked = format!(
        "package a:b; world w {{ import tick: func(); import math: interface {{ f: func(x: u8) -> u8; }}
import names: interface {{ record row {{ key: string, on: list<bool> }} get: func(x: list<row>) -> result<row, string>; }} {export}"
    );
    let body = "pub fn run(x: String) -> String { x + x }\n";
    let header = "import wit.world\nimport wit.world.math\nimport wit.world.names\n";
    let mut modules = Vec::new();
    for (wit, source) in [
        (&plain, body.to_owned()),
        (&linked, body.to_owned()),
        (&linked, format!("{header}{body}")),
    ] {
        let dir = tempdir().unwrap();
        write(dir.path(), &[("app.wit", wit), ("app.shiki", &source)]);
        let components = build(dir.path(), &["--wit", "app.wit"]);
        assert!(components.iter().all(|c| imports(c).is_empty()));
        modules.push(components.iter().map(|c| core(c)).collect::<Vec<_>>());
    }
    assert!(modules[0] == modules[1]);
    assert!(modules[0] == modules[2]);
}

#[test]
fn a_call_needs_the_effect_and_the_types_of_the_wit() {
    let program = |text: &str| format!("import wit.acme.app.math\nimport wit.world\n{text}\n");
    let run = "pub fn run(x: U32) -> U64 effects { Unsafe }";
    for (source, code, at) in [
        (
            "pub fn run(x: U32) -> U64 { math.add(x, 1i16) }".to_owned(),
            "SHK-E001",
            "math.add",
        ),
        (
            "fn inner(x: U32) -> U64 { world.tick()\n 1u64 }\npub fn run(x: U32) -> U64 { inner(x) }"
                .into(),
            "SHK-E001",
            "world.tick",
        ),
        (
            format!("{run} {{ math.add(x, 1u8) }}"),
            "SHK-T001",
            "1u8",
        ),
        (
            "pub fn run(x: U32) -> U32 effects { Unsafe } { math.add(x, 1i16) }".into(),
            "SHK-T001",
            "{ math.add",
        ),
        // A closure and a reference to the function keep the effect.
        (
            "fn call(f: fn(U32) -> U64, x: U32) -> U64 { f(x) }
pub fn run(x: U32) -> U64 { call(fn(y: U32) { math.add(y, 1i16) }, x) }"
                .into(),
            "SHK-E001",
            "math.add",
        ),
        (
            "fn call(f: fn() -> Unit) -> U64 { f()\n 1u64 }
pub fn run(x: U32) -> U64 { call(world.tick) }"
                .into(),
            "SHK-E001",
            "world.tick",
        ),
        (
            "pub fn run(x: U32) -> U64 { let f = world.tick\n f()\n 1u64 }".into(),
            "SHK-E001",
            "f()\n 1u64",
        ),
    ] {
        let source = program(&source);
        rejected(&[("app.wit", MATH), ("app.shiki", &source)], code, at);
    }
    // The right program passes.
    let dir = tempdir().unwrap();
    let source = program(&format!("{run} {{ world.tick()\n math.add(x, 1i16) }}"));
    write(dir.path(), &[("app.wit", MATH), ("app.shiki", &source)]);
    for component in build(dir.path(), &["--wit", "app.wit"]) {
        assert_eq!(imports(&component), ["acme:app/math@1.0.0#add", "tick"]);
    }
}

#[test]
fn an_import_that_the_world_does_not_have_is_positioned() {
    let run = "pub fn run(x: U32) -> U64 { 1u64 }\n";
    let wit = "package acme:app@1.0.0;
interface shapes { type side = u32; }
interface nothing { }
interface api { run: func(x: u32) -> u64; }
world app { import shapes; import nothing; import tick: func(); export api; }
world bare { export api; }
";
    let error = |path: &str, world: &str, reason: &str| {
        let source = format!("import {path}\n{run}");
        let args = ["--wit", "app.wit", "--world", world];
        assert_eq!(
            case(&[("app.wit", wit), ("app.shiki", &source)], &args),
            format!(
                "app.shiki:1:{}: error[SHK-I002]: cannot import '{path}': {reason}\n",
                9 + path.rfind('.').unwrap()
            )
        );
    };
    error(
        "wit.acme.app.other",
        "app",
        "WIT world 'acme:app/app@1.0.0' has no such import; expected 'wit.acme.app.shapes', 'wit.world'",
    );
    error(
        "wit.acme.app.nothing",
        "app",
        "the imported WIT interface 'acme:app/nothing@1.0.0' has no functions or types that Shiki can use",
    );
    error(
        "wit.wasi.clocks.monotonic_clock",
        "app",
        "WASI interfaces are not callable modules; use a standard operation such as Clock.now_millis or Clock.monotonic_nanos",
    );
    error(
        "wit.world",
        "bare",
        "WIT world 'acme:app/bare@1.0.0' imports no functions",
    );
    // An unknown function of a known module is an ordinary name error.
    let source = "import wit.world
pub fn run(x: U32) -> U64 effects { Unsafe } { world.tock() }
";
    rejected(
        &[
            ("app.wit", &wit.replace("world bare { export api; }", "")),
            ("app.shiki", source),
        ],
        "SHK-N001",
        "world.tock",
    );
}

#[test]
fn every_unknown_module_is_reported_in_every_file() {
    let files = [
        ("app.wit", MATH),
        (
            "app.shiki",
            "import helper\nimport wit.world.nowhere\npub fn run(x: U32) -> U64 { helper.f(x) }\n",
        ),
        (
            "helper.shiki",
            "module helper\nimport wit.acme.app.maths\npub fn f(x: U32) -> U64 { 1u64 }\n",
        ),
        // The contract owns every module below `wit`.
        ("wit/world/nowhere.shiki", "pub fn f() {}\n"),
    ];
    let expected = "'wit.acme.app.math', 'wit.world'";
    assert_eq!(
        case(&files, &["--wit", "app.wit"]),
        format!(
            "app.shiki:2:18: error[SHK-I002]: cannot import 'wit.world.nowhere': WIT world 'acme:app/app@1.0.0' has no such import; expected {expected}
helper.shiki:2:21: error[SHK-I002]: cannot import 'wit.acme.app.maths': WIT world 'acme:app/app@1.0.0' has no such import; expected {expected}
"
        )
    );
}

/// Two versions of one interface have different modules, and the short name
/// belongs to neither.
#[test]
fn versions_of_an_interface_are_told_apart() {
    let clock =
        |v: &str| format!("package acme:clock@{v}.0.0;\ninterface now {{ now: func() -> s64; }}\n");
    let files = [
        (
            "wit/app.wit",
            "package a:b; world w { import acme:clock/now@1.0.0; import acme:clock/now@2.0.0; export run: func() -> s64; }",
        ),
        ("wit/deps/one/a.wit", &clock("1")),
        ("wit/deps/two/a.wit", &clock("2")),
        (
            "app.shiki",
            "import wit.acme.clock.now\npub fn run() -> Int effects { Unsafe } { now.now() }\n",
        ),
    ];
    assert_eq!(
        case(&files, &["--wit", "wit"]),
        "app.shiki:1:23: error[SHK-I002]: cannot import 'wit.acme.clock.now': WIT world 'a:b/w' has no such import; expected 'wit.acme.clock.now_v1_0_0', 'wit.acme.clock.now_v2_0_0'\n"
    );
}

#[test]
fn types_outside_this_version_are_positioned_even_without_a_caller() {
    let dir = tempdir().unwrap();
    write(dir.path(), &[("app.shiki", "pub fn run() {}\n")]);
    let types = "record pair { a: u8, b: r } variant choice { a(tuple<r, u8>), b }
resource r; type alias = list<pair>;";
    let own = |place: &str| {
        format!(
            "contains an owned 'r' in a {place}; a resource can only be inside option, result and tuple"
        )
    };
    for (ty, reason) in [
        (
            "tuple<u8>",
            "has a tuple of size 1, and a Shiki tuple has 2 to 12 elements".to_owned(),
        ),
        (
            "list<tuple<u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8>>",
            "contains a tuple of size 13, and a Shiki tuple has 2 to 12 elements".into(),
        ),
        ("list<own<r>>", own("list")),
        ("pair", own("record")),
        ("result<_, option<choice>>", own("variant")),
        ("alias", own("record")),
    ] {
        for (function, at) in [
            (format!("f: func(x: {ty});"), "parameter 'x'"),
            (format!("f: func() -> {ty};"), "the result"),
        ] {
            let wit = format!(
                "package a:b; interface i {{ {types}\n\n{function}\n}}\nworld w {{ import i; export run: func(); }}"
            );
            write(dir.path(), &[("a.wit", &wit)]);
            let text = failure(dir.path(), &["--wit", "a.wit"]);
            let line = format!("error[SHK-B001]: unsupported WIT import a:b/i#f: {at} {reason}\n");
            assert!(text.starts_with("a.wit:4:"), "{text}");
            assert!(text.contains(&line), "{line}{text}");
        }
    }
    // A borrow ends with its call, so it cannot be a part of anything.
    for (function, message) in [
        (
            "f: func(x: option<borrow<r>>);",
            "a.wit:4:9: error[SHK-B001]: unsupported WIT import a:b/i#f: parameter 'x' contains a borrowed 'r' inside another type; a borrow can only be a parameter\n",
        ),
        (
            "f: func() -> borrow<r>;",
            "a.wit:4:1: error[SHK-B001]: invalid WIT: failed to update function `f`: function returns a type which contains a `borrow<T>`",
        ),
    ] {
        let wit = format!(
            "package a:b; interface i {{ {types}\n\n{function}\n}}\nworld w {{ import i; export run: func(); }}"
        );
        write(dir.path(), &[("a.wit", &wit)]);
        let text = failure(dir.path(), &["--wit", "a.wit"]);
        assert!(text.starts_with(message), "{text}");
    }
}

/// WASI arrives through standard operations (section 7).
#[test]
fn wasi_interfaces_are_not_callable() {
    let files = [
        (
            "wit/app.wit",
            "package a:b;
interface timer { use wasi:clocks/wall@0.2.0.{instant}; wait: func(until: instant); }
world w { import wasi:clocks/wall@0.2.0; import timer; export run: func(); }
",
        ),
        (
            "wit/deps/clocks/clocks.wit",
            "package wasi:clocks@0.2.0;\ninterface wall { type instant = u64; now: func() -> instant; }\n",
        ),
        ("app.shiki", "pub fn run() {}\n"),
    ];
    let text = case(&files, &["--wit", "wit"]);
    // Its import alone is allowed. `wasi_library.rs` has the operations.
    let message = "unsupported WIT import a:b/timer#wait: parameter 'until' has the type 'instant' of wasi:clocks/wall@0.2.0, which only standard operations can use (#680)";
    assert!(text.contains(message), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

/// Section 3. `wit_types` can refine a named scalar, and nothing else.
#[test]
fn refinements_must_match_the_wit() {
    let wit = "package a:b;
interface rates { type percent = u8; half: func(p: percent) -> percent; }
world w { import rates; export run: func(x: u8) -> u8; }
";
    let app = "import wit.a.b.rates\npub fn run(x: U8) -> U8 effects { Unsafe } { 1u8 }\n";
    let error = |types: &str| {
        case(
            &[
                ("app.wit", wit),
                ("app.shiki", app),
                ("wit_types.shiki", types),
            ],
            &["--wit", "app.wit"],
        )
    };
    assert_eq!(
        error("newtype Percent = U8 where self <= 100u8\n"),
        "wit_types.shiki:1:9: error[SHK-B001]: type Percent refines a WIT type of an import; declare it with 'pub'\n"
    );
    let text = error("pub newtype Percent = U16 where self <= 100u16\n");
    for at in ["parameter 'p'", "result"] {
        let message = format!(
            "app.wit:2:38: error[SHK-B001]: WIT import a:b/rates#half, {at}, value of Percent: Shiki type U16 does not match WIT type u8\n"
        );
        assert!(text.contains(&message), "{text}");
    }
    assert_eq!(
        error("import wit.a.b.rates\npub newtype Percent = U8 where self <= 100u8\n"),
        "wit_types.shiki:1:16: error[SHK-I002]: cannot import 'wit.a.b.rates': the module 'wit_types' cannot depend on WIT imports\n"
    );
}

/// Section 2. An editor can keep the generated text on disk.
#[test]
fn a_file_of_a_generated_module_must_be_current() {
    let dir = tempdir().unwrap();
    let app = "import wit.acme.app.math\npub fn run(x: U32) -> U64 effects { Unsafe } { math.add(x, 1i16) }\n";
    let current = "// Generated from the WIT world acme:app/app@1.0.0. Do not edit.
module wit.acme.app.math

pub fn add(a: U32, b: I16) -> U64 effects { Unsafe } { panic(\"import\") }
";
    let file = "wit/acme/app/math.shiki";
    for text in [current.to_owned(), current.replace('\n', "\r\n")] {
        write(
            dir.path(),
            &[("app.wit", MATH), ("app.shiki", app), (file, &text)],
        );
        build(dir.path(), &["--wit", "app.wit"]);
        fs::remove_file(dir.path().join("app.component.wasm")).unwrap();
    }
    write(dir.path(), &[(file, &current.replace("I16", "I32"))]);
    assert_eq!(
        failure(dir.path(), &["--wit", "app.wit"]),
        format!(
            "{file}: error[SHK-B001]: this file is stale: it differs from the module 'wit.acme.app.math' that the WIT generates; delete it or generate it again\n"
        )
    );
}

/// Build a package `app` with the dependency `help` on every route.
fn builds(dir: &Path, alias: &str, files: &[(&str, &str)]) -> Vec<Result<Vec<u8>, String>> {
    let manifest = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n")
    };
    let app = manifest("app") + &format!("[dependencies]\n{alias} = {{ path = \"../help\" }}\n");
    let manifests = [
        ("app/shiki.toml", app.as_str()),
        ("help/shiki.toml", &manifest("help")),
    ];
    write(dir, &manifests);
    write(dir, files);
    let output = dir.join("app/out.wasm");
    let build = |(flags, stage): (Vec<&str>, Option<PathBuf>)| {
        let _ = fs::remove_file(&output);
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .current_dir(dir.join("app"))
            .args(["build", ".", "--target", "component", "--wit", "app.wit"])
            .args(["-o", "out.wasm"])
            .args(&flags)
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        if let Some(stage) = &stage {
            command.env("SHIKI_STAGE2_BIN", stage);
        }
        let out = command.output().unwrap();
        if out.status.success() {
            return Ok(fs::read(&output).unwrap());
        }
        assert_eq!(out.status.code(), Some(1));
        assert!(!output.exists());
        // The start of an absolute path depends on the platform.
        let text = String::from_utf8(out.stderr).unwrap().replace('\\', "/");
        let start = text.find("/src/").map_or(0, |at| at + "/src/".len());
        Err(text[start..].to_owned())
    };
    routes().into_iter().map(build).collect()
}

/// The components of [`builds`], or the one error that all routes report.
fn package(dir: &Path, alias: &str, files: &[(&str, &str)]) -> Result<Vec<Vec<u8>>, String> {
    let results = builds(dir, alias, files);
    if let Err(first) = &results[0] {
        assert!(results.iter().all(|r| r == &results[0]), "{results:?}");
        return Err(first.clone());
    }
    results.into_iter().collect()
}

const RATES: &str =
    "package a:b; interface rates { type percent = u8; half: func(p: percent) -> percent; }
world w { import rates; export run: func(x: u8) -> u8; }";
const HALF: &str = "import wit.a.b.rates
import wit_types
pub fn run(x: U8) -> U8 effects { Unsafe } {
  match wit_types.Percent.try_from(x) { Ok(p) => rates.half(p).value(), Err(_) => 0u8 }
}
";
const REPLACED: &str = "wit_types.shiki: error[SHK-B001]: this file refines the types of WIT imports, but the program has another module 'wit_types'; rename that dependency or module\n";

/// Another module must never supply a weaker rule than the inspected one.
#[test]
fn a_dependency_cannot_replace_the_refinements() {
    let own = "pub newtype Percent = U8 where self <= 100u8\n";
    let weak = "pub newtype Percent = U8 where self <= 200u8\n";
    let direct = "import wit.a.b.rates\npub fn run(x: U8) -> U8 effects { Unsafe } { 0u8 }\n";
    for entry in [HALF, direct] {
        let dir = tempdir().unwrap();
        let files = [
            ("app/app.wit", RATES),
            ("app/src/lib.shiki", entry),
            ("app/src/wit_types.shiki", own),
            ("help/src/lib.shiki", weak),
        ];
        assert_eq!(
            package(dir.path(), "wit_types", &files).unwrap_err(),
            REPLACED
        );
        // Another alias is no conflict.
        package(dir.path(), "help", &files).unwrap();
        // Without a file of the program, nothing is refined.
        if entry == direct {
            fs::remove_file(dir.path().join("app/src/wit_types.shiki")).unwrap();
            package(dir.path(), "wit_types", &files[..2]).unwrap();
        }
    }
}

/// Like the alias, but the dependency only has a module with this name.
#[test]
fn a_module_of_a_dependency_cannot_replace_the_refinements() {
    let dir = tempdir().unwrap();
    let entry = format!("import help\n{HALF}");
    let files = [
        ("app/app.wit", RATES),
        ("app/src/lib.shiki", &entry),
        (
            "app/src/wit_types.shiki",
            "pub newtype Percent = U8 where self <= 100u8\n",
        ),
        (
            "help/src/wit_types.shiki",
            "pub newtype Percent = U8 where self <= 200u8\n",
        ),
        (
            "help/src/lib.shiki",
            "import wit_types\npub fn f(p: wit_types.Percent) -> U8 { p.value() }\n",
        ),
    ];
    for result in builds(dir.path(), "help", &files) {
        let error = result.unwrap_err();
        // Stage 2 already refuses two files for one module when it loads them.
        assert!(
            error == REPLACED || error.contains("ambiguous module wit_types"),
            "{error}"
        );
    }
}

/// `wit` is only reserved without the name of a package before it.
#[test]
fn a_dependency_can_have_its_own_wit_modules() {
    let dir = tempdir().unwrap();
    let files = [
        (
            "app/app.wit",
            "package a:b; world w { import tick: func(); export run: func() -> s64; }",
        ),
        (
            "app/src/lib.shiki",
            "import help.wit.util
import help.wit.world as other
import wit.world
pub fn run() -> Int effects { Unsafe } {
  world.tick()
  util.one() + other.tick()
}
",
        ),
        ("help/src/lib.shiki", "pub fn unused() {}\n"),
        (
            "help/src/wit/util.shiki",
            "module wit.util\npub fn one() -> Int { 1 }\n",
        ),
        // The same path as the generated module inside its package.
        (
            "help/src/wit/world.shiki",
            "module wit.world\npub fn tick() -> Int { 2 }\n",
        ),
    ];
    for component in package(dir.path(), "help", &files).unwrap() {
        assert_eq!(imports(&component), ["tick"]);
    }
    // Without the name, a dependency also means the contract.
    let util = [(
        "help/src/wit/util.shiki",
        "module wit.util\nimport wit.other\npub fn one() -> Int { 1 }\n",
    )];
    assert_eq!(
        package(dir.path(), "help", &util).unwrap_err(),
        "wit/util.shiki:2:12: error[SHK-I002]: cannot import 'wit.other': WIT world 'a:b/w' has no such import; expected 'wit.world'\n"
    );
}

/// The contract belongs to the whole program, and `wit_types` to its package.
#[test]
fn a_package_and_its_dependency_share_the_contract() {
    let dir = tempdir().unwrap();
    let manifest = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n")
    };
    let app = manifest("app") + "[dependencies]\nhelp = { path = \"../help\" }\n";
    write(
        dir.path(),
        &[
            ("app/shiki.toml", &app),
            ("help/shiki.toml", &manifest("help")),
            (
                "app/app.wit",
                "package a:b; interface rates { type percent = u8; half: func(p: percent) -> percent; }
world w { import rates; import tick: func(); export run: func(x: u8) -> u8; }",
            ),
            (
                "help/src/lib.shiki",
                "import wit.world\npub fn beat() effects { Unsafe } { world.tick() }\n",
            ),
            (
                "app/src/wit_types.shiki",
                "pub newtype Percent = U8 where self <= 100u8\n",
            ),
            (
                "app/src/lib.shiki",
                "import help
import wit.a.b.rates
import wit.world
import wit_types
pub fn run(x: U8) -> U8 effects { Unsafe } {
  help.beat()
  world.tick()
  match wit_types.Percent.try_from(x) { Ok(p) => rates.half(p).value(), Err(_) => 0u8 }
}
",
            ),
        ],
    );
    let build = |stage: &Option<PathBuf>, flags: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .current_dir(dir.path().join("app"))
            .args(["build", ".", "--target", "component", "--wit", "app.wit"])
            .args(["-o", "out.wasm"])
            .args(flags)
            .env("SHIKI_CACHE_DIR", dir.path().join("cache"))
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        if let Some(stage) = stage {
            command.env("SHIKI_STAGE2_BIN", stage);
        }
        command.output().unwrap()
    };
    for (flags, stage) in routes() {
        success(build(&stage, &flags));
        let component = fs::read(dir.path().join("app/out.wasm")).unwrap();
        assert_eq!(imports(&component), ["a:b/rates#half", "tick"]);
    }
    let stale = "app/src/wit/a/b/rates.shiki";
    write(dir.path(), &[(stale, "module wit.a.b.rates\n")]);
    for (flags, stage) in routes() {
        let out = build(&stage, &flags);
        let text = String::from_utf8(out.stderr).unwrap().replace('\\', "/");
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(
            text.contains("src/wit/a/b/rates.shiki: error[SHK-B001]: this file is stale"),
            "{text}"
        );
    }
    fs::remove_file(dir.path().join(stale)).unwrap();
    write(
        dir.path(),
        &[(
            "help/src/lib.shiki",
            "import wit.worlds\npub fn beat() {}\n",
        )],
    );
    for (flags, stage) in routes() {
        let out = build(&stage, &flags);
        let text = String::from_utf8(out.stderr).unwrap().replace('\\', "/");
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(
            text.contains("help/src/lib.shiki:1:12: error[SHK-I002]: cannot import 'wit.worlds'"),
            "{text}"
        );
    }
}

/// WIT names that are not Shiki names, or that hide the body of the stub.
#[test]
fn awkward_names_are_callable() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        &[
            (
                "app.wit",
                "package a:b; world w {
  import %type: func(match: u8, %func: u8) -> u8;
  import fail: func(panic: u8) -> u8;
  import get-HTTP-code: func() -> u16;
  import panic: func(x: u8) -> u8;
  export run: func(x: u8) -> u16;
}",
            ),
            (
                "app.shiki",
                "import wit.world as host
pub fn run(x: U8) -> U16 effects { Unsafe } {
  if host.fail(x) > 1u8 && host.panic(x) > 1u8 { host.get_http_code() } else { 1u16 }
}
",
            ),
        ],
    );
    for component in build(dir.path(), &["--wit", "app.wit"]) {
        assert_eq!(imports(&component), ["fail", "get-HTTP-code", "panic"]);
    }
}

/// The cache must see an edit of the WIT, of a refinement and of a caller.
#[test]
fn an_edit_of_an_import_is_never_hidden_by_the_cache() {
    let dir = tempdir().unwrap();
    let wit = |ty: &str| {
        format!(
            "package a:b; world w {{ type t = {ty}; import f: func() -> t; export run: func(); }}"
        )
    };
    let app = "import wit.world\npub fn run() effects { Unsafe } { world.f() }\n";
    let app = &app.replace("world.f()", "let _ = world.f()");
    write(dir.path(), &[("app.wit", &wit("u8")), ("app.shiki", app)]);
    let first = build(dir.path(), &["--wit", "app.wit"]);
    assert!(first == build(dir.path(), &["--wit", "app.wit"]));
    write(
        dir.path(),
        &[("wit_types.shiki", "pub newtype T = U8 where self < 9u8\n")],
    );
    let refined = build(dir.path(), &["--wit", "app.wit"]);
    assert!(first.iter().zip(&refined).all(|(a, b)| a != b));
    fs::remove_file(dir.path().join("wit_types.shiki")).unwrap();
    write(dir.path(), &[("app.wit", &wit("s64"))]);
    let wide = build(dir.path(), &["--wit", "app.wit"]);
    assert!(first.iter().zip(&wide).all(|(a, b)| a != b));
}
