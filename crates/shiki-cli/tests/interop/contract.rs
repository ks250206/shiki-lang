//! `--target component --wit` (ADR 0364, #673). Each case runs on the source
//! checkout and, if there is one, on Stage 2: embedded in the CLI, or given by
//! `SHIKI_TEST_STAGE2`.
use super::*;
use sha2::{Digest, Sha256};

/// The arguments and variables of every compiler route.
fn routes() -> Vec<(Vec<&'static str>, Option<PathBuf>)> {
    let mut routes = vec![(vec!["--frontend", "stage0"], None)];
    if cfg!(shiki_embedded_stage2) {
        routes.push((vec![], None));
    } else if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
        routes.push((vec![], Some(fs::canonicalize(stage).unwrap())));
    }
    routes
}

fn command(dir: &Path, (flags, stage): &(Vec<&str>, Option<PathBuf>), args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .current_dir(dir)
        .args(["build", "app.shiki", "--target", "component"])
        .args(args)
        .args(flags)
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_NO_CACHE");
    if let Some(stage) = stage {
        command.env("SHIKI_STAGE2_BIN", stage);
    }
    command
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// The text output of a failed build, which is the same on every route.
fn failure(dir: &Path, args: &[&str]) -> String {
    let mut first = None;
    for route in routes() {
        let out = command(dir, &route, args).output().unwrap();
        let text = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(1), "{route:?}: {text}");
        assert!(!dir.join("app.component.wasm").exists());
        let first = first.get_or_insert_with(|| text.clone());
        assert_eq!(*first, text, "{route:?}");
    }
    first.unwrap()
}

fn case(files: &[(&str, &str)], args: &[&str]) -> String {
    let dir = tempdir().unwrap();
    write(dir.path(), files);
    failure(dir.path(), args)
}

fn exports(component: &[u8]) -> Vec<String> {
    let wit_component::DecodedWasm::Component(resolve, world) =
        wit_component::decode(component).unwrap()
    else {
        panic!("expected a component");
    };
    let world = &resolve.worlds[world];
    let functions = world
        .imports
        .values()
        .filter(|item| matches!(item, wit_parser::WorldItem::Function(_)));
    assert_eq!(functions.count(), 0);
    let keys = world.exports.keys();
    keys.map(|key| resolve.name_world_key(key)).collect()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop/contract"),
        dir.path(),
    );
    dir
}

const SERVICE: [&str; 6] = [
    "--wit",
    "wit",
    "--world",
    "acme:app/service@1.0.0",
    "--format",
    "json",
];

/// Build the fixture on every route. The routes embed different offsets of
/// their prelude in the trap table, so the bytes can differ.
fn service(dir: &Path) -> Vec<Vec<u8>> {
    let mut components = Vec::new();
    for route in routes() {
        let out = command(dir, &route, &SERVICE).output().unwrap();
        let info: Value = serde_json::from_slice(&success(out)).unwrap();
        let bytes = fs::read(dir.join("app.component.wasm")).unwrap();
        assert_eq!(info["world"], "acme:app/service@1.0.0");
        assert_eq!(info["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        let names = info["exports"].as_array().unwrap();
        for name in [
            "total",
            "ops#add",
            "acme:app/store@1.0.0#get",
            "acme:geo/area@1.0.0#measure",
            "acme:geo/area@2.0.0#measure",
        ] {
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }
        components.push(bytes);
    }
    components
}

#[test]
fn a_world_with_interfaces_gives_one_valid_component_on_every_route() {
    let dir = fixture();
    for component in service(dir.path()) {
        let mut names = exports(&component);
        names.sort();
        assert_eq!(
            names,
            [
                "acme:app/store@1.0.0",
                "acme:geo/area@1.0.0",
                "acme:geo/area@2.0.0",
                "birthday",
                "older",
                "ops",
                "rename",
                "total",
            ]
        );
        // The names of the core module follow the Canonical ABI. Only results in
        // memory have a function that releases them.
        let mut core = Vec::new();
        for payload in wasmparser::Parser::new(0).parse_all(&component) {
            if let wasmparser::Payload::ExportSection(section) = payload.unwrap() {
                core.extend(section.into_iter().map(|e| e.unwrap().name.to_owned()));
            }
        }
        for name in [
            "acme:app/store@1.0.0#get",
            "cabi_post_acme:app/store@1.0.0#get",
            "acme:geo/area@2.0.0#measure",
            "ops#widen",
            "cabi_post_ops#widen",
            "total",
            "cabi_post_birthday",
        ] {
            assert!(core.iter().any(|n| n == name), "{name}: {core:?}");
        }
        for name in ["cabi_post_ops#add", "cabi_post_total"] {
            assert!(!core.iter().any(|n| n == name), "{name}");
        }
    }
}

#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn wasmtime_calls_every_interface_and_checks_refinements() {
    let dir = fixture();
    let components = service(dir.path());
    let python = std::env::var("SHIKI_PYTHON").unwrap_or("python3".into());
    for (i, component) in components.iter().enumerate() {
        let name = format!("route{i}.wasm");
        fs::write(dir.path().join(&name), component).unwrap();
        run(dir.path(), &python, &["-B", "check.py", &name]);
    }
}

#[test]
fn the_order_of_declarations_does_not_matter() {
    let wit = |body: &str| format!("package a:b; world w {{ {body} }}");
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let source = "pub fn one(x: Int) -> Int { x }\npub fn two(x: U8) -> U8 { x }\n";
    let mut outputs = Vec::new();
    for (source, items) in [
        (
            source.to_owned(),
            "export one: func(x: s64) -> s64; export two: func(x: u8) -> u8;",
        ),
        (
            source.lines().rev().collect::<Vec<_>>().join("\n"),
            "export one: func(x: s64) -> s64; export two: func(x: u8) -> u8;",
        ),
    ] {
        write(dir, &[("app.shiki", &source), ("a.wit", &wit(items))]);
        success(
            command(dir, &routes()[0], &["--wit", "a.wit"])
                .output()
                .unwrap(),
        );
        outputs.push(exports(&fs::read(dir.join("app.component.wasm")).unwrap()));
    }
    assert_eq!(outputs[0], ["one", "two"]);
    assert_eq!(outputs[0], outputs[1]);
}

#[test]
fn the_entry_module_can_implement_the_only_interface() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    write(
        dir,
        &[
            ("app.shiki", "pub fn double(x: Int) -> Int { x * 2 }\n"),
            (
                "a.wit",
                "package a:b; interface math { double: func(x: s64) -> s64; } world w { export math; }",
            ),
        ],
    );
    for route in routes() {
        success(command(dir, &route, &["--wit", "a.wit"]).output().unwrap());
        let component = fs::read(dir.join("app.component.wasm")).unwrap();
        assert_eq!(exports(&component), ["a:b/math"]);
        fs::remove_file(dir.join("app.component.wasm")).unwrap();
    }
    fs::write(
        dir.join("app.shiki"),
        "pub fn double(x: Int) -> Int { x * 2 }\npub fn half(x: Int) -> Int { x / 2 }\n",
    )
    .unwrap();
    assert_eq!(
        failure(dir, &["--wit", "a.wit"]),
        "app.shiki:2:8: error[SHK-B001]: public function 'half' of the entry module is not an export of WIT interface 'a:b/math'; remove 'pub' or add it to the WIT\n"
    );
}

const MISMATCH_WIT: &str = "package acme:bad;

interface kv {
  record item { key: string, size: u8 }
  enum mode { read, write }
  get: func(key: string) -> item;
  set: func(i: item, m: mode);
  missing: func();
}

world w {
  export kv;
  export narrow: func(x: s8) -> s64;
  export result-type: func(x: s64) -> string;
  export hidden: func() -> s64;
  export fetch: func() -> s64;
  export log: func();
  export generic: func(x: s64) -> s64;
  export count: func(a: s64) -> s64;
  export named: func(first: s64);
  export absent: func(x: s64);
}
";

const MISMATCH: &str = "import kv

pub fn narrow(x: U8) -> Int { 1 }
pub fn result_type(x: Int) -> Int { x }
fn hidden() -> Int { 1 }
pub async fn fetch() -> Int effects { Async } { 1 }
pub fn log() effects { Console } { println(1) }
pub fn generic[T](x: T) -> T { x }
pub fn count(a: Int, b: Int) -> Int { a + b }
pub fn named(other: Int) {}
pub fn extra() {}
";

const MISMATCH_KV: &str = "module kv

pub struct Item { pub key: String, size: U8 }
pub enum Mode { Write, Read }
pub fn get(key: String) -> Item { Item { key, size: 1u8 } }
pub fn set(i: Item, m: Mode) {}
pub fn clear() {}
";

#[test]
fn every_problem_is_reported_with_its_position() {
    let files = [
        ("app.shiki", MISMATCH),
        ("kv.shiki", MISMATCH_KV),
        ("bad.wit", MISMATCH_WIT),
    ];
    let expected = "\
app.shiki:3:8: error[SHK-B001]: Shiki function 'narrow', WIT export narrow, parameter 'x': Shiki type U8 does not match WIT type s8
app.shiki:4:8: error[SHK-B001]: Shiki function 'result_type', WIT export result-type, result: Shiki type Int does not match WIT type string
app.shiki:5:4: error[SHK-B001]: Shiki function 'hidden', WIT export hidden: the function is private; declare it with 'pub fn'
app.shiki:6:14: error[SHK-B001]: Shiki function 'fetch', WIT export fetch: an export cannot be async or declare the effect Async, because the world imports no WASI interface
app.shiki:7:8: error[SHK-B001]: Shiki function 'log', WIT export log: an export of this world cannot declare the effects Console
app.shiki:8:8: error[SHK-B001]: Shiki function 'generic', WIT export generic: an export cannot have type parameters
app.shiki:8:8: error[SHK-B001]: Shiki function 'generic', WIT export generic, parameter 'x': Shiki type T does not match WIT type s64
app.shiki:9:8: error[SHK-B001]: Shiki function 'count', WIT export count: the WIT has 1 parameters, and the Shiki function has 2
app.shiki:10:8: error[SHK-B001]: Shiki function 'named', WIT export named, parameter 'first': the Shiki parameter is named 'other', expected 'first'
app.shiki:11:8: error[SHK-B001]: public function 'extra' of the entry module is not an export of WIT world 'acme:bad/w'; remove 'pub' or add it to the WIT
kv.shiki:5:8: error[SHK-B001]: Shiki function 'get', WIT export acme:bad/kv#get, result: field 'Item.size' is private; declare it with 'pub'
kv.shiki:6:8: error[SHK-B001]: Shiki function 'set', WIT export acme:bad/kv#set, parameter 'm': Shiki type Mode has the cases Write, Read, and WIT type mode needs Read, Write
kv.shiki:7:8: error[SHK-B001]: public function 'clear' of module 'kv' is not an export of WIT interface 'acme:bad/kv'; remove 'pub' or add it to the WIT
bad.wit:8:3: error[SHK-B001]: no Shiki function implements the WIT export acme:bad/kv#missing; expected 'pub fn missing' in module 'kv'
bad.wit:21:10: error[SHK-B001]: no Shiki function implements the WIT export absent; expected 'pub fn absent' in the entry module
";
    assert_eq!(case(&files, &["--wit", "bad.wit"]), expected);

    // JSON has one object. Later problems are lines of its message.
    let json: Value =
        serde_json::from_str(&case(&files, &["--wit", "bad.wit", "--format", "json"])).unwrap();
    assert_eq!(json["code"], "SHK-B001");
    assert_eq!((&json["line"], &json["column"]), (&3.into(), &8.into()));
    assert_eq!(json["span"]["file"], "app.shiki");
    let lines = json["message"].as_str().unwrap().lines();
    let lines = lines.map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(lines.len(), expected.lines().count());
    assert!(lines[1].starts_with("app.shiki:4:8: Shiki function 'result_type'"));
    assert!(lines.last().unwrap().starts_with("bad.wit:21:10: no Shiki"));
}

#[test]
fn modules_are_named_after_their_interfaces() {
    let interface = "interface kv { get: func() -> s64; }";
    let first = format!("package a:one@1.0.0; {interface}");
    let second = format!("package a:one@2.0.0; {interface}");
    let app = "package a:app; world w { export a:one/kv@1.0.0; export a:one/kv@2.0.0; }";
    let files = [
        ("wit/app.wit", app),
        ("wit/deps/one.wit", &first),
        ("wit/deps/two.wit", &second),
        ("app.shiki", "import kv\nimport kv_v2_0_0\n"),
        ("kv.shiki", "module kv\npub fn get() -> Int { 1 }\n"),
        (
            "kv_v2_0_0.shiki",
            "module kv_v2_0_0\npub fn get() -> Int { 2 }\n",
        ),
    ];
    assert_eq!(
        case(&files, &["--wit", "wit"]),
        "wit/deps/one.wit:1:37: error[SHK-B001]: the entry module imports no module 'kv_v1_0_0' to implement the WIT export 'a:one/kv@1.0.0' with 'get'; module 'kv' is ambiguous here, expected 'kv_v1_0_0' and 'kv_v2_0_0'\n"
    );
}

#[test]
fn worlds_are_selected_by_name() {
    let two =
        "package a:b@1.0.0;\nworld one { export f: func(); }\nworld two { export f: func(); }\n";
    let files = [("app.shiki", "pub fn f() {}\n"), ("a.wit", two)];
    let candidates = "\n  a:b/one@1.0.0 (a.wit:2:7)\n  a:b/two@1.0.0 (a.wit:3:7)\n";
    assert_eq!(
        case(&files, &["--wit", "a.wit"]),
        format!(
            "error[SHK-B001]: expected one WIT world, but package 'a:b@1.0.0' has 2; select one with --world:{candidates}"
        )
    );
    for world in ["three", "a:b/one@2.0.0", "a:b/one"] {
        assert_eq!(
            case(&files, &["--wit", "a.wit", "--world", world]),
            format!("error[SHK-B001]: unknown WIT world '{world}'; candidates:{candidates}")
        );
    }
    let missing = case(&files, &["--wit", "none.wit"]);
    assert!(
        missing.starts_with("none.wit: error[SHK-B002]: "),
        "{missing}"
    );
}

#[test]
fn worlds_outside_this_version_name_the_item_and_its_issue() {
    let dir = tempdir().unwrap();
    let source = [("app.shiki", "pub fn run() {}\n")];
    write(dir.path(), &source);
    for (items, position, message) in [
        (
            "import now: func() -> s64;",
            "2:8",
            "unsupported WIT import now: a component cannot call imported functions yet (#675, #677; WASI: #680)",
        ),
        (
            "import clock: interface { now: func() -> s64; }",
            "2:27",
            "unsupported WIT import clock#now: a component cannot call imported functions yet (#675, #677; WASI: #680)",
        ),
        (
            "export files: interface { resource file; open: func() -> file; }",
            "2:36",
            "unsupported WIT resource 'file' of export files (#679)",
        ),
        (
            "flags access { read, write }",
            "2:7",
            "unsupported WIT flags 'access' of import world a:b/w (#672)",
        ),
    ] {
        let wit = format!("package a:b; world w {{\n{items}\nexport run: func(); }}");
        write(dir.path(), &[("a.wit", &wit)]);
        assert_eq!(
            failure(dir.path(), &["--wit", "a.wit"]),
            format!("a.wit:{position}: error[SHK-B001]: {message}\n")
        );
    }
}

#[test]
fn wit_options_are_checked() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    write(
        dir,
        &[
            ("app.shiki", "pub fn f() {}\n"),
            ("a.wit", "package a:b; world w { export f: func(); }"),
        ],
    );
    let build = ["build", "app.shiki"];
    for (args, message) in [
        (
            &["--target", "component", "--world", "w"][..],
            "--world requires --wit",
        ),
        (
            &["--target", "component", "--wit"],
            "missing value for '--wit'",
        ),
        (
            &["--target", "component", "--wit", "a.wit", "--wit", "a.wit"],
            "duplicate option '--wit'",
        ),
        (
            &["--target", "wit", "--wit", "a.wit"],
            "--wit is only supported",
        ),
        (
            &["--target", "browser", "--wit", "a.wit"],
            "--wit is only supported",
        ),
        (
            &["--target", "wasip2", "--wit", "a.wit"],
            "--wit is only supported",
        ),
        (&["--wit", "a.wit"], "--wit is only supported"),
        (
            &["--bindings", "rust", "--wit", "a.wit"],
            "--wit is only supported",
        ),
    ] {
        for (flags, stage) in routes() {
            let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
            command.current_dir(dir).args(build).args(args).args(flags);
            if let Some(stage) = stage {
                command.env("SHIKI_STAGE2_BIN", stage);
            }
            let out = command.output().unwrap();
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            // `--frontend` follows an option without a value.
            assert_eq!(out.status.code(), Some(2), "{args:?}: {text}");
            assert!(text.contains(message), "{args:?}: {text}");
        }
    }
}

/// Editing a file that only another dependency names changes the build. The
/// Stage 2 driver keeps components in its cache, and the key covers every
/// WIT file.
#[test]
fn a_transitive_wit_edit_is_never_hidden_by_the_cache() {
    let leaf = |ty: &str| format!("package a:leaf; interface l {{ type t = {ty}; }}");
    let app = "package a:app; world w { use a:mid/m.{t}; export f: func(x: t) -> t; }";
    let mid = "package a:mid; interface m { use a:leaf/l.{t}; }";
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let output = dir.join("app.component.wasm");
    for route in routes() {
        let stage2 = route.0.is_empty();
        let build = |args: &[&str]| {
            let mut command = command(dir, &route, &[&["--wit", "wit"], args].concat());
            command.env("SHIKI_CACHE_TRACE", "1").output().unwrap()
        };
        let traced = |out: &Output, result: &str| {
            let text = String::from_utf8_lossy(&out.stderr);
            let line = format!("shiki cache {result} component ");
            assert_eq!(text.contains(&line), stage2, "{text}");
        };
        write(
            dir,
            &[
                ("wit/app.wit", app),
                ("wit/deps/mid.wit", mid),
                ("wit/deps/leaf/leaf.wit", &leaf("s64")),
                ("app.shiki", "pub fn f(x: Int) -> Int { x }\n"),
            ],
        );
        let out = build(&[]);
        traced(&out, "miss");
        success(out);
        let first = fs::read(&output).unwrap();
        fs::remove_file(&output).unwrap();
        let out = build(&[]);
        traced(&out, "hit");
        success(out);
        assert!(fs::read(&output).unwrap() == first);
        fs::remove_file(&output).unwrap();

        fs::write(dir.join("wit/deps/leaf/leaf.wit"), leaf("u32")).unwrap();
        let out = build(&[]);
        traced(&out, "miss");
        assert_eq!(out.status.code(), Some(1));
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains("app.shiki:1:8: error[SHK-B001]: Shiki function 'f', WIT export f, parameter 'x': Shiki type Int does not match WIT type u32\n"),
            "{text}"
        );
        assert!(!output.exists());
        // An edit of the source also misses.
        fs::write(dir.join("app.shiki"), "pub fn f(x: U32) -> U32 { x }\n").unwrap();
        let out = build(&[]);
        traced(&out, "miss");
        success(out);
        assert!(fs::read(&output).unwrap() != first);
        let out = build(&["--no-cache"]);
        assert!(!String::from_utf8_lossy(&out.stderr).contains("shiki cache"));
        success(out);
        fs::remove_file(&output).unwrap();
    }
}

/// The adapter needs the constructor of a refined type even if the program
/// never uses its result.
#[test]
fn a_refined_newtype_needs_no_other_result() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let source = "pub newtype Age = U8 where self < 150u8\npub fn next(age: Age) -> U8 { age.value() + 1u8 }\n";
    let base = "package a:b; world w { export next: func(age: u8) -> u8; }";
    let record =
        "package a:b; world w { record age { value: u8 } export next: func(age: age) -> u8; }";
    write(
        dir,
        &[
            ("app.shiki", source),
            ("base.wit", base),
            ("record.wit", record),
        ],
    );
    for route in routes() {
        for args in [&["--wit", "base.wit"][..], &["--wit", "record.wit"], &[]] {
            success(command(dir, &route, args).output().unwrap());
            let component = fs::read(dir.join("app.component.wasm")).unwrap();
            assert_eq!(exports(&component), ["next"]);
        }
    }
}

const SHAPES_WIT: &str = "package a:b;
world w {
  enum color { red, dark-blue }
  record pair { left: color, right: option<option<char>> }
  export f: func(p: pair, m: list<tuple<string, u64>>, s: list<bool>) -> result<_, color>;
  export g: func(x: tuple<f32, s8, u16>, w: tuple<u64, u64>) -> list<list<pair>>;
  export nothing: func() -> result;
}
";

#[test]
fn nominal_and_nested_types_match_by_structure_and_name() {
    let source = "pub enum Color { DarkBlue, Red }
pub struct Pair { pub right: Option[Option[Char]], pub left: Color }
pub fn f(p: Pair, m: Map[String, U64], s: Array[Bool]) -> Result[Unit, Color] { Err(p.left) }
pub fn g(x: (F32, I8, U16), w: U128) -> Array[Array[Pair]] { [] }
pub fn nothing() -> Result[Unit, Unit] { Ok(()) }
";
    let ordered = source.replace("DarkBlue, Red", "Red, DarkBlue");
    let dir = tempdir().unwrap();
    let dir = dir.path();
    write(dir, &[("app.shiki", &ordered), ("a.wit", SHAPES_WIT)]);
    for route in routes() {
        success(command(dir, &route, &["--wit", "a.wit"]).output().unwrap());
        let component = fs::read(dir.join("app.component.wasm")).unwrap();
        assert_eq!(exports(&component), ["f", "g", "nothing"]);
        fs::remove_file(dir.join("app.component.wasm")).unwrap();
    }
    fs::write(dir.join("app.shiki"), source).unwrap();
    let text = failure(dir, &["--wit", "a.wit"]);
    assert!(
        text.contains(
            "Shiki type Color has the cases DarkBlue, Red, and WIT type color needs Red, DarkBlue"
        ),
        "{text}"
    );
}
