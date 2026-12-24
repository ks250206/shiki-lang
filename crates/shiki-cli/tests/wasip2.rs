//! ADR 0335. Run this suite both from a source checkout and with the Stage 2
//! capture embedded. Guest compilation and execution never get Rust tools.
#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
#[path = "wasip2/autodiff.rs"]
mod autodiff;
#[path = "wasip2/support.rs"]
mod support;
use std::fs;
use support::{Guest, guests, success};
use wasmparser::{Validator, WasmFeatures};

impl Guest {
    fn build(&self, flags: &[&str]) -> Vec<u8> {
        success(
            self.cli("build")
                .args(["-o", "guest.wasm"])
                .args(flags)
                .output()
                .unwrap(),
        );
        let bytes = fs::read(self.dir.path().join("guest.wasm")).unwrap();
        assert!(bytes.starts_with(b"\0asm\x0d\0\x01\0"));
        Validator::new_with_features(WasmFeatures::all())
            .validate_all(&bytes)
            .unwrap();
        let (resolve, world) = match wit_component::decode(&bytes).unwrap() {
            wit_component::DecodedWasm::Component(resolve, world) => (resolve, world),
            _ => panic!("expected a command component"),
        };
        let world = &resolve.worlds[world];
        assert_eq!(world.exports.len(), 1);
        assert_eq!(
            resolve.name_world_key(world.exports.keys().next().unwrap()),
            "wasi:cli/run@0.2.0"
        );
        for key in world.imports.keys() {
            let name = resolve.name_world_key(key);
            assert!(
                name.starts_with("wasi:") && name.ends_with("@0.2.0"),
                "{name}"
            );
        }
        bytes
    }
}

#[test]
fn command_roundtrip_streams_and_status() {
    for guest in guests() {
        guest.source(
            r#"async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(await Cli.args()?)
  print(await Cli.stdin()?)
  await Cli.stderr("done")?
  Ok(())
}"#,
        );
        let record = success(guest.cli("build").arg("--format=json").output().unwrap());
        guest.file("record.json", std::str::from_utf8(&record.stdout).unwrap());
        let verified = success(
            guest
                .command(env!("CARGO_BIN_EXE_shiki"))
                .args(["abi", "main.wasm", "--metadata", "record.json"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&verified.stdout).unwrap()["target"],
            "wasm32-wasip2"
        );
        let bytes = guest.build(&[]);
        assert!(bytes == guest.build(&[]));
        let payload = "雪".repeat(35000);
        guest.file("input", &payload);
        let mut via = guest.cli("run");
        via.args(["--timeout-ms", "5000", "--"]);
        for mut command in [via, guest.standalone(&[])] {
            let out = success(
                command
                    .args(["日本語", "--flag"])
                    .stdin(fs::File::open(guest.dir.path().join("input")).unwrap())
                    .output()
                    .unwrap(),
            );
            assert_eq!(
                out.stdout,
                format!("[\"日本語\", \"--flag\"]\n{payload}").as_bytes()
            );
            assert_eq!(out.stderr, b"done\n");
        }
        guest.source("async fn main() effects { Async, Console } { await Cli.exit(37) }");
        assert_eq!(guest.cli("run").output().unwrap().status.code(), Some(37));
        guest.build(&[]);
        assert_eq!(
            guest.standalone(&[]).output().unwrap().status.code(),
            Some(1)
        );
        guest.source("async fn main() effects { Async, Console } { await Cli.exit(0) }");
        success(guest.cli("run").output().unwrap());
        guest.source("fn main() { assert false }");
        let trap = guest.cli("run").arg("--format=json").output().unwrap();
        assert_eq!(trap.status.code(), Some(1));
        assert_eq!(
            serde_json::from_slice::<Value>(&trap.stderr).unwrap()["code"],
            "SHK-R003"
        );
        guest.source("fn main() { loop {} }");
        let timeout = guest
            .cli("run")
            .args(["--timeout-ms", "25"])
            .output()
            .unwrap();
        assert!(!timeout.status.success());
        assert!(
            String::from_utf8_lossy(&timeout.stderr).contains("interrupt"),
            "{timeout:?}"
        );
    }
}

#[test]
fn policy_is_checked_for_every_execution() {
    for guest in guests() {
        let root = guest.dir.path().join("data");
        fs::create_dir(&root).unwrap();
        guest.file(
            "allow.json",
            r#"{"files":{"root":"data","allow":["read","create","modify"]},
          "environment":["VISIBLE","UNSET_547"],"clock":true,"random":true}"#,
        );
        guest.file("bad.json", r#"{"network":true}"#);
        guest.source(r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem, Environment, Clock, Random } {
  println(await Env.get("VISIBLE")?)
  println(await Env.get("HIDDEN"))
  println(await Env.get("UNSET_547")?)
  println(await Clock.now_millis()? > 0)
  println(await Clock.monotonic_nanos()? >= 0)
  println((await Random.bytes(65536)?).len())
  await Fs.create_dir("sub")?
  await Fs.write_text("sub/文", "雪")?
  println(await Fs.write_text("sub/文", "overwrite"))
  println(await Fs.exists("sub/文")?)
  println(await Fs.exists("absent")?)
  println((await Fs.metadata("sub/文")?).size)
  println(await Fs.read_text("sub/文")?)
  println(await Fs.list("sub")?)
  await Fs.rename("sub/文", "sub/other")?
  await Fs.remove("sub/other")?
  await Fs.remove("sub")?
  println(await Fs.read_text("../main.shiki"))
  Ok(())
}"#);
        for action in ["build", "run"] {
            let bad = guest
                .cli(action)
                .args(["--policy", "bad.json", "--format=json"])
                .output()
                .unwrap();
            assert!(!bad.status.success());
            assert_eq!(
                serde_json::from_slice::<Value>(&bad.stderr).unwrap()["code"],
                "SHK-I005"
            );
        }
        let artifact = guest.build(&["--policy", "allow.json"]);
        assert!(artifact == guest.build(&[]));
        let denied = guest.standalone(&[]).output().unwrap();
        assert_eq!(denied.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&denied.stderr).contains("permission denied: Env.get"));
        let out = success(
            guest
                .cli("run")
                .args(["--policy", "allow.json"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "Some(\"a=b雪\")\nErr(\"permission denied: Env.get\")\nNone\ntrue\ntrue\n65536\nErr(\"file already exists: sub/文\")\ntrue\nfalse\n3\n雪\n[\"文\"]\nErr(\"expected a relative path inside the granted directory\")\n"
        );
        assert!(!root.join("sub").exists());

        guest.file("data/a", "kept");
        guest.file("read.json", r#"{"read_root":"data"}"#);
        guest.source(r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem, Environment, Clock, Random } {
  println(await Fs.read_text("a")?)
  println(await Fs.write_text("b", "bad"))
  println(await Fs.remove("a"))
  println(await Fs.rename("a", "b"))
  println(await Env.get("VISIBLE"))
  println(await Clock.now_millis())
  println(await Random.bytes(1))
  Ok(())
}"#);
        let out = success(
            guest
                .cli("run")
                .args(["--policy", "read.json"])
                .output()
                .unwrap(),
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.starts_with("kept\n"));
        for op in [
            "Fs.write_text",
            "Fs.remove",
            "Fs.rename",
            "Env.get",
            "Clock.now_millis",
            "Random.bytes",
        ] {
            assert!(
                stdout.contains(&format!("permission denied: {op}")),
                "{stdout}"
            );
        }
        assert_eq!(fs::read(root.join("a")).unwrap(), b"kept");
        assert!(!root.join("b").exists());
    }
}

#[test]
fn linked_providers_and_guest_benchmark() {
    for guest in guests() {
        guest.source(
            r#"import std.crypto
import std.regex
import std.time
import std.compress
import std.bytes
fn main() -> Result[Unit, String] effects { Console } {
  println(crypto.hmac_sha256([1], [2])?.len())
  println(regex.is_match("ab+", "abb")?)
  println(time.parse("1970-01-01T00:00:00Z")?.millis)
  let data = bytes.utf8("雪")?
  println(bytes.from_utf8(compress.gzip_decompress(compress.gzip_compress(data)?)?)?)
  Ok(())
}"#,
        );
        guest.build(&[]);
        let mut strict = guest.cli("run");
        strict
            .args(["--pipeline", "core"])
            .env("SHIKI_PIPELINE_TRACE", "trace.jsonl");
        for mut cmd in [guest.standalone(&[]), guest.cli("run"), strict] {
            assert_eq!(
                success(cmd.output().unwrap()).stdout,
                "32\ntrue\n0\n雪\n".as_bytes()
            );
        }
        let legacy = guest
            .cli("build")
            .args(["--pipeline", "legacy", "-o", "legacy.wasm"])
            .env("SHIKI_PIPELINE_TRACE", "trace.jsonl")
            .output()
            .unwrap();
        assert!(!legacy.status.success());
        assert!(!guest.dir.path().join("legacy.wasm").exists());
        let trace = fs::read_to_string(guest.dir.path().join("trace.jsonl")).unwrap();
        let routes: Vec<Value> = trace
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(routes.len(), 2, "{trace}");
        assert_eq!(routes[0]["actualRoute"], "core");
        assert_eq!(routes[1]["reason"], "legacy_pipeline_unsupported");
        guest.file("clock.json", r#"{"clock":true}"#);
        guest.source(
            r#"@bench async fn clock() effects { Async, Clock } {
  assert (await Clock.now_millis()).unwrap() > 0
}"#,
        );
        // The driver's private timer must not grant user code clock access.
        let denied = guest
            .cli("bench")
            .args(["--iterations", "3"])
            .output()
            .unwrap();
        assert!(!denied.status.success(), "{denied:?}");
        let out = success(
            guest
                .cli("bench")
                .args([
                    "--policy",
                    "clock.json",
                    "--iterations",
                    "3",
                    "--format=json",
                ])
                .output()
                .unwrap(),
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let row = &report["benchmarks"][0];
        assert_eq!(row["target"], "wasip2");
        assert_eq!(row["iterations"], 3);
        assert_eq!(row["samples"], 10);
        assert!(row["medianNs"].as_f64().unwrap() > 0.0);
    }
}

#[test]
fn separate_preopens_keep_their_operation_classes() {
    for guest in guests() {
        for name in ["input", "new", "old"] {
            fs::create_dir(guest.dir.path().join(name)).unwrap();
        }
        let contents = "hello 雪\n".repeat(18000);
        guest.file("input/text", &contents);
        guest.file("old/text", "move this");
        guest.file(
            "roots.json",
            r#"{"read_root":"input","create_root":"new","write_root":"old","env":["VISIBLE"]}"#,
        );
        guest.source(r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console, Environment } {
  let text = await Fs.read_text("text")?
  await Fs.write_text("text", text)?
  await Fs.rename("text", "moved")?
  println(await Fs.exists("moved")?)
  println(await Env.get("VISIBLE")?)
  println(await Fs.read_text("/text"))
  Ok(())
}"#);
        let out = success(
            guest
                .cli("run")
                .args(["--policy", "roots.json"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            out.stdout,
            "false\nSome(\"a=b雪\")\nErr(\"expected a relative path inside the granted directory\")\n".as_bytes()
        );
        let dir = guest.dir.path();
        assert_eq!(
            fs::read_to_string(dir.join("input/text")).unwrap(),
            contents
        );
        assert_eq!(fs::read_to_string(dir.join("new/text")).unwrap(), contents);
        assert_eq!(fs::read(dir.join("old/moved")).unwrap(), b"move this");
        assert!(!dir.join("old/text").exists());
    }
}

#[test]
fn out_of_range_exit_fails_before_narrowing() {
    for guest in guests() {
        for value in ["256", "-1", "1 << 32", "4294967296"] {
            guest.source(&format!(
                "async fn main() effects {{ Async, Console }} {{ await Cli.exit({value}) }}"
            ));
            guest.build(&[]);
            for mut cmd in [guest.cli("run"), guest.standalone(&[])] {
                let out = cmd.output().unwrap();
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("SHK-R011"),
                    "{out:?}"
                );
            }
        }
    }
}

#[test]
fn resolved_module_keys_survive_the_snapshot() {
    for guest in guests() {
        guest.source("import helper\nfn main() effects { Console } { println(helper.value()) }");
        guest.file("helper.shiki", "pub fn value() -> Int { 42 }");
        guest.build(&[]);
        for mut cmd in [guest.cli("run"), guest.standalone(&[])] {
            assert_eq!(success(cmd.output().unwrap()).stdout, b"42\n");
        }
        for name in ["app", "mydep"] {
            fs::create_dir_all(guest.dir.path().join(name).join("src")).unwrap();
            let dep = if name == "app" {
                r#"mydep = { path = "../mydep" }"#
            } else {
                ""
            };
            let manifest = format!(
                "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2026\"\n[dependencies]\n{dep}\n"
            );
            guest.file(&format!("{name}/shiki.toml"), &manifest);
        }
        guest.file(
            "app/src/main.shiki",
            "import mydep\nfn main() effects { Console } { println(mydep.answer()) }",
        );
        guest.file(
            "mydep/src/lib.shiki",
            "module lib\npub fn answer() -> Int { 43 }",
        );
        for action in ["run", "build"] {
            let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
            cmd.args([action, "app", "--target", "wasip2"]);
            if action == "build" {
                success(cmd.args(["-o", "guest.wasm"]).output().unwrap());
                cmd = guest.standalone(&[]);
            }
            assert_eq!(success(cmd.output().unwrap()).stdout, b"43\n");
        }
    }
}

#[test]
fn missing_runtime_is_not_a_destination_error() {
    for guest in guests() {
        guest.source("fn main() {}");
        let out = guest
            .cli("run")
            .env("PATH", guest.dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert!(
            stderr.contains("wasmtime") && !stderr.contains("cannot write"),
            "{out:?}"
        );
    }
}
