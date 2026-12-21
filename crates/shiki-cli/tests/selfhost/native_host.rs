// Exercise the standalone binary, including policy validation without a CLI.
use super::{Command, Path, RUST, Value, fs, success};

fn user_records(dir: &Path, src: &Path, exe: &Path, build: &impl Fn()) {
    // A user record and the inferred handle from Fs.open_reader coexist.
    // The closure captures the recursive parameter before its COW update.
    let source = r#"struct FileReader { path: String, n: Int }
struct CsvRecords { reader: FileReader }

fn update(mut values: Array[Int], i: Int) -> Array[Int] {
  if i == values.len() { return values }
  let snapshot = fn() -> Int { values[i] }
  values[i] += 10
  assert snapshot() + 10 == values[i]
  update(values, i + 1)
}

async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  let r = CsvRecords { reader: FileReader { path: "sample", n: 2 } }
  println(r.reader.path)
  let values = [r.reader.n, 3, 4]
  let updated = update(values, 0)
  println(values)
  println(updated)
  let reader = await Fs.open_reader(r.reader.path)?
  println(await Io.read(reader, r.reader.n)?)
  await Io.close(reader)?
  Ok(())
}"#;
    fs::write(src, source).unwrap();
    fs::write(dir.join("sample"), "abc").unwrap();
    fs::write(dir.join("reader.json"), r#"{"read_root":"."}"#).unwrap();
    let run = |mut cmd: Command| {
        success(
            cmd.current_dir(dir)
                .env_remove("SHIKI_NATIVE_COUNTS")
                .args(["--policy", "reader.json"])
                .output()
                .unwrap(),
        )
    };
    let mut interpreter = Command::new(RUST);
    interpreter
        .arg("run")
        .arg(src)
        .args(["--frontend", "stage0", "--target", "interpreter"]);
    let expected = run(interpreter);
    assert_eq!(
        expected.stdout,
        b"sample\n[2, 3, 4]\n[12, 13, 14]\nSome([97, 98])\n"
    );
    build();
    let actual = run(Command::new(exe));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
}

pub fn check(dir: &Path, src: &Path, exe: &Path, build: impl Fn()) {
    user_records(dir, src, exe, &build);
    state_and_workers(dir, src, exe, &build);
    let program = r#"async fn bench_ms(work: fn() -> Unit) -> Result[Unit, String] effects { Async, Clock } {
  let start = await Clock.monotonic_nanos()?
  work()
  assert await Clock.monotonic_nanos()? >= start
  Ok(())
}
async fn count_bytes(reader: FileReader, mut bytes: Int) -> Result[Int, String] effects { Async, FileSystem } {
  while true {
    match await Io.read(reader, 1048576)? {
      None => break,
      Some(chunk) => { bytes += chunk.len() },
    }
  }
  Ok(bytes)
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, FileSystem } {
  let args = await Cli.args()?
  await bench_ms(fn() { assert 6 * 7 == 42 })?
  assert await Clock.now_millis()? > 0
  if args.is_empty() { return Ok(()) }
  let path = args[0]
  if args.len() > 1 && args[1] == "exists" {
    println(await Fs.exists(path)?)
    return Ok(())
  }
  let reader = await Fs.open_reader(path)?
  if args.len() == 1 { return Err("early") }
  if args[1] == "stream" {
    println(await count_bytes(reader, 0)?)
    await Io.close(reader)?
    return Ok(())
  }
  if args[1] == "exit" {
    defer { println("deferred") }
    await Cli.exit(7)
  }
  if args[1] == "trap" { assert false }
  assert await Fs.exists(path)?
  assert !await Fs.exists("missing")?
  println(await Fs.read_text(path)?)
  println(await Fs.read_bytes(path)?)
  println(await Io.read(reader, 0))
  let alias = reader
  println(await Io.read(reader, 2)?)
  println(await Io.read(alias, 1048576)?)
  println(await Io.read(reader, 2)?)
  println(await Io.read(alias, 2)?)
  await Io.close(reader)?
  await Io.close(alias)?
  println(await Io.read(reader, 1))
  await Cli.stderr(args[1])?
  Ok(())
}"#;
    fs::write(src, program).unwrap();
    build();
    let run = |args: &[&str]| {
        Command::new(exe)
            .current_dir(dir)
            .args(args)
            .env_remove("SHIKI_NATIVE_COUNTS")
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT")
            .env("SHIKI_BACKTRACE", "never")
            .output()
            .unwrap()
    };
    let data = dir.join("policies/data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("test"), "abc").unwrap();
    fs::write(data.join("bad"), [0xff]).unwrap();
    fs::write(data.join("large"), vec![0xff; 65537]).unwrap();
    fs::write(
        dir.join("policies/yes"),
        r#"{"files":{"root":"d\u0061ta","allow":["read"]},"file_limit":3}"#,
    )
    .unwrap();
    fs::write(
        dir.join("policies/no"),
        r#"{"files":{"root":"data","allow":["create"]}}"#,
    )
    .unwrap();
    fs::write(dir.join("policies/clock"), r#"{"clock":false}"#).unwrap();
    fs::write(dir.join("policies/stream"), r#"{"read_root":"data"}"#).unwrap();
    fs::write(
        dir.join("policies/small"),
        r#"{"read_root":"data","file_limit":2,"clock":true}"#,
    )
    .unwrap();
    success(run(&[]));
    for (policy, file, expected) in [
        ("policies/small", "test", "3\n"),
        ("policies/stream", "large", "65537\n"),
    ] {
        let out = success(run(&["--policy", policy, "--", file, "stream"]));
        assert_eq!(out.stdout, expected.as_bytes());
    }
    let out = success(run(&["--policy", "policies/yes", "--", "test", "--policy"]));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "abc\n[97, 98, 99]\nErr(\"expected a positive read size\")\nSome([97, 98])\nSome([99])\nNone\nNone\nErr(\"stream closed\")\n"
    );
    assert_eq!(out.stderr, b"--policy\n");
    for (policy, path, msg) in [
        ("", "test", "permission denied: Fs.open_reader"),
        ("no", "test", "permission denied: Fs.open_reader"),
        ("clock", "test", "permission denied: Clock.monotonic_nanos"),
        ("yes", "../yes", "relative path"),
        ("yes", "/etc/passwd", "relative path"),
        ("yes", "missing", "file"),
        ("yes", "bad", "UTF-8"),
        ("small", "test", "exceeds"),
    ] {
        let file = format!("policies/{policy}");
        let mut args = vec!["--format=json"];
        if !policy.is_empty() {
            args.extend(["--policy", &file]);
        }
        args.extend(["--", path, "arg"]);
        let out = run(&args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R011", "{d}");
        assert!(d["message"].as_str().unwrap().contains(msg), "{d}");
        assert_eq!(
            d["span"]["startByte"],
            program.find("main()").unwrap(),
            "{d}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let out = success(
            Command::new(exe)
                .current_dir(dir)
                .args(["--policy", "policies/yes", "--", "test"])
                .arg(std::ffi::OsStr::from_bytes(b"\xf0\x9f!"))
                .env_remove("SHIKI_NATIVE_COUNTS")
                .output()
                .unwrap(),
        );
        assert_eq!(out.stderr, "�!\n".as_bytes());
        // Existence of the link itself is visible. Reads and intermediate
        // components never follow links, even when the target is in the root.
        std::os::unix::fs::symlink("test", data.join("link")).unwrap();
        std::os::unix::fs::symlink(".", data.join("inside")).unwrap();
        std::os::unix::fs::symlink("..", data.join("outside")).unwrap();
        let probe = |path, action| run(&["--policy", "policies/yes", "--", path, action]);
        assert_eq!(success(probe("link", "exists")).stdout, b"true\n");
        for path in ["link", "inside/test", "outside/yes"] {
            let out = probe(path, "stream");
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty(), "{out:?}");
        }
        for path in ["inside/test", "outside/yes", "outside/"] {
            let out = probe(path, "exists");
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty(), "{out:?}");
        }
    }
    for invalid in [
        r#"{"clock":false,"clock":true}"#,
        r#"{"files":{"root":"data","allow":["reader"]}}"#,
        r#"{"file_limit":67108865}"#,
        r#"{"read_root":"data","unknown":true}"#,
        r#"{"clock":true}[]"#,
    ] {
        fs::write(dir.join("policies/invalid"), invalid).unwrap();
        assert_eq!(
            run(&["--policy", "policies/invalid"]).status.code(),
            Some(2)
        );
    }
    for (arg, code) in [("", 1), ("trap", 1), ("exit", 7)] {
        let mut cmd = Command::new(exe);
        cmd.current_dir(dir).env("SHIKI_NATIVE_COUNTS", "1").args([
            "--policy",
            "policies/yes",
            "--",
            "test",
        ]);
        if !arg.is_empty() {
            cmd.arg(arg);
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        if arg == "exit" {
            assert_eq!(out.stdout, b"deferred\n");
        }
        let stderr = String::from_utf8(out.stderr).unwrap();
        let count = |prefix| {
            stderr
                .split_whitespace()
                .find_map(|s| s.strip_prefix(prefix))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        assert!(
            count("alloc_count=") != 0 && count("alloc_count=") == count("free_count="),
            "{stderr}"
        );
    }
}

fn state_and_workers(dir: &Path, src: &Path, exe: &Path, build: &impl Fn()) {
    let program = r#"import std.csv as csvlib
import std.serde as dom
struct Entry { name: String, count: Option[Int] }
enum Chain { End, Link(Chain) }
enum HandleChain { Leaf(Cell[Int]), Link(HandleChain) }
fn deep_handle() effects { State, Console } {
  let mut chain = HandleChain.Leaf(Cell.new(0))
  for i in 0..<99998 { chain = HandleChain.Link(chain) }
  println("at limit")
  chain = HandleChain.Link(chain)
  println("past limit")
}
fn deep() effects { State } {
  let c = Cell.new(Chain.End)
  for i in 0..<100001 { c.set(Chain.Link(c.get())) }
}
trait Worker {
  async fn run(self: Self, n: Int) -> Int effects { Async }
}
struct Offset { delta: Int }
impl Worker for Offset {
  async fn run(self: Self, n: Int) -> Int effects { Async } { self.delta + n }
}
async fn apply[T: Worker](w: T, n: Int) -> Int effects { Async } { await w.run(n) }
async fn divide(x: Int, n: Int) -> Int effects { Async } { x / n }
async fn checked(x: Int) -> Result[Int, String] effects { Async } {
  if x == 0 { Err("zero") } else { Ok(6 / x) }
}
async fn main() -> Result[Unit, String] effects { Async, Console, State } {
  let c = Cell.new(["a"])
  let alias = c
  let saved = alias.get()
  c.set(["b"])
  alias.update(fn(xs: Array[String]) { xs.push("c") })
  println(c.replace(["d"]))
  println(alias.get())
  println(saved)
  println(c)
  let input = await Cli.args()?
  if !input.is_empty() {
    if input[0] == "deep" { deep() }
    if input[0] == "handle" { deep_handle(); return Ok(()) }
    if input[0] == "update" { c.update(fn(xs: Array[String]) { assert false; xs }) }
    let n = input[0].to_int().unwrap()
    defer { println("clean") }
    println(await Task.all([3, 0, 1], n, fn(x: Int) { divide(6, x) }))
    return Ok(())
  }
  let k = await apply(Offset { delta: 3 }, 9)
  println(await Task.all([2, 3, 4], 2, fn(x: Int) { divide(k, x) }))
  println(await Task.all([3, 0, 2], 2, fn(x: Int) { checked(x) }))
  let data: Array[Entry] = Json.decode_lenient("[{\"name\":\"a\",\"extra\":1},{\"name\":\"b\",\"count\":2}]")?
  println(Json.encode_declared(data)?)
  println(Json.encode(data)?)
  let strict: Result[Entry, String] = Json.decode("{\"name\":\"x\",\"extra\":true}")
  println(strict.is_err())
  let controls = "a" + Char.from_int(8).unwrap().to_string() + "b" + Char.from_int(12).unwrap().to_string()
  println(Json.encode(controls)?)
  println(Json.encode([0.00001, 0.0001, 1.0e16, -0.0, 0.0, 1.0, 3.5, -1.25e-7, 1.234e20, 1.0e15])?)
  println(dom.stringify_json(dom.Value.Float(0.00001)))
  let left = "[".repeat(64)
  let right = "]".repeat(64)
  for inner in ["[]", "{}", "[1]", "[[]]"] {
    println(dom.parse_json(left + inner + right).is_ok())
  }
  println(Csv.records("\"a,b\",,\"\"\r\n\"c\"\"d\",e,f", csvlib.options())?)
  Ok(())
}"#;
    fs::write(src, program).unwrap();
    let mut interpreter = Command::new(RUST);
    interpreter.current_dir(dir).arg("run").arg(src).args([
        "--frontend",
        "stage0",
        "--target",
        "interpreter",
    ]);
    let expected = success(interpreter.output().unwrap());
    build();
    let out = success(Command::new(exe).output().unwrap());
    assert_eq!(out.stdout, expected.stdout);
    for (limit, code) in [
        ("deep", "SHK-R005"),
        ("handle", "SHK-R005"),
        ("update", "SHK-R003"),
        ("0", "SHK-R005"),
        ("33", "SHK-R005"),
        ("2", "SHK-R002"),
    ] {
        let trap = Command::new(exe)
            .args(["--", limit])
            .env("SHIKI_NATIVE_COUNTS", "1")
            .output()
            .unwrap();
        assert!(!trap.status.success());
        let stderr = String::from_utf8(trap.stderr).unwrap();
        assert!(stderr.contains(code), "{stderr}");
        if limit == "handle" {
            let reference = interpreter.args(["--", limit]).output().unwrap();
            assert!(!reference.status.success());
            assert!(
                String::from_utf8_lossy(&reference.stderr).contains(code),
                "{reference:?}"
            );
            assert_eq!(reference.stdout, trap.stdout);
            assert!(trap.stdout.ends_with(b"at limit\n"));
        }
        if limit == "2" {
            // The worker trap aborts the batch and unwinds the caller once.
            assert_eq!(
                trap.stdout,
                b"[\"b\", \"c\"]\n[\"d\"]\n[\"a\"]\n<Cell>\nclean\n"
            );
        }
        let count = |prefix| {
            stderr
                .split_whitespace()
                .find_map(|x| x.strip_prefix(prefix))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        assert!(
            count("alloc_count=") > 0 && count("alloc_count=") == count("free_count="),
            "{stderr}"
        );
    }
}
