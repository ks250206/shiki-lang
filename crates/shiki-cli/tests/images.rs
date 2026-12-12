use std::{fs, process::Command};

#[test]
fn bytes_follow_the_existing_roots_and_never_replace_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("in")).unwrap();
    fs::create_dir(root.join("out")).unwrap();
    fs::write(
        root.join("policy.json"),
        r#"{"read_root":"in","create_root":"out"}"#,
    )
    .unwrap();
    let run = |source: &str, policy: bool| {
        fs::write(root.join("main.shiki"), source).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(root).args(["run", "main.shiki"]);
        if policy {
            cmd.args(["--policy", "policy.json"]);
        }
        cmd.output().unwrap()
    };
    let generate = r#"
import std.image as img
async fn main() -> Result[Unit,String] effects { Async, FileSystem } {
  let rgb = img.rgb(1,1,[5,10,15])?
  await Fs.write_bytes("test.jpg",img.jpeg(rgb)?)
}
"#;
    assert!(!run(generate, false).status.success());
    let out = run(generate, true);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!run(generate, true).status.success());
    assert!(
        !run(&generate.replace("test.jpg", "../outside"), true)
            .status
            .success()
    );
    assert!(
        !run(
            &generate
                .replace("img.jpeg(rgb)?", "[256] ")
                .replace("test.jpg", "bad"),
            true
        )
        .status
        .success()
    );
    assert!(!root.join("out/bad").exists());
    fs::rename(root.join("out/test.jpg"), root.join("in/from.jpg")).unwrap();
    let thumbnail = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/thumbnail.shiki"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root)
        .args([
            "run",
            thumbnail,
            "--policy",
            "policy.json",
            "--",
            "from.jpg",
            "to.png",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = fs::read(root.join("out/to.png")).unwrap();
    assert!(raw.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&raw[16..24], &[0, 0, 0, 32, 0, 0, 0, 32]);
    let missing = run(&generate.replace("Async, FileSystem", "Async"), true);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("SHK-E001"));
}
