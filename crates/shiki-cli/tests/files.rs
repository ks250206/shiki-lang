#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const COPY: &str = include_str!("../../../examples/files.shiki");
const MEAN: &str = include_str!("../../../examples/stdin.shiki");

fn run(base: &Path, source: &str, args: &[&str], input: &[u8]) -> Output {
    fs::write(base.join("main.shiki"), source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(base)
        .args(["run", "main.shiki"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn fails(output: Output, reason: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
}

#[test]
fn roots_are_separate_relative_to_policy_and_create_only() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let policy = base.join("policy");
    fs::create_dir_all(policy.join("in")).unwrap();
    fs::create_dir(policy.join("out")).unwrap();
    fs::write(policy.join("in/-a"), "式\r\nb\n").unwrap();
    fs::write(
        policy.join("access.json"),
        r#"{"read_root":"in","create_root":"out"}"#,
    )
    .unwrap();
    let copy = |src, dst| {
        run(
            base,
            COPY,
            &["--policy", "policy/access.json", "--", src, dst],
            b"",
        )
    };
    fails(
        run(base, COPY, &["--", "-a", "b"], b""),
        "permission denied",
    );
    let result = copy("-a", "b");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"2 lines\n");
    fs::write(policy.join("in/-a"), "changed").unwrap();
    fails(copy("-a", "b"), "SHK-R011");
    assert_eq!(fs::read_to_string(policy.join("out/b")).unwrap(), "式\nb");
    fails(copy("b", "c"), "SHK-R011");
    for path in ["../out/b", "/tmp/out", r"C:\folder", "sub/../../secret", ""] {
        fails(copy(path, "c"), "relative path");
        fails(copy("-a", path), "relative path");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("../out", policy.join("in/link")).unwrap();
        symlink("../in", policy.join("out/link")).unwrap();
        fails(copy("link/b", "c"), "SHK-R011");
        fails(copy("-a", "link/c"), "SHK-R011");
        assert!(!policy.join("in/c").exists());
    }
    assert!(!policy.join("out/c").exists());
    fs::write(policy.join("in/-a"), [0xff]).unwrap();
    fails(copy("-a", "c"), "SHK-R011");
    fs::write(policy.join("in/-a"), vec![b'a'; 4 * 1024 * 1024 + 1]).unwrap();
    fails(copy("-a", "c"), "4 MiB");
    fs::write(policy.join("access.json"), r#"{"read_root":"in"}"#).unwrap();
    fs::write(policy.join("in/-a"), "changed").unwrap();
    fails(copy("-a", "c"), "permission denied: Fs.write_text");
}

#[test]
fn directories_and_console_streams() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("data")).unwrap();
    fs::write(
        base.join("policy.json"),
        r#"{"read_root":"data","create_root":"data"}"#,
    )
    .unwrap();
    let source = r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
      (await Fs.create_dir("z"))?
      (await Fs.write_text("a", "text"))?
      println((await Fs.list("."))?)
      (await Cli.stderr("created"))?
      Ok(())
    }"#;
    let out = run(base, source, &["--policy", "policy.json"], b"");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"[\"a\", \"z\"]\n");
    assert_eq!(out.stderr, b"created\n");
    let error = r#"async fn main() -> Result[Unit, String] effects { Async, Console } { await Cli.stderr("error") }"#;
    let output = run(base, error, &["--format=json"], b"");
    assert!(!output.status.success());
    let diagnostic = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    serde_json::from_slice::<serde_json::Value>(&diagnostic).unwrap();
    fails(run(base, MEAN, &[], b""), "permission denied");
    fails(run(base, MEAN, &["--stdin"], b"1\nNaN\n"), "line 2");
    fails(run(base, MEAN, &["--stdin"], &[255]), "SHK-I005");
    let out = run(base, MEAN, &["--stdin"], b" 1\n2\n");
    assert_eq!(out.stdout, b"1.50\n");
}

#[test]
fn stdio_handles_share_position_and_order_with_the_cli() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"import std.io
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let input = (await io.stdin())?
  let out = (await io.stdout())?
  println(await Io.read(input, 3))
  println(await Cli.read_line())
  (await Io.write(out, "raw "))?
  println("line")
  println(await Io.read_until(input, 44, 10))
  println(await io.read_lines(input, 10))
  let err = (await io.stderr())?
  (await io.write(err, "to stderr\n"))?
  (await Io.close(input))?
  println(await Io.read(input, 1))
  Ok(())
}"#;
    let expected = "Ok(Some([104, 101, 108]))\nOk(Some(\"lo\"))\nraw line\n\
                    Ok(Some([97, 44]))\nOk([\"b\", \"last\"])\nErr(\"stream closed\")\n";
    for args in [&[][..], &["--stdin"]] {
        let out = run(dir.path(), source, args, b"hello\na,b\nlast");
        assert!(out.status.success(), "{args:?} {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{args:?}");
        assert_eq!(out.stderr, b"to stderr\n", "{args:?}");
    }
    // JSON diagnostics own stderr, so the handle refuses to write there.
    let out = run(dir.path(), source, &["--format=json"], b"hello\na,b\nlast");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("permission denied: Io.write")
            || String::from_utf8_lossy(&out.stderr).contains("permission denied: Io.write"),
        "{out:?}"
    );
}

#[test]
fn measurements_validate_csv_units_and_write_a_report() {
    const APP: &str = include_str!("../../../examples/measurements.shiki");
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("out")).unwrap();
    fs::write(base.join("policy.json"), r#"{"create_root":"out"}"#).unwrap();
    let report = |s: &[u8]| {
        run(
            base,
            APP,
            &[
                "--policy",
                "policy.json",
                "--stdin",
                "--",
                "-",
                "report.json",
            ],
            s,
        )
    };
    for (s, error) in [
        ("name,voltage_mv,current_a\na,5,1", "voltage_mv"),
        (
            "name,voltage_v,current_a\na,5,NaN",
            "CSV record 2, current_a",
        ),
        ("name,voltage_v,current_a\na,1e308,10", "power overflow"),
        ("name,voltage_v,current_a\n,5,2", "empty name"),
        ("name,voltage_v,current_a\n", "no measurements"),
    ] {
        fails(report(s.as_bytes()), error);
        assert!(!base.join("out/report.json").exists());
    }
    let output = report(include_bytes!("../../../examples/measurements.csv"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read(base.join("out/report.json")).unwrap(),
        output.stdout
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"count":3,"min_w":5.0,"mean_w":6.0,"max_w":7.0})
    );
}
