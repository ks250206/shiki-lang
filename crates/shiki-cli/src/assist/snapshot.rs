//! A preview is a transaction on the exact source bytes used during inspection.
//! The second link never calls the original (possibly filesystem) reader.
use super::*;
use crate::stage2_query::{
    self, AnalysisDiagnostic, AnalysisModuleInput, AnalysisRequest, AnalysisResponse, QueryError,
};
use shiki_interpreter::{check, inspect, with_standard_module};
use shiki_syntax::{Kind, Span, load, load_package, parse, parse_expression_with_imports};

pub(super) const ENTRY: &str = ".";

fn located(names: &[String], error: Diagnostic) -> String {
    let file = error.span.file;
    let message = diagnostic(error);
    if file != 0
        && let Some(module) = names.get(file)
    {
        return format!("{module}: {message}");
    }
    message
}

fn format_analysis_diag(names: &[String], d: &AnalysisDiagnostic) -> String {
    match &d.span {
        Some(loc) => {
            let msg = format!("{} at byte {}: {}", d.code, loc.start, d.message);
            if loc.file != 0
                && let Some(module) = names.get(loc.file)
            {
                return format!("{module}: {msg}");
            }
            msg
        }
        None => format!("{} at byte 0: {}", d.code, d.message),
    }
}

/// Verify that `start..end` in `source` is an exact, non-synthetic written
/// `?name` typed hole token (never a macro expansion or clamped/synthetic range).
fn exact_hole_name(source: &str, start: usize, end: usize) -> Option<String> {
    let slice = source.get(start..end)?;
    if !slice.starts_with('?') {
        return None;
    }
    let (tokens, diags) = shiki_syntax::lex_recovering(slice);
    if !diags.is_empty() {
        return None;
    }
    let code: Vec<_> = tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .collect();
    if code.len() == 2
        && code[0].text(slice) == "?"
        && code[1].kind == Kind::Ident
        && code[0].span.start == 0
        && code[1].span.end == slice.len()
    {
        Some(code[1].text(slice).to_owned())
    } else {
        None
    }
}

/// Validate that a Stage 2 patch replacement is a single balanced expression
/// that cannot break out of `({expr})` via unbalanced delimiters, top-level
/// separators, unclosed literals/comments, or trailing line comments.
fn validate_stage2_replacement(expr: &str) -> Result<()> {
    let scrubbed = crate::imports::scrub_f_strings(expr);
    let (tokens, diags) = shiki_syntax::lex_recovering(&scrubbed);
    if let Some(d) = diags.into_iter().next() {
        return Err(diagnostic(d));
    }
    let code: Vec<_> = tokens
        .into_iter()
        .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
        .collect();
    if code.is_empty() {
        return Err("SHK-P001 at byte 0: expected replacement expression".into());
    }
    let mut stack: Vec<&str> = Vec::new();
    for tok in &code {
        let text = tok.text(&scrubbed);
        match text {
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(text) {
                    return Err(format!(
                        "SHK-P001 at byte {}: unexpected '{text}' in replacement expression",
                        tok.span.start
                    ));
                }
            }
            ";" | "," if stack.is_empty() => {
                return Err(format!(
                    "SHK-P001 at byte {}: unexpected '{text}' in replacement expression",
                    tok.span.start
                ));
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("SHK-P001 at byte 0: unclosed delimiter in replacement expression".into());
    }
    // Ensure a trailing line comment or unclosed token cannot swallow the closing `)`.
    let wrapped = format!("({scrubbed})");
    let (wrapped_tokens, wrapped_diags) = shiki_syntax::lex_recovering(&wrapped);
    if let Some(d) = wrapped_diags.into_iter().next() {
        return Err(diagnostic(d));
    }
    let last = wrapped_tokens
        .into_iter()
        .rfind(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof));
    match last {
        Some(tok) if tok.text(&wrapped) == ")" && tok.span.start == scrubbed.len() + 1 => Ok(()),
        _ => Err(
            "SHK-P001 at byte 0: replacement expression cannot end with an unclosed comment".into(),
        ),
    }
}

fn uses_octets(source: &str) -> bool {
    if !source.contains("Bytes") && !source.contains("ByteBuf") {
        return false;
    }
    let scrubbed = crate::imports::scrub_f_strings(source);
    let (tokens, _) = shiki_syntax::lex_recovering(&scrubbed);
    tokens
        .into_iter()
        .any(|t| t.kind == Kind::Ident && matches!(t.text(&scrubbed), "Bytes" | "ByteBuf"))
}

fn uses_events(source: &str) -> bool {
    if !source.contains("Broadcast") {
        return false;
    }
    let scrubbed = crate::imports::scrub_f_strings(source);
    let (tokens, _) = shiki_syntax::lex_recovering(&scrubbed);
    let mut prev = "";
    let mut found = false;
    for t in tokens {
        if matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof) {
            continue;
        }
        let word = t.text(&scrubbed);
        if t.kind == Kind::Ident
            && matches!(word, "Broadcast" | "BroadcastReceiver" | "BroadcastRecv")
        {
            if matches!(prev, "struct" | "enum" | "type") {
                return false;
            }
            found = true;
        }
        prev = word;
    }
    found
}

/// Why a patch was refused. `at` is the key of the patch document that is
/// wrong, and which of the edits has it. Without one, the program is wrong.
pub(super) struct Refused {
    pub(super) at: Option<(&'static str, usize)>,
    pub(super) message: String,
}

impl<T: Into<String>> From<T> for Refused {
    fn from(message: T) -> Self {
        Self {
            at: None,
            message: message.into(),
        }
    }
}

fn refused(key: &'static str, edit: usize, message: impl std::fmt::Display) -> Refused {
    Refused {
        at: Some((key, edit)),
        message: format!("SHK-H002 {message}"),
    }
}

#[derive(Clone)]
struct HoleInfo {
    name: String,
    expected_type: String,
    span: Span,
}

pub(super) struct Snapshot {
    cmd: String,
    using_stage2: bool,
    names: Vec<String>,
    sources: BTreeMap<String, String>,
    /// Stage 2 provider/extended text overrides for visible `std.*` modules.
    analysis_overrides: BTreeMap<String, String>,
    /// Hidden internal/provider support modules (`std.octets`, `std.sync_events`,
    /// `std.wire`, `std.science`, etc.) required by Stage 2 `analysis` but kept
    /// out of user-facing `revisions`.
    hidden_modules: Vec<(String, String)>,
    holes: Vec<HoleInfo>,
}

impl Snapshot {
    fn build_analysis_request(&self, doc_version: i64, graph_gen: i64) -> AnalysisRequest {
        let mut modules: Vec<AnalysisModuleInput> = self
            .names
            .iter()
            .map(|name| {
                let key = if name == ENTRY {
                    "@".to_owned()
                } else {
                    name.clone()
                };
                let source = self
                    .analysis_overrides
                    .get(name)
                    .unwrap_or(&self.sources[name])
                    .clone();
                AnalysisModuleInput {
                    key,
                    path: name.clone(),
                    source,
                }
            })
            .collect();
        for name in self.analysis_overrides.keys() {
            crate::mark_bundled(&mut modules[0].key, name);
        }
        for (name, source) in &self.hidden_modules {
            crate::mark_bundled(&mut modules[0].key, name);
            modules.push(AnalysisModuleInput {
                key: name.clone(),
                path: name.clone(),
                source: source.clone(),
            });
        }
        AnalysisRequest {
            document_version: doc_version,
            graph_generation: graph_gen,
            modules,
        }
    }

    fn open_stage2(
        cmd: &str,
        source: &str,
        mut read: impl FnMut(&str) -> io::Result<String>,
    ) -> Result<Self> {
        let mut names = vec![ENTRY.to_owned()];
        let mut sources = BTreeMap::from([(ENTRY.to_owned(), source.to_owned())]);
        let mut analysis_overrides = BTreeMap::<String, String>::new();
        let mut hidden_modules = Vec::<(String, String)>::new();
        let mut seen = BTreeSet::from([ENTRY.to_owned()]);
        // LIFO stack matching `compiler/cli.shiki`'s `gather`: push hidden
        // modules first so explicit imports are popped and made visible first.
        let mut pending: Vec<(String, bool)> = Vec::new();
        if uses_events(source) {
            pending.push(("std.sync_events".into(), true));
        }
        if uses_octets(source) {
            pending.push(("std.octets".into(), true));
        }
        for imp in crate::imports::parse_imports(source)
            .unwrap_or_default()
            .into_iter()
            .rev()
        {
            pending.push((imp.path, false));
        }

        while let Some((module, is_hidden)) = pending.pop() {
            if !seen.insert(module.clone()) {
                continue;
            }
            if !module.starts_with("std.") {
                match read(&module) {
                    Ok(text) => {
                        if uses_events(&text) {
                            pending.push(("std.sync_events".into(), true));
                        }
                        if uses_octets(&text) {
                            pending.push(("std.octets".into(), true));
                        }
                        if let Ok(more) = crate::imports::parse_imports(&text) {
                            pending.extend(more.into_iter().rev().map(|i| (i.path, false)));
                        }
                        names.push(module.clone());
                        sources.insert(module, text);
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        // Leave missing module omitted so Stage 2 `analysis` emits SHK-I002.
                    }
                    Err(err) => {
                        return Err(format!("SHK-I002 at byte 0: {module}: {err}"));
                    }
                }
                continue;
            }

            if !is_hidden {
                match read(&module) {
                    Ok(user_text) => {
                        // Preserve local/MCP std.* override behavior (rejected downstream if invalid).
                        if uses_events(&user_text) {
                            pending.push(("std.sync_events".into(), true));
                        }
                        if uses_octets(&user_text) {
                            pending.push(("std.octets".into(), true));
                        }
                        if let Ok(more) = crate::imports::parse_imports(&user_text) {
                            pending.extend(more.into_iter().rev().map(|i| (i.path, false)));
                        }
                        names.push(module.clone());
                        sources.insert(module, user_text);
                        continue;
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(format!("SHK-I002 at byte 0: {module}: {err}"));
                    }
                }
            }

            let Some(stage2_text) = shiki_compiler::compiler_host::stage2_standard_module(&module)
            else {
                continue;
            };
            let orig_std = shiki_interpreter::standard_module(&module);
            let orig_imports: BTreeSet<String> = orig_std
                .and_then(|s| crate::imports::parse_imports(s).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|i| i.path)
                .collect();

            if module != "std.sync_events" && uses_events(&stage2_text) {
                pending.push(("std.sync_events".into(), true));
            }
            if module != "std.octets" && uses_octets(&stage2_text) {
                pending.push(("std.octets".into(), true));
            }
            if let Ok(more) = crate::imports::parse_imports(&stage2_text) {
                for imp in more.into_iter().rev() {
                    let child_hidden = is_hidden
                        || matches!(
                            imp.path.as_str(),
                            "std.octets" | "std.wire" | "std.science" | "std.sync_events"
                        )
                        || !orig_imports.contains(&imp.path);
                    pending.push((imp.path, child_hidden));
                }
            }

            if is_hidden {
                hidden_modules.push((module, stage2_text));
            } else {
                let rev_text = orig_std
                    .map(str::to_owned)
                    .unwrap_or_else(|| stage2_text.clone());
                if rev_text != stage2_text {
                    analysis_overrides.insert(module.clone(), stage2_text);
                }
                names.push(module.clone());
                sources.insert(module, rev_text);
            }
        }

        let snap = Self {
            cmd: cmd.to_owned(),
            using_stage2: true,
            names,
            sources,
            analysis_overrides,
            hidden_modules,
            holes: Vec::new(),
        };
        let request = snap.build_analysis_request(1, 1);
        let resp = match stage2_query::query_analysis(&request) {
            Ok(resp) => resp,
            Err(QueryError::Unavailable) => {
                return Err(diagnostic(crate::frontend::needs_distributed_cli(
                    "Stage 2 analysis query",
                )));
            }
            Err(QueryError::Diagnostic {
                path,
                code,
                message,
                span,
            }) => {
                let msg = format!("{code} at byte {}: {message}", span.start);
                return Err(if path.is_empty() || path == ENTRY {
                    msg
                } else {
                    format!("{path}: {msg}")
                });
            }
            Err(QueryError::Transport(msg)) => {
                return Err(format!(
                    "SHK-B001 at byte 0: `shiki {cmd}` Stage 2 analysis failed: {msg}"
                ));
            }
        };

        let holes = extract_stage2_holes(&snap.names, &snap.sources, &resp)?;
        Ok(Self { holes, ..snap })
    }

    pub(super) fn open_for(
        cmd: &str,
        source: &str,
        mut read: impl FnMut(&str) -> io::Result<String>,
    ) -> Result<Self> {
        if crate::frontend::primary() == "stage2" {
            return Self::open_stage2(cmd, source, read);
        }

        // Stage 0-only build: fail closed with SHK-B002 on any Stage 2 syntax,
        // and keep Edition 2026 working via the frozen Stage 0 checker.
        let mut pre_inputs = vec![("@".to_owned(), source.to_owned())];
        let mut pre_loaded = BTreeMap::<String, String>::new();
        let mut pending: Vec<String> = crate::imports::parse_imports(source)
            .unwrap_or_default()
            .into_iter()
            .rev()
            .map(|i| i.path)
            .collect();
        while let Some(module) = pending.pop() {
            if pre_loaded.contains_key(&module) {
                continue;
            }
            if let Ok(text) = with_standard_module(&module, read(&module)) {
                if let Ok(more) = crate::imports::parse_imports(&text) {
                    pending.extend(more.into_iter().rev().map(|i| i.path));
                }
                pre_loaded.insert(module.clone(), text.clone());
                pre_inputs.push((module, text));
            }
        }
        crate::frontend::guard_unmigrated_sources(cmd, &pre_inputs, &[]).map_err(diagnostic)?;

        let mut names = vec![ENTRY.to_owned()];
        let mut sources = BTreeMap::from([(ENTRY.to_owned(), source.to_owned())]);
        let mut program = load_package(
            source,
            |_, module| (0, module.into()),
            |_, module, id| {
                debug_assert_eq!(id, names.len());
                let text = match pre_loaded.get(module) {
                    Some(text) => text.clone(),
                    None => with_standard_module(module, read(module))?,
                };
                names.push(module.into());
                sources.insert(module.into(), text.clone());
                Ok(text)
            },
        )
        .map_err(|e| located(&names, e))?;
        shiki_interpreter::c_import::prepare(&mut program);
        let holes = inspect(&program)
            .map_err(|e| located(&names, e))?
            .into_iter()
            .map(|h| HoleInfo {
                name: h.name,
                expected_type: h.ty.to_string(),
                span: h.span,
            })
            .collect();
        Ok(Self {
            cmd: cmd.to_owned(),
            using_stage2: false,
            names,
            sources,
            analysis_overrides: BTreeMap::new(),
            hidden_modules: Vec::new(),
            holes,
        })
    }

    /// Text of a module by its name in the snapshot, after the edits that
    /// `apply` made.
    pub(super) fn source(&self, name: &str) -> Option<&str> {
        self.sources.get(name).map(String::as_str)
    }

    /// The holes as a person reads them, one per line.
    pub(super) fn describe_text(&self, path: impl Fn(&str) -> String) -> String {
        let mut out = String::new();
        for (name, text) in &self.sources {
            out += &format!("revision {} {}\n", path(name), revision(text));
        }
        for h in &self.holes {
            let name = &self.names[h.span.file];
            let (line, column) = crate::line_column(&self.sources[name], h.span.start);
            let (path, ty) = (path(name), &h.expected_type);
            out += &format!("{path}:{line}:{column}: ?{}: {ty}\n", h.name);
        }
        if self.holes.is_empty() {
            out += "no typed holes\n";
        }
        out
    }

    /// The holes to fill, for the message of a patch that misses them.
    fn expected_holes(&self) -> String {
        if self.holes.is_empty() {
            return "the program has no typed holes".into();
        }
        let holes = self.holes.iter().map(|h| {
            let file = &self.names[h.span.file];
            format!("?{} (file {file}, startByte {})", h.name, h.span.start)
        });
        format!("the program has {}", holes.collect::<Vec<_>>().join(", "))
    }

    fn revisions(&self) -> Value {
        Value::Object(
            self.sources
                .iter()
                .map(|(name, text)| (name.clone(), Value::String(revision(text))))
                .collect(),
        )
    }

    pub(super) fn describe(&self) -> Value {
        let single = self.names.len() == 1;
        let holes = self
            .holes
            .iter()
            .map(|h| {
                let mut entry = json!({
                    "name":h.name,"expectedType":h.expected_type,
                    "startByte":h.span.start,"endByte":h.span.end
                });
                if !single {
                    entry["file"] = json!(self.names[h.span.file]);
                }
                entry
            })
            .collect::<Vec<_>>();
        if single {
            json!({"schemaVersion":1,"revision":revision(&self.sources[ENTRY]),"holes":holes})
        } else {
            json!({"schemaVersion":2,"revisions":self.revisions(),"holes":holes})
        }
    }

    pub(super) fn patch(mut self, change: &Value) -> Result<Value> {
        self.apply(change).map_err(|e| e.message)
    }

    pub(super) fn apply(&mut self, change: &Value) -> Result<Value, Refused> {
        let single = change["schemaVersion"] == 1;
        let edits = if single {
            if self.names.len() != 1 {
                return Err(refused(
                    "schemaVersion",
                    0,
                    "unexpected imports: a program with imports needs a patch of schemaVersion 2",
                ));
            }
            if change["revision"] != revision(&self.sources[ENTRY]) {
                return Err(refused(
                    "revision",
                    0,
                    "stale revision: the source is not the one that was inspected; run shiki inspect again",
                ));
            }
            let [hole] = self.holes.as_slice() else {
                return Err(refused(
                    "schemaVersion",
                    0,
                    format!(
                        "expected a single hole for schemaVersion 1, but {}",
                        self.expected_holes()
                    ),
                ));
            };
            vec![
                json!({"file":ENTRY,"startByte":hole.span.start,"hole":change["hole"],
                    "replacement":change["replacement"]}),
            ]
        } else if change["schemaVersion"] == 2 {
            if change["revisions"] != self.revisions() {
                return Err(refused(
                    "revisions",
                    0,
                    "stale revision or unexpected modules: the sources are not the ones that were inspected; run shiki inspect again",
                ));
            }
            change["edits"]
                .as_array()
                .ok_or_else(|| {
                    refused(
                        "edits",
                        0,
                        "expected edits: an array with one object per hole",
                    )
                })?
                .clone()
        } else {
            return Err(refused(
                "schemaVersion",
                0,
                "unsupported patch version: expected schemaVersion 1 or 2",
            ));
        };
        if edits.is_empty() || edits.len() != self.holes.len() {
            return Err(refused(
                "edits",
                0,
                format!(
                    "expected one edit for every hole, found {}; {}",
                    edits.len(),
                    self.expected_holes()
                ),
            ));
        }
        let mut holes = self
            .holes
            .iter()
            .map(|h| ((self.names[h.span.file].as_str(), h.span.start as u64), h))
            .collect::<BTreeMap<_, _>>();
        let mut replacements = BTreeMap::new();
        let mut imports = BTreeMap::new();
        let mut edited = BTreeMap::new();
        for (i, edit) in edits.iter().enumerate() {
            let file = edit["file"]
                .as_str()
                .ok_or_else(|| refused("file", i, "expected file: a module name, or \".\""))?;
            let offset = edit["startByte"]
                .as_u64()
                .ok_or_else(|| refused("startByte", i, "expected startByte: a byte offset"))?;
            let hole = holes.remove(&(file, offset)).ok_or_else(|| {
                refused(
                    "startByte",
                    i,
                    format!(
                        "duplicate or unknown hole at startByte {offset} of file {file}; {}",
                        self.expected_holes()
                    ),
                )
            })?;
            if edit["hole"] != hole.name {
                let found = edit["hole"]
                    .as_str()
                    .map_or("a missing name".into(), |name| format!("?{name}"));
                return Err(refused(
                    "hole",
                    i,
                    format!("unknown hole {found}; {}", self.expected_holes()),
                ));
            }
            // Never apply an edit unless the exact byte span still matches `?name`.
            if exact_hole_name(&self.sources[file], hole.span.start, hole.span.end).as_deref()
                != Some(hole.name.as_str())
            {
                return Err("SHK-H002 non-exact or synthetic hole span".into());
            }
            let expr = edit["replacement"]
                .as_str()
                .ok_or_else(|| refused("replacement", i, "missing replacement: an expression"))?;
            let invalid = |msg: String| Refused {
                at: Some(("replacement", i)),
                message: format!("{file} ?{}: {msg}", hole.name),
            };
            edited.insert(hole.span, (i, hole.name.clone()));
            if self.using_stage2 {
                validate_stage2_replacement(expr).map_err(invalid)?;
                replacements.insert(hole.span, format!("({expr})"));
            } else {
                if let Some(reason) = crate::stage2_detect::stage0_only_reason(
                    expr,
                    crate::stage2_detect::Guidance::Syntax,
                ) {
                    return Err(invalid(diagnostic(crate::frontend::needs_distributed_cli(
                        reason,
                    ))));
                }
                let aliases = match imports.entry(file) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(parse(&self.sources[file]).map_err(diagnostic)?.imports)
                    }
                };
                parse_expression_with_imports(expr, aliases).map_err(|e| invalid(diagnostic(e)))?;
                let wrapped = format!("({expr})");
                // A trailing line comment must not consume the closing parenthesis
                // or any source to the right of the hole.
                parse_expression_with_imports(&wrapped, aliases)
                    .map_err(|e| invalid(diagnostic(e)))?;
                replacements.insert(hole.span, wrapped);
            }
        }
        // Where each replacement lies in the patched text of its file.
        let mut shift = (0, 0, 0);
        let placed = replacements
            .iter()
            .map(|(span, expr)| {
                if shift.0 != span.file {
                    shift = (span.file, 0, 0);
                }
                let start = span.start + shift.1 - shift.2;
                shift.1 += expr.len();
                shift.2 += span.end - span.start;
                let (edit, hole) = edited[span].clone();
                (self.names[span.file].clone(), start, expr.len(), edit, hole)
            })
            .collect::<Vec<_>>();
        // A syntax error of a replacement belongs to the patch.
        let in_patch = |file: &str, at: usize, code: &str, message: &str| {
            let (_, start, len, edit, hole) = placed.iter().find(|p| {
                code.starts_with("SHK-P") && p.0 == file && (p.1..p.1 + p.2).contains(&at)
            })?;
            // Do not count the parenthesis added before it.
            let at = (at - start).saturating_sub(1).min(len - 2);
            Some(Refused {
                at: Some(("replacement", *edit)),
                message: format!("{file} ?{hole}: {code} at byte {at}: {message}"),
            })
        };
        // Larger offsets first so UTF-8 ranges remain valid in each file.
        let mut changed = BTreeSet::new();
        for (span, expr) in replacements.into_iter().rev() {
            let name = &self.names[span.file];
            changed.insert(name.clone());
            self.sources
                .get_mut(name)
                .unwrap()
                .replace_range(span.start..span.end, &expr);
        }

        if self.using_stage2 {
            let request = self.build_analysis_request(2, 2);
            let resp = match stage2_query::query_analysis(&request) {
                Ok(resp) => resp,
                Err(QueryError::Unavailable) => {
                    return Err(diagnostic(crate::frontend::needs_distributed_cli(
                        "Stage 2 analysis query",
                    ))
                    .into());
                }
                Err(QueryError::Diagnostic {
                    path,
                    code,
                    message,
                    span,
                }) => {
                    let msg = format!("{code} at byte {}: {message}", span.start);
                    let file = if path.is_empty() { ENTRY } else { &path };
                    if let Some(refused) = in_patch(file, span.start, &code, &message) {
                        return Err(refused);
                    }
                    return Err(if path.is_empty() || path == ENTRY {
                        msg.into()
                    } else {
                        format!("{path}: {msg}").into()
                    });
                }
                Err(QueryError::Transport(msg)) => {
                    return Err(format!(
                        "SHK-B001 at byte 0: `shiki {}` Stage 2 verification failed: {msg}",
                        self.cmd
                    )
                    .into());
                }
            };
            if let Some(err) = resp.diagnostics.iter().find(|d| d.severity == "error") {
                if let Some(at) = &err.span
                    && let Some(file) = self.names.get(at.file)
                    && let Some(refused) = in_patch(file, at.start, &err.code, &err.message)
                {
                    return Err(refused);
                }
                return Err(format_analysis_diag(&self.names, err).into());
            }
        } else {
            let patched_inputs: Vec<(String, String)> = self
                .names
                .iter()
                .filter_map(|name| {
                    let key = if name == ENTRY {
                        "@".to_owned()
                    } else {
                        name.clone()
                    };
                    self.sources.get(name).map(|text| (key, text.clone()))
                })
                .collect();
            crate::frontend::guard_unmigrated_sources(&self.cmd, &patched_inputs, &[])
                .map_err(diagnostic)?;
            let mut program = load(&self.sources[ENTRY], |name, _| {
                self.sources
                    .get(name)
                    .cloned()
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            })
            .map_err(|e| located(&self.names, e))?;
            shiki_interpreter::c_import::prepare(&mut program);
            check(&program).map_err(|e| located(&self.names, e))?;
        }

        if single {
            let source = &self.sources[ENTRY];
            Ok(json!({"source":source,"revision":revision(source)}))
        } else {
            let sources = changed
                .iter()
                .map(|k| (k.as_str(), &self.sources[k]))
                .collect::<BTreeMap<_, _>>();
            Ok(json!({"schemaVersion":2, "sources":sources,"revisions":self.revisions()}))
        }
    }
}

fn extract_stage2_holes(
    names: &[String],
    sources: &BTreeMap<String, String>,
    resp: &AnalysisResponse,
) -> Result<Vec<HoleInfo>> {
    // Any non-hole error rejects the snapshot (syntax, name, type, C FFI, effect, etc.).
    if let Some(err) = resp
        .diagnostics
        .iter()
        .find(|d| d.severity == "error" && d.code != "SHK-H001")
    {
        return Err(format_analysis_diag(names, err));
    }

    // Verify every SHK-H001 diagnostic points to an exact, non-synthetic written `?name`.
    let mut diag_holes = BTreeSet::new();
    for d in resp.diagnostics.iter().filter(|d| d.code == "SHK-H001") {
        let Some(loc) = &d.span else {
            return Err(
                "SHK-H002 at byte 0: typed hole has no exact source span (synthetic/macro-generated holes cannot be patched)"
                    .into(),
            );
        };
        let Some(file_name) = names.get(loc.file) else {
            return Err("SHK-H002 at byte 0: typed hole references unknown snapshot file".into());
        };
        if exact_hole_name(&sources[file_name], loc.start, loc.end).is_none() {
            return Err(format!(
                "SHK-H002 at byte {}: typed hole does not map to an exact written `?name` token (synthetic/macro-generated holes cannot be patched)",
                loc.start
            ));
        }
        diag_holes.insert((loc.file, loc.start, loc.end));
    }

    // Extract every typed hole (including multi-hole snapshots) from resolved `types`
    // whose mapped span is an exact written `?name` token in original source.
    let mut by_span = BTreeMap::<(usize, usize, usize), HoleInfo>::new();
    for entry in &resp.types {
        let loc = &entry.span;
        let Some(file_name) = names.get(loc.file) else {
            continue;
        };
        let Some(hole_name) = exact_hole_name(&sources[file_name], loc.start, loc.end) else {
            continue;
        };
        by_span
            .entry((loc.file, loc.start, loc.end))
            .or_insert_with(|| HoleInfo {
                name: hole_name,
                expected_type: entry.ty.clone(),
                span: Span {
                    file: loc.file,
                    start: loc.start,
                    end: loc.end,
                },
            });
    }

    // Fail closed if Stage 2 reported a SHK-H001 hole whose resolved type was missing.
    for key in &diag_holes {
        if !by_span.contains_key(key) {
            return Err(format!(
                "SHK-H002 at byte {}: Stage 2 analysis did not report a resolved type for typed hole",
                key.1
            ));
        }
    }

    Ok(by_span.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage2_query::{AnalysisFile, AnalysisType, SourceLoc};

    #[test]
    fn rejects_synthetic_or_non_exact_hole_spans() {
        let names = vec![ENTRY.to_owned()];
        let src = "fn f() -> Int { mk_hole!() }\n".to_owned();
        let sources = BTreeMap::from([(ENTRY.to_owned(), src.clone())]);
        let call_start = src.find("mk_hole").unwrap();
        let call_end = call_start + "mk_hole!()".len();
        let resp = AnalysisResponse {
            views: vec![],
            lookup: None,
            docs: None,
            editor: None,
            schema_version: 1,
            document_version: 1,
            graph_generation: 1,
            files: vec![AnalysisFile {
                file: 0,
                key: "@".into(),
                path: ENTRY.into(),
            }],
            diagnostics: vec![AnalysisDiagnostic {
                anchor: None,
                span_origin: Some("synthetic".into()),
                code: "SHK-H001".into(),
                severity: "error".into(),
                message: "unfilled hole ?from_macro expects Int".into(),
                span: Some(SourceLoc {
                    file: 0,
                    start: call_start,
                    end: call_end,
                }),
                related: vec![],
                suggested_fixes: vec![],
            }],
            types: vec![AnalysisType {
                span: SourceLoc {
                    file: 0,
                    start: call_start,
                    end: call_end,
                },
                ty: "Int".into(),
            }],
            symbols: vec![],
            references: vec![],
        };
        let err = extract_stage2_holes(&names, &sources, &resp)
            .err()
            .expect("synthetic macro call span must be rejected");
        assert!(err.contains("SHK-H002"), "{err}");
    }
}
