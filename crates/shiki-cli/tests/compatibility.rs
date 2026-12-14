use serde_json::{Value, json};
use std::{fs, process::Command};
use tempfile::tempdir;

fn command(args: &[&str], expected: i32) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .arg("--format=json")
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(expected),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(if expected == 0 {
        &result.stdout
    } else {
        &result.stderr
    })
    .unwrap()
}

#[test]
fn edition_snapshot_matches_the_parser_checker_and_runtime() {
    let stable: Value =
        serde_json::from_str(include_str!("../../../specification/edition-2026.json")).unwrap();
    let current = command(&["compat"], 0);
    assert_eq!(stable, current);
    assert_eq!(current["abiVersion"], command(&["abi"], 0)["abiVersion"]);
    for method in shiki_interpreter::prelude::METHODS {
        assert!(
            current["methods"]
                .as_object()
                .unwrap()
                .keys()
                .any(|name| name.split_once('.').unwrap().1 == *method),
            "{method}"
        );
    }
}

#[test]
fn baseline_comparison_is_directional_and_fails_closed() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("edition.json");
    let check = |base: &Value, exit| {
        fs::write(&path, base.to_string()).unwrap();
        command(&["compat", "--against", path.to_str().unwrap()], exit)
    };
    let mut base = command(&["compat"], 0);
    let mut older = base.clone();
    assert_eq!(
        older["operators"].as_object_mut().unwrap().remove("**"),
        Some(json!(14))
    );
    assert_eq!(check(&older, 0)["compatible"], true);
    older["operators"]["**"] = json!(13);
    assert_eq!(check(&older, 1)["code"], "SHK-B003");
    older["operators"]["**"] = json!(14);
    older["operators"].as_object_mut().unwrap().remove("*");
    assert_eq!(check(&older, 1)["code"], "SHK-B003");
    assert_eq!(check(&base, 0)["compatible"], true);
    base["methods"]
        .as_object_mut()
        .unwrap()
        .remove("String.get");
    assert_eq!(check(&base, 0)["compatible"], true);
    for (key, value) in [
        ("reserved", json!(["match"])),
        ("abiVersion", json!(4)),
        ("lockSchema", json!(2)),
        ("operators", json!({})),
        ("edition", json!("2027")),
    ] {
        let mut changed = base.clone();
        changed[key] = value;
        let d = check(&changed, 1);
        assert_eq!(d["code"], "SHK-B003");
        assert!(d["message"].as_str().unwrap().contains(key));
    }
    for name in ["Array[T].len", "Int.removed"] {
        let mut changed = base.clone();
        changed["methods"][name] = json!("fn() -> String");
        let d = check(&changed, 1);
        assert!(d["message"].as_str().unwrap().contains(name));
    }
    // The message says what changed, not only where.
    let mut changed = base.clone();
    changed["methods"]["Int.removed"] = json!("fn() -> String");
    changed["reserved"]
        .as_array_mut()
        .unwrap()
        .push(json!("zz_old"));
    let message = check(&changed, 1)["message"].as_str().unwrap().to_owned();
    assert!(message.contains("reserved (removed zz_old)"), "{message}");
    assert!(
        message.contains("methods.Int.removed (fn() -> String -> removed)"),
        "{message}"
    );
    assert_eq!(check(&json!({}), 1)["code"], "SHK-B003");
}
