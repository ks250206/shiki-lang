use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(dir: &Path, args: &[&str], success: bool) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env_remove("SHIKI_REGISTRY")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(out.status.code(), Some(101), "unexpected panic");
    out
}
fn run(dir: &Path, args: &[&str]) -> Output {
    invoke(dir, args, true)
}
fn json_out(out: Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}
fn fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    run(dir, &["new", "app"]);
    run(dir, &["new", "numbers", "--lib"]);
    run(dir, &["publish", "numbers", "--registry", "store"]);
    run(
        &dir.join("app"),
        &[
            "add",
            "numbers",
            "--version",
            "^0.1",
            "--registry",
            "../store",
        ],
    );
    fs::write(
        dir.join("app/src/main.shiki"),
        "import numbers\nfn main() effects { Console } { println(numbers.double(21)) }",
    )
    .unwrap();
    temp
}
const LOCK: &[&str] = &["lock", "--registry", "../store"];
#[test]
fn pinning_prevents_drift_and_offline_never_needs_a_registry() {
    let temp = fixture();
    let dir = temp.path();
    let app = &dir.join("app");
    let lock = app.join("shiki.lock");
    invoke(app, &["run", "--locked"], false);
    invoke(app, &["run", "--offline"], false);
    invoke(app, &["run", "src/main.shiki", "--locked"], false);
    invoke(app, &["lock", "--offline"], false);
    invoke(app, &["sbom"], false);
    invoke(dir, &["publish", "numbers", "--registry", "store"], false);
    run(app, LOCK);
    let bytes = fs::read(&lock).unwrap();
    run(app, LOCK);
    assert_eq!(fs::read(&lock).unwrap(), bytes);
    assert!(!String::from_utf8_lossy(&bytes).contains(dir.to_str().unwrap()));
    for version in ["0.2.0", "0.1.2-alpha", "0.1.1"] {
        fs::write(
            dir.join("numbers/shiki.toml"),
            format!("[package]\nname='numbers'\nversion='{version}'\nlicense='MIT'"),
        )
        .unwrap();
        fs::write(
            dir.join("numbers/src/lib.shiki"),
            "pub fn double(n: Int) -> Int { n+n+1 }\nfn log() effects { Console } { println(1) }",
        )
        .unwrap();
        run(dir, &["publish", "numbers", "--registry", "store"]);
    }
    fs::remove_dir_all(app.join(".shiki")).unwrap();
    invoke(app, &["run", "--offline", "--registry", "../store"], false);
    assert_eq!(
        run(app, &["run", "--locked", "--registry", "../store"]).stdout,
        b"42\n"
    );
    assert_eq!(fs::read(&lock).unwrap(), bytes);
    assert!(String::from_utf8_lossy(&run(app, LOCK).stderr).contains("Console"));
    fs::rename(dir.join("store"), dir.join("hidden")).unwrap();
    assert_eq!(run(app, &["run", "--offline"]).stdout, b"43\n");
    assert_eq!(run(app, &["run"]).stdout, b"43\n");
    let bom = json_out(run(app, &["sbom", "--offline"]));
    assert_eq!(bom["bomFormat"], "CycloneDX");
    let c = &bom["components"][0];
    assert_eq!(c["version"], "0.1.1");
    assert_eq!(c["licenses"][0]["license"]["name"], "MIT");
    assert_eq!(c["hashes"][0]["content"].as_str().unwrap().len(), 64);
    assert_eq!(bom["dependencies"][0]["dependsOn"], json!(["pkg-1"]));
}
#[test]
fn tampering_fails_closed_and_cannot_overwrite_the_lock() {
    let temp = fixture();
    let dir = temp.path();
    let app = &dir.join("app");
    run(app, LOCK);
    let lock = app.join("shiki.lock");
    let original = fs::read(&lock).unwrap();
    let mut pins: Value = serde_json::from_slice(&original).unwrap();
    let cache = app.join(".shiki/cache").join(format!(
        "{}.json",
        pins["packages"][1]["sha256"].as_str().unwrap()
    ));
    fs::write(&cache, b"{}").unwrap();
    for cmd in ["run", "profile", "sbom", "check", "test", "build", "prove"] {
        let out = invoke(app, &[cmd, "--offline", "--format=json"], false);
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], "SHK-I004");
        assert!(err["message"].as_str().unwrap().contains("SHA-256"));
    }
    fs::remove_file(cache).unwrap();
    let registry = dir.join("store/numbers/0.1.0.json");
    let bytes = fs::read_to_string(&registry).unwrap();
    fs::write(&registry, bytes.replace("n * 2", "n * 3")).unwrap();
    invoke(app, &["check", "--locked", "--registry", "../store"], false);
    invoke(app, LOCK, false);
    assert_eq!(fs::read(&lock).unwrap(), original);
    pins["packages"][1]["sha256"] = json!("../../fake");
    fs::write(&lock, pins.to_string()).unwrap();
    invoke(app, &["check", "--locked", "--registry", "../store"], false);
}
#[test]
fn path_sources_and_registry_diamonds_share_verified_snapshots() {
    let temp = fixture();
    let dir = temp.path();
    let app = &dir.join("app");
    run(dir, &["new", "wrapper", "--lib"]);
    run(
        &dir.join("wrapper"),
        &[
            "add",
            "numbers",
            "--version",
            "0.1",
            "--registry",
            "../store",
        ],
    );
    fs::write(
        dir.join("wrapper/src/lib.shiki"),
        "import numbers\npub fn f() -> Int { numbers.double(10) }",
    )
    .unwrap();
    run(dir, &["publish", "wrapper", "--registry", "store"]);
    let added = run(
        app,
        &[
            "add",
            "wrapper",
            "--version",
            "=0.1.0",
            "--registry",
            "../store",
        ],
    );
    assert_eq!(added.stdout, b"Added wrapper (registry, version =0.1.0)\n");
    run(app, &["add", "other", "--path", "../wrapper"]);
    fs::write(app.join("src/main.shiki"),"import wrapper\nimport other\nfn main() effects { Console } { println(wrapper.f()+other.f()) }").unwrap();
    run(app, LOCK);
    assert_eq!(run(app, &["run", "--locked"]).stdout, b"40\n");
    // The test in the dependency `numbers` is not one of this package (#1134).
    assert_eq!(
        run(app, &["test", "--offline"]).stderr,
        b"no tests found; mark a function with @test\n"
    );
    let bom = json_out(run(app, &["sbom"]));
    assert_eq!(bom["components"].as_array().unwrap().len(), 3);
    for i in [2, 3] {
        assert_eq!(bom["dependencies"][i]["dependsOn"], json!(["pkg-1"]));
    }
    fs::write(dir.join("wrapper/src/extra.shiki"), "fn a() {}").unwrap();
    invoke(app, &["check", "--locked"], false);
    invoke(app, &["check", "--offline"], false);
    run(app, LOCK);
    fs::write(app.join("src/main.shiki"), "fn main() {}").unwrap();
    run(app, &["run", "--offline"]);
    // `remove` refreshes the existing lock, keeping the registry pins.
    let pinned = fs::read_to_string(app.join("shiki.lock")).unwrap();
    assert_eq!(run(app, &["remove", "other"]).stdout, b"Removed other\n");
    run(app, &["run", "--locked"]);
    let relocked = fs::read_to_string(app.join("shiki.lock")).unwrap();
    assert_ne!(relocked, pinned);
    run(app, LOCK);
    assert_eq!(
        fs::read_to_string(app.join("shiki.lock")).unwrap(),
        relocked
    );
}
#[test]
fn refuses_unsafe_registry_inputs() {
    let temp = fixture();
    let dir = temp.path();
    let app = &dir.join("app");
    let file = dir.join("store/numbers/0.1.0.json");
    let contents = fs::read_to_string(&file).unwrap();
    for invalid in [
        contents.replace("numbers", "impostor"),
        contents.replace(
            "[dependencies]",
            "[dependencies]\\nother = { path='../app' }",
        ),
        contents.replace("lib.shiki", "../lib.shiki"),
        contents.replace("[dependencies]", "[dependencies]\\nnumbers = '0.1'"),
    ] {
        fs::write(&file, invalid).unwrap();
        invoke(app, LOCK, false);
        assert!(!app.join("shiki.lock").exists());
    }
    let manifest = app.join("shiki.toml");
    fs::write(manifest,"[package]\nname='app'\nversion='0.1.0'\n[dependencies]\nnumbers={ package='../outside',version='0.1' }").unwrap();
    invoke(app, LOCK, false);
    #[cfg(unix)]
    {
        let lib = dir.join("numbers");
        std::os::unix::fs::symlink(lib.join("src/lib.shiki"), lib.join("src/leak.shiki")).unwrap();
        invoke(dir, &["publish", "numbers", "--registry", "other"], false);
        assert!(!dir.join("other").exists());
    }
}
#[test]
fn profile_counts_recursion_and_joined_tasks_without_emitting_values() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("main.shiki"),
        r#"
fn rec(n: Int) -> Int { if n == 0 { 0 } else { rec(n-1) } }
async fn work() -> Int effects { Async } { rec(2) }
async fn main() effects { Async, Console } {
    println("private string")
    println(await Task.join(work(),work()))
}"#,
    )
    .unwrap();
    let report = json_out(run(dir, &["profile", "main.shiki", "--format", "json"]));
    assert!(!report.to_string().contains("private string"));
    assert_eq!(
        report["stdoutBytes"],
        run(dir, &["run", "main.shiki"]).stdout.len()
    );
    let rows = report["functions"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for phase in ["load", "check", "run"] {
        let measured = &report["allocations"][phase];
        assert!(measured["count"].as_u64().unwrap() > 0);
        assert!(measured["bytes"].as_u64().unwrap() >= measured["count"].as_u64().unwrap());
    }
    for (name, calls) in [("rec", 6), ("work", 2), ("main", 1)] {
        let row = rows.iter().find(|r| r["name"] == name).unwrap();
        assert_eq!(row["calls"], calls);
        assert!(row["inclusiveNs"].is_u64());
        assert!(row["intervalAllocations"]["count"].as_u64().unwrap() > 0);
        assert!(row["intervalAllocations"]["bytes"].as_u64().unwrap() > 0);
    }
}

#[test]
fn offline_backend_conformance_and_abi() {
    let temp = fixture();
    let dir = temp.path();
    let app = &dir.join("app");
    run(app, LOCK);
    fs::remove_dir_all(dir.join("store")).unwrap();
    let abi = json_out(run(app, &["abi"]));
    let expected = run(app, &["run", "--offline"]);
    for target in ["wasm", "native"] {
        let actual = run(app, &["run", "--target", target, "--offline"]);
        assert_eq!(actual.stdout, expected.stdout);
        let args = [
            "build",
            "--target",
            target,
            "--offline",
            "--format=json",
            "-o",
            "binary",
        ];
        let record = run(app, &args).stdout;
        let binary = fs::read(app.join("binary")).unwrap();
        assert_eq!(record, run(app, &args).stdout, "{target} metadata");
        assert_eq!(
            binary,
            fs::read(app.join("binary")).unwrap(),
            "{target} artifact"
        );
        let mut meta: serde_json::Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(meta["abiVersion"], abi["abiVersion"]);
        assert_eq!(meta["target"], abi["targets"][target]);
        let path = app.join("record.json");
        let verify = ["abi", "binary", "--metadata", "record.json"];
        fs::write(&path, &record).unwrap();
        assert_eq!(json_out(run(app, &verify)), meta);
        meta["abiVersion"] = json!(99);
        fs::write(&path, meta.to_string()).unwrap();
        invoke(app, &verify, false);
        fs::write(&path, &record).unwrap();
        fs::write(app.join("binary"), "changed").unwrap();
        invoke(app, &verify, false);
    }
}

#[test]
fn reverse_mode_evaluates_the_loss_once_for_all_parameters() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"
fn loss(p: Array[F64]) -> F64 { p[0] * p[1] + p[2] * p[2] }
fn main() { assert [2.0,3.0,4.0].value_and_grad(loss) == Ok((22.0, [3.0,2.0,8.0])) }
"#,
    )
    .unwrap();
    let report = json_out(run(dir, &["profile", "main.shiki", "--format", "json"]));
    let rows = report["functions"].as_array().unwrap();
    assert_eq!(
        rows.iter().find(|r| r["name"] == "loss").unwrap()["calls"],
        1
    );
}

#[test]
fn signed_remote_mirror_binds_origin_identity_and_content_before_import() {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let temp = fixture();
    let dir = temp.path();
    let original = fs::read(dir.join("store/numbers/0.1.0.json")).unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
    let public = key
        .public_key()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let target = dir.join("verified/numbers/0.1.0.json");
    let mirror = |base: &str, key: &str, ok| {
        invoke(
            dir,
            &[
                "mirror",
                base,
                "numbers",
                "0.1.0",
                key,
                "--registry",
                "verified",
            ],
            ok,
        )
    };
    for bad in [
        "http://example.org/",
        "https://example.org",
        "https://user@example.org/",
        "https://example.org/?q",
        "file:///tmp/",
    ] {
        mirror(bad, &public, false);
    }
    mirror("https://example.org/", "invalid", false);
    invoke(
        dir,
        &[
            "mirror",
            "https://example.org/",
            "numbers",
            "0.1.0",
            &public,
            "--registry",
            "verified",
            "--offline",
        ],
        false,
    );
    for case in [
        "redirect",
        "short",
        "origin",
        "key",
        "digest",
        "identity",
        "valid",
        "repeat",
        "overwrite",
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}/v1/", listener.local_addr().unwrap());
        let signed_base = if case == "origin" {
            "https://example.org/"
        } else {
            &base
        };
        let content = String::from_utf8(original.clone()).unwrap();
        let bytes = match case {
            "identity" => content.replace("numbers", "invalid").into_bytes(),
            "overwrite" => content.replace("n * 2", "n * 3").into_bytes(),
            _ => original.clone(),
        };
        let hash = format!(
            "{:x}",
            Sha256::digest(if case == "digest" { &[][..] } else { &bytes })
        );
        let sig = key
            .sign(format!("shiki-mirror-v1\n{signed_base}\nnumbers\n0.1.0\n{hash}\n").as_bytes());
        let server = std::thread::spawn(move || {
            for (ext, body) in [("sig", sig.as_ref()), ("json", &bytes[..])] {
                listener.set_nonblocking(true).unwrap();
                let start = std::time::Instant::now();
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && start.elapsed().as_secs() < 15 =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(e) => panic!("registry fixture {case} expected {ext}: {e}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines();
                assert_eq!(
                    lines.next().unwrap().unwrap(),
                    format!("GET /v1/numbers/0.1.0.{ext} HTTP/1.1")
                );
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                if case == "redirect" {
                    write!(stream,"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    break;
                }
                let body = if case == "short" { &body[..63] } else { body };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
                if case == "short" {
                    break;
                }
            }
        });
        let wrong = "00".repeat(32);
        let ok = matches!(case, "valid" | "repeat");
        let out = if case == "repeat" {
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir)
                .env("SHIKI_REGISTRY", "verified")
                .args(["mirror", &base, "numbers", "0.1.0", &public])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            out
        } else {
            mirror(&base, if case == "key" { &wrong } else { &public }, ok)
        };
        if ok {
            let receipt = json_out(out);
            assert_eq!(receipt["registry"], base);
            assert_eq!(receipt["sha256"], hash);
            assert_eq!(receipt["ed25519"], public);
        }
        if ok || case == "overwrite" {
            assert_eq!(fs::read(&target).unwrap(), original);
        } else {
            assert!(!target.exists());
        }
        server.join().unwrap();
    }
    let app = dir.join("app");
    run(&app, &["lock", "--registry", "../verified"]);
    fs::remove_dir_all(dir.join("verified")).unwrap();
    assert_eq!(run(&app, &["run", "--offline"]).stdout, b"42\n");
}

#[test]
fn profile_counts_more_allocation_traffic_for_a_loop_and_rejects_incomplete_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = dir.join("main.shiki");
    let profile = |end| {
        // The loop inlines the call as in a run, so only the text allocates.
        fs::write(&file,format!("fn step(n:Int)->Int {{ n+1 }} fn main() {{ let mut n=0\n let mut s=\"\"\n while n < {end} {{ n=step(n)\n s=s+\"x\" }} }}")).unwrap();
        json_out(run(dir, &["profile", "main.shiki"]))
    };
    let once = profile(1);
    let repeated = profile(128);
    for key in ["count", "bytes"] {
        let measure = |report: &Value| report["allocations"]["run"][key].as_u64().unwrap();
        assert!(measure(&repeated) > measure(&once));
    }
    for src in ["fn main() { assert false }", "fn main() { let n:Int=true }"] {
        fs::write(&file, src).unwrap();
        let out = invoke(dir, &["profile", "main.shiki"], false);
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn standalone_runners_keep_imports_without_the_project_or_toolchain() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = dir.join("src");
    fs::create_dir(&source).unwrap();
    fs::write(
        dir.join("shiki.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        source.join("loss.shiki"),
        "pub fn square(x: F64) -> F64 { x * x }",
    )
    .unwrap();
    fs::write(source.join("main.shiki"),"import loss\nfn main() effects { Console } { println(3.0.grad(fn(x: F64) { loss.square(x) })) }").unwrap();
    for (target, name) in [("native", "demo.exe"), ("wasm", "demo.wasm")] {
        run(dir, &["build", ".", "--target", target, "-o", name]);
    }
    fs::remove_dir_all(source).unwrap();
    fs::remove_file(dir.join("shiki.toml")).unwrap();
    let mut wasi = Command::new("wasmtime");
    wasi.arg("run").arg(dir.join("demo.wasm"));
    let native = Command::new(dir.join("demo.exe"));
    for mut cmd in [native, wasi] {
        let out = cmd
            .current_dir(dir)
            .env("CARGO", "/nonexistent/cargo")
            .env("RUSTC", "/nonexistent/rustc")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"Ok(6)\n");
        assert!(out.stderr.is_empty(), "{out:?}");
    }
}

#[test]
fn profile_loops_is_opt_in_and_attributes_nested_kernels() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let source = r#"fn kernels(n: Int) -> Int effects { Console } {
  let mut sum = 0
  for i in 0..<n { sum += i }; for y in 0..<n {
    for x in 0..<n { sum += x * y }
  }
  let mut k = 0
  while k < 4 {
    println("private " + k.to_string())
    k += 1
  }
  sum
}
fn main() effects { Console } { println(kernels(16)) }
"#;
    fs::write(dir.join("main.shiki"), source).unwrap();
    for args in [
        &["profile", "main.shiki"][..],
        &["profile", "--format=json", "main.shiki"],
    ] {
        let plain = json_out(run(dir, args));
        assert_eq!(plain["schemaVersion"], 1);
        assert_eq!(plain.as_object().unwrap().len(), 8);
        assert_eq!(plain["functions"][0].as_object().unwrap().len(), 6);
        assert!(plain.get("loops").is_none() && plain.get("loopProfile").is_none());
    }
    let report = json_out(run(
        dir,
        &["profile", "main.shiki", "--loops", "--format=json"],
    ));
    assert_eq!(
        report["stdoutBytes"],
        run(dir, &["run", "main.shiki"]).stdout.len()
    );
    assert!(!report.to_string().contains("private"));
    assert!(
        report["loopProfile"]["allocations"]
            .as_str()
            .unwrap()
            .contains("process-wide")
    );
    let rows = report["loops"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for (row, (snippet, entries, iterations, route)) in rows.iter().zip([
        ("for i in 0..<n { sum += i }", 1, 16, "packed"),
        (
            "for y in 0..<n {\n    for x in 0..<n { sum += x * y }\n  }",
            1,
            16,
            "packed",
        ),
        ("for x in 0..<n { sum += x * y }", 16, 256, "packed"),
        (
            "while k < 4 {\n    println(\"private \" + k.to_string())\n    k += 1\n  }",
            1,
            4,
            "tree_walk",
        ),
    ]) {
        let start = source.find(snippet).unwrap();
        let end = start + snippet.len();
        assert_eq!(row["function"], "kernels");
        assert_eq!(row["file"], "main.shiki");
        assert_eq!(row["startByte"], start);
        assert_eq!(row["endByte"], end);
        for (pos, line, column) in [(start, "line", "column"), (end, "endLine", "endColumn")] {
            assert_eq!(row[line], source[..pos].lines().count());
            assert_eq!(
                row[column],
                source[..pos].rsplit('\n').next().unwrap().chars().count() + 1
            );
        }
        assert_eq!(row["entries"], entries);
        assert_eq!(row["iterations"], iterations);
        assert_eq!(row["route"], route);
        assert_eq!(row["routeChangedByProfiling"], false);
        assert_eq!(row["kind"], snippet.split_whitespace().next().unwrap());
        let child_ns: u64 = rows
            .iter()
            .filter(|child| child["parentId"] == row["id"])
            .map(|child| child["inclusiveNs"].as_u64().unwrap())
            .sum();
        assert_eq!(
            row["inclusiveNs"],
            row["selfNs"].as_u64().unwrap() + child_ns
        );
    }
    assert!(rows[1]["parentId"].is_null());
    assert_eq!(rows[2]["parentId"], rows[1]["id"]);
    assert_eq!(rows[2]["depth"], 1);
    assert_eq!(
        rows[0]["intervalAllocations"],
        json!({"count": 0, "bytes": 0})
    );
    for field in ["count", "bytes"] {
        assert!(rows[3]["intervalAllocations"][field].as_u64().unwrap() > 0);
    }
    let text = String::from_utf8(run(dir, &["profile", "--loops", "main.shiki"]).stdout).unwrap();
    for token in [
        "kernels for packed",
        "kernels while tree_walk",
        "selfNs",
        "main.shiki:3:3",
    ] {
        assert!(text.contains(token), "{text}");
    }
    assert!(!text.contains("private"));
    invoke(dir, &["run", "main.shiki", "--loops"], false);
    invoke(dir, &["profile", "main.shiki", "--loops", "--loops"], false);
}

#[test]
fn profile_loops_keep_the_route_of_a_run() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    // A helper call stays packed (#1160). A recursive one is packed only in
    // a run, which compiles the whole function.
    let source = r#"fn helper(x: F64) -> F64 { x * x + 1.0 }
fn calls(a: Array[F64]) -> F64 {
  let mut s = 0.0
  for i in 0..<a.len() { s += helper(a[i]) }
  s
}
fn leaves(n: Int) -> Int {
  if n == 0 { return 1 }
  let mut s = 0
  for i in 0..<2 { s += leaves(n - 1) }
  s
}
fn main() effects { Console } { println((calls(Array.filled(50, 0.5)), leaves(3))) }
"#;
    fs::write(dir.join("main.shiki"), source).unwrap();
    let report = json_out(run(
        dir,
        &["profile", "main.shiki", "--loops", "--format=json"],
    ));
    let rows = report["loops"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (row, (function, route, changed)) in rows
        .iter()
        .zip([("calls", "packed", false), ("leaves", "tree_walk", true)])
    {
        assert_eq!(row["function"], function);
        assert_eq!(row["route"], route);
        assert_eq!(row["routeChangedByProfiling"], changed);
    }
    for (row, (name, calls, inlined)) in report["functions"].as_array().unwrap().iter().zip([
        ("helper", 50, json!(50)),
        ("calls", 1, Value::Null),
        ("leaves", 15, Value::Null),
        ("main", 1, Value::Null),
    ]) {
        assert_eq!(row["name"], name);
        assert_eq!(row["calls"], calls);
        assert_eq!(row["inlinedCalls"], inlined);
    }
    let text = String::from_utf8(run(dir, &["profile", "--loops", "main.shiki"]).stdout).unwrap();
    assert!(text.contains("calls for packed 1 50"), "{text}");
    assert!(text.contains("leaves for tree_walk* "), "{text}");
}

#[test]
fn profile_loop_trap_reports_the_program_error() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("main.shiki"),
        "fn main() { let mut s = 0\n for i in 0..<3 { s += 1 / i } }",
    )
    .unwrap();
    let plain = invoke(
        temp.path(),
        &["profile", "main.shiki", "--format=json"],
        false,
    );
    let loops = invoke(
        temp.path(),
        &["profile", "main.shiki", "--loops", "--format=json"],
        false,
    );
    assert_eq!(plain.status.code(), loops.status.code());
    assert_eq!(plain.stderr, loops.stderr);
    assert_eq!(plain.stdout, loops.stdout);
    assert!(
        format!(
            "{}{}",
            String::from_utf8_lossy(&loops.stderr),
            String::from_utf8_lossy(&loops.stdout)
        )
        .contains("zero")
    );
}

#[test]
fn profile_packed_loop_table_growth_does_not_count_as_user_allocation() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("main.shiki"),
        r#"
fn main() effects { Console } {
  let mut n = 0
  for x in 0..<8 {
    for i in 0..<2 { n += i }
    for i in 0..<2 { n += i }
    for i in 0..<2 { n += i }
    for i in 0..<2 { n += i }
    for i in 0..<2 { n += i }
  }
  println(n)
}
"#,
    )
    .unwrap();
    let report = json_out(run(
        temp.path(),
        &["profile", "main.shiki", "--loops", "--format=json"],
    ));
    let rows = report["loops"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for row in rows {
        assert_eq!(row["route"], "packed");
        assert_eq!(row["intervalAllocations"], json!({"count":0,"bytes":0}));
    }
}
