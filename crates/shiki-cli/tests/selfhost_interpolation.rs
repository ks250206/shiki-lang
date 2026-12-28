//! Exercise the same Stage 2 preflight and host handoff as the distributed CLI.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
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
    #[cfg(not(shiki_embedded_stage2))]
    let stage = dir.path().join("stage.exe");
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&stage);
    let cli = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", &stage);
        cmd.current_dir(dir.path())
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args(args)
            .output()
            .unwrap()
    };
    let src = dir.path().join("main.shiki");
    let check_all = |source: &str, expected: &str| {
        fs::write(&src, source).unwrap();
        success(cli(&["check", "main.shiki"]));
        // Run the original source before fmt inserts spaces around ??.
        assert_eq!(success(cli(&["run", "main.shiki"])), expected);
        for target in ["native", "jit", "js", "wasm-gc"] {
            eprintln!("checking {target}");
            assert_eq!(
                success(cli(&["run", "main.shiki", "--target", target])),
                expected,
                "{target}"
            );
        }
        success(cli(&["fmt", "main.shiki"]));
        success(cli(&["fmt", "--check", "main.shiki"]));
    };
    check_all(PROGRAM, EXPECTED);
    assert!(fs::read_to_string(&src).unwrap().contains("{a + b * 2}"));

    check_all(
        r#"fn main() effects { Console } {
  let a: Option[String] = None
  let x = 7
  println(a??f"fallback={x}")
  println(a??f"plain")
  println((Some("ok"))??f"fallback={x}")
}"#,
        "fallback=7\nplain\nok\n",
    );

    // Exercise global and local shadowing independently, including real calls
    // to the user's function. Each program runs through both host and Core.
    check_all(
        r#"fn format(s: String) -> Int { 99 }
fn main() effects { Console } {
  println(format("user"))
  println(f"plain")
  println(f"x={7} [{7:04}]")
}"#,
        "99\nplain\nx=7 [0007]\n",
    );
    check_all(
        r#"fn unused() -> Int effects { Console } {
  println("fallback evaluated")
  0
}
fn main() effects { Console } {
  let format = 42
  let a = f"x={format}"
  println(a)
  let x = 7
  let opt: Option[String] = None
  println(opt ?? f"fallback={x}")
  println(opt ?? f"plain")
  println(Some(f"a={x}") ?? f"unused={unused()}")
  println(f"lbl={'a: loop { break 'a 42 }}")
  println(f"lbl={'a: loop { break 'a 42 }:04}")
  println(f"[{7:>04}][{7:<04}][{7:04}][{7:>4}][{7:<4}]")
  println(f"[{3.5:>04}][{3.5:<04}][{3.5:04}][{3.5:>4}][{3.5:<4}][{-3.5:06}]")
  let s = "hi"
  println(f"[{s:>04}][{s:<04}][{s:>4}][{s:<4}]")
}"#,
        "x=42\nfallback=7\nplain\na=7\nlbl=42\nlbl=0042\n[   7][7   ][0007][   7][7   ]\n[ 3.5][3.5 ][03.5][ 3.5][3.5 ][-003.5]\n[  hi][hi  ][  hi][hi  ]\n",
    );
    let formatted = fs::read_to_string(&src).unwrap();
    assert!(formatted.contains(r#"opt ?? f"fallback={x}""#));
    assert!(formatted.contains(r#"opt ?? f"plain""#));

    fs::write(
        dir.path().join("helper.shiki"),
        r#"pub fn line(x: Int) -> String { f"value={x}" }"#,
    )
    .unwrap();
    fs::write(
        &src,
        r#"import std.math
import helper
fn main() effects { Console } {
  let x = math.pi()
  println(f"pi={x:.2f} {helper.line(7)}")
}"#,
    )
    .unwrap();
    success(cli(&["check", "main.shiki"]));
    assert_eq!(success(cli(&["run", "main.shiki"])), "pi=3.14 value=7\n");
    fs::write(
        &src,
        r#"@before_each
fn setup() -> Int { 42 }
@test
fn answer(x: Int) { assert f"x={x}" == "x=42" }"#,
    )
    .unwrap();
    success(cli(&["test", "main.shiki"]));
    success(cli(&["test", "main.shiki", "--timeout-ms=5000"]));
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
        (r#"foo f"a={1}""#, "SHK-P001"),
        (r#"(g) f"a={1}""#, "SHK-P001"),
        (r#"obj.method f"a={1}""#, "SHK-P001"),
        (r#"Type.assoc f"a={1}""#, "SHK-P001"),
        (r#"Variant f"a={1}""#, "SHK-P001"),
        (r#"f"{"hi":04}""#, "SHK-T001"),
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
        if field == r#"f"{"hi":04}""# {
            for target in ["native", "jit", "js", "wasm-gc"] {
                let out = cli(&["run", "main.shiki", "--target", target]);
                assert!(
                    !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(code),
                    "{target}: {out:?}"
                );
            }
        }
        if code == "SHK-N001" {
            let start = error["span"]["startByte"].as_u64().unwrap() as usize;
            let end = error["span"]["endByte"].as_u64().unwrap() as usize;
            assert_eq!(&fs::read_to_string(&src).unwrap()[start..end], "missing");
        }
    }
}
