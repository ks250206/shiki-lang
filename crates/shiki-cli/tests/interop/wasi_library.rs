//! `--target component --wit` for worlds that import WASI 0.2 (ADR 0364,
//! #680), on the same routes as `contract.rs`.
use super::contract::{case, command, routes, write};
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Stdio,
    thread,
};

/// The packages of the adapter, with another version than its own.
fn wasi() -> String {
    let text = include_str!("../../src/backend/wasip2/command.wit");
    let start = text.find("package wasi:io@0.2.0 {").unwrap();
    text[start..].replace("@0.2.0", "@0.2.6")
}

/// A small world. `imports` are WASI interfaces without their version.
fn world(imports: &[&str], exports: &str) -> String {
    let imports = imports
        .iter()
        .map(|i| format!("  import wasi:{i}@0.2.6;\n"))
        .collect::<String>();
    format!("package a:b;\nworld w {{\n{imports}{exports}}}\n{}", wasi())
}

fn build(dir: &Path, args: &[&str]) -> Vec<Vec<u8>> {
    let components = routes().into_iter().map(|route| {
        success(command(dir, &route, args).output().unwrap());
        fs::read(dir.join("app.component.wasm")).unwrap()
    });
    components.collect()
}

/// The imported and exported interfaces and functions of a component.
fn interface(component: &[u8]) -> (Vec<String>, Vec<String>) {
    let wit_component::DecodedWasm::Component(resolve, world) =
        wit_component::decode(component).unwrap()
    else {
        panic!("expected a component");
    };
    let world = &resolve.worlds[world];
    let names = |items: &mut dyn Iterator<Item = &wit_parser::WorldKey>| {
        let mut names = items
            .map(|key| resolve.name_world_key(key))
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    (
        names(&mut world.imports.keys()),
        names(&mut world.exports.keys()),
    )
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// The fixture for a world of `wasi_library/app.wit`.
fn fixture(full: bool) -> tempfile::TempDir {
    let wit = include_str!("wasi_library/app.wit").to_owned() + &wasi();
    let mut app = include_str!("wasi_library/quiet.shiki").to_owned();
    if full {
        app = format!(
            "import wit.a.b.notes\n\n{app}{}",
            include_str!("wasi_library/full.shiki")
        );
    }
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        &[
            ("app.wit", &wit),
            ("app.shiki", &app),
            ("raw.py", include_str!("wasi_library/raw.py")),
        ],
    );
    dir
}

/// One HTTP server for all requests of a test. It answers with the body it
/// received, or with 70,000 bytes for a GET.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let _ = answer(stream.unwrap());
        }
    });
    address.to_string()
}

fn answer(stream: TcpStream) -> std::io::Result<()> {
    let mut input = BufReader::new(stream);
    let mut line = String::new();
    input.read_line(&mut line)?;
    let post = line.starts_with("POST");
    let (mut length, mut chunked, mut header) = (0, false, false);
    loop {
        line.clear();
        input.read_line(&mut line)?;
        let text = line.trim().to_ascii_lowercase();
        if text.is_empty() {
            break;
        }
        header |= text == "x-a: b";
        chunked |= text == "transfer-encoding: chunked";
        if let Some(n) = text.strip_prefix("content-length: ") {
            length = n.parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    while chunked {
        line.clear();
        input.read_line(&mut line)?;
        let n = usize::from_str_radix(line.trim(), 16).unwrap();
        let mut chunk = vec![0; n + 2];
        input.read_exact(&mut chunk)?;
        body.extend(&chunk[..n]);
        chunked = n > 0;
    }
    let status = match (post, header) {
        (true, _) => 201,
        (false, true) => 200,
        _ => 400,
    };
    if !post {
        body = vec![1; 70_000];
    }
    let mut output = input.into_inner();
    write!(
        output,
        "HTTP/1.1 {status} OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )?;
    output.write_all(&body)
}

fn invoke(dir: &Path, dirs: &[&str], call: &str) -> Output {
    let mut cmd = Command::new("wasmtime");
    cmd.current_dir(dir).args([
        "run",
        "-W",
        "gc=y,function-references=y,exceptions=y",
        "-S",
        "http",
    ]);
    for dir in dirs {
        cmd.args(["--dir", dir]);
    }
    cmd.args(["--invoke", call, "guest.wasm"])
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn value(dir: &Path, dirs: &[&str], call: &str) -> String {
    let out = success(invoke(dir, dirs, call));
    String::from_utf8(out).unwrap().trim_end().to_owned()
}

/// S5. Every operation is denied without a policy, and runs with one.
#[test]
#[ignore = "requires Wasmtime"]
fn wasmtime_runs_the_standard_operations_that_the_policy_grants() {
    const ALL: [&str; 4] = [
        // The guest names decide, not the order or the number.
        "create::shiki-create",
        "other::other",
        "modify::shiki-modify",
        "read::shiki-read",
    ];
    let dir = fixture(false);
    let path = dir.path();
    let address = serve();
    let port = address.rsplit(':').next().unwrap();
    let policy = serde_json::json!({
        "clock": true, "random": true, "file_limit": 100_000,
        // The host paths belong to another machine.
        "read_root": "/secret/host", "create_root": "/secret/host", "modify_root": "/secret/host",
        "network": [address], "http": [format!("localhost:{port}")],
    });
    let text = policy.to_string();
    write(
        path,
        &[
            ("policy.json", &text),
            ("read/a.txt", "hello\nworld é\n"),
            ("read/input.csv", "a,\"b,\"\"c\"\n,\"\"\n"),
            ("read/wide.csv", "é;1；'it''s'\n"),
            ("read/large.txt", &"x".repeat(100_001)),
            ("other/a.txt", "wrong"),
        ],
    );
    let denied = build(path, &["--wit", "app.wit", "--world", "quiet"]);
    let granted = build(
        path,
        &[
            "--wit",
            "app.wit",
            "--world",
            "quiet",
            "--policy",
            "policy.json",
        ],
    );
    for (i, (denied, granted)) in denied.iter().zip(&granted).enumerate() {
        fs::write(path.join("guest.wasm"), denied).unwrap();
        for (call, operation) in [
            ("now()", "Clock.now_millis"),
            ("tick()", "Clock.monotonic_nanos"),
            ("roll(3)", "Random.bytes"),
            ("uuid()", "Uuid.v4"),
            ("read(\"a.txt\")", "Fs.read_text"),
            ("copy(\"a.txt\", \"b\")", "Fs.read_bytes"),
            ("create(\"w\", [], true)", "Fs.create_writer"),
            ("change(\"f\")", "Fs.append_text"),
            ("csv(\"input.csv\", ',', '\"')", "Fs.csv"),
            ("send(\"localhost:1\", 1)", "Http.post"),
        ] {
            let expected = format!("err(\"permission denied: {operation}\")");
            assert_eq!(value(path, &["read::shiki-read"], call), expected);
        }
        assert_eq!(value(path, &[], "plain(\"é\")"), "\"é?\"");

        fs::write(path.join("guest.wasm"), granted).unwrap();
        for text in [
            "secret",
            "proc_exit",
            "wasi:cli",
            "environ_get",
            "wasi:sockets",
        ] {
            assert!(!holds(granted, text), "{text}");
        }
        for name in ["create", "modify"] {
            let _ = fs::remove_dir_all(path.join(name));
            fs::create_dir(path.join(name)).unwrap();
        }
        fs::write(path.join("modify/f"), "x").unwrap();
        let millis = value(path, &[], "now()");
        let millis = millis
            .strip_prefix("ok(")
            .unwrap()
            .strip_suffix(')')
            .unwrap();
        assert!(
            millis.parse::<u64>().unwrap() > 1_600_000_000_000,
            "{millis}"
        );
        assert!(value(path, &[], "tick()").starts_with("ok("));
        assert_eq!(value(path, &[], "roll(3)").matches(',').count(), 5);
        assert_eq!(value(path, &[], "uuid()").len(), "ok(\"\")".len() + 36);
        assert_eq!(
            value(path, &[], "big([\"é\", \"b\"], 30000)"),
            "ok([\"é;\", \"b;\"])"
        );
        for (call, expected) in [
            ("read(\"a.txt\")", "ok(\"hello\\nworld é\\n\")"),
            ("read(\"large.txt\")", "err(\"text exceeds 100000 bytes\")"),
            ("read(\"../other/a.txt\")", "err(\"expected a relative path"),
            (
                "listing(\".\")",
                "ok([\"a.txt\", \"input.csv\", \"large.txt\", \"wide.csv\"])",
            ),
            ("measure(\"a.txt\")", "ok(12)"),
            // The buffer has the 15 bytes and one more.
            ("buffered(\"a.txt\")", "ok([16, 2, 3, 10])"),
            (
                "csv(\"input.csv\", ',', '\"')",
                "ok([[\"a\", \"b,\\\"c\"], [\"none\", \"\"]])",
            ),
            (
                "csv(\"wide.csv\", '；', '\\'')",
                "ok([[\"é;1\", \"it\\'s\"]])",
            ),
            (
                "csv(\"input.csv\", ',', 'é')",
                "err(\"CSV quote must be ASCII punctuation\")",
            ),
            ("copy(\"a.txt\", \"b.txt\")", "ok(15)"),
            // The writer is still open when the export returns.
            ("create(\"w\", [\"one\", \" two\"], false)", "ok"),
            ("change(\"f\")", "ok(false)"),
            (
                &format!("fetch(\"{address}\", \"/\")"),
                "ok((200, 70000, 70000))",
            ),
            (
                &format!("fetch(\"localhost:{port}\", \"/\")"),
                "ok((200, 70000, 70000))",
            ),
            (
                &format!("send(\"localhost:{port}\", 100000)"),
                "ok((201, 100000, 700000))",
            ),
            (
                "fetch(\"localhost:1\", \"/\")",
                "err(\"permission denied: Http.request\")",
            ),
        ] {
            let got = value(path, &ALL, call);
            assert!(got.starts_with(expected), "route {i}, {call}: {got}");
        }
        assert_eq!(
            fs::read_to_string(path.join("create/w")).unwrap(),
            "one two"
        );
        assert_eq!(
            fs::read(path.join("create/b.txt")).unwrap(),
            fs::read(path.join("read/a.txt")).unwrap()
        );
        assert!(!path.join("modify/f").exists());
        // A host can restrict further. The grant alone is not enough.
        assert_eq!(
            value(path, &["read::read", "other::other"], "read(\"a.txt\")"),
            "err(\"permission denied: a.txt\")"
        );
    }
}

/// S5. A replacement that creates its file needs the grant and the preopen of
/// both permissions, although it only writes below `shiki-modify`.
#[test]
#[ignore = "requires Wasmtime"]
fn replacing_a_missing_file_needs_the_create_preopen() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let app = "pub async fn text(path: String) -> Result[Unit, String] effects { Async, FileSystem } { await Fs.replace_text(path, \"new\") }
pub async fn bytes(path: String) -> Result[Unit, String] effects { Async, FileSystem } { await Fs.replace_bytes(path, [110, 101, 119]) }
";
    let exports = "export text: func(path: string) -> result<_, string>;
export bytes: func(path: string) -> result<_, string>;
";
    write(
        path,
        &[
            ("app.wit", &world(&["filesystem/preopens"], exports)),
            ("app.shiki", app),
            (
                "one.json",
                r#"{"files":{"root":"r","allow":["create","modify"]}}"#,
            ),
            (
                "modify.json",
                r#"{"files":{"root":"r","allow":["modify"]}}"#,
            ),
        ],
    );
    fs::create_dir(path.join("dir")).unwrap();
    let file = path.join("dir/f");
    let (create, modify) = ("dir::shiki-create", "dir::shiki-modify");
    for (policy, dirs, allowed) in [
        ("one.json", &[modify][..], false),
        ("one.json", &[create], false),
        ("one.json", &[modify, create], true),
        ("modify.json", &[modify, create], false),
    ] {
        for component in build(path, &["--wit", "app.wit", "--policy", policy]) {
            fs::write(path.join("guest.wasm"), component).unwrap();
            for (export, operation) in [("text", "Fs.replace_text"), ("bytes", "Fs.replace_bytes")]
            {
                let call = format!("{export}(\"f\")");
                let _ = fs::remove_file(&file);
                let got = value(path, dirs, &call);
                let context = format!("{policy}, {dirs:?}, {call}: {got}");
                assert_eq!(file.exists(), allowed, "{context}");
                if allowed {
                    assert_eq!(got, "ok", "{context}");
                } else if dirs.contains(&modify) {
                    let denied = format!("err(\"permission denied: {operation}\")");
                    assert_eq!(got, denied, "{context}");
                } else {
                    assert_eq!(got, "err(\"permission denied: f\")", "{context}");
                }
                // An existing file only needs `shiki-modify`.
                if dirs.contains(&modify) {
                    fs::write(&file, "old").unwrap();
                    assert_eq!(value(path, dirs, &call), "ok", "{context}");
                    assert_eq!(fs::read_to_string(&file).unwrap(), "new");
                }
                assert!(fs::read_dir(path.join("dir")).unwrap().count() <= 1);
            }
        }
    }
}

/// M2, M6, M9 and S5, seen from the Core module.
#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn scratch_frames_and_the_arena_never_overlap() {
    let python = std::env::var("SHIKI_PYTHON").unwrap_or("python3".into());
    for (full, name) in [(false, "quiet"), (true, "full")] {
        let dir = fixture(full);
        let path = dir.path();
        write(
            path,
            &[(
                "policy.json",
                r#"{"clock":true,"random":true,"file_limit":1000000,"files":{"root":"r","allow":["read","create","modify"]}}"#,
            )],
        );
        let args = [
            "--wit",
            "app.wit",
            "--world",
            name,
            "--policy",
            "policy.json",
        ];
        for component in build(path, &args) {
            fs::write(path.join("guest.wasm"), component).unwrap();
            run(path, &python, &["-B", "raw.py", "guest.wasm"]);
        }
    }
}

const WALL: &str = "clocks/wall-clock";
const MONOTONIC: &str = "clocks/monotonic-clock";
const RANDOM: &str = "random/random";
const NOW: &str = "export now: func() -> result<s64, string>;\n";
const CLOCK: &str = "pub async fn now() -> Result[Int, String] effects { Async, Clock } { await Clock.now_millis() }\n";

/// S4. The component imports what the program uses, in the world's version.
#[test]
fn unused_wasi_imports_are_removed() {
    let dir = tempdir().unwrap();
    let all = [
        WALL,
        MONOTONIC,
        RANDOM,
        "filesystem/preopens",
        "http/outgoing-handler",
    ];
    write(
        dir.path(),
        &[("app.wit", &world(&all, NOW)), ("app.shiki", CLOCK)],
    );
    for component in build(dir.path(), &["--wit", "app.wit"]) {
        let (imports, exports) = interface(&component);
        assert_eq!(imports, ["wasi:clocks/wall-clock@0.2.6"]);
        assert_eq!(exports, ["now"]);
    }
    // A program without an operation needs no adapter.
    let pure = "pub fn now() -> Result[Int, String] { Ok(1) }\n";
    write(dir.path(), &[("app.shiki", pure)]);
    for component in build(dir.path(), &["--wit", "app.wit"]) {
        assert!(interface(&component).0.is_empty());
        assert!(!holds(&component, "wasi_snapshot_preview1"));
    }
}

/// R4. A build with another policy is another component.
#[test]
fn the_policy_is_part_of_the_cache_key() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        &[
            ("app.wit", &world(&[WALL], NOW)),
            ("app.shiki", CLOCK),
            ("policy.json", r#"{"clock":true}"#),
        ],
    );
    let denied = build(dir.path(), &["--wit", "app.wit"]);
    let args = ["--wit", "app.wit", "--policy", "policy.json"];
    let granted = build(dir.path(), &args);
    assert_ne!(denied, granted);
    assert_eq!(build(dir.path(), &["--wit", "app.wit"]), denied);
    assert_eq!(build(dir.path(), &args), granted);
    write(dir.path(), &[("policy.json", r#"{"clock":false}"#)]);
    assert_eq!(build(dir.path(), &args), denied);

    // Only the HTTP destinations differ.
    let fetch = "pub async fn now() -> Result[Int, String] effects { Async, Network } {
  let body = await Http.get(\"localhost:1\", \"/\")?
  Ok(body.byte_len())
}
";
    write(
        dir.path(),
        &[
            ("app.wit", &world(&["http/outgoing-handler"], NOW)),
            ("app.shiki", fetch),
        ],
    );
    let [first, second] = ["localhost:1", "localhost:2"].map(|destination| {
        let policy = serde_json::json!({ "http": [destination] }).to_string();
        write(dir.path(), &[("policy.json", &policy)]);
        let built = build(dir.path(), &args);
        assert_eq!(build(dir.path(), &args), built);
        built
    });
    assert_ne!(first, second);
}

/// The world, before the program is compiled.
#[test]
fn wasi_never_bypasses_the_effects_or_the_policy() {
    let policy = ["--wit", "app.wit", "--policy", "policy.json"];
    let error = |wit: &str, app: &str, grants: &str, args: &[&str], expected: &str| {
        let files = [
            ("app.wit", wit),
            ("app.shiki", app),
            ("policy.json", grants),
        ];
        let text = case(&files, args);
        assert!(text.contains(expected), "{expected}\n{text}");
        assert_eq!(text.lines().count(), 1, "{text}");
    };
    let clocks = world(&[WALL], NOW);
    // S4. A WASI interface is not a module.
    for (module, operation) in [
        ("clocks.wall_clock", "Clock.now_millis"),
        ("random.random", "Random.bytes"),
        ("filesystem.types", "Fs.read_text"),
        ("http.outgoing_handler", "Http.get"),
    ] {
        error(
            &world(
                &[WALL, RANDOM, "filesystem/types", "http/outgoing-handler"],
                NOW,
            ),
            &format!("import wit.wasi.{module} as raw\n{CLOCK}"),
            "{}",
            &policy,
            &format!(
                "app.shiki:1:{}: error[SHK-I002]: cannot import 'wit.wasi.{module}': WASI interfaces are not callable modules; use a standard operation such as {operation}",
                21 + module.len()
            ),
        );
    }
    // A renamed type of WASI in another interface does not help either.
    let hidden = format!(
        "package a:b;
interface base {{ use wasi:clocks/wall-clock@0.2.6.{{datetime as time}}; type moment = time; }}
interface api {{ use base.{{moment}}; at: func(m: list<moment>); }}
world w {{ import api; {NOW} }}
{}",
        wasi()
    );
    error(
        &hidden,
        CLOCK,
        "{}",
        &["--wit", "app.wit"],
        "error[SHK-B001]: unsupported WIT import a:b/api#at: parameter 'm' contains the type 'datetime' of wasi:clocks/wall-clock@0.2.6, which only standard operations can use",
    );
    // Nor does one in the signature of an export.
    for (body, function, what) in [
        (
            "use wasi:clocks/monotonic-clock@0.2.6.{duration};\n echo: func(d: duration) -> duration;",
            "echo",
            "parameter 'd' has the type 'duration' of wasi:clocks/monotonic-clock@0.2.6",
        ),
        (
            "use wasi:clocks/wall-clock@0.2.6.{datetime as time};\n record r { at: option<time> }\n type s = r;\n last: func() -> list<s>;",
            "last",
            "the result contains the type 'datetime' of wasi:clocks/wall-clock@0.2.6",
        ),
    ] {
        for (exported, name) in [
            (
                format!("interface api {{ {body} }}\nworld w {{ {NOW} export api; }}"),
                format!("a:b/api#{function}"),
            ),
            (
                format!("world w {{ {NOW} export api: interface {{ {body} }} }}"),
                format!("api#{function}"),
            ),
        ] {
            let text = case(
                &[
                    ("app.wit", &format!("package a:b;\n{exported}\n{}", wasi())),
                    ("app.shiki", CLOCK),
                ],
                &["--wit", "app.wit"],
            );
            let expected = format!(
                "error[SHK-B001]: unsupported WIT export {name}: {what}, which only standard operations can use"
            );
            assert!(text.contains(&expected), "{expected}\n{text}");
        }
    }
    // `--policy` needs a world that imports WASI.
    let pure = format!("package a:b;\nworld w {{ {NOW} }}\n");
    error(
        &pure,
        "pub fn now() -> Result[Int, String] { Ok(1) }\n",
        "{}",
        &policy,
        "error[SHK-B001]: --policy needs a WIT world that imports wasi:*, and 'a:b/w' imports none",
    );
    for (grants, message) in [
        (
            "{\"clocks\":true}",
            "policy.json: error[SHK-I005]: invalid policy: unknown field `clocks`",
        ),
        (
            "{\"env\":[\"HOME\"]}",
            "policy.json: error[SHK-I005]: invalid policy: a component library cannot use 'environment'",
        ),
    ] {
        error(&clocks, CLOCK, grants, &policy, message);
    }
    // Every effect needs its interface.
    for (effect, call, interface) in [
        ("Random", "Random.bytes(1)", "wasi:random/random"),
        (
            "FileSystem",
            "Fs.read_bytes(\"a\")",
            "wasi:filesystem/preopens",
        ),
        (
            "Network",
            "Tcp.exchange(\"a:1\", \"b\")",
            "wasi:http/outgoing-handler",
        ),
    ] {
        error(
            &clocks,
            &format!(
                "pub async fn now() -> Result[Int, String] effects {{ Async, {effect} }} {{ let x = await {call}\n Ok(1) }}\n"
            ),
            "{}",
            &["--wit", "app.wit"],
            &format!(
                "app.shiki:1:14: error[SHK-B001]: Shiki function 'now', WIT export now: the effect {effect} needs the WASI interface {interface}, which the WIT world does not import"
            ),
        );
    }
    error(
        &clocks,
        "pub fn now() -> Result[Int, String] effects { Console } { println(1)\n Ok(1) }\n",
        "{}",
        &["--wit", "app.wit"],
        "an export of this world cannot declare the effects Console",
    );
    // R5. Only WASI 0.2.
    for (version, message) in [
        (
            "@0.3.0",
            "uses 'wasi:clocks@0.3.0', but WASI 0.3 is deferred (#650)",
        ),
        (
            "@0.1.9",
            "error[SHK-B001]: unsupported WIT import wasi:clocks/wall-clock@0.1.9: a library can only import wasi:*@0.2.x",
        ),
        (
            "@0.2.0-rc",
            "unsupported WIT import wasi:clocks/wall-clock@0.2.0-rc: a library can only",
        ),
    ] {
        let wit = clocks.replace("@0.2.6", version);
        error(&wit, CLOCK, "{}", &["--wit", "app.wit"], message);
    }
    // The operation needs an interface that no interface of the world has.
    let another = clocks.replace("now: func() -> datetime", "now: func(zone: u8) -> datetime");
    error(
        &another,
        CLOCK,
        "{}",
        &["--wit", "app.wit"],
        "error[SHK-B001]: the WIT world does not have the WASI interface that the adapter needs: ",
    );
}

/// The rules of section 4, which Stage 2 checks after specialization.
#[test]
fn an_export_can_only_await_what_the_world_supplies() {
    let dir = tempdir().unwrap();
    let files = [(
        "app.wit",
        world(
            &[WALL, RANDOM, "filesystem/preopens"],
            "export run: func() -> result<s64, string>;\n",
        ),
    )];
    write(dir.path(), &[(files[0].0, &files[0].1)]);
    let head = "pub async fn run() -> Result[Int, String] effects { Async, Clock } {";
    let not = |what: &str| {
        format!(
            "{what} is not available in a component library; an export of a WIT world can only await a permitted standard operation or a call of an async fn"
        )
    };
    let none = |what: &str| {
        format!(
            "{what} in a component library: no permitted standard operation is reachable from it"
        )
    };
    let clock = "await Clock.now_millis() }";
    let one =
        "async fn one() -> Int effects { Async, Clock } { let t = await Clock.now_millis()\n 1 }\n";
    let empty =
        "the export run cannot declare Async: no permitted standard operation is reachable from it";
    let hidden = "trait T { async fn go(self: Self) -> Int effects { Async, Clock } }
struct S { x: Int }
impl T for S { async fn go(self: Self) -> Int effects { Async, Clock } { let t = await Clock.now_millis()\n self.x } }
fn hide(t: dyn T) -> dyn T { t }
";
    let numbers = "async generator fn g() -> AsyncStream[Int] effects { Async } { yield 1 }\n";
    // The first ones run on every route.
    const ALL_ROUTES: usize = 4;
    let cases = [
        (
            format!("app.shiki:1:20: error[SHK-B001]: {}", not("the async generator g")),
            format!("{numbers}{head} let s = g()\n let n = await s.next()\n {clock}"),
        ),
        (
            // The use comes first.
            format!("app.shiki:4:20: error[SHK-B001]: {}", not("the async generator g")),
            format!("{head} let s = g()\n let n = await s.next()\n {clock}\n{numbers}"),
        ),
        (
            "app.shiki:1:76: error[SHK-B001]: Clock.monotonic_nanos needs the WASI interface wasi:clocks/monotonic-clock, which the WIT world does not import".into(),
            format!("{head} await Clock.monotonic_nanos() }}"),
        ),
        (
            // A buffer in memory executes nothing.
            format!("app.shiki:1:14: error[SHK-B001]: {empty}"),
            "pub async fn run() -> Result[Int, String] effects { Async } { let b = await Io.buffer()?\n (await Io.write(b, \"x\"))?\n let line = await Io.read_line(b)?\n (await Io.flush(b))?\n let n = (await Io.contents(b)?).len()\n (await Io.close(b))?\n Ok(n) }".into(),
        ),
        (
            // A function value executes nothing. The frozen checker does not
            // allow it at all.
            format!("app.shiki:3:14: error[SHK-B001]: {empty}"),
            format!("{one}{} let unused = one\n Ok(1) }}", head.replace(", Clock", "")),
        ),
        (
            none("cannot await idle"),
            format!("async fn idle() -> Int effects {{ Async }} {{ let b = await Io.buffer()\n 1 }}\n{head} let n = await idle()\n {clock}"),
        ),
        (
            "app.shiki:1:14: error[SHK-B001]: the export run cannot declare Async: no permitted standard operation is reachable from it".into(),
            "pub async fn run() -> Result[Int, String] effects { Async } { Ok(1) }".into(),
        ),
        (
            none("cannot await idle"),
            format!("async fn idle() -> Int effects {{ Async }} {{ 1 }}\n{head} let n = await idle()\n {clock}"),
        ),
        (
            not("Task.join"),
            format!("{one}{head} let a = await Task.join(one(), one())\n Ok(a.len()) }}"),
        ),
        (not("Task.sleep"), format!("{head} await Task.sleep(1)\n {clock}")),
        (
            not("Channel.new"),
            format!("{head} let c = (await Channel.new[Int](1))?\n {clock}"),
        ),
        (
            not("Mutex.new"),
            format!("{head} let m = (await Mutex.new(1))?\n {clock}"),
        ),
        (
            not("Semaphore.new"),
            format!("{head} let s = (await Semaphore.new(1))?\n {clock}"),
        ),
        (
            not("an async closure"),
            format!("{head} let f = async fn(x: Int) -> Int effects {{ Async }} {{ x }}\n {clock}"),
        ),
        (
            not("await of the method go"),
            format!("{hidden}{head} let t = hide(S {{ x: 1 }})\n Ok(await t.go()) }}"),
        ),
    ];
    for (i, (message, app)) in cases.iter().enumerate() {
        write(dir.path(), &[("app.shiki", app)]);
        for route in routes() {
            // Interpreting the compiler takes long, and every route has the
            // same rules.
            if !route.0.is_empty() && i >= ALL_ROUTES {
                continue;
            }
            let out = command(dir.path(), &route, &["--wit", "app.wit"])
                .output()
                .unwrap();
            let text = String::from_utf8(out.stderr).unwrap();
            assert_eq!(out.status.code(), Some(1), "{route:?}: {text}");
            assert!(text.contains(message.as_str()), "{message}\n{text}");
            assert!(text.contains("error[SHK-B001]"), "{text}");
        }
    }
}
