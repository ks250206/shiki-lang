//! Thread-local JSON capture for workspace `--format json` batch execution.
//! Shared between the `shiki_compiler` library (`compiler_host::native`) and
//! the `shiki` CLI binary (`main`, `testing`, `interop`, `backend`) so every
//! build artifact, diagnostic, test summary, and captured output is aggregated
//! into a single valid JSON document without stdout/stderr leakage.
use serde_json::Value;
use std::cell::RefCell;

#[derive(Default)]
pub struct Capture {
    pub artifacts: Vec<Value>,
    pub diagnostics: Vec<Value>,
    pub test_summary: Option<Value>,
    pub test_output: Vec<String>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

pub fn is_active() -> bool {
    ACTIVE.with(|c| c.borrow().is_some())
}

pub fn push_artifact(v: Value) -> bool {
    ACTIVE.with(|c| {
        if let Some(cap) = c.borrow_mut().as_mut() {
            cap.artifacts.push(v);
            true
        } else {
            false
        }
    })
}

pub fn push_diagnostic(v: Value) -> bool {
    ACTIVE.with(|c| {
        if let Some(cap) = c.borrow_mut().as_mut() {
            cap.diagnostics.push(v);
            true
        } else {
            false
        }
    })
}

pub fn set_test_summary(v: Value) -> bool {
    ACTIVE.with(|c| {
        if let Some(cap) = c.borrow_mut().as_mut() {
            cap.test_summary = Some(v);
            true
        } else {
            false
        }
    })
}

pub fn push_test_output(text: String) -> bool {
    ACTIVE.with(|c| {
        if let Some(cap) = c.borrow_mut().as_mut() {
            cap.test_output.push(text);
            true
        } else {
            false
        }
    })
}

pub fn with<R>(f: impl FnOnce() -> R) -> (R, Capture) {
    ACTIVE.with(|c| *c.borrow_mut() = Some(Capture::default()));
    let res = f();
    let cap = ACTIVE.with(|c| c.borrow_mut().take()).unwrap_or_default();
    (res, cap)
}
