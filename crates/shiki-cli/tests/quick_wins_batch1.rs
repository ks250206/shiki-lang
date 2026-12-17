//! Regression tests for Batch 1 CLI, native AOT, FFI, doc, notebook, and REPL
//! fixes (#278, #312, #395, #397, #402, #403, #415, #416, #422, #425, #429).

use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

fn pipe_shiki(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn doc_handles_escaped_quotes_in_pub_fields_and_col0_comments_395_397() {
    let dir = tempfile::tempdir().unwrap();
    let src_path = dir.path().join("doc_cases.shiki");
    fs::write(
        &src_path,
        "/// Config doc\npub struct Config {\n  pub label: String = \"a\\\"b, c\",\n  pub raw: String = r\"C:\\\",\n  pub quote: Char = '\"',\n  secret: Int = 1,\n}\n\npub fn after() -> Int { 1 }\n\npub enum Shape {\n/// Circle doc at col 0\nCircle { r: Int },\n  /// Rect doc indented\n  Rect { w: Int, h: Int },\n}\n",
    )
    .unwrap();
    let out = shiki(&["doc", "--format", "json", src_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let types = json["types"].as_array().unwrap();
    let cfg = types.iter().find(|t| t["name"] == "Config").unwrap();
    let sig = cfg["signature"].as_str().unwrap();
    assert!(
        sig.contains(r#"pub label: String = "a\"b, c","#),
        "truncated signature: {sig}"
    );
    assert!(
        sig.contains(r#"pub raw: String = r"C:\","#),
        "raw string field broken: {sig}"
    );
    assert!(
        sig.contains(r#"pub quote: Char = '"',"#),
        "char literal field broken: {sig}"
    );
    assert!(
        !sig.contains("pub fn after"),
        "signature leaked past struct: {sig}"
    );
    let circle = types.iter().find(|t| t["name"] == "Shape.Circle").unwrap();
    assert_eq!(circle["documentation"], "Circle doc at col 0");
}

#[test]
fn notebook_merges_crlf_markdown_lines_402() {
    let dir = tempfile::tempdir().unwrap();
    let nb_path = dir.path().join("nb_crlf.shiki");
    fs::write(
        &nb_path,
        "//! # Title\r\n//! Line 2\r\n//! Line 3\r\n\r\nfn a() -> Int { 1 }\r\n",
    )
    .unwrap();
    let out = shiki(&["notebook", nb_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let segs = json["segments"].as_array().unwrap();
    let md_count = segs.iter().filter(|s| s["kind"] == "markdown").count();
    assert_eq!(md_count, 1, "segments: {segs:?}");
    assert_eq!(segs[0]["markdown"], "# Title\nLine 2\nLine 3");
}

#[test]
fn repl_multiline_string_and_tab_type_command_403() {
    let out = pipe_shiki(
        &["repl"],
        "let s = \"\"\"\n:help\n:quit\n:reset\n\"\"\"\ns.contains(\":quit\")\n:type\t1 + 2\n:quit\n",
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "true\nInt\n");

    // Outside a string/comment literal, `:reset` and `:quit` still escape pending blocks.
    let reset = pipe_shiki(&["repl"], "fn f() -> Int {\n:reset\n1 + 2\n:quit\n");
    assert!(
        reset.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&reset.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&reset.stdout), "3\n");

    let quit = pipe_shiki(&["repl"], "fn f() -> Int {\n:quit\n");
    assert!(
        quit.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&quit.stderr)
    );
    assert!(quit.stderr.is_empty());
}

#[test]
fn native_direct_never_let_and_channel_timeout_cancel_312_415() {
    let dir = tempfile::tempdir().unwrap();
    // #415: `let x: Int = return 42; x + 1` on native direct path
    let never_path = dir.path().join("never_let.shiki");
    fs::write(
        &never_path,
        "fn f() -> Int {\n  let x: Int = return 42\n  x + 1\n}\nfn main() effects { Console } { println(f()) }\n",
    )
    .unwrap();
    let out = shiki(&["run", "--target", "native", never_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n");

    // #312: Channel.recv cancelled by Task.timeout must unwind with SHK-R009
    let chan_path = dir.path().join("chan_cancel.shiki");
    fs::write(
        &chan_path,
        r#"
async fn recv_and_log(ch: Channel[Int]) -> String effects { Async, Console } {
  let r = await Channel.recv(ch)
  println("AFTER_RECV:" + r.to_string())
  "survived"
}
async fn main() effects { Async, Console } {
  let ch = (await Channel.new[Int](1)).unwrap()
  println("TIMEOUT:" + (await Task.timeout(50, recv_and_log(ch))).to_string())
}
"#,
    )
    .unwrap();
    let out = shiki(&["run", "--target", "native", chan_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout, "TIMEOUT:Err(\"timeout\")\n");

    // Custom / derived Ord inside `assert a < b` works across interpreter, native, and js
    let ord_assert = dir.path().join("ord_assert.shiki");
    fs::write(
        &ord_assert,
        "@derive(Eq, Ord)\nstruct Key { k: Int }\n@derive(Eq, Ord)\nenum Only { One(Int) }\nfn main() effects { Console } {\n  assert Key { k: 1 } < Key { k: 2 }\n  assert Only.One(1) < Only.One(2)\n  println(\"ord_ok\")\n}\n",
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&["run", "--target", target, ord_assert.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ord_ok\n");
    }

    // #416: User-defined `impl Pair { fn try_from(...) }` with effects and mutation
    // must not be treated as a contract or record invariant on interpreter, native, or js.
    let tryfrom_path = dir.path().join("user_tryfrom.shiki");
    fs::write(
        &tryfrom_path,
        r#"
pub struct Pair { pub a: Int, pub b: Int }
impl Pair {
  fn try_from(x: String) -> String effects { Console } {
    let mut n = 0
    n += 1
    println("side:" + n.to_string())
    "custom:" + x
  }
}
fn main() effects { Console } {
  let p = Pair { a: 3, b: 4 }
  let q = Pair { a: 10, ..p }
  println(format("{} {}", q.a + q.b, Pair.try_from("ok")))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&["run", "--target", target, tryfrom_path.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "side:1\n14 custom:ok\n"
        );
    }
}

#[test]
fn ffi_assoc_fn_owned_buffer_and_ts_host_types_416_422_425_429() {
    let dir = tempfile::tempdir().unwrap();

    // #422: public associated function in `impl` does not break WIT export
    let assoc_path = dir.path().join("assoc.shiki");
    fs::write(
        &assoc_path,
        "pub struct Point { pub x: Int, pub y: Int }\nimpl Point {\n  pub fn origin() -> Point { Point { x: 0, y: 0 } }\n}\npub fn sum(p: Point) -> Int { p.x + p.y }\n",
    )
    .unwrap();
    let wit_out = dir.path().join("assoc.wit");
    let out = shiki(&[
        "build",
        "--target",
        "wit",
        "-o",
        wit_out.to_str().unwrap(),
        assoc_path.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // #429: TypeScript .d.ts includes `modify_root` and `timeout_ms`
    let ts_src = dir.path().join("ts_host.shiki");
    fs::write(
        &ts_src,
        "pub async fn update(name: String, body: String) -> Result[Unit, String] effects { Async, FileSystem } {\n  await Fs.replace_text(name, body)\n}\n",
    )
    .unwrap();
    let ts_dir = dir.path().join("ts_out");
    let out = shiki(&[
        "build",
        "--target",
        "js",
        "--bindings",
        "typescript",
        "-o",
        ts_dir.to_str().unwrap(),
        ts_src.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dts = fs::read_to_string(ts_dir.join("index.d.ts")).unwrap();
    assert!(dts.contains("readonly modify_root?: string"), "{dts}");
    assert!(dts.contains("readonly timeout_ms?: number"), "{dts}");

    // #425: C# bindings with `pub struct OwnedBuffer` compiles cleanly
    let cs_src = dir.path().join("owned_buf.shiki");
    fs::write(
        &cs_src,
        "pub struct OwnedBuffer { pub x: Int }\npub fn echo(o: OwnedBuffer, s: String) -> String { s }\n",
    )
    .unwrap();
    let cs_out = dir.path().join("OwnedBuf.cs");
    let out = shiki(&[
        "build",
        "--target",
        "native",
        "--bindings",
        "csharp",
        "-o",
        cs_out.to_str().unwrap(),
        cs_src.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // #416: Python bindings with user-defined `impl Pair { fn try_from(...) }` does not panic
    let py_src = dir.path().join("py_tryfrom.shiki");
    fs::write(
        &py_src,
        "pub struct Pair { pub a: Int, pub b: Int }\nimpl Pair {\n  fn try_from(x: String) -> String { \"hijacked:\" + x }\n}\npub fn sum_pair(p: Pair) -> Int { p.a + p.b }\n",
    )
    .unwrap();
    let py_out = dir.path().join("py_tryfrom.py");
    let out = shiki(&[
        "build",
        "--target",
        "native",
        "--bindings",
        "python",
        "-o",
        py_out.to_str().unwrap(),
        py_src.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if Command::new("python3").arg("--version").output().is_ok() {
        let py_run = Command::new("python3")
            .current_dir(dir.path())
            .args([
                "-c",
                "import py_tryfrom as m; assert m.sum_pair(m.Pair(3, 4)) == 7",
            ])
            .output()
            .unwrap();
        assert!(
            py_run.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&py_run.stderr)
        );
    }
}
