//! ADR 0309. Build once with the bootstrap profile and exercise the resulting
//! native Stage 2, including its dynamically linked compiler host.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}
fn session(exe: &Path) -> Vec<Value> {
    let mut child = Command::new(exe)
        .args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for mut msg in [
        json!({"method":"initialize","id":1,"params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"shutdown","id":2,"params":null}),
        json!({"method":"exit"}),
    ] {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    drop(input);
    let output = success(child.wait_with_output().unwrap());
    let mut data = std::str::from_utf8(&output.stdout).unwrap();
    let mut ids = vec![];
    while !data.is_empty() {
        let (header, rest) = data.split_once("\r\n\r\n").unwrap();
        let (body, next) = rest.split_at(header.split_once(": ").unwrap().1.parse().unwrap());
        let reply: Value = serde_json::from_str(body).unwrap();
        assert!(reply.get("result").is_some(), "{reply}");
        ids.push(reply["id"].clone());
        data = next;
    }
    ids
}

#[test]
fn unified_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let s1 = dir.join("stage1.exe");
    stage1::build(&s1);
    let rust = Path::new(RUST);
    let host = rust.parent().unwrap().join(if cfg!(target_os = "macos") {
        "libshiki_compiler.dylib"
    } else if cfg!(windows) {
        "shiki_compiler.dll.lib"
    } else {
        "libshiki_compiler.so"
    });
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stage = dir.join("stage2/app.exe");
    success(
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .current_dir(root)
            .args(["scripts/selfhost_determinism.py", "capture"])
            .arg(s1)
            .arg("compiler/main.shiki")
            .arg(stage.parent().unwrap())
            .arg("--compiler-host")
            .arg(host)
            .output()
            .unwrap(),
    );
    let run = |exe: &Path, args: &[&str]| {
        Command::new(exe)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    let pair = |args: &[&str], code: i32| {
        let a = run(rust, args);
        let b = run(&stage, args);
        assert_eq!(a.status.code(), Some(code), "Rust {args:?}: {a:?}");
        assert_eq!(b.status.code(), Some(code), "Stage 2 {args:?}: {b:?}");
        (a, b)
    };
    let same = |args: &[&str], code| {
        let (a, b) = pair(args, code);
        assert_eq!(a.stdout, b.stdout, "{args:?}: {a:?} {b:?}");
        assert_eq!(a.stderr, b.stderr, "{args:?}: {a:?} {b:?}");
    };
    same(&["--version"], 0);
    pair(&["--help"], 0);
    same(&["build", "main.shiki", "--target", "jit"], 2);
    let main = dir.join("main.shiki");
    fs::write(&main, "fn main() effects { Console } { println(42) }\n").unwrap();
    same(&["check", "main.shiki"], 0);
    for target in ["native", "jit", "js", "wasm-gc", "wasm"] {
        if target == "wasm"
            && (!Command::new("wasmtime")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
                || !Command::new("rustc")
                    .args(["--print", "target-libdir", "--target", "wasm32-wasip1"])
                    .output()
                    .is_ok_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_dir()))
        {
            continue;
        }
        same(&["run", "main.shiki", "--target", target], 0);
        if target == "jit" {
            continue;
        }
        let name = match target {
            "native" => "out.exe",
            "js" => "out.js",
            _ => "out.wasm",
        };
        let mut reference = None;
        for exe in [rust, &stage] {
            success(run(
                exe,
                &["build", "main.shiki", "--target", target, "-o", name],
            ));
            let bytes = fs::read(dir.join(name)).unwrap();
            if target == "js" {
                assert!(bytes.ends_with(b"//# sourceMappingURL=out.js.map\n"));
                let map: Value =
                    serde_json::from_slice(&fs::read(dir.join("out.js.map")).unwrap()).unwrap();
                assert_eq!(map["version"], 3);
                assert_eq!(map["file"], name);
                if let Some((expected, mapping)) = reference.take() {
                    assert!(bytes == expected, "ESM differs");
                    assert_eq!(map, mapping);
                } else {
                    reference = Some((bytes, map));
                }
                fs::remove_file(dir.join("out.js.map")).unwrap();
            } else if target == "native" {
                assert_eq!(success(run(&dir.join(name), &[])).stdout, b"42\n");
            } else {
                assert!(bytes.starts_with(b"\0asm"));
            }
            fs::remove_file(dir.join(name)).unwrap();
        }
    }
    fs::write(&main, "fn main() { let s = \"日本😀\"; let a: Int = true }").unwrap();
    for action in ["check", "build", "run", "prove"] {
        same(&[action, "main.shiki", "--format=json"], 1);
    }
    fs::write(dir.join("invalid.json"), "{").unwrap();
    for action in ["test", "run"] {
        let out = run(&stage, &[action, "main.shiki", "--policy=invalid.json"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-I005"));
    }
    fs::write(&main,"import helper\nfn main() { assert helper.x() == 1 }\n@test fn works() {}\n@bench fn speed() {}\n").unwrap();
    fs::write(
        dir.join("helper.shiki"),
        "module helper\npub fn x() -> Int { 1 }\n",
    )
    .unwrap();
    same(&["check", "main.shiki"], 0);
    pair(&["test", "main.shiki"], 0);
    pair(
        &["bench", "main.shiki", "--iterations", "1", "--warmup", "0"],
        0,
    );
    success(run(rust, &["fmt", "main.shiki"]));
    pair(&["fmt", "--check", "main.shiki"], 0);
    for exe in [rust, &stage] {
        assert_eq!(session(exe), vec![json!(1), json!(2)]);
    }
    for name in ["app", "dep", "leaf"] {
        fs::create_dir_all(dir.join(name).join("src")).unwrap();
        let deps = match name {
            "app" => "dep = { path = \"../dep\" }",
            "dep" => "leaf = { path = \"../leaf\" }",
            _ => "",
        };
        fs::write(dir.join(name).join("shiki.toml"),format!("[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2026\"\n[dependencies]\n{deps}\n")).unwrap();
    }
    fs::write(
        dir.join("app/src/main.shiki"),
        "import dep\nfn main() effects { Console } { println(dep.x()) }",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/cases.shiki"),
        "module cases\nimport dep\n@test fn linked() { assert dep.x() == 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/lib.shiki"),
        "import leaf\npub fn x() -> Int { leaf.y() }",
    )
    .unwrap();
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 7 }").unwrap();
    success(
        Command::new(rust)
            .current_dir(dir.join("app"))
            .arg("lock")
            .output()
            .unwrap(),
    );
    same(&["check", "app", "--locked"], 0);
    pair(&["test", "app", "--locked"], 0);
    assert_eq!(
        success(run(&stage, &["run", "app/shiki.toml", "--locked"])).stdout,
        b"7\n"
    );
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 9 }").unwrap();
    pair(&["check", "app", "--locked"], 1);
    fs::remove_file(dir.join("app/shiki.lock")).unwrap();
    pair(&["check", "app", "--locked"], 1);
    let leaf = dir.join("leaf/shiki.toml");
    let manifest = fs::read_to_string(&leaf).unwrap();
    fs::write(&leaf, format!("{manifest}app = {{ path = \"../app\" }}\n")).unwrap();
    pair(&["check", "app"], 1);
    fs::write(&leaf, "[package").unwrap();
    pair(&["check", "app"], 1);
    if Command::new("z3").arg("-version").output().is_ok() {
        for (body, code) in [("x+1", 0), ("x", 1)] {
            fs::write(
                &main,
                format!("fn inc(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{{{body}}}"),
            )
            .unwrap();
            same(&["prove", "main.shiki"], code);
            same(&["prove", "main.shiki", "--format", "json"], code);
        }
    }
}
