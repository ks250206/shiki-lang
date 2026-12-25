//! Quick fixes are derived from the current analysis, never client-supplied edits.
use super::{transport::Analysis, *};
use shiki_compiler::stage2_query::{AnalysisDiagnostic, SuggestedFix};

pub(super) fn intersects(text: &str, params: &Value, start: usize, end: usize) -> bool {
    let r = &params["range"];
    offset(text, &r["start"]).is_some_and(|a| a <= end)
        && offset(text, &r["end"]).is_some_and(|b| b >= start)
}

impl Analysis {
    pub(super) fn diagnostic(&self, d: &AnalysisDiagnostic) -> (String, Value) {
        let (url, r) = d
            .span
            .as_ref()
            .and_then(|s| self.location(s))
            .unwrap_or_else(|| (&self.request.modules[0].path, range("", Span::default())));
        let mut value = json!({"source":"Shiki","code":d.code,"message":d.message,"range":r,
            "severity":if d.severity=="warning" {2} else {1}});
        if d.code.starts_with("SHK-") {
            value["codeDescription"] = json!({"href":"https://ks250206.github.io/shiki-lang/en/reference/cli/#diagnostic-code-families"});
        }
        let related: Vec<_> = d
            .related
            .iter()
            .filter_map(|info| {
                let (uri, range) = self.location(&info.span)?;
                Some(json!({"location":{"uri":uri,"range":range},"message":info.message}))
            })
            .collect();
        if !related.is_empty() {
            value["relatedInformation"] = json!(related);
        }
        (url.to_owned(), value)
    }

    fn suggested_edit(&self, state: &Server, fix: &SuggestedFix) -> Option<Value> {
        let mut changes = BTreeMap::<String, Vec<Value>>::new();
        let mut edits: Vec<_> = fix.edits.iter().collect();
        edits.sort_by_key(|e| e.span);
        if edits.is_empty()
            || edits
                .windows(2)
                .any(|w| w[0].span.file == w[1].span.file && w[0].span.end > w[1].span.start)
        {
            return None;
        }
        for e in edits {
            let (url, range) = self.location(&e.span)?;
            let source = &self.request.modules[e.span.file].source;
            if !state.editable(url, source) {
                return None;
            }
            if e.span.file != 0 {
                let p = workspace::path(url)?;
                if state.workspace.as_ref()?.sources.get(&p)? != source {
                    return None;
                }
            }
            changes
                .entry(url.to_owned())
                .or_default()
                .push(json!({"range":range,"newText":e.replacement}));
        }
        Some(state.edits(changes))
    }

    pub fn fixes(
        &self,
        state: &Server,
        params: &Value,
        roots: &BTreeMap<PathBuf, Box<Analysis>>,
        imports: &[Import],
    ) -> Value {
        let mut actions = vec![];
        let source = &self.request.modules[0].source;
        // Preserve the original host lint actions (including selective
        // imports from bundled modules). Compiler fixes below are independent.
        if !self.has_errors()
            && let Some(Value::Array(lints)) = state.code_actions(params)
        {
            actions.extend(lints)
        }
        for d in &self.response.diagnostics {
            let Some(span) = d.span else { continue };
            if span.file != 0 || !intersects(source, params, span.start, span.end) {
                continue;
            }
            for fix in &d.suggested_fixes {
                if let Some(edit) = self.suggested_edit(state, fix) {
                    actions.push(json!({"title":fix.title,"kind":"quickfix","diagnostics":[self.diagnostic(d).1],"edit":edit}));
                }
            }
        }
        for import in imports {
            import.actions(
                state,
                &self.request.modules[0].path,
                source,
                &mut actions,
                |path, name| {
                    roots.get(path).is_some_and(|r| {
                        !r.has_errors()
                            && r.response.symbols.iter().any(|s| {
                                s.file == 0
                                    && s.visibility == "public"
                                    && !matches!(s.kind.as_str(), "method" | "variant")
                                    && s.name == name
                            })
                    })
                },
            );
        }
        Value::Array(actions)
    }
}

pub(super) struct Import {
    pub candidates: BTreeMap<PathBuf, String>,
    word: String,
    qualifier: Option<String>,
    site: Span,
    diagnostic: Value,
}

impl Import {
    pub fn discover(
        state: &Server,
        path: &Path,
        params: &Value,
        diagnostic: Value,
    ) -> Option<Self> {
        let code = diagnostic["code"].as_str()?;
        let message = diagnostic["message"].as_str()?;
        // Stage 2 can report the operator on a qualified call before it
        // reports the missing module, e.g. helper.f(1) + helper.f(2).
        let unknown_operand = code == "SHK-T001"
            && message.starts_with("operator '")
            && message.ends_with("' is not defined for _");
        if !(matches!(code, "SHK-N001" | "SHK-N002" | "SHK-N003")
            || message.contains("not an imported module")
            || unknown_operand
            || (code == "SHK-T001"
                && message.starts_with("no method ")
                && message.ends_with(" on _")))
            || message.contains("duplicate")
            || message.contains("no field")
            || message.contains("no variant")
        {
            return None;
        }
        let text = &state.docs.get(path)?.text;
        let start = offset(text, &diagnostic["range"]["start"])?;
        let end = offset(text, &diagnostic["range"]["end"])?;
        let tokens = navigate::words(text);
        let at = tokens
            .iter()
            .position(|t| t.span.start <= start && start < t.span.end && t.kind == Kind::Ident)?;
        let first = if at >= 2 && tokens[at - 1].text(text) == "." {
            at - 2
        } else {
            at
        };
        let qualified = tokens.get(first + 1).is_some_and(|t| t.text(text) == ".");
        if unknown_operand && !qualified {
            return None;
        }
        let qualifier = qualified.then(|| tokens[first].text(text).to_owned());
        let token = tokens.get(if qualified { first + 2 } else { first })?;
        if !intersects(
            text,
            params,
            tokens[first].span.start,
            token.span.end.max(end),
        ) {
            return None;
        }
        let word = token.text(text).to_owned();
        if !editor::valid_identifier(&word) {
            return None;
        }
        let project = state.project(path).ok()?;
        let mut candidates = state.workspace.as_ref()?.candidates(&project, &word);
        let existing = crate::imports::parse_imports(text).ok()?;
        candidates.retain(|_, module| {
            let alias = module.rsplit('.').next().unwrap();
            // Check before scheduling any speculative analysis. A local,
            // parameter or top-level name must not capture the new alias.
            qualifier.as_deref().is_none_or(|q| q == alias)
                && !existing.iter().any(|i| {
                    i.path == *module
                        || i.alias.text == alias
                        || i.names.iter().any(|n| n.text == word || n.text == alias)
                })
                && !tokens.iter().enumerate().any(|(i, t)| {
                    // Other qualified uses and member names do not bind the alias.
                    i != first
                        && t.kind == Kind::Ident
                        && t.text(text) == alias
                        && (i == 0 || tokens[i - 1].text(text) != ".")
                        && tokens.get(i + 1).is_none_or(|next| next.text(text) != ".")
                })
        });
        Some(Self {
            candidates,
            word,
            qualifier,
            site: token.span,
            diagnostic,
        })
    }

    pub fn actions(
        &self,
        state: &Server,
        url: &str,
        text: &str,
        out: &mut Vec<Value>,
        public: impl Fn(&Path, &str) -> bool,
    ) {
        for (p, module) in &self.candidates {
            let alias = module.rsplit('.').next().unwrap();
            if !public(p, &self.word) {
                continue;
            }
            let at = insertion(text);
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let pos = position(text, at);
            let mut edits = vec![
                json!({"range":{"start":pos,"end":pos},"newText":format!("import {module}{newline}")}),
            ];
            if self.qualifier.is_none() {
                edits.push(json!({"range":range(text,self.site),"newText":format!("{alias}.{}",self.word)}));
            }
            let edit = state.edits(BTreeMap::from([(url.to_string(), edits)]));
            out.push(json!({"title":format!("Import {} from {module}",self.word),"kind":"quickfix","diagnostics":[self.diagnostic],"edit":edit}));
        }
    }
}

// Header items end at a separator outside a selective import's braces.
// Keep trailing comments on their line and doc comments attached to the next item.
fn insertion(text: &str) -> usize {
    let (tokens, _) = shiki_syntax::lex_recovering(text);
    let mut at = 0;
    let mut header = false;
    let mut depth = 0;
    for t in tokens {
        let word = t.text(text);
        if t.kind == Kind::Trivia {
            continue;
        }
        if !header {
            if t.kind == Kind::Newline || word == "pub" {
                continue;
            }
            if !matches!(word, "module" | "import") {
                break;
            }
            header = true;
        }
        if word == "{" {
            depth += 1
        }
        if word == "}" {
            depth -= 1
        }
        if depth == 0 && (t.kind == Kind::Newline || word == ";") {
            at = t.span.end;
            header = false;
        }
    }
    at
}
