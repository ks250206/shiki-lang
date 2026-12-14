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
    let nested = r#"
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

#[test]
fn invalid_schemas_are_rejected_before_parsing() {
    for bad in [
        FLAGS.replace("short = \"o\"", "short = \"v\""),
        FLAGS.replace("long = \"tag\"", "long = \"version\""),
        FLAGS.replace("default = \"V\"", "default = \"Unknown\""),
        FLAGS.replace("verbose: Int", "verbose: Bool"),
        FLAGS.replace("name = \"measure\"", "name = \"bad name\""),
        FLAGS.replace("tags: Array[String]", "tags: Array[Array[String]]"),
    ] {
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
    let source = r#"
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
    assert_eq!(success(run(source, &[])), "V\n");
    assert_eq!(success(run(source, &["--unit", "MilliV"])), "MilliV\n");
    usage_error(
        run(source, &["--unit", "A"]),
        "[possible values: V, MilliV]",
    );
}
