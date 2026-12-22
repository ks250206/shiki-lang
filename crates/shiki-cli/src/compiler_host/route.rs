//! The route record of one compiler process (ADR 0262).
//!
//! Stage 2, its host services and the host compiler all report here, so a
//! build that crosses between them still leaves one line. Recording only
//! observes: nothing outside this module may branch on [`enabled`].
//!
//! Native keeps the line it had before the event list was added. Builds with
//! `--target native` are reported by `native.rs`.
use serde_json::{Value, json};
use std::{io::Write, sync::Mutex};

#[derive(Default)]
struct State {
    events: Vec<Value>,
    /// The final route, waiting for the output it publishes.
    record: Option<Value>,
    written: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    events: Vec::new(),
    record: None,
    written: false,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Which side of the compiler observed an event.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum By {
    Stage2,
    Host,
}

impl By {
    fn name(self) -> &'static str {
        match self {
            Self::Stage2 => "stage2",
            Self::Host => "host",
        }
    }
}

fn path() -> Option<std::ffi::OsString> {
    std::env::var_os("SHIKI_PIPELINE_TRACE").filter(|p| !p.is_empty())
}

pub fn enabled() -> bool {
    path().is_some()
}

/// Append an event. Events after the line was written belong to no record.
pub fn note(event: &str, by: By, fields: Value) {
    if !enabled() {
        return;
    }
    let mut state = state();
    if state.written {
        return;
    }
    let mut row = json!({"event": event, "by": by.name()});
    if let (Some(row), Value::Object(fields)) = (row.as_object_mut(), fields) {
        row.extend(fields);
    }
    state.events.push(row);
}

/// Forget what a Stage 2 preflight check observed: it selects no route.
pub fn discard() {
    state().events.clear();
}

pub fn seen(event: &str) -> bool {
    state().events.iter().any(|e| e["event"] == event)
}

fn is_rejection(event: &Value) -> bool {
    event["feature"].is_string()
}

/// Whether the host has already said why its current attempt failed. The
/// same failure then reaches its caller as an ordinary diagnostic.
pub fn host_rejected() -> bool {
    state()
        .events
        .last()
        .is_some_and(|e| is_rejection(e) && e["by"] == "host")
}

/// The code of the rejection that is still waiting for a decision.
pub fn rejection() -> Option<String> {
    let state = state();
    let event = state.events.last().filter(|e| is_rejection(e))?;
    event["code"].as_str().map(str::to_owned)
}

/// The published file. It completes a build whose route is already decided.
pub fn output(by: By, artifact: &str, bytes: u64) {
    note("output", by, json!({"artifact": artifact, "bytes": bytes}));
    if state().record.is_some() {
        flush();
    }
}

/// Decide the route. The first decision wins. A build is written with its
/// output, or by [`flush`] when it publishes nothing. Everything else is
/// written now, before user code can end the process.
pub fn finish(
    stage2: Option<&str>,
    command: &str,
    target: &str,
    requested: &str,
    route: &str,
    reason: Option<&str>,
) {
    let published = {
        let mut state = state();
        if state.written || state.record.is_some() {
            return;
        }
        let mut record = json!({
            "schemaVersion": 1,
            "command": command,
            "target": target,
            "requestedPipeline": requested,
            "requestedRoute": requested,
            "actualRoute": route,
            "route": route,
            "reason": reason,
        });
        if target != "native" {
            let handed = state.events.iter().any(|e| e["event"] == "handoff");
            let direct = stage2.is_some();
            record["frontend"] = json!(if direct || handed { "stage2" } else { "stage0" });
            record["stage2"] = json!(stage2.unwrap_or(host_stage2()));
        }
        state.record = Some(record);
        state.events.iter().any(|e| e["event"] == "output")
    };
    if command != "build" || published {
        flush();
    }
}

/// Which Stage 2 compiler this process can use. `absent` marks a development
/// build: the host compiles everything, and its numbers must not be counted
/// as Stage 2 results.
fn host_stage2() -> &'static str {
    if std::env::var_os("SHIKI_STAGE2_BIN").is_some() {
        "external"
    } else if cfg!(shiki_embedded_stage2) {
        "embedded"
    } else {
        "absent"
    }
}

/// Write the decided route, once. A trace that cannot be written is skipped:
/// the harness requires the line, so its absence fails there and not in the
/// program's output.
pub fn flush() {
    let mut state = state();
    let Some(mut record) = state.record.take() else {
        return;
    };
    state.written = true;
    if record["target"] != "native" {
        // The top-level fields are those of a native record: why direct
        // generation was refused first, not why the last attempt was.
        if let Some(first) = state.events.iter().find(|e| is_rejection(e)) {
            for key in ["feature", "span", "line", "column"] {
                if let Some(value) = first.get(key) {
                    record[key] = value.clone();
                }
            }
        }
        record["events"] = json!(state.events);
    }
    let Some(path) = path() else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{record}");
    }
}

/// A separate Stage 2 process passes its events to the parent beside the
/// handoff marker. The caller ignores a failure, as a trace may not stop a build.
pub fn save(marker: &std::path::Path) -> std::io::Result<()> {
    let state = state();
    if state.events.is_empty() {
        return Ok(());
    }
    std::fs::write(
        marker.with_extension("events"),
        serde_json::to_vec(&state.events)?,
    )
}

///
/// The file is only an observation. If it is missing, unreadable or cut short,
/// the build goes on and its record lacks what Stage 2 saw.
pub fn load(marker: &std::path::Path) {
    let events = std::fs::read(marker.with_extension("events"))
        .ok()
        .and_then(|bytes| decode(&bytes));
    if let Some(events) = events {
        state().events.extend(events);
    }
}

fn decode(bytes: &[u8]) -> Option<Vec<Value>> {
    let events: Vec<Value> = serde_json::from_slice(bytes).ok()?;
    let valid = |e: &Value| e["event"].is_string() && e["by"].is_string();
    events.iter().all(valid).then_some(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_event_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("host-backend");
        let file = marker.with_extension("events");
        let good = br#"[{"event":"stage2_rejected","by":"stage2","feature":"x"}]"#;
        assert_eq!(decode(good).unwrap().len(), 1);
        for end in 0..good.len() {
            assert_eq!(decode(&good[..end]), None, "{end}");
        }
        for bad in [&b"{}"[..], b"[1]", b"[{}]", b"\xff\xfe", b"null"] {
            assert_eq!(decode(bad), None);
            std::fs::write(&file, bad).unwrap();
            load(&marker);
        }
        std::fs::remove_file(&file).unwrap();
        load(&marker);
        std::fs::create_dir(&file).unwrap();
        load(&marker);
        assert!(state().events.is_empty());
    }
}
