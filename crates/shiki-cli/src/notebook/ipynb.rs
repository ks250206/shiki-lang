//! One-way export to Jupyter nbformat 4.5 (ADR 0101). There is no import:
//! the `.shiki` file stays the only source.
use super::document::{Part, Segment};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Jupyter stores multi-line text as a list of lines that keep their `\n`.
fn lines(text: &str) -> Value {
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find('\n') {
        out.push(json!(&rest[..=i]));
        rest = &rest[i + 1..];
    }
    if !rest.is_empty() {
        out.push(json!(rest));
    }
    Value::Array(out)
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// An escaped HTML table for a `std.ui` table output.
pub(crate) fn table_html(columns: &[Value], rows: &[Value]) -> String {
    let text = |v: &Value| escape(v.as_str().map_or(&v.to_string(), |s| s));
    let mut html = String::from("<table>\n<thead><tr>");
    for c in columns {
        html += &format!("<th>{}</th>", text(c));
    }
    html += "</tr></thead>\n<tbody>\n";
    for row in rows {
        html += "<tr>";
        for v in row.as_array().into_iter().flatten() {
            html += &format!("<td>{}</td>", text(v));
        }
        html += "</tr>\n";
    }
    html + "</tbody>\n</table>"
}

/// The MIME bundle of a cell value, richest representation first.
fn bundle(value: &str, display: &Value) -> Value {
    let mut data = serde_json::Map::new();
    data.insert("text/plain".into(), lines(value));
    let parsed = || serde_json::from_str::<Value>(value).unwrap_or(Value::Null);
    match (display["type"].as_str(), display["mime"].as_str()) {
        (Some("plot"), _) => {
            if display["version"] == 2
                && let Ok((svg, _, _)) = shiki_interpreter::render_plot_json(value)
            {
                data.insert("image/svg+xml".into(), lines(&svg));
            }
            data.insert("application/vnd.shiki.plot+json".into(), parsed());
        }
        (Some("table"), _) => {
            let v = parsed();
            let empty = vec![];
            let columns = v["columns"].as_array().unwrap_or(&empty);
            let rows = v["rows"].as_array().unwrap_or(&empty);
            data.insert("text/html".into(), lines(&table_html(columns, rows)));
        }
        (Some("markdown"), _) => {
            data.insert(
                "text/markdown".into(),
                lines(parsed()["text"].as_str().unwrap_or("")),
            );
        }
        (Some("image"), Some(mime)) => {
            let payload = if display["markup"] == true {
                value.to_owned()
            } else if display["dataUri"] == true {
                value.split_once(',').map_or("", |p| p.1).to_owned()
            } else {
                parsed()["data"].as_str().unwrap_or("").to_owned()
            };
            if mime == "image/svg+xml" {
                data.insert(mime.into(), lines(&payload));
            } else {
                data.insert(
                    mime.into(),
                    json!(payload.split_whitespace().collect::<String>()),
                );
            }
        }
        _ => {}
    }
    Value::Object(data)
}

fn markdown(id: usize, text: &str) -> Value {
    json!({"id": format!("md-{id}"), "cell_type": "markdown", "metadata": {}, "source": lines(text)})
}

/// Build the notebook from the segments and the JSON rows of one run.
pub(crate) fn export(file: &str, segments: &[Segment], cells: &[Value]) -> Value {
    let by_name: BTreeMap<_, _> = cells
        .iter()
        .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c)))
        .collect();
    let mut out = vec![];
    let mut count = 0;
    for (index, s) in segments.iter().enumerate() {
        match &s.part {
            Part::Markdown => out.push(markdown(index, &s.markdown().unwrap_or_default())),
            Part::Code => {
                let code = s.text.trim();
                if !code.is_empty() {
                    out.push(json!({"id": format!("code-{index}"), "cell_type": "code",
                        "execution_count": null, "metadata": {"shiki": {"kind": "declarations"}},
                        "outputs": [], "source": lines(code)}));
                }
            }
            Part::Cell(name) => {
                if let Some(doc) = s.markdown() {
                    out.push(markdown(index, &doc));
                }
                let row = by_name.get(name);
                let status = row.and_then(|r| r["status"].as_str()).unwrap_or("not_run");
                let ran = matches!(status, "computed" | "cached" | "error");
                let execution = if ran {
                    count += 1;
                    json!(count)
                } else {
                    Value::Null
                };
                let mut outputs = vec![];
                if let Some(row) = row {
                    if let Some(text) = row["stdout"].as_str().filter(|t| !t.is_empty()) {
                        outputs.push(
                            json!({"output_type": "stream", "name": "stdout", "text": lines(text)}),
                        );
                    }
                    if let Some(error) = row["error"].as_str() {
                        let (code, message) = error.split_once(": ").unwrap_or(("SHK", error));
                        outputs.push(json!({"output_type": "error", "ename": code,
                            "evalue": message, "traceback": [error]}));
                    }
                    if let Some(value) = row["value"].as_str()
                        && row["type"] != "Unit"
                    {
                        outputs.push(json!({"output_type": "execute_result",
                            "execution_count": execution, "metadata": {},
                            "data": bundle(value, &row["display"])}));
                    }
                }
                out.push(json!({"id": format!("cell-{index}"), "cell_type": "code",
                    "execution_count": execution,
                    "metadata": {"shiki": {"name": name, "status": status,
                        "dependencies": row.map(|r| r["dependencies"].clone())}},
                    "outputs": outputs, "source": lines(&s.code())}));
            }
        }
    }
    json!({
        "nbformat": 4,
        "nbformat_minor": 5,
        "metadata": {
            "kernelspec": {"name": "shiki", "display_name": "Shiki", "language": "shiki"},
            "language_info": {"name": "shiki", "file_extension": ".shiki", "mimetype": "text/x-shiki"},
            "shiki": {"source": file, "exported": "one-way"}
        },
        "cells": out,
    })
}
