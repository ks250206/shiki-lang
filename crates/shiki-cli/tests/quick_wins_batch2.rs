//! Regression tests for Batch 2 CLI, native AOT, JS backend, and FFI fixes
//! (#289, #314, #315, #318, #320, #324, #396, #406, #408, #410, #413, #420,
//! #421, #428).

use std::{
    fs,
    process::{Command, Output},
};

fn shiki(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn or_pattern_mut_soa_transfer_and_proto_fields_across_targets_289_315_420_421() {
    let dir = tempfile::tempdir().unwrap();

    // #289: OR pattern with `mut` binding on interpreter, native, and js
    let or_mut = dir.path().join("or_mut.shiki");
    fs::write(
        &or_mut,
        r#"
fn test(p: (Int, Int)) -> Int {
  match p {
    (mut x, 1) | (1, mut x) => { x += 10; x }
    _ => 0
  }
}
fn main() effects { Console } {
  println(format("{} {}", test((5, 1)), test((1, 7))))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&["run", "--target", target, or_mut.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "15 17\n");
    }

    // #315: Soa[T] transfer across Channel and Mutex on interpreter, native, and js
    let soa_tx = dir.path().join("soa_tx.shiki");
    fs::write(
        &soa_tx,
        r#"
import std.sync
struct Pt { x: Int, y: Int }
async fn main() effects { Async, Console } {
  let s = Soa.from_array([Pt { x: 1, y: 2 }])
  let ch = (await Channel.new[Soa[Pt]](2)).unwrap()
  assert (await Channel.send(ch, s)).is_ok()
  let got = (await Channel.recv(ch)).unwrap().unwrap().get(0).unwrap()
  let m = (await Mutex.new(s)).unwrap()
  let n = (await sync.mutex_update(m, fn(v: Soa[Pt]) -> (Soa[Pt], Int) { (v, v.len()) })).unwrap()
  println(format("{} {} {}", got.x, got.y, n))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&["run", "--target", target, soa_tx.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1 2 1\n");
    }

    // #420 & #421: `__proto__` field in Soa[T], autodiff grad, and adEncodable (Json.encode in grad)
    let proto = dir.path().join("proto.shiki");
    fs::write(
        &proto,
        r#"
struct Item { __proto__: Int, name: String }
struct Params { __proto__: F64, x: F64 }
struct Tag { __proto__: Int, label: String }
fn loss(p: Params) -> F64 {
  let _ = Json.encode(Tag { __proto__: 5, label: "ok" }).unwrap()
  p.__proto__ * p.__proto__ + 3.0 * p.x
}
fn main() effects { Console } {
  let mut s = Soa.from_array([Item { __proto__: 42, name: "hi" }])
  s[0].__proto__ = 777
  let g = Params { __proto__: 4.0, x: 2.0 }.grad(loss).unwrap()
  println(format("{} {} {}", s.get(0).unwrap().__proto__, g.__proto__, g.x))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&["run", "--target", target, proto.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "777 8 3\n");
    }
}

#[test]
fn cancelled_task_defer_cli_exit_does_not_poison_later_exit_314() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("cli_exit_defer.shiki");
    fs::write(
        &src,
        r#"
async fn slow_exit_in_defer() -> Int effects { Async, Clock, Process, Console } {
  defer { await Cli.exit(6) }
  let _ = await Task.sleep(200)
  2
}
async fn main() effects { Async, Clock, Process, Console } {
  let r = await Task.timeout(20, slow_exit_in_defer())
  println("AFTER_TIMEOUT:" + r.to_string())
  await Cli.exit(9)
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native"] {
        let out = shiki(&["run", "--target", target, src.to_str().unwrap()]);
        assert_eq!(
            out.status.code(),
            Some(9),
            "target={target} stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "AFTER_TIMEOUT:Err(\"timeout\")\n"
        );
    }

    // Same helper call site: cancelled defer calls quit(6), then main calls quit(300)
    // which must fail with SHK-R011 (exit 1), NOT silently exit 6.
    let same_site = dir.path().join("cli_exit_same_site.shiki");
    fs::write(
        &same_site,
        r#"
async fn quit(code: Int) -> Int effects { Async, Process, Console } {
  await Cli.exit(code)
  0
}
async fn slow_exit() -> Int effects { Async, Clock, Process, Console } {
  defer { let _ = await quit(6) }
  let _ = await Task.sleep(200)
  2
}
async fn main() effects { Async, Clock, Process, Console } {
  let r = await Task.timeout(20, slow_exit())
  println("AFTER:" + r.to_string())
  let _ = await quit(300)
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native"] {
        let out = shiki(&["run", "--target", target, same_site.to_str().unwrap()]);
        assert_eq!(
            out.status.code(),
            Some(1),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("exit code must be 0..255"),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn js_policy_validation_files_temp_and_trailing_slash_318_320_324() {
    let dir = tempfile::tempdir().unwrap();

    // #318: missing policy fails even on a program with no host effects
    let pure = dir.path().join("pure.shiki");
    fs::write(
        &pure,
        "fn main() effects { Console } { println(\"ran\") }\n",
    )
    .unwrap();
    let missing = dir.path().join("does_not_exist.json");
    let out = shiki(&[
        "run",
        "--target",
        "js",
        "--policy",
        missing.to_str().unwrap(),
        pure.to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SHK-I005"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // #324 & #320: policy with `files.temp` works on JS, and trailing slash paths
    // match interpreter/native parity across read_text, write_text, replace_text, create_dir.
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("tmp")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("secret.txt"), "hello").unwrap();
    let pol = dir.path().join("policy.json");
    fs::write(
        &pol,
        format!(
            r#"{{"files":{{"root":"{}","allow":["read","create","modify"],"temp":"tmp"}}}}"#,
            root.to_str().unwrap()
        ),
    )
    .unwrap();
    let fs_prog = dir.path().join("fs_test.shiki");
    fs::write(
        &fs_prog,
        r#"
async fn main() effects { Async, FileSystem, Console } {
  println((await Fs.read_text("secret.txt")).unwrap())
  println(await Fs.read_text("sub/"))
  println((await Fs.read_text("secret.txt/")).is_err())
  println((await Fs.write_text("slash.txt/", "x")).is_err())
  println((await Fs.replace_text("secret.txt/", "overwritten")).is_err())
  println((await Fs.create_dir(".")).is_err())
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "js"] {
        let out = shiki(&[
            "run",
            "--target",
            target,
            "--policy",
            pol.to_str().unwrap(),
            fs_prog.to_str().unwrap(),
        ]);
        if target == "js" && !cfg!(target_os = "linux") {
            assert!(!out.status.success());
            assert!(
                String::from_utf8_lossy(&out.stderr)
                    .contains("FileSystem requires Node.js on Linux with /proc/self/fd")
            );
            continue;
        }
        assert!(
            out.status.success(),
            "target={target} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "hello\nErr(\"expected a regular file\")\ntrue\ntrue\ntrue\ntrue\n",
            "target={target}"
        );
    }
    assert!(!root.join("slash.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("secret.txt")).unwrap(),
        "hello"
    );
}

#[test]
fn doc_lint_explain_inspect_and_csharp_unit_param_396_406_408_410_413_428() {
    let dir = tempfile::tempdir().unwrap();

    // #396: doc declaration() handles braces in strings, multiline strings, and comments
    let doc_src = dir.path().join("doc_braces.shiki");
    fs::write(
        &doc_src,
        "pub const S: String = \"hello } world\"\npub const M: String = \"\"\"\nline1\n}\nline2\n\"\"\"\npub trait Tr {\n  // comment with } brace\n  fn foo(self: Self) -> Int\n}\n",
    )
    .unwrap();
    let out = shiki(&["doc", "--format", "json", doc_src.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let consts = json["constants"].as_array().unwrap();
    let s_sig = consts.iter().find(|c| c["name"] == "S").unwrap()["signature"]
        .as_str()
        .unwrap();
    assert!(s_sig.contains("\"hello } world\""), "{s_sig}");
    let m_sig = consts.iter().find(|c| c["name"] == "M").unwrap()["signature"]
        .as_str()
        .unwrap();
    assert!(m_sig.contains("line2"), "{m_sig}");
    let tr_sig = json["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "Tr")
        .unwrap()["signature"]
        .as_str()
        .unwrap();
    assert!(tr_sig.contains("fn foo(self: Self) -> Int"), "{tr_sig}");

    // #410: standalone CR (`\r`) files preserve `///` docs and `// shiki-allow`
    let cr_src = dir.path().join("cr_only.shiki");
    fs::write(
        &cr_src,
        "/// Doc on CR\rpub fn greet() -> Int {\r  1\r}\r// shiki-allow SHK-W001 intentionally unused\rpub fn helper(unused: Int) -> Int {\r  2\r}\r",
    )
    .unwrap();
    let cr_doc = shiki(&["doc", "--format", "json", cr_src.to_str().unwrap()]);
    assert!(
        cr_doc.status.success(),
        "{}",
        String::from_utf8_lossy(&cr_doc.stderr)
    );
    let cr_json: serde_json::Value = serde_json::from_slice(&cr_doc.stdout).unwrap();
    assert_eq!(cr_json["functions"][0]["documentation"], "Doc on CR");
    let cr_lint = shiki(&["lint", "--format", "json", cr_src.to_str().unwrap()]);
    let cr_lint_json: serde_json::Value = serde_json::from_slice(&cr_lint.stdout).unwrap();
    assert!(
        cr_lint_json["suppressed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["code"] == "SHK-W001"),
        "{cr_lint_json}"
    );

    // #406: `// shiki-allow` works above attributes and when stacked
    let allow_src = dir.path().join("allow_stack.shiki");
    fs::write(
        &allow_src,
        "// shiki-allow SHK-W006 dead helper kept for test\n// shiki-allow SHK-W001 unused param kept for test\n@no_alloc\nfn dead_with_attr(unused: Int) -> Int {\n  1\n}\n\nfn main() {}\n",
    )
    .unwrap();
    let allow_out = shiki(&["lint", "--format", "json", allow_src.to_str().unwrap()]);
    let allow_json: serde_json::Value = serde_json::from_slice(&allow_out.stdout).unwrap();
    let supp_codes: Vec<&str> = allow_json["suppressed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(supp_codes.contains(&"SHK-W006"), "{allow_json}");
    assert!(supp_codes.contains(&"SHK-W001"), "{allow_json}");

    // #408: `shiki lint <dir> --format json` always outputs a single `{"files": [...]}` JSON object
    let single_dir = dir.path().join("single_lint");
    fs::create_dir_all(&single_dir).unwrap();
    fs::write(
        single_dir.join("only.shiki"),
        "fn only() -> Int {\n  1\n}\n",
    )
    .unwrap();
    let single_out = shiki(&["lint", single_dir.to_str().unwrap(), "--format", "json"]);
    let single_json: serde_json::Value =
        serde_json::from_slice(&single_out.stdout).unwrap_or_else(|e| panic!("invalid JSON: {e}"));
    assert_eq!(single_json["files"].as_array().unwrap().len(), 1);

    let lint_dir = dir.path().join("multi_lint");
    fs::create_dir_all(&lint_dir).unwrap();
    fs::write(lint_dir.join("a.shiki"), "fn a() -> Int {\n  1\n}\n").unwrap();
    fs::write(lint_dir.join("b.shiki"), "fn b() -> Int {\n  2\n}\n").unwrap();
    let multi_out = shiki(&["lint", lint_dir.to_str().unwrap(), "--format", "json"]);
    let multi_json: serde_json::Value =
        serde_json::from_slice(&multi_out.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid JSON: {e}\n{}",
                String::from_utf8_lossy(&multi_out.stdout)
            )
        });
    assert_eq!(multi_json["files"].as_array().unwrap().len(), 2);

    // #413: `shiki explain SHK-Z999 --format json` returns JSON, and `inspect` accepts `--format=json` in either order
    let explain_out = shiki(&["explain", "SHK-Z999", "--format", "json"]);
    assert!(!explain_out.status.success());
    let explain_json: serde_json::Value = serde_json::from_slice(&explain_out.stdout)
        .unwrap_or_else(|e| panic!("non-JSON explain error: {e}"));
    assert_eq!(explain_json["code"], "SHK-Z999");
    assert!(
        explain_json["error"]
            .as_str()
            .unwrap()
            .contains("unknown diagnostic code")
    );

    for args in [
        ["inspect", doc_src.to_str().unwrap(), "--format=json"],
        ["inspect", "--format=json", doc_src.to_str().unwrap()],
    ] {
        let inspect_out = shiki(&args);
        assert!(
            inspect_out.status.success(),
            "{}",
            String::from_utf8_lossy(&inspect_out.stderr)
        );
        let _: serde_json::Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
    }

    // #428: C# bindings accept `Unit` in parameter position
    let cs_src = dir.path().join("unit_param.shiki");
    fs::write(&cs_src, "pub fn take_unit(u: Unit) -> Unit { u }\n").unwrap();
    let cs_out = dir.path().join("UnitParam.cs");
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
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cs = fs::read_to_string(&cs_out).unwrap();
    assert!(cs.contains("public readonly record struct Unit;"), "{cs}");
    assert!(
        cs.contains("public static void @take_unit(Unit a0)"),
        "{cs}"
    );
}
