use std::{fs, path::Path};
/// Check a policy for `shiki run --target native` or `wasm`: the
/// interpreter's own validation, and only the fields of file access
/// (ADR 0183, native only), the random grant (ADR 0188) and the environment
/// variables (ADR 0209, native only), timeouts and C imports (native only).
/// The Stage 2 native runtime takes the grants of its other host operations
/// too (ADR 0349).
pub fn native_policy(path: &str, target: &str) -> Result<(), String> {
    // Only the Stage 2 user runtime honors an explicit native clock grant,
    // child processes, host facts, signals, and the protocol, database and
    // device grants (ADR 0349).
    let core = target == "native-core";
    let fields: &[&str] = if target == "wasm" {
        &["random", "clock"]
    } else if core {
        &[
            "files",
            "read_root",
            "create_root",
            "modify_root",
            "file_limit",
            "clock",
            "random",
            "environment",
            "system",
            "signals",
            "processes",
            "spawns",
            "starts",
            "receive_limit",
            "network",
            "https_hosts",
            "listen",
            "http_clients",
            "tcp_listen",
            "tls",
            "tls_listen",
            "dns",
            "udp",
            "body_limit",
            "stream_limit",
            "idle_timeout_ms",
            "http_max_connections",
            "http_max_h2_streams",
            "http_max_handlers",
            "http_response_timeout_ms",
            "sqlite",
            "database",
            "databases",
            "http3",
            "webrtc",
            "smtp",
            "serial_ports",
            "event_store",
            "ai",
            "ai_embed",
            "ai_rerank",
            "ai_stream",
            "ai_tools",
            "timeout_ms",
            "c_functions",
        ]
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
    match policy.keys().find(|key| !fields.contains(&key.as_str())) {
        Some(key) => {
            let programs = if target == "wasm" { "WASM" } else { "native" };
            let (last, rest) = fields.split_last().unwrap();
            Err(format!(
                "invalid policy: {programs} programs take only {} and {last}, not {key}",
                rest.join(", ")
            ))
        }
        None => Ok(()),
    }
}
