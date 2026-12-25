//! Lint warnings as diagnostics, their quick fixes, and range formatting
//! (ADR 0130).
use super::*;
use crate::development::{Finding, findings};

/// Lint codes whose subject is never used: editors grey it out.
fn unnecessary(code: &str) -> bool {
    matches!(
        code,
        "SHK-W001" | "SHK-W003" | "SHK-W005" | "SHK-W006" | "SHK-W007" | "SHK-W009"
    )
}

pub(super) fn diagnostic(lines: &Positions<'_>, f: &Finding, severity: u8) -> Value {
    let mut value = json!({"source":"Shiki","severity":severity,"code":f.code,"message":f.message,
        "range":lines.range(f.span)});
    if unnecessary(f.code) {
        value["tags"] = json!([1]);
    }
    value
}

fn title(f: &Finding, text: &str) -> String {
    let name = text.get(f.span.start..f.span.end).unwrap_or("");
    match f.code {
        "SHK-W004" => format!("Remove mut from '{name}'"),
        "SHK-W005" => "Remove the unused import".into(),
        "SHK-W011" => "Bind discarded Result with 'let _ = ...'".into(),
        _ => match f.fix.first() {
            Some((_, insert)) if insert.starts_with(':') => {
                format!("Ignore '{name}' with '{name}{insert}'")
            }
            // `P { mut x }` becomes `P { x: mut _x }`.
            Some((_, insert)) if insert.ends_with(": ") => {
                format!("Ignore '{name}' with '{insert}mut _{name}'")
            }
            _ => format!("Prefix '{name}' with _"),
        },
    }
}

impl Server {
    /// The unsuppressed lint findings of an open document that checks, paired
    /// with their LSP diagnostic severity (`1` = Error for `deny`, `2` = Warning).
    pub(super) fn lint(&self, path: &Path) -> Vec<(Finding, u8)> {
        let mut loaded = Loaded::default();
        let Ok(program) = self.program(path, &mut loaded) else {
            return vec![];
        };
        let Ok(checked) = shiki_interpreter::check(&program) else {
            return vec![];
        };
        let lint_config = &loaded.lint;
        findings(&loaded.files[0].1, &program, &checked)
            .into_iter()
            .filter(|f| {
                f.suppressed.is_none()
                    && lint_config.get(f.code) != Some(package::LintSeverity::Allow)
            })
            .filter_map(|mut f| {
                let severity = if lint_config.get(f.code) == Some(package::LintSeverity::Deny) {
                    1
                } else {
                    2
                };
                f.span = loaded.written(f.span)?;
                // An edit of text that the user did not write is no fix.
                for (span, _) in &mut f.fix {
                    *span = loaded.written(*span)?;
                }
                Some((f, severity))
            })
            .collect()
    }

    pub(super) fn code_actions(&self, params: &Value) -> Option<Value> {
        let path = file(params)?;
        let doc = self.docs.get(&path)?;
        let text = &doc.text;
        let start = offset(text, &params["range"]["start"])?;
        let end = offset(text, &params["range"]["end"])?;
        let url = params["textDocument"]["uri"].as_str()?;
        let mut actions = vec![];
        let lines = Positions::new(text);
        for (f, severity) in self.lint(&path) {
            if f.fix.is_empty() || f.span.end < start || f.span.start > end {
                continue;
            }
            let edits: Vec<Value> = f
                .fix
                .iter()
                .map(|(span, new)| json!({"range":lines.range(*span),"newText":new}))
                .collect();
            let edit = if self.versioned_edits {
                json!({"documentChanges":[{"textDocument":{"uri":url,"version":doc.version},"edits":edits}]})
            } else {
                json!({"changes":{(url):edits}})
            };
            actions.push(json!({"title":title(&f, text),"kind":"quickfix",
                "diagnostics":[diagnostic(&lines,&f,severity)],"isPreferred":true,"edit":edit}));
        }
        Some(Value::Array(actions))
    }

    /// Format the document, then keep the changed lines that overlap the
    /// requested lines. The formatter never joins lines, so each change
    /// is a run of whole lines.
    pub(super) fn range_formatting(&self, params: &Value) -> Option<Value> {
        let path = file(params)?;
        let text = &self.docs.get(&path)?.text;
        let Some(new) = format(text) else {
            return Some(json!([]));
        };
        let first = params["range"]["start"]["line"].as_u64()? as usize;
        let mut last = params["range"]["end"]["line"].as_u64()? as usize;
        // A selection that ends at the start of a line leaves that line out.
        if last > first && params["range"]["end"]["character"] == 0 {
            last -= 1;
        }
        let old: Vec<&str> = text.split_inclusive('\n').collect();
        let formatted: Vec<&str> = new.split_inclusive('\n').collect();
        let mut edits = vec![];
        let lines = Positions::new(text);
        let mut edit = |a: usize, b: usize, new: String| {
            let start: usize = old[..a].iter().map(|l| l.len()).sum();
            let end: usize = start + old[a..b].iter().map(|l| l.len()).sum::<usize>();
            let span = Span {
                file: 0,
                start,
                end,
            };
            edits.push(json!({"range":lines.range(span),"newText":new}));
        };
        for (a, b, c, d) in changed_lines(&old, &formatted) {
            // Old lines a..b become new lines c..d. A run that keeps its
            // line count changes line by line: only the requested lines.
            if b - a == d - c {
                for i in (a..b).filter(|i| (first..=last).contains(i)) {
                    edit(i, i + 1, formatted[c + i - a].to_owned());
                }
                continue;
            }
            let touches = a <= last && (b > first || (a == b && a >= first));
            if touches {
                edit(a, b, formatted[c..d].concat());
            }
        }
        Some(Value::Array(edits))
    }
}

/// The differing runs between two line lists, as (old start, old end, new
/// start, new end), from a longest common subsequence of lines. Large
/// inputs fall back to one run between the common prefix and suffix.
fn changed_lines(old: &[&str], new: &[&str]) -> Vec<(usize, usize, usize, usize)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (o, n) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    if o.is_empty() && n.is_empty() {
        return vec![];
    }
    if o.len() * n.len() > 4_000_000 {
        return vec![(prefix, prefix + o.len(), prefix, prefix + n.len())];
    }
    // lcs[i][j]: the common length of o[i..] and n[j..].
    let mut lcs = vec![vec![0u32; n.len() + 1]; o.len() + 1];
    for i in (0..o.len()).rev() {
        for j in (0..n.len()).rev() {
            lcs[i][j] = if o[i] == n[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut runs = vec![];
    let (mut i, mut j) = (0, 0);
    let mut open: Option<(usize, usize)> = None;
    while i < o.len() || j < n.len() {
        if i < o.len() && j < n.len() && o[i] == n[j] {
            if let Some((a, c)) = open.take() {
                runs.push((prefix + a, prefix + i, prefix + c, prefix + j));
            }
            i += 1;
            j += 1;
            continue;
        }
        open.get_or_insert((i, j));
        if j < n.len() && (i == o.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            j += 1;
        } else {
            i += 1;
        }
    }
    if let Some((a, c)) = open {
        runs.push((prefix + a, prefix + i, prefix + c, prefix + j));
    }
    runs
}
