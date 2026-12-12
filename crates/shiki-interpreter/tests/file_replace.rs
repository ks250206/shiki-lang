//! ADR 0068: Fs.replace_* keeps permissions and never touches files it did
//! not create. Kept in its own test binary so the temporary-name counter
//! starts at zero.
#![cfg(unix)]
use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::os::unix::fs::PermissionsExt;

#[test]
fn replacement_keeps_permissions_and_skips_stale_temporary_files() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    for (name, mode) in [("secret.txt", 0o600), ("run.sh", 0o750)] {
        std::fs::write(work.join(name), "old").unwrap();
        std::fs::set_permissions(work.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    }
    // Temporary files left by an earlier process whose PID was reused.
    let pid = std::process::id();
    let stale: Vec<_> = (0..8)
        .map(|serial| work.join(format!(".secret.txt.{pid}-{serial}.shiki-tmp")))
        .collect();
    for path in &stale {
        std::fs::write(path, "stale").unwrap();
    }
    let host = tmp.path().join("host.json");
    let grant = json!({"files": {"root": "work", "allow": ["read", "create", "modify"]}});
    std::fs::write(&host, grant.to_string()).unwrap();
    let policy = Policy::load(host.to_str().unwrap()).unwrap();
    let program = parse(
        r#"async fn main() effects { Async, Console, FileSystem } {
println(await Fs.replace_text("secret.txt", "new"))
println(await Fs.replace_text("run.sh", "echo"))
}"#,
    )
    .unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut out, &policy)
        .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "Ok(())\nOk(())\n");
    for (name, mode, text) in [("secret.txt", 0o600, "new"), ("run.sh", 0o750, "echo")] {
        let meta = std::fs::metadata(work.join(name)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, mode, "{name}");
        assert_eq!(std::fs::read_to_string(work.join(name)).unwrap(), text);
    }
    for path in &stale {
        assert_eq!(std::fs::read_to_string(path).unwrap(), "stale");
    }
}
