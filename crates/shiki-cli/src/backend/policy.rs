use std::{fs, path::Path};
/// Check a policy for `shiki run --target native` or `wasm`: the
/// interpreter's own validation, and only the fields of file access
/// (ADR 0183, native only), the random grant (ADR 0188) and the environment
/// variables (ADR 0209, native only), timeouts and C imports (native only).
/// The Stage 2 native runtime also handles an explicit clock grant.
pub fn native_policy(path: &str, target: &str) -> Result<(), String> {
    let fields: &[&str] = if target == "wasm" {
        &["random", "clock"]
    } else {
        &[
            "files",
            "read_root",
            "create_root",
            "modify_root",
            "file_limit",
            "random",
            "environment",
            "timeout_ms",
            "c_functions",
        ]
    };
    let what = if Path::new(path).is_file() {
        "invalid policy"
    } else {
        "cannot read policy"
    };
    shiki_interpreter::Policy::load(path).map_err(|e| format!("{what}: {e}"))?;
    let bytes = fs::read(path).map_err(|e| format!("{what}: {e}"))?;
    let policy: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| format!("{what}: {e}"))?;
    // Only the Stage 2 user runtime honors an explicit native clock grant.
    match policy.keys().find(|key| {
        !fields.contains(&key.as_str()) && !(target == "native-core" && key.as_str() == "clock")
    }) {
        Some(key) if target == "wasm" => Err(format!(
            "invalid policy: WASM programs take only random and clock, not {key}"
        )),
        Some(key) => {
            let clock = if target == "native-core" {
                "clock, "
            } else {
                ""
            };
            Err(format!(
                "invalid policy: native programs take only files, read_root, create_root, modify_root, file_limit, {clock}random, environment, timeout_ms and c_functions, not {key}"
            ))
        }
        None => Ok(()),
    }
}
