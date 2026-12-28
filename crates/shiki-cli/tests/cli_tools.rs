#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

const TOOL: &str = include_str!("../../../examples/cli-tool.shiki");
const FLAGS: &str = r#"
import std.cli as cli

enum Scale { V, MilliV }

/// Measure a signal
@command(name = "measure", version = "1.2.0")
struct Args {
  /// Input file
  @arg(positional)
  input: String,
  /// Output file
  @arg(short = "o", long = "output")
  output: Option[String],
  /// Scale
  @arg(long = "unit", default = "V")
  unit: Scale,
  @arg(short = "v", count)
  verbose: Int,
  @arg(short = "a", long = "auto")
  auto: Bool,
  @arg(long = "tag")
  tags: Array[String],
  @arg(long = "jobs", default = "1")
  jobs: Int,
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  println(args.input)
  println(args.output)
  println(args.unit)
  println(args.verbose)
  println(args.auto)
  println(args.tags)
  println(args.jobs)
  Ok(())
}
"#;

fn run(source: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("tool.shiki"), source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args(["run", "tool.shiki", "--"])
        .args(args)
        .output()
        .unwrap()
}

fn success(result: Output) -> String {
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}
fn usage_error(result: Output, message: &str) {
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(message),
        "{result:?}"
    );
}

#[test]
fn typed_flags_positionals_and_errors() {
    assert_eq!(
        success(run(
            FLAGS,
            &[
                "-avv",
                "--output=out",
                "--unit",
                "MilliV",
                "--tag=a",
                "--tag",
                "b",
                "--jobs",
                "-3",
                "--",
                "-raw"
            ]
        )),
        "-raw\nSome(\"out\")\nMilliV\n2\ntrue\n[\"a\", \"b\"]\n-3\n"
    );
    assert_eq!(
        success(run(FLAGS, &["input"])),
        "input\nNone\nV\n0\nfalse\n[]\n1\n"
    );
    for (args, expected) in [
        (
            &[][..],
            "error: the following required arguments were not provided:\n  <INPUT>\n\nUsage: measure <INPUT>",
        ),
        (
            &["--outpt", "a", "file"][..],
            "error: unexpected argument '--outpt' found\n\n  tip: a similar argument exists: '--output'\n\nUsage: measure --output <OUTPUT> <INPUT>",
        ),
        (
            &["file", "--jobs", "3.5"][..],
            "error: invalid value for '--jobs': expected Int\n\nUsage: measure [OPTIONS] <INPUT>",
        ),
    ] {
        let out = run(FLAGS, args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("{expected}\n\nFor more information, try '--help'.\n")
        );
    }
    usage_error(run(FLAGS, &["file", "--unit", "U"]), "MilliV");
    usage_error(
        run(FLAGS, &["input", "--jobs", "9223372036854775808"]),
        "expected Int",
    );
    for f in ["NaN", "inf", "1e999", "abc"] {
        usage_error(run(TOOL, &["convert", f]), "expected finite F64");
    }
}

#[test]
fn nested_subcommands_and_exit_status() {
    assert_eq!(
        success(run(TOOL, &["convert", "-j", "2", "1.25", "-0.5", "0.2"])),
        "[1250, -500, 200]\n"
    );
    assert_eq!(
        success(run(TOOL, &["convert", "--unit=V", "1.25"])),
        "[1.25]\n"
    );
    usage_error(run(TOOL, &["convert", "--jobs=0"]), "jobs must be");
    usage_error(run(TOOL, &[]), "convert");
    usage_error(run(TOOL, &["conver"]), "convert");
    let nested = NESTED;
    assert!(success(run(nested, &["manage", "create", "demo"])).contains("demo"));
    usage_error(run(nested, &["manage", "create"]), "NAME");
    assert!(success(run(nested, &["manage", "--help"])).contains("delete"));
    let exit = r#"
        import std.cli as cli
        async fn main() effects { Async, Console } {
          defer { println("closed") }
          await cli.exit(17)
          println("unreachable")
        }
    "#;
    let out = run(exit, &[]);
    assert_eq!(out.status.code(), Some(17), "{out:?}");
    assert_eq!(out.stdout, b"closed\n");
    assert!(out.stderr.is_empty());
    assert_eq!(run(&exit.replace("17", "256"), &[]).status.code(), Some(1));
}

#[test]
fn environment_fallback_requires_both_grants_and_never_echoes_secrets() {
    let source = FLAGS.replace("long = \"jobs\"", "long = \"jobs\", env = \"SHIKI_COUNT\"");
    let missing = run(&source, &["input"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("Environment"),
        "{missing:?}"
    );
    let source = source.replace("Async, Console", "Async, Console, Environment");
    usage_error(run(&source, &["input"]), "permission denied");
    assert!(success(run(&source, &["input", "--jobs=5"])).ends_with("5\n"));
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    fs::write(
        dir.path().join("policy.json"),
        r#"{"environment":["SHIKI_COUNT"]}"#,
    )
    .unwrap();
    let with_env = |value: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_COUNT", value)
            .args(["run", "main.shiki", "--policy", "policy.json", "--"])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(success(with_env("9", &["input"])).ends_with("9\n"));
    assert!(success(with_env("9", &["input", "--jobs=3"])).ends_with("3\n"));
    let invalid = with_env("secret", &["input"]);
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("secret"));
    usage_error(invalid, "expected Int");
    let help = success(with_env("secret", &["--help"]));
    assert!(help.contains("SHIKI_COUNT") && !help.contains("secret"));
}

#[test]
fn help_version_and_shell_completion_snapshots() {
    assert_eq!(success(run(FLAGS, &["--version"])), "measure 1.2.0\n");
    assert_eq!(
        success(run(TOOL, &["convert", "--help"])),
        r#"電圧を指定した単位に変換する

Usage: voltage convert [OPTIONS] [VALUES]...

Arguments:
  [VALUES]...  ボルト単位の測定値

Options:
  -u, --unit <UNIT>  出力の単位 [default: MilliV] [possible values: V, MilliV]
  -j, --jobs <JOBS>  同時に処理する件数 [default: 2]
  -h, --help         Print help
"#
    );
    assert_eq!(
        success(run(FLAGS, &["--help"])),
        concat!(
            "Measure a signal\n\n",
            "Usage: measure [OPTIONS] <INPUT>\n\n",
            "Arguments:\n",
            "  <INPUT>  Input file\n\n",
            "Options:\n",
            "  -o, --output <OUTPUT>      Output file\n",
            "      --unit <UNIT>          Scale [default: V] [possible values: V, MilliV]\n",
            "  -v...                      \n",
            "  -a, --auto                 \n",
            "      --tag <TAGS>           \n",
            "      --jobs <JOBS>          [default: 1]\n",
            "      --completions <SHELL>  Generate shell completions [possible values: bash, zsh, fish]\n",
            "  -h, --help                 Print help\n",
            "  -V, --version              Print version\n",
        )
    );
    for (shell, marker) in [
        ("bash", "_voltage()"),
        ("zsh", "#compdef voltage"),
        ("fish", "complete -c voltage"),
    ] {
        let script = success(run(TOOL, &["--completions", shell]));
        assert!(script.contains(marker) && script.contains("convert") && script.contains("MilliV"));
    }
    usage_error(run(TOOL, &["--completions", "unknown"]), "fish");
}

#[test]
fn input_stream_has_no_bulk_limit_and_pipes_are_plain() {
    let source = r#"import std.cli as cli
        async fn main() -> Result[Unit, String] effects { Async, Console } {
          while true {
            match (await cli.read_line())? {
              None => break,
              Some(line) => println(line.len()),
            }
          }
          println((await cli.is_terminal("stdout"))?)
          println((await cli.is_terminal("stderr"))?)
          println((await cli.color("ok", "green"))?)
          (await cli.progress(1, 2, "reading"))?
          Ok(())
        }"#;
    let dir = tempfile::tempdir().unwrap();
    let piped = |source: &str, input: &[u8], opts: &[&str]| {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .args(["run", "main.shiki"])
            .args(opts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        success(child.wait_with_output().unwrap())
    };
    let mut input = vec![b'a'; 4 * 1024 * 1024 + 1];
    input.extend_from_slice(b"\r\n\nx");
    assert_eq!(
        piped(source, &input, &[]),
        "4194305\n0\n1\nfalse\nfalse\nok\n"
    );
    assert_eq!(
        piped(source, b"abc\r\n\n", &["--stdin"]),
        "3\n0\nfalse\nfalse\nok\n"
    );
    assert_eq!(piped(TOOL, b"1.5\r\n2.5", &["--", "stats"]), "2\n");
}

#[test]
fn dynamic_workers_preserve_order_limits_and_cancellation() {
    let source = r#"
        async fn double(x: Int) -> Int effects { Async, Console } {
          println(x)
          x * 2
        }
        async fn main() effects { Async, Console } {
          let items = [1,2,3,4,5]
          println(await Task.all(items, 2, double))
          println(await Task.all([], 1, double))
        }"#;
    assert_eq!(
        success(run(source, &[])),
        "1\n2\n3\n4\n5\n[2, 4, 6, 8, 10]\n[]\n"
    );
    // More inputs than the fixed 32-task join limit, with the length
    // determined by CLI arguments at run time.
    let many = r#"
        async fn size(s: String) -> Int effects { Async } { s.len() }
        async fn main() -> Result[Unit, String] effects { Async, Console } {
          let items = (await Cli.args())?
          let sizes = await Task.all(items, 4, size)
          println(sizes.len())
          Ok(())
        }"#;
    assert_eq!(success(run(many, &["x"; 70])), "70\n");
    for limit in ["0", "33"] {
        let error = run(&source.replace("items, 2", &format!("items, {limit}")), &[]);
        assert_eq!(error.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&error.stderr).contains("SHK-R005"),
            "{error:?}"
        );
    }
    let timeout = r#"
        async fn slow(n: Int) -> Int effects { Async, Clock } {
          let delay = await Task.sleep(1000)
          n
        }
        async fn main() effects { Async, Console, Clock } {
          println(await Task.timeout(30, Task.all([1, 2, 3], 2, slow)))
        }"#;
    assert_eq!(success(run(timeout, &[])), "Err(\"timeout\")\n");
    let denied = run(
        &timeout.replace("Async, Console, Clock", "Async, Console"),
        &[],
    );
    assert_eq!(denied.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("SHK-E001"),
        "{denied:?}"
    );
}

fn invalid_schemas() -> [String; 6] {
    [
        FLAGS.replace("short = \"o\"", "short = \"v\""),
        FLAGS.replace("long = \"tag\"", "long = \"version\""),
        FLAGS.replace("default = \"V\"", "default = \"Unknown\""),
        FLAGS.replace("verbose: Int", "verbose: Bool"),
        FLAGS.replace("name = \"measure\"", "name = \"bad name\""),
        FLAGS.replace("tags: Array[String]", "tags: Array[Array[String]]"),
    ]
}
#[test]
fn invalid_schemas_are_rejected_before_parsing() {
    for bad in invalid_schemas() {
        let out = run(&bad, &["--help"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-T011"),
            "{out:?}"
        );
    }
}

#[test]
fn usage_status_is_preserved_with_structured_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), FLAGS).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args([
            "run",
            "main.shiki",
            "--format",
            "json",
            "--",
            "--outpt",
            "test",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let error: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(error["message"].as_str().unwrap().contains("--output"));
}

#[test]
fn value_enums_with_variants_shared_by_two_enums_use_their_written_names() {
    // `V` is scoped to `Scale` because `Probe` declares it too (#183); the
    // command line still reads and lists `V`.
    let source = SHARED;
    assert_eq!(success(run(source, &[])), "V\n");
    assert_eq!(success(run(source, &["--unit", "MilliV"])), "MilliV\n");
    usage_error(
        run(source, &["--unit", "A"]),
        "[possible values: V, MilliV]",
    );
}

const NESTED: &str = r#"
        import std.cli as cli
        struct Args { @arg(subcommand) command: Command }
        enum Command { Manage(ManageArgs), Stats }
        struct ManageArgs { @arg(subcommand) mode: Mode }
        enum Mode { Create(CreateArgs), Delete }
        struct CreateArgs { @arg(positional) name: String }
        async fn main() -> Result[Unit, String] effects { Async, Console } {
          let args: Args = (await cli.parse())?
          println(args.command)
          Ok(())
        }
    "#;

const SHARED: &str = r#"
import std.cli as cli

enum Scale { V, MilliV }
enum Probe { V, A }

@command(name = "measure")
struct Args {
  @arg(long = "unit", default = "V")
  unit: Scale,
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  println(args.unit)
  Ok(())
}
"#;

// ADR 0457. Keep the original clap snapshots above. Compile each fixture once
// and run the published bytes repeatedly, including both diagnostic modes.
mod static_schema {
    use super::*;
    use std::path::{Path, PathBuf};

    const VARIADIC: &str = r#"import std.cli as cli
enum Command { Convert }
struct Args {
  @arg(short = "a") auto: Bool,
  verbose: Bool,
  opt: Option[String],
  @arg(positional) rest: Array[String],
  @arg(subcommand) c: Option[Command],
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  println(args.c)
  println(args.rest)
  Ok(())
}
"#;
    const PENDING: &str = r#"
import std.cli as cli
enum Scale { V, MilliV }
enum Command { Convert(Child), Stats }
@command(version = "1.2.0")
struct Child { verbose: Bool }
@command(name = "measure")
struct Args {
  @arg(default = "V") unit: Scale,
  @arg(default = "1") jobs: Int,
  @arg(subcommand) command: Command,
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  println(args.command)
  Ok(())
}
"#;
    const EXIT: &str = r#"import std.cli as cli
struct Args { verbose: Bool }
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  await cli.exit(37)
  Ok(())
}
"#;
    const REPEATED: &str = r#"import std.cli as cli
enum Choice { A, B }
struct Args {
  @arg(short = "v", count) verbose: Int,
  maybe: Option[Bool],
  yes: Array[Bool],
  number: Array[Int],
  scale: Array[Choice],
  @arg(positional) take: Option[Bool],
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  defer { println("closed") }
  let before = (await Cli.args())?
  let args: Args = (await cli.parse())?
  let again: Args = (await cli.parse())?
  if args.verbose == 1 { await Cli.exit(37) }
  println(args)
  println(args == again && before == (await Cli.args())?)
  Ok(())
}
"#;
    // The parser keeps impl methods apart from functions, so the calls of this
    // file are not in its order. The text before them is not ASCII either.
    const METHOD: &str = r#"import std.cli as cli
struct Args {
  verbose: Bool,
  @arg(positional) name: String,
}
struct Other {
  @arg(positional) name: String,
  verbose: Bool,
}
trait Loader {
  async fn load(self: Self) -> Result[Args, String] effects { Async, Console }
}
struct App { tag: String }
impl Loader for App {
  async fn load(self: Self) -> Result[Args, String] effects { Async, Console } {
    println("雪 " + self.tag)
    let args: Args = (await cli.parse())?
    Ok(args)
  }
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let other: Other = (await cli.parse())?
  println(other)
  let loader: dyn Loader = App { tag: "é" }
  println((await loader.load())?)
  let last: Args = (await cli.parse())?
  println(last.name)
  Ok(())
}
"#;
    const PROXY: &str = r#"import std.http
import std.cli as cli
struct Args { verbose: Bool }
pub async fn handle(req: http.Request) -> http.Response effects { Async, Console } {
  let args: Result[Args, String] = await cli.parse()
  http.empty(204)
}"#;

    fn stage2() -> bool {
        cfg!(shiki_embedded_stage2) || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
    }

    fn driver(dir: &Path, action: &str, target: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir)
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT")
            .args([action, "main.shiki", "--target", target]);
        cmd
    }

    struct Artifact<'a> {
        target: &'a str,
        dir: tempfile::TempDir,
        path: PathBuf,
    }

    impl<'a> Artifact<'a> {
        fn build(target: &'a str, source: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(match target {
                "native" => "tool.exe",
                "js" => "tool.mjs",
                _ => "tool.wasm",
            });
            fs::write(dir.path().join("main.shiki"), source).unwrap();
            let mut build = driver(dir.path(), "build", target);
            if target == "native" {
                build.args(["--pipeline", "core"]);
            }
            let out = build.arg("-o").arg(&path).output().unwrap();
            assert!(out.status.success(), "{target}: {out:?}");
            if target == "wasip2" {
                let bytes = fs::read(&path).unwrap();
                let wit_component::DecodedWasm::Component(r, w) =
                    wit_component::decode(&bytes).unwrap()
                else {
                    panic!("expected component")
                };
                let exits = r.worlds[w]
                    .imports
                    .keys()
                    .map(|k| r.name_world_key(k))
                    .filter(|n| n.starts_with("wasi:cli/exit@"))
                    .collect::<Vec<_>>();
                assert_eq!(exits, ["wasi:cli/exit@0.2.12"]);
            }
            Self { target, dir, path }
        }

        fn command(&self, json: bool, grant: Option<&str>) -> Command {
            let mut c = match self.target {
                "native" => Command::new(&self.path),
                "js" => {
                    let mut c = Command::new("node");
                    c.arg(&self.path);
                    c
                }
                _ => {
                    let mut c = Command::new("wasmtime");
                    c.arg("run");
                    if json {
                        c.arg("--env=SHIKI_DIAGNOSTIC_FORMAT=json");
                    }
                    if let Some(v) = grant {
                        c.arg(format!("--env=SHIKI_VALUE_SHIKI_COUNT=1{v}"));
                    }
                    c.arg(&self.path);
                    return c;
                }
            };
            c.env_remove("SHIKI_DIAGNOSTIC_FORMAT");
            if json {
                c.env("SHIKI_DIAGNOSTIC_FORMAT", "json");
            }
            if let Some(v) = grant {
                let policy = self.dir.path().join("policy.json");
                fs::write(&policy, r#"{"environment":["SHIKI_COUNT"]}"#).unwrap();
                c.env("SHIKI_COUNT", v).arg("--policy").arg(policy);
            }
            c.arg("--");
            c
        }

        fn run(&self, args: &[&str]) -> Output {
            self.command(false, None).args(args).output().unwrap()
        }

        fn launch(&self) -> Command {
            driver(self.dir.path(), "run", self.target)
        }
    }

    /// ADR 0464 §4. Each generated schema replaces the call that asked for it.
    #[test]
    fn a_method_before_main_keeps_the_order_of_the_calls() {
        if !stage2() {
            return;
        }
        let mut targets = vec!["native", "js"];
        if Command::new("wasmtime").arg("--version").output().is_ok() {
            targets.extend(["wasm", "wasip2"]);
        } else {
            assert!(std::env::var_os("SHIKI_REQUIRE_WASI").is_none());
        }
        for target in targets {
            let tool = Artifact::build(target, METHOD);
            assert_eq!(
                success(tool.run(&["--verbose", "x"])),
                "Other { name: \"x\", verbose: true }\n雪 é\nArgs { name: \"x\", verbose: true }\nx\n",
                "{target}"
            );
        }
    }

    fn piped(cmd: &mut Command) -> String {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"1.5\r\n2.5")
            .unwrap();
        success(child.wait_with_output().unwrap())
    }

    fn pending(mut call: impl FnMut(&[&str]) -> Output) {
        for argv in [
            &["--unit", "bad", "convert", "--help"][..],
            &["--jobs", "1", "--jobs", "2", "convert", "--help"],
            &["--completions", "bad", "convert", "--help"],
        ] {
            assert!(success(call(argv)).contains("Usage: measure convert"));
        }
        for argv in [
            &["--unit=bad", "convert", "--help"][..],
            &["--unit", "bad", "--help"],
            &["--unit", "bad", "convert"],
        ] {
            usage_error(call(argv), "MilliV");
        }
        usage_error(
            call(&["--jobs=1", "--jobs=2", "convert", "--help"]),
            "--jobs",
        );
        assert_eq!(
            success(call(&["--unit", "bad", "convert", "--version"])),
            "measure-convert 1.2.0\n"
        );
    }

    #[test]
    fn interpreter_pending_values() {
        pending(|argv| run(PENDING, argv));
    }

    fn short_bundles(mut call: impl FnMut(&[&str]) -> Output) {
        for token in ["-a-", "-a-verbose", "-a-help", "-a5"] {
            usage_error(call(&[token]), "unexpected argument");
        }
        assert_eq!(success(call(&["-a", "-5"])), "None\n[-5]\n");
    }

    fn variadic_dispatch(mut call: impl FnMut(&[&str]) -> Output) {
        for args in [&["a", "-a", "convert"][..], &["a", "--opt", "x", "convert"]] {
            assert_eq!(success(call(args)), "Some(Convert)\n[\"a\"]\n");
        }
        for args in [&["a", "convert"][..], &["a", "--", "convert"]] {
            assert_eq!(success(call(args)), "None\n[\"a\", \"convert\"]\n");
        }
    }

    fn suggestions(mut call: impl FnMut(&[&str]) -> Output) {
        for typo in ["--outptu", "--out"] {
            usage_error(call(&[typo]), "a similar argument exists: '--output'");
        }
    }

    #[test]
    fn interpreter_scanner_boundaries() {
        let numeric = VARIADIC.replace("Array[String]", "Array[Int]");
        short_bundles(|args| run(&numeric, args));
        variadic_dispatch(|args| run(VARIADIC, args));
        suggestions(|args| run(FLAGS, args));
    }

    fn check_json(out: Output) {
        usage_error(out.clone(), "--output");
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R011");
        assert_eq!(d["schemaVersion"], 1);
        let start = FLAGS.find("cli.parse()").unwrap();
        assert_eq!(d["span"]["startByte"], start);
        assert_eq!(d["span"]["endByte"], start + "cli.parse()".len());
        assert!(d["message"].as_str().unwrap().contains("--output"));
    }

    fn matrix(target: &str) {
        if !stage2() {
            return;
        }
        let numeric = Artifact::build(target, &VARIADIC.replace("Array[String]", "Array[Int]"));
        short_bundles(|args| numeric.run(args));
        let variadic = Artifact::build(target, VARIADIC);
        variadic_dispatch(|args| variadic.run(args));
        let flags = Artifact::build(target, FLAGS);
        suggestions(|args| flags.run(args));
        assert_eq!(
            success(flags.run(&[
                "-avv",
                "--output=out",
                "--unit",
                "MilliV",
                "--tag=a",
                "--tag",
                "b",
                "--jobs",
                "-3",
                "--",
                "-raw"
            ])),
            "-raw\nSome(\"out\")\nMilliV\n2\ntrue\n[\"a\", \"b\"]\n-3\n"
        );
        assert_eq!(
            success(flags.run(&["input"])),
            "input\nNone\nV\n0\nfalse\n[]\n1\n"
        );
        assert_eq!(success(flags.run(&["--version"])), "measure 1.2.0\n");
        let help = success(flags.run(&["--help"]));
        for part in [
            "Measure a signal",
            "Usage: measure [OPTIONS] <INPUT>",
            "Input file",
            "Output file",
            "[possible values: V, MilliV]",
            "-v...",
        ] {
            assert!(help.contains(part), "{help}");
        }
        for argv in [
            &[][..],
            &["--outpt", "a", "file"],
            &["file", "--jobs", "3.5"],
        ] {
            let out = flags.run(argv);
            assert_eq!(out.stderr, run(FLAGS, argv).stderr);
            usage_error(out, "Usage: measure");
        }
        for argv in [
            &["input", "--jobs", "9223372036854775808"][..],
            &["file", "-aa"],
            &["file", "--jobs"],
            &["file", "--unit=U"],
        ] {
            usage_error(flags.run(argv), "error:");
        }
        let bad = ["--outpt", "test"];
        check_json(flags.command(true, None).args(bad).output().unwrap());
        usage_error(flags.run(&bad), "error: unexpected argument");
        if target == "native" {
            fs::write(flags.dir.path().join("policy.json"), "{}").unwrap();
            check_json(
                Command::new(&flags.path)
                    .current_dir(flags.dir.path())
                    .args(["--format=json", "--policy", "policy.json", "--"])
                    .args(bad)
                    .output()
                    .unwrap(),
            );
            check_json(
                Command::new(&flags.path)
                    .args(["--format=json", "--"])
                    .args(bad)
                    .output()
                    .unwrap(),
            );
            assert!(success(flags.run(&["--", "--format=json"])).starts_with("--format=json\n"));
        }
        for _ in 0..2 {
            check_json(
                flags
                    .launch()
                    .args(["--format", "json", "--"])
                    .args(bad)
                    .output()
                    .unwrap(),
            );
        }
        if target == "js" {
            let out = Command::new("node").current_dir(flags.dir.path()).args(["--input-type=module","-e",
                "import {main} from './tool.mjs'; try {await main()} catch (e) {console.log(e.code)}"]).output().unwrap();
            assert_eq!(success(out), "SHK-B001\n");
        }
        let tool = Artifact::build(target, TOOL);
        assert_eq!(
            success(tool.run(&["convert", "--unit", "MilliV", "1.5", "2.5"])),
            "[1500, 2500]\n"
        );
        assert_eq!(
            success(tool.run(&["convert", "-j", "2", "1.25", "-0.5", "0.2"])),
            "[1250, -500, 200]\n"
        );
        assert_eq!(
            success(tool.run(&["convert", "--unit=V", "1.25"])),
            "[1.25]\n"
        );
        let verbose = tool.run(&["-v", "convert", "--unit", "V", "1.25"]);
        assert!(verbose.status.success(), "{verbose:?}");
        assert_eq!(verbose.stdout, b"[1.25]\n");
        assert_eq!(verbose.stderr, b"1 samples\n");
        for bad in ["NaN", "inf", "1e999", "abc"] {
            usage_error(tool.run(&["convert", bad]), "expected finite F64");
        }
        for argv in [&[][..], &["conver"]] {
            usage_error(tool.run(argv), "convert");
        }
        let help = success(tool.run(&["convert", "--help"]));
        assert!(help.contains("電圧を指定した単位に変換する") && help.contains("[VALUES]..."));
        for (shell, marker) in [
            ("bash", "_voltage()"),
            ("zsh", "#compdef voltage"),
            ("fish", "complete -c voltage"),
        ] {
            let script = success(tool.run(&["--completions", shell]));
            for word in [marker, "convert", "--unit", "MilliV"] {
                assert!(script.contains(word), "{script}");
            }
        }
        usage_error(tool.run(&["--completions", "unknown"]), "fish");
        usage_error(tool.run(&["-v", "--completions", "bash"]), "--completions");
        assert_eq!(piped(tool.command(false, None).arg("stats")), "2\n");
        assert_eq!(piped(tool.launch().args(["--", "stats"])), "2\n");
        for out in [
            tool.command(true, None)
                .args(["convert", "--jobs=0"])
                .output()
                .unwrap(),
            tool.launch()
                .args(["--", "convert", "--jobs=0"])
                .output()
                .unwrap(),
        ] {
            assert_eq!(out.stderr, b"jobs must be 1..32\n");
            usage_error(out, "jobs must be");
        }
        let exit = Artifact::build(target, EXIT);
        for out in [exit.run(&[]), exit.launch().output().unwrap()] {
            assert_eq!(out.status.code(), Some(37), "{out:?}");
            assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        }
        let child = Artifact::build(target, PENDING);
        pending(|args| child.run(args));
        assert_eq!(
            success(child.run(&["--completions", "bash", "stats"])),
            "Stats\n"
        );
        let repeated = Artifact::build(target, REPEATED);
        for args in [
            &[][..],
            &[
                "--yes", "--yes", "--number", "-5", "--scale", "A", "--maybe", "true",
            ],
        ] {
            assert_eq!(success(repeated.run(args)), success(run(REPEATED, args)));
        }
        for count in [255, 256] {
            let flag = format!("-{}", "v".repeat(count));
            assert!(success(repeated.run(&[&flag])).contains("verbose: 255"));
        }
        assert!(success(repeated.run(&["--help"])).ends_with("\nclosed\n"));
        for (arg, code) in [("bad", 2), ("-v", 37)] {
            let out = repeated.run(&[arg]);
            assert_eq!(out.status.code(), Some(code), "{out:?}");
            assert_eq!(out.stdout, b"closed\n");
            assert_eq!(out.stderr.is_empty(), code == 37);
        }
        let nested = Artifact::build(target, NESTED);
        assert!(success(nested.run(&["manage", "create", "demo"])).contains("demo"));
        usage_error(nested.run(&["manage", "create"]), "NAME");
        assert!(success(nested.run(&["manage", "--help"])).contains("delete"));
        let shared = Artifact::build(target, SHARED);
        assert_eq!(success(shared.run(&[])), "V\n");
        assert_eq!(success(shared.run(&["--unit", "MilliV"])), "MilliV\n");
        usage_error(shared.run(&["--unit", "A"]), "[possible values: V, MilliV]");
        let source = FLAGS.replace("long = \"jobs\"", "long = \"jobs\", env = \"SHIKI_COUNT\"");
        reject(target, &source, "SHK-E001");
        let env = Artifact::build(
            target,
            &source.replace("Async, Console", "Async, Console, Environment"),
        );
        usage_error(env.run(&["input"]), "permission denied");
        assert!(success(env.run(&["input", "--jobs=5"])).ends_with("5\n"));
        let granted =
            |v: &str, argv: &[&str]| env.command(false, Some(v)).args(argv).output().unwrap();
        assert!(success(granted("9", &["input"])).ends_with("9\n"));
        assert!(success(granted("9", &["input", "--jobs=3"])).ends_with("3\n"));
        let policy = env.dir.path().join("policy.json");
        fs::write(&policy, r#"{"environment":["SHIKI_COUNT"]}"#).unwrap();
        let unset = env
            .launch()
            .env_remove("SHIKI_COUNT")
            .arg("--policy")
            .arg(policy)
            .args(["--", "input"])
            .output()
            .unwrap();
        assert!(success(unset).ends_with("1\n"));
        let secret = "private-invalid-int";
        let invalid = granted(secret, &["input"]);
        assert!(!String::from_utf8_lossy(&invalid.stderr).contains(secret));
        usage_error(invalid, "expected Int");
        let help = success(granted(secret, &["--help"]));
        assert!(help.contains("SHIKI_COUNT") && !help.contains(secret));
    }

    fn reject(target: &str, source: &str, code: &str) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let out = driver(dir.path(), "build", target)
            .args([
                "--format=json",
                "-o",
                match target {
                    "native" => "tool.exe",
                    "js" => "tool.mjs",
                    _ => "tool.wasm",
                },
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{target} {out:?}");
        let d: serde_json::Value =
            serde_json::from_slice(&out.stderr).unwrap_or_else(|_| panic!("{out:?}"));
        assert_eq!(d["code"], code, "{target} {d}");
        if code == "SHK-B001" {
            assert_eq!(
                d["span"]["startByte"],
                source.find("cli.parse()").unwrap(),
                "{d}"
            );
        }
        assert!(!dir.path().join("tool.wasm").exists());
    }

    #[test]
    fn frontend_schema_boundaries() {
        if !stage2() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let check = |source: &str, expected: Option<&str>| {
            fs::write(dir.path().join("main.shiki"), source).unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .args(["check", "main.shiki", "--format=json"])
                .output()
                .unwrap();
            if let Some(code) = expected {
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
                assert_eq!(d["code"], code, "{d}");
            } else {
                assert!(out.status.success(), "{out:?}");
            }
        };
        check(&FLAGS.replace("cli.parse()", "Cli.parse()"), None);
        check(
            &FLAGS
                .replace("as cli", "as opts")
                .replace("cli.parse()", "opts.parse[Args]()"),
            None,
        );
        let selected = FLAGS
            .replace("std.cli as cli", "std.cli.{parse}")
            .replace("cli.parse()", "parse()");
        check(&selected, Some("SHK-N001"));
        let out = run(&selected, &[]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-N001"),
            "{out:?}"
        );
        for target in ["native", "wasm", "wasip2", "js"] {
            reject(target, &selected, "SHK-N001");
        }
        for target in ["interpreter", "native", "wasm", "wasip2", "js"] {
            let out = driver(dir.path(), "run", target)
                .arg("--format=json")
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{target} {out:?}");
            let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-N001", "{target} {d}");
        }
        for bad in [
            FLAGS.replace("short =", "unknown ="),
            FLAGS.replace("\"o\", long", "\"o\" long"),
            FLAGS.replace("short = \"o\"", "short = \"o\", short = \"z\""),
        ] {
            check(&bad, Some("SHK-P001"));
        }
        let schema = |decl: &str| EXIT.replace("struct Args { verbose: Bool }", decl);
        check(
            &schema("struct Args { @arg(subcommand) mode: Cmd }\nenum Cmd { Loop(Args) }"),
            Some("SHK-T011"),
        );
        for depth in [16, 17] {
            let mut records = String::new();
            let mut record = "Args".to_owned();
            for i in 0..depth {
                records += &format!(
                    "struct {record} {{ @arg(subcommand) cmd: Cmd{i} }}\nenum Cmd{i} {{ Next{i}(Child{i}) }}\n"
                );
                record = format!("Child{i}");
            }
            records += &format!("struct {record} {{ verbose: Bool }}");
            check(&schema(&records), (depth > 16).then_some("SHK-T011"));
        }
        for size in [1024, 1025] {
            let fields = (0..size)
                .map(|i| format!("f{i}: Bool"))
                .collect::<Vec<_>>()
                .join(",");
            check(
                &schema(&format!("struct Args {{ {fields} }}")),
                (size > 1024).then_some("SHK-T011"),
            );
        }
    }

    #[test]
    fn unrelated_parse_keeps_normal_handoff() {
        if !stage2() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.shiki");
        let check = || {
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .args(["check", "main.shiki"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        for imports in [
            "import std.nanoid as m",
            "import std.hdf5 as m",
            "import std.pde as m",
            // Even a real std.cli import only makes this a candidate.
            "import std.nanoid as m\nimport std.cli",
        ] {
            let source = format!(
                "{imports}\nfn parse() -> Int {{ 1 }}\nfn main() effects {{ Console }} {{ println(parse()) }}"
            );
            fs::write(&main, source).unwrap();
            check();
        }
        fs::write(&main, include_str!("../../../examples/hdf5.shiki")).unwrap();
        check();
        fs::write(
            &main,
            include_str!("../../../tests/conformance/standard-traits.shiki"),
        )
        .unwrap();
        check();
        let build = driver(dir.path(), "build", "js")
            .args(["-o", "traits.mjs"])
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        assert!(dir.path().join("traits.mjs").is_file());
        success(driver(dir.path(), "run", "js").output().unwrap());
    }

    #[test]
    fn proof_and_benchmark_use_authored_functions() {
        if !stage2() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.shiki");
        fs::write(&path, EXIT).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["prove", "main.shiki", "--format=json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let report: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
        let rows = report["functions"].as_array().unwrap();
        assert!(
            rows.iter()
                .any(|r| r["function"] == "@::main" && r["status"] == "typed"),
            "{report}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r["function"].as_str().unwrap().contains("shikiCli"))
        );
        fs::write(
            path,
            format!("{EXIT}\n@bench fn add() {{ assert 1 + 1 == 2 }}\n"),
        )
        .unwrap();
        let out = driver(dir.path(), "bench", "wasm-gc")
            .args(["--iterations", "1", "--warmup", "0", "--format=json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["benchmarks"][0]["name"], "add");
    }

    #[test]
    fn js_core_refusal_points_to_the_call() {
        if !stage2() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), EXIT).unwrap();
        for format in ["text", "json"] {
            let out = driver(dir.path(), "build", "js")
                .args(["--pipeline", "core", "--format", format, "-o", "tool.mjs"])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(!dir.path().join("tool.mjs").exists());
            let err = String::from_utf8(out.stderr).unwrap();
            assert!(
                err.contains("SHK-B001") && err.contains("--pipeline auto"),
                "{err}"
            );
            if format == "json" {
                let d: serde_json::Value = serde_json::from_str(&err).unwrap();
                let start = EXIT.find("cli.parse()").unwrap();
                assert_eq!(d["span"]["startByte"], start, "{d}");
                assert_eq!(d["span"]["endByte"], start + "cli.parse()".len(), "{d}");
            } else {
                assert!(err.contains("main.shiki:4:"), "{err}");
            }
        }
    }

    #[test]
    fn js_preserves_a_literal_replacement_character_in_env() {
        if !stage2() {
            return;
        }
        let source = EXIT
            .replace("verbose: Bool", r#"@arg(env = "SHIKI_COUNT") text: String"#)
            .replace("Async, Console", "Async, Console, Environment")
            .replace("await cli.exit(37)", "println(args.text)");
        let artifact = Artifact::build("js", &source);
        let out = artifact.command(false, Some("\u{fffd}")).output().unwrap();
        assert_eq!(success(out), "\u{fffd}\n");
    }

    #[test]
    fn js_only_command_exports_require_a_host() {
        if !stage2() {
            return;
        }
        let source = EXIT.replace("fn main()", "fn parse_args()")
            + r#"
async fn main() -> Result[Unit, String] effects { Async, Console } { await parse_args() }
pub async fn command() -> Result[Unit, String] effects { Async, Console } {
  println("must not run without a host")
  await parse_args()
}
pub async fn greet() effects { Async, Console } { println("hello") }
"#;
        let artifact = Artifact::build("js", &source);
        let out = Command::new("node")
            .current_dir(artifact.dir.path())
            .args([
                "--input-type=module",
                "-e",
                r#"
import {main, command, greet} from './tool.mjs';
await greet();
for (const entry of [main, command]) {
  try { await entry() } catch (e) { console.log(e.code) }
}
"#,
            ])
            .output()
            .unwrap();
        assert_eq!(success(out), "hello\nSHK-B001\nSHK-B001\n");
    }

    #[test]
    fn frontend_rejections() {
        if !stage2() {
            return;
        }
        reject("wasip2", PROXY, "SHK-B001");
        reject("browser", FLAGS, "SHK-B001");
        for source in [FLAGS, TOOL, PENDING, EXIT, NESTED, SHARED] {
            reject("wasm-gc", source, "SHK-B001");
        }
        for source in invalid_schemas() {
            for target in ["native", "wasm", "wasip2", "js", "wasm-gc"] {
                reject(target, &source, "SHK-T011");
            }
        }
    }
    #[test]
    fn native() {
        matrix("native")
    }
    #[test]
    fn preview1() {
        matrix("wasm")
    }
    #[test]
    fn preview2() {
        matrix("wasip2")
    }
    #[test]
    fn node() {
        matrix("js")
    }
}
