//! One checked source must survive every Phase 8.1 adapter, including the
//! external compiler handoff in a source checkout and the embedded CLI.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{fs, process::Command};

const SOURCE: &str = r#"struct Config { port: Int }
trait Base { fn number(self: Self) -> Int }
trait Sub: Base { fn next(self: Self) -> Int }
struct Endpoint { port: Int }
impl Base for Endpoint { fn number(self: Self) -> Int { self.port } }
impl Sub for Endpoint { fn next(self: Self) -> Int { self.port + 1 } }
fn describe(item: dyn Base, name: String = f"default-{1 + 1}") -> String {
  f"{name}:{item.number()}"
}
fn main() effects { Console } {
  let s = "{\"port\":42}"
  let config = Json.decode[Config](s).unwrap()
  let ports = Map.new[String, Int]().insert("http", config.port)
  let service: dyn Sub = Endpoint { port: ports.get("http").unwrap() }
  let mut xs = [describe(item: service)]
  xs .= push(f"next={service.next()}")
  xs .= push(dbg!(describe(name: f"port-{config.port}", item: service)))
  println(xs[0])
  println(xs[1])
  println(xs[2])
}
"#;

#[test]
fn all_five_features() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.shiki"), SOURCE).unwrap();
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&root.join("stage1.exe"));
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(root)
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_NO_DBG")
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo");
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", root.join("stage1.exe"));
        cmd
    };
    // These examples use syntax that the frozen guide runner cannot parse.
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for lang in ["guide", "en/guide"] {
        for (page, file, expected) in [
            (
                "start.md",
                "address.shiki",
                "localhost:80\nlocalhost:8080\n",
            ),
            (
                "text.md",
                "interpolation.shiki",
                "{Ada} count=2 sum=7\nid=0007 hex=ff price=3.50\n",
            ),
            (
                "data.md",
                "map-updates.shiki",
                "(Map{\"pen\": 3}, Map{\"ink\": 1, \"pen\": 5})\n(Map{\"a\": [1, 3], \"b\": [2]}, Map{\"a\": 2, \"b\": 1})\n",
            ),
        ] {
            let markdown = fs::read_to_string(docs.join(lang).join(page)).unwrap();
            let (_, body) = markdown
                .split_once(&format!("```text title=\"{file}\"\n"))
                .unwrap();
            fs::write(root.join(file), body.split_once("```").unwrap().0).unwrap();
            let out = cli().args(["run", file]).output().unwrap();
            assert!(out.status.success(), "{lang}/{page}: {out:?}");
            assert_eq!(
                String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
                expected
            );
        }
    }
    let out = cli().args(["check", "main.shiki"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    for target in ["interpreter", "native", "js", "wasm"] {
        for disabled in [false, true] {
            let mut cmd = cli();
            if disabled {
                cmd.env("SHIKI_NO_DBG", "1");
            }
            let out = cmd
                .args(["run", "main.shiki", "--target", target])
                .output()
                .unwrap();
            assert!(out.status.success(), "{target}: {out:?}");
            assert_eq!(
                out.stdout, b"default-2:42\nnext=43\nport-42:42\n",
                "{target}"
            );
            let trace = String::from_utf8(out.stderr).unwrap();
            if disabled {
                assert!(trace.is_empty(), "{target}: {trace}");
            } else {
                assert_eq!(
                    trace,
                    "[main.shiki:17] describe(name: f\"port-{config.port}\", item: service) = port-42:42\n",
                    "{target}"
                );
            }
        }
    }
    assert_eq!(fs::read_to_string(root.join("main.shiki")).unwrap(), SOURCE);

    // Stay in the direct compiler subset too. A default can move to a helper
    // after the call site without changing either label or its line number.
    fs::write(
        root.join("direct.shiki"),
        "fn plus(a: Int, b: Int = dbg!(1)) -> Int { a + b }\nfn main() effects { Console } { println(dbg!(plus(a: 41))) }\n",
    )
    .unwrap();
    for target in ["interpreter", "native", "js", "jit", "wasm", "wasm-gc"] {
        let out = cli()
            .args(["run", "direct.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"42\n", "{target}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            "[direct.shiki:1] 1 = 1\n[direct.shiki:2] plus(a: 41) = 42\n",
            "{target}"
        );
    }

    // Lane typing belongs to the host. Stage 2 must bind defaults and
    // interpolate the caller before that handoff, even on an imports hit.
    let mixed = r#"fn lanes(n: Int = 2) -> Int { Simd.splat[Int, 4](n).reduce_add() }
fn main() effects { Console } {
  let x = lanes()
  let mut xs = [1, 2].par_map(fn(a) { a + x })
  xs .= push(lanes(n: 3))
  let _ = dbg!(xs)
  println(f"lanes={xs[0]}")
}
"#;
    fs::write(root.join("mixed.shiki"), mixed).unwrap();
    for (i, target) in ["interpreter", "native", "js", "wasm"].iter().enumerate() {
        let out = cli()
            .env("SHIKI_CACHE_DIR", root.join("mixed-cache"))
            .env("SHIKI_CACHE_TRACE", "1")
            .env_remove("SHIKI_NO_CACHE")
            .args(["run", "mixed.shiki", "--target", target])
            .output()
            .unwrap();
        let log = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{target}: {log}");
        assert_eq!(out.stdout, b"lanes=9\n", "{target}");
        assert!(log.contains("[mixed.shiki:6] xs = [9, 10, 12]"), "{log}");
        let state = if i == 0 { "miss" } else { "hit" };
        assert!(log.contains(&format!("{state} imports @ ")), "{log}");
    }
}
