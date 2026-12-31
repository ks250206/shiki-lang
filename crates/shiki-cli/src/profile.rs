//! Optional loop columns are resolved and formatted after the run sample.
use serde_json::{Value, json};
use shiki_interpreter::LoopStats;
use shiki_syntax::Program;

pub(super) fn print(
    mut report: Value,
    loops: &[LoopStats],
    program: &Program,
    sources: &[(String, String)],
    json: bool,
) {
    if !json {
        println!(
            "Interpreter run {} ns, stdout {} bytes",
            report["runNs"], report["stdoutBytes"]
        );
        println!("Functions (calls, inclusive ns, allocations, bytes)");
        for f in report["functions"].as_array().unwrap() {
            println!(
                "  {}  {}  {}  {}  {}",
                f["name"].as_str().unwrap(),
                f["calls"],
                f["inclusiveNs"],
                f["intervalAllocations"]["count"],
                f["intervalAllocations"]["bytes"]
            );
        }
        println!("Loops (routes of a plain run; * marks a loop that a plain run packs)");
        println!(
            "id parent function kind route entries iterations inclusiveNs selfNs allocations bytes location"
        );
    }
    let mut rows = Vec::new();
    let lines: Vec<_> = sources
        .iter()
        .map(|(_, text)| crate::Lines::new(text))
        .collect();
    for row in loops {
        let span = program.origin(row.span);
        let (file, source) = &sources[span.file];
        let written = crate::host_source::written(file, source, span);
        let original;
        let (span, lines) = if let Some((text, span)) = &written {
            original = crate::Lines::new(text);
            (*span, &original)
        } else {
            (span, &lines[span.file])
        };
        let (line, column) = lines.line_column(span.start);
        let (end_line, end_column) = lines.line_column(span.end);
        if json {
            rows.push(json!({
                "id": row.id, "parentId": row.parent_id, "depth": row.depth,
                "file": file, "startByte": span.start, "endByte": span.end,
                "line": line, "column": column, "endLine": end_line, "endColumn": end_column,
                "function": row.function, "kind": row.kind, "route": row.route,
                "routeChangedByProfiling": row.route_changed,
                "entries": row.entries, "iterations": row.iterations,
                "inclusiveNs": row.inclusive.as_nanos(), "selfNs": row.self_time.as_nanos(),
                "intervalAllocations": {"count": row.allocations, "bytes": row.allocated_bytes}
            }));
        } else {
            let parent = row
                .parent_id
                .map_or_else(|| "-".into(), |id| id.to_string());
            println!(
                "{} {parent} {} {} {}{} {} {} {} {} {} {} {file}:{line}:{column}-{end_line}:{end_column}",
                row.id,
                row.function,
                row.kind,
                row.route,
                if row.route_changed { "*" } else { "" },
                row.entries,
                row.iterations,
                row.inclusive.as_nanos(),
                row.self_time.as_nanos(),
                row.allocations,
                row.allocated_bytes
            );
        }
    }
    if json {
        report["loops"] = Value::Array(rows);
        report["loopProfile"] = json!({
            "routeBaseline": "evaluator run without profiling",
            "timing": "Inclusive wall time during loop execution, excluding packed compilation and register setup. Self time subtracts direct child intervals per activation. Suspended generator time is excluded. Recursive entries reuse the active row and only the outermost interval adds inclusive time.",
            "allocations": "Inclusive process-wide Rust heap requests, including reallocations, concurrent work and measurement overhead except local recorder table and stack growth. Frees are not subtracted."
        });
        println!("{report}");
    }
}
