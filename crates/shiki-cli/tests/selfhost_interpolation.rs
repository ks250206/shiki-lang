//! Exercise the same Stage 2 preflight and host handoff as the distributed CLI.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    process::{Command, Output},
};

const PROGRAM: &str = r##"@derive(Display)
struct User { name: String }
fn show(x: Option[Int]) -> Option[String] { Some(f"got {x?}") }
fn main() effects { Console } {
  let name = "Ada"
  let user = User { name }
  let port = 8080
  let ok = true
  let x = 7
  let a = 1
  let b = 3
  let items = [1, 2]
  let emoji = "🌸"
  let n = 4
  let pi = 3.14159
  let capture = fn(y: Int) { f"{x + y}" }
  println(f"user={name} port={port} ok={ok}")
  println(f"" + f"plain")
  println(f"{{x}}={x} sum={a+b*2} {user.name} {items.len()} {items[1]}")
  println(f"{capture(2)} {show(Some(3))} {if ok { 1 } else { 0 }}")
  println(f"outer={f"inner={x}"}")
  println(f"🦀={emoji} 四季={n}")
  println(f"{pi:.2f} {255:x} {7:04} {-7:04} {255:X} {5:b} {8:o} [{x:>3}] [{x:<3}]")
  println(f"\x41\u{42}\t{"}"}")
}
"##;
const EXPECTED: &str = "user=Ada port=8080 ok=true\nplain\n{x}=7 sum=7 Ada 2 2\n9 Some(\"got 3\") 1\nouter=inner=7\n🦀=🌸 四季=4\n3.14 ff 0007 -007 FF 101 10 [  7] [7  ]\nAB\t}\n";

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[test]
fn interpolation() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage.exe");
    stage1::build(&stage);
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .env("SHIKI_STAGE2_BIN", &stage)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args(args)
            .output()
            .unwrap()
    };
    let src = dir.path().join("main.shiki");
    fs::write(&src, PROGRAM).unwrap();
    success(cli(&["check", "main.shiki"]));
    success(cli(&["fmt", "main.shiki"]));
    assert!(fs::read_to_string(&src).unwrap().contains("{a + b * 2}"));
    success(cli(&["fmt", "--check", "main.shiki"]));
    assert_eq!(success(cli(&["run", "main.shiki"])), EXPECTED);
    for target in ["native", "jit", "js", "wasm-gc"] {
        eprintln!("checking {target}");
        assert_eq!(
            success(cli(&["run", "main.shiki", "--target", target])),
            EXPECTED,
            "{target}"
        );
    }
    fs::write(&src, r#"@test fn example() { assert f"{7:04}" == "0007" }"#).unwrap();
    success(cli(&["test", "main.shiki"]));
    fs::write(&src, r#"@bench fn speed() { let x = f"value={42}" }"#).unwrap();
    let report = success(cli(&[
        "bench",
        "main.shiki",
        "--iterations",
        "1",
        "--warmup",
        "0",
    ]));
    assert!(report.contains("speed"));
    for (field, code) in [
        (r#"f"{}""#, "SHK-P001"),
        (r#"f"{1""#, "SHK-P001"),
        (r#"f"}""#, "SHK-P001"),
        (r#"f"{1:q}""#, "SHK-P001"),
        (r#"f"四季={missing}""#, "SHK-N001"),
        (r#"f"{NoShow {}}""#, "SHK-T007"),
        (r#"f"{"str":.2f}""#, "SHK-T001"),
    ] {
        fs::write(
            &src,
            format!("struct NoShow {{}}\nfn main() {{ let s = {field} }}"),
        )
        .unwrap();
        let out = cli(&["check", "main.shiki", "--format=json"]);
        assert!(!out.status.success(), "{field}");
        let error: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["code"], code, "{field}: {error}");
        if code == "SHK-N001" {
            let start = error["span"]["startByte"].as_u64().unwrap() as usize;
            let end = error["span"]["endByte"].as_u64().unwrap() as usize;
            assert_eq!(&fs::read_to_string(&src).unwrap()[start..end], "missing");
        }
    }
}
