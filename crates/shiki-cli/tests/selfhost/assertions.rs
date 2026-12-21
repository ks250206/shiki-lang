use std::{fs, path::Path, process::Command};

use serde_json::Value;

const SCALARS: &str = "fn main() {
  let x = 1
  assert x == 1
  assert true != false
  assert () == ()
  let err = 1.0
  assert err < 1.0e-6
}";

// The same programs go through both the host and the self-hosted compiler.
// Each call prints a marker. The first comparison succeeds, the second
// fails, so any repeated or reordered evaluation changes stdout.
pub fn compare(dir: &Path, compiler: &Path, host: bool) {
    let exact = "雪".repeat(76);
    let over = "🙂".repeat(77);
    let cases = [
        (
            include_str!("native_assert.shiki").to_owned(),
            "first\nsecond\nleft\nright\n",
        ),
        (
            format!(r#"fn main() {{ assert ["{exact}"] == ["{over}"] }}"#),
            "",
        ),
        (
            "fn main() { assert [Some(1), None] != [Some(1), None] }".into(),
            "",
        ),
        (r#"fn main() { assert "雪" < "a" }"#.into(), ""),
        (
            r#"fn main() effects { Console } {
  let xs = ["keep"]
  assert xs == ["keep"]
  println(xs[0])
  assert ["a\"b\n\u{7}"] == ["c\\d\t"]
}"#
            .into(),
            "keep\n",
        ),
        (SCALARS.to_owned(), ""),
    ];
    for (src, markers) in &cases {
        fs::write(dir.join("assert.shiki"), src).unwrap();
        if !host && src == SCALARS {
            // A successful retry with the full prelude would otherwise hide
            // the regression. Inspect the self-hosted compiler's input list.
            let out = Command::new(compiler)
                .current_dir(dir)
                .args([
                    "build",
                    "assert.shiki",
                    "--target",
                    "native",
                    "--emit",
                    "core-json",
                ])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let request: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                request["sources"],
                serde_json::json!([["assert.shiki", src]])
            );
        }
        let mut cmd = Command::new(compiler);
        cmd.current_dir(dir).args([
            "build",
            "assert.shiki",
            "--target",
            "native",
            "-o",
            "assert.exe",
        ]);
        if host {
            cmd.env("SHIKI_FRONTEND", "stage0")
                .env("SHIKI_PIPELINE_TRACE", dir.join("assert.trace"));
        } else {
            cmd.args(["--pipeline", "core"]);
        }
        let build = cmd.output().unwrap();
        assert!(build.status.success(), "{src}: {build:?}");
        let run = |cmd: &mut Command| {
            let out = cmd
                .current_dir(dir)
                .env("SHIKI_BACKTRACE", "full")
                .arg("--format=json")
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{src}: {out:?}");
            assert_eq!(out.stdout, markers.as_bytes(), "{src}: {out:?}");
            let d: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-R003", "{d}");
            assert_eq!(
                d["span"]["startByte"],
                src.rfind("assert ").unwrap() + 7,
                "{d}"
            );
            d
        };
        let reference = run(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .args([
                "run",
                "assert.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "legacy",
            ]));
        assert_eq!(
            run(&mut Command::new(dir.join("assert.exe"))),
            reference,
            "{src}"
        );
    }
    if host {
        let trace = fs::read_to_string(dir.join("assert.trace")).unwrap();
        assert_eq!(trace.lines().count(), cases.len());
        assert!(
            trace
                .lines()
                .all(|line| serde_json::from_str::<Value>(line).unwrap()["actualRoute"] == "core"),
            "{trace}"
        );
    }
}
