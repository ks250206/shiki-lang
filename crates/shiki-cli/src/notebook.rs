//! Same request and response for the CLI and a persistent Playground worker.
use serde_json::{Value, json};
use shiki_interpreter::Notebook;
use shiki_syntax::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, String>;

pub(crate) fn diagnostic(e: Diagnostic) -> String {
    format!("{} at byte {}: {}", e.code, e.span.start, e.message)
}
type Modules = BTreeMap<String, String>;

pub(crate) fn modules(msg: &Value) -> Result<Modules> {
    msg.get("modules")
        .map(|v| serde_json::from_value(v.clone()).map_err(|_| "invalid modules".to_string()))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(crate) fn cells(
    book: &mut Notebook,
    source: &str,
    modules: Modules,
    approved: BTreeSet<String>,
) -> Result<Value> {
    let cells = book
        .update_with_modules(source, modules, &approved)
        .map_err(diagnostic)?
        .into_iter()
        .map(|c| {
            json!({
                "name": c.name, "type": c.ty, "dependencies": c.dependencies,
                "status": c.state, "value": c.value, "stdout": c.output,
                "requiresApproval": c.requires_approval,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"schemaVersion":1,"cells":cells}))
}
pub(crate) fn update(book: &mut Notebook, msg: &Value) -> Result<Value> {
    let source = msg["source"].as_str().ok_or("expected source")?;
    let approved = msg
        .get("approve")
        .map(|v| serde_json::from_value(v.clone()).map_err(|_| "invalid approvals"))
        .transpose()?
        .unwrap_or_default();
    cells(book, source, modules(msg)?, approved)
}

// Each sandboxed worker owns its own instance. A single bounded message
// enters through fd 0, so the host never has to manage Rust heap pointers.
#[cfg(target_family = "wasm")]
#[unsafe(no_mangle)]
pub extern "C" fn shiki_notebook_update() {
    use std::{
        cell::RefCell,
        io::{self, Read},
    };
    thread_local! {
        static BOOK: RefCell<Notebook> = RefCell::default();
    }
    let process = || -> Result<Value> {
        // JSON escaping can expand a 64 KiB source by a factor of six.
        let mut input = Vec::new();
        io::stdin()
            .take(409601)
            .read_to_end(&mut input)
            .map_err(|e| e.to_string())?;
        if input.len() > 409600 {
            return Err("notebook request too large".into());
        }
        let msg: Value = serde_json::from_slice(&input).map_err(|_| "invalid notebook request")?;
        BOOK.with(|book| update(&mut book.borrow_mut(), &msg))
    };
    let response = process().unwrap_or_else(|error| json!({"error":error}));
    println!("{response}");
}
