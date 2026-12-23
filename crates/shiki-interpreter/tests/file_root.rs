//! ADR 0068: one root for every file operation, and atomic replacement.
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;

fn run(dir: &std::path::Path, body: &str, grant: Value) -> Result<String, String> {
    let file = dir.join("host.json");
    std::fs::write(&file, grant.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap())?;
    let program = parse(&format!(
        "async fn main() effects {{ Async, Console, FileSystem }} {{\n{body}\n}}"
    ))
    .unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut out, &policy)
        .unwrap();
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn every_operation_resolves_the_same_relative_path() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("work")).unwrap();
    let all = json!({"files": {"root": "work", "allow": ["read", "create", "modify"]}});
    // The pattern that failed with separate roots: check, remove, write again.
    let out = run(
        tmp.path(),
        r#"println(await Fs.exists("sum.csv"))
println(await Fs.write_text("sum.csv", "a"))
println(await Fs.exists("sum.csv"))
println((await Fs.write_text("sum.csv", "b")).is_err())
println(await Fs.replace_text("sum.csv", "c"))
println(await Fs.read_text("sum.csv"))
println(await Fs.append_text("sum.csv", "d"))
println(await Fs.remove("sum.csv"))
println(await Fs.exists("sum.csv"))
println(await Fs.replace_bytes("new.bin", [1, 2, 255]))
println(await Fs.read_bytes("new.bin"))"#,
        all,
    )
    .unwrap();
    assert_eq!(
        out,
        "Ok(false)\nOk(())\nOk(true)\ntrue\nOk(())\nOk(\"c\")\nOk(())\nOk(())\nOk(false)\nOk(())\nOk([1, 2, 255])\n"
    );
    // No temporary files are left behind.
    let names: Vec<_> = std::fs::read_dir(tmp.path().join("work"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["new.bin"]);
}

/// ADR 0358: a trailing `/` or `/.` asks for a directory on every host.
#[test]
fn a_trailing_slash_asks_for_a_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir_all(work.join("d")).unwrap();
    std::fs::write(work.join("f"), "f").unwrap();
    std::fs::write(work.join("d/g"), "g").unwrap();
    let all = json!({"files": {"root": "work", "allow": ["read", "create", "modify"]}});
    let out = run(
        tmp.path(),
        r#"for p in ["f/", "f//", "f/.", "d/g/"] {
  println(await Fs.exists(p))
  println((await Fs.metadata(p)).is_err())
  println(await Fs.read_text(p))
  println(await Fs.append_text(p, "x"))
}
for p in ["d", "d/", "d//", "d/."] {
  println((await Fs.exists(p), (await Fs.metadata(p)).unwrap().kind, await Fs.list(p)))
}
println((await Fs.exists("none/"), await Fs.exists("none/x/")))
println(await Fs.remove("f/"))
println(await Fs.rename("f", "new/"))
println(await Fs.rename("f", "none/x/"))
println(await Fs.create_dir("e"))
println(await Fs.remove("e/"))
println((await Fs.exists("e"), await Fs.read_text("f")))"#,
        all.clone(),
    )
    .unwrap();
    let mut expected = String::new();
    for p in ["f/", "f//", "f/.", "d/g/"] {
        let refused = format!("Err(\"not a directory: {p}\")\n");
        expected += &format!("{refused}true\n{refused}{refused}");
    }
    expected += &"(Ok(true), \"directory\", Ok([\"g\"]))\n".repeat(4);
    expected += "(Ok(false), Ok(false))\nErr(\"not a directory: f/\")\n";
    expected += "Err(\"not a directory: f\")\nErr(\"file not found: f\")\n";
    expected += "Ok(())\nOk(())\n(Ok(false), Ok(\"f\"))\n";
    assert_eq!(out, expected);

    #[cfg(unix)]
    {
        for (from, to) in [("d", "ld"), ("f", "lf"), ("gone", "dangling")] {
            std::os::unix::fs::symlink(from, work.join(to)).unwrap();
        }
        let out = run(
            tmp.path(),
            r#"println(((await Fs.metadata("ld")).unwrap().kind, (await Fs.metadata("ld/")).unwrap().kind))
println((await Fs.exists("lf"), await Fs.exists("lf/")))
println((await Fs.exists("dangling"), await Fs.exists("dangling/")))"#,
            all,
        )
        .unwrap();
        assert_eq!(
            out,
            "(\"symlink\", \"directory\")\n(Ok(true), Err(\"not a directory: lf/\"))\n(Ok(true), Ok(false))\n"
        );
    }
}

#[test]
fn permissions_are_separate_within_one_root() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("kept"), "original").unwrap();
    let ops = r#"println(await Fs.read_text("kept"))
println(await Fs.write_text("fresh", "x"))
println(await Fs.replace_text("kept", "changed"))
println(await Fs.replace_text("missing", "x"))
println(await Fs.remove("fresh"))"#;
    let read = run(
        tmp.path(),
        ops,
        json!({"files": {"root": "work", "allow": ["read"]}}),
    )
    .unwrap();
    assert_eq!(read.lines().next(), Some("Ok(\"original\")"));
    assert_eq!(read.matches("permission denied").count(), 4, "{read}");
    // modify alone may replace an existing file but not create one.
    let modify = run(
        tmp.path(),
        ops,
        json!({"files": {"root": "work", "allow": ["modify"]}}),
    )
    .unwrap();
    assert_eq!(
        modify,
        "Err(\"permission denied: Fs.read_text\")\nErr(\"permission denied: Fs.write_text\")\nOk(())\nErr(\"permission denied: Fs.replace_text\")\nErr(\"file not found: fresh\")\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("kept")).unwrap(),
        "changed"
    );
    // Paths still cannot leave the root.
    let escape = run(
        tmp.path(),
        r#"println(await Fs.replace_text("../outside", "x"))
println(await Fs.replace_text(".", "x"))"#,
        json!({"files": {"root": "work", "allow": ["read", "create", "modify"]}}),
    )
    .unwrap();
    assert_eq!(escape.matches("Err(").count(), 2, "{escape}");
    assert!(!tmp.path().join("outside").exists());
}

#[test]
fn replacement_respects_the_size_limit_and_keeps_the_original() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("data"), "original").unwrap();
    let out = run(
        tmp.path(),
        r#"println(await Fs.replace_text("data", "0123456789"))"#,
        json!({"files": {"root": "work", "allow": ["modify"]}, "file_limit": 4194304}),
    )
    .unwrap();
    assert_eq!(out, "Ok(())\n");
    let big = "x".repeat(5 * 1024 * 1024);
    let out = run(
        tmp.path(),
        &format!(r#"println((await Fs.replace_text("data", "{big}")).is_err())"#),
        json!({"files": {"root": "work", "allow": ["modify"]}}),
    )
    .unwrap();
    assert_eq!(out, "true\n");
    assert_eq!(
        std::fs::read_to_string(work.join("data")).unwrap(),
        "0123456789"
    );
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 1);
}

#[test]
fn policy_rejects_mixed_or_invalid_file_grants() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("work")).unwrap();
    let load = |grant: Value| run(tmp.path(), "println(1)", grant);
    assert!(
        load(json!({"files": {"root": "work", "allow": ["read"]}, "read_root": "work"}))
            .unwrap_err()
            .contains("cannot be combined")
    );
    assert!(
        load(json!({"files": {"root": "work", "allow": []}}))
            .unwrap_err()
            .contains("at least one")
    );
    assert!(
        load(json!({"files": {"root": "work", "allow": ["write"]}}))
            .unwrap_err()
            .contains("unknown file permission")
    );
    assert!(
        load(json!({"files": {"root": "work", "allow": ["read", "read"]}}))
            .unwrap_err()
            .contains("duplicate")
    );
    assert!(load(json!({"files": {"root": "work"}})).is_err());
    assert!(load(json!({"files": {"root": "missing", "allow": ["read"]}})).is_err());
    // Legacy roots keep working; replace needs an existing file under modify_root.
    std::fs::write(tmp.path().join("work/old"), "1").unwrap();
    let legacy = run(
        tmp.path(),
        r#"println(await Fs.replace_text("old", "2"))
println(await Fs.replace_text("absent", "2"))"#,
        json!({"modify_root": "work", "create_root": "work"}),
    )
    .unwrap();
    assert_eq!(
        legacy,
        "Ok(())\nErr(\"permission denied: Fs.replace_text\")\n"
    );
}
