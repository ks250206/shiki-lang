//! Same request and response for the CLI and a persistent Playground worker.
use serde_json::{Value, json};
use shiki_interpreter::{Cell, Notebook, Widget, WidgetInput};
use shiki_syntax::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, String>;
#[cfg(not(target_family = "wasm"))]
pub(crate) mod document;
#[cfg(not(target_family = "wasm"))]
pub(crate) mod ipynb;
#[cfg(not(target_family = "wasm"))]
pub(crate) mod serve;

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

pub(crate) fn guard_sources(source: &str, modules: &Modules) -> Result<()> {
    #[cfg(not(target_family = "wasm"))]
    {
        let mut inputs = Vec::with_capacity(1 + modules.len());
        inputs.push(("@".to_owned(), source.to_owned()));
        for (name, text) in modules {
            inputs.push((name.clone(), text.clone()));
        }
        crate::frontend::guard_unmigrated_sources("notebook", &inputs, &[]).map_err(diagnostic)?;
        if crate::frontend::primary() == "stage2"
            && let Some(reason) = inputs.iter().find_map(|(_, text)| {
                crate::stage2_detect::stage0_only_reason(
                    text,
                    crate::stage2_detect::Guidance::Syntax,
                )
            })
        {
            return Err(format!(
                "SHK-B001 at byte 0: `shiki notebook` does not support Stage 2 syntax ({reason}) yet"
            ));
        }
    }
    #[cfg(target_family = "wasm")]
    {
        if let Some(reason) = std::iter::once(source)
            .chain(modules.values().map(String::as_str))
            .find_map(|text| {
                crate::stage2_detect::stage0_only_reason(
                    text,
                    crate::stage2_detect::Guidance::Syntax,
                )
            })
        {
            return Err(format!(
                "SHK-B002 at byte 0: {}",
                crate::stage2_detect::playground_stage2_unsupported_message(reason)
            ));
        }
    }
    Ok(())
}

pub(crate) fn cells(
    book: &mut Notebook,
    source: &str,
    modules: Modules,
    approved: BTreeSet<String>,
) -> Result<Value> {
    guard_sources(source, &modules)?;
    let cells = book
        .update_with_modules(source, modules, &approved)
        .map_err(diagnostic)?
        .iter()
        .map(cell)
        .collect::<Vec<_>>();
    Ok(json!({"schemaVersion":1,"cells":cells}))
}

fn input(value: &WidgetInput) -> Value {
    match value {
        WidgetInput::Int(n) => json!(n),
        WidgetInput::F64(x) => json!(x),
        WidgetInput::Text(s) => json!(s),
        WidgetInput::Bool(b) => json!(b),
    }
}

/// Parse a browser value for a widget of this kind (ADR 0101).
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub(crate) fn widget_input(widget: &Widget, value: &Value) -> Option<WidgetInput> {
    let input = match widget.kind {
        "slider" | "integer" => WidgetInput::Int(value.as_i64()?),
        "range" | "number" => WidgetInput::F64(value.as_f64()?),
        "text" | "select" => WidgetInput::Text(value.as_str()?.to_owned()),
        "checkbox" => WidgetInput::Bool(value.as_bool()?),
        _ => return None,
    };
    widget.accepts(&input).then_some(input)
}

/// One cell row of the JSON report.
pub(crate) fn cell(c: &Cell) -> Value {
    let mut row = json!({
        "name": c.name, "type": c.ty, "dependencies": c.dependencies,
        "status": c.state, "value": c.value, "stdout": c.output,
        "requiresApproval": c.requires_approval,
        "display": display(c.value.as_deref()),
    });
    if !c.widgets.is_empty() {
        row["widgets"] = c
            .widgets
            .iter()
            .map(|w| {
                json!({"kind": w.kind, "label": w.label, "min": w.min, "max": w.max,
                    "step": w.step, "options": w.options, "default": input(&w.default),
                    "value": input(&w.value)})
            })
            .collect();
    }
    if let Some(error) = &c.error {
        row["error"] = json!(error);
    }
    row
}

/// How a renderer should show a cell value: a `std.plot` figure, a
/// `std.ui` table, image or Markdown output, or plain text.
pub(crate) fn display(value: Option<&str>) -> Value {
    let Some(text) = value else {
        return json!({"type":"none"});
    };
    let trimmed = text.trim_start();
    if trimmed.starts_with('{')
        && text.len() <= 4 << 20
        && let Ok(v) = serde_json::from_str::<Value>(text)
    {
        if matches!(v["shiki_plot"].as_u64(), Some(1 | 2)) {
            return json!({"type":"plot","version":v["shiki_plot"]});
        }
        if v["shiki_table"] == 1
            && let (Some(columns), Some(rows)) = (v["columns"].as_array(), v["rows"].as_array())
        {
            return json!({"type":"table","columns":columns.len(),"rows":rows.len()});
        }
        if v["shiki_image"] == 1
            && let Some(mime @ ("image/svg+xml" | "image/png")) = v["mime"].as_str()
        {
            return json!({"type":"image","mime":mime});
        }
        if v["shiki_markdown"] == 1 && v["text"].is_string() {
            return json!({"type":"markdown"});
        }
    }
    for mime in ["image/png", "image/jpeg", "image/gif", "image/webp"] {
        if text.starts_with(&format!("data:{mime};base64,")) {
            return json!({"type":"image","mime":mime,"dataUri":true});
        }
    }
    if trimmed.starts_with("<svg") {
        return json!({"type":"image","mime":"image/svg+xml","markup":true});
    }
    json!({"type":"text"})
}

/// Whether a file without `main` says it is a notebook: it is not a
/// `module`, and it has a `//!` Markdown cell or imports `std.ui` (ADR 0101).
#[cfg(not(target_family = "wasm"))]
pub(crate) fn is_notebook(program: &shiki_syntax::Program, source: &str) -> bool {
    program.module.is_none()
        && (program.imports.iter().any(|i| i.path == "std.ui")
            || document::split(source)
                .is_ok_and(|segments| segments.iter().any(|s| s.part == document::Part::Markdown)))
}

/// `shiki run` on a notebook without `main`: every entry-file function runs
/// in dependency order under the Policy alone. Returns None when the file
/// is not a notebook, so the caller reports the missing `main` as before.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn run_script(
    program: &shiki_syntax::Program,
    source: &str,
    policy: &shiki_interpreter::Policy,
    out: &mut dyn std::io::Write,
) -> Option<std::result::Result<std::process::ExitCode, Diagnostic>> {
    if !is_notebook(program, source) {
        return None;
    }
    let approved = program
        .functions
        .iter()
        .filter(|f| f.name.span.file == 0)
        .map(|f| {
            let name = &f.name.text;
            name.strip_prefix("@::").unwrap_or(name).to_owned()
        })
        .collect::<BTreeSet<_>>();
    if approved.is_empty() {
        return None;
    }
    let options = shiki_interpreter::NotebookOptions {
        approved,
        policy: Some(policy),
        timeout_ms: 86_400_000,
        ..Default::default()
    };
    let rows = match Notebook::default().run(source, options) {
        Ok(rows) => rows,
        Err(e) => return Some(Err(e)),
    };
    for row in &rows {
        if out.write_all(row.output.as_bytes()).is_err() {
            break;
        }
    }
    // Every cell is approved, so anything left unrun is a failure.
    if let Some(row) = rows
        .iter()
        .find(|r| !matches!(r.state, "computed" | "cached"))
    {
        return Some(Err(Diagnostic::new(
            "SHK-N005",
            shiki_syntax::Span::default(),
            format!("notebook cell '{}' did not run ({})", row.name, row.state),
        )));
    }
    Some(Ok(std::process::ExitCode::SUCCESS))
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
        // Allow JSON escaping of 512 KiB of source plus approvals and module paths.
        const MAX_REQUEST: usize = 4 * 1024 * 1024;
        let mut input = Vec::new();
        io::stdin()
            .take(MAX_REQUEST as u64 + 1)
            .read_to_end(&mut input)
            .map_err(|e| e.to_string())?;
        if input.len() > MAX_REQUEST {
            return Err("notebook request too large".into());
        }
        let msg: Value = serde_json::from_slice(&input).map_err(|_| "invalid notebook request")?;
        BOOK.with(|book| update(&mut book.borrow_mut(), &msg))
    };
    let response = process().unwrap_or_else(|error| json!({"error":error}));
    println!("{response}");
}
