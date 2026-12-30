//! Stdio LSP. Keep open buffers authoritative, including imports.
use crate::{Project, package};
use lsp_server::{Message, Notification, Response};
use serde_json::{Value, json};
use shiki_syntax::{Diagnostic, Fallible, Kind, Program, Span, lex};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use url::Url;
mod actions;
mod analysis;
mod attributes;
mod complete;
mod editor;
mod fixes;
mod implementations;
mod navigate;
mod rename;
mod scoped_imports;
mod seed;
mod semantic;
mod structure;
mod symbols;
mod transport;
mod worker;
mod workspace;

#[derive(Default)]
struct Server {
    workspace: Option<workspace::Index>,
    docs: BTreeMap<PathBuf, Document>,
    published: BTreeSet<String>,
    // One successful check per open document. Re-resolve all files (including
    // unsaved overlays) before lookup. Do not persist private editor buffers.
    checks: BTreeMap<PathBuf, (String, Vec<Value>)>,
    versioned_edits: bool,
    /// The client renders Markdown hovers.
    markdown: bool,
    snippets: bool,
    cow_lenses: bool,
    /// The workspace folders, for workspace/symbol.
    roots: Vec<PathBuf>,
    folders: BTreeMap<PathBuf, PathBuf>,
    open_uris: BTreeMap<PathBuf, String>,
    register_watchers: bool,
}
#[derive(Clone)]
struct Document {
    text: String,
    version: i64,
}
type Sources = Vec<(String, String)>;

/// The files of one checked document. The program has the offsets of
/// `files`, which the host may have rewritten for the frozen parser. The
/// client only knows the offsets of `text`.
#[derive(Default)]
struct Loaded {
    files: Sources,
    report: crate::LoadReport,
    lint: package::LintConfig,
}

impl Loaded {
    fn text(&self, file: usize) -> &str {
        let original = self.report.original.get(file);
        original.map_or(&self.files[file].1, |(_, text)| text)
    }

    /// The span in `text`, or `None` if only the frozen parser reads it.
    fn written(&self, span: Span) -> Option<Span> {
        self.report.original_span(span)
    }

    /// The source text of a span as the user wrote it.
    fn slice(&self, span: Span) -> Option<&str> {
        let span = self.written(span)?;
        self.text(span.file).get(span.start..span.end)
    }

    /// The type at `span` as the user writes it. The seed only checks what
    /// `Simd[T, N]` is lowered to.
    fn type_name(&self, span: Span, ty: &shiki_interpreter::Ty) -> String {
        let vectors = self.report.vectors.as_ref();
        vectors
            .and_then(|v| v.get(&span).cloned())
            .unwrap_or_else(|| ty.to_string())
    }

    /// An offset, and a token, of the open document in the program.
    fn checked_offset(&self, at: usize) -> usize {
        self.report.rewrites.first().map_or(at, |r| r.forward(at))
    }

    fn checked_span(&self, span: Span) -> Span {
        let rewrite = self.report.rewrites.first();
        rewrite.map_or(span, |r| r.forward_span(span))
    }
}

/// Documents without a file (`untitled:`, notebook cells) are keyed by a
/// path that no file system holds, and published under their own URI.
static VIRTUAL: std::sync::Mutex<BTreeMap<PathBuf, String>> =
    std::sync::Mutex::new(BTreeMap::new());

fn virtual_root() -> PathBuf {
    std::env::temp_dir().join("shiki-lsp-virtual")
}

fn virtual_path(uri: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(uri.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let path = virtual_root().join(hex).join("untitled.shiki");
    VIRTUAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.clone(), uri.to_owned());
    path
}

fn file(params: &Value) -> Option<PathBuf> {
    let text = params["textDocument"]["uri"].as_str()?;
    let url = Url::parse(text).ok()?;
    if url.scheme() != "file" {
        return Some(virtual_path(text));
    }
    let path = url
        .to_file_path()
        .ok()
        .filter(|path| path.is_absolute() && path.to_str().is_some());
    // A Unix file URI from a remote editor has no drive on Windows.
    // Analyze the overlay without guessing a local directory for imports.
    if cfg!(windows) && path.is_none() && url.host_str().is_none() {
        return Some(virtual_path(text));
    }
    path.map(|p| workspace::identity(&p))
}
fn uri(path: &Path) -> String {
    if let Some(uri) = VIRTUAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
    {
        return uri.clone();
    }
    Url::from_file_path(path)
        .expect("absolute document path")
        .to_string()
}

fn source_uri(source: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "shiki-source:/{:x}.shiki",
        Sha256::digest(source.as_bytes())
    )
}

fn capabilities() -> Value {
    json!({
        "capabilities":{"positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":2,"save":true},
        "renameProvider":{"prepareProvider":true},
        "signatureHelpProvider":{"triggerCharacters":["(",","]},
        "inlayHintProvider":true,
        "experimental":{"shikiProof":true},
        "referencesProvider":true,"hoverProvider":true,"definitionProvider":true,
        "documentHighlightProvider":true,"foldingRangeProvider":true,"implementationProvider":true,
        "codeLensProvider":{"resolveProvider":false},
        "executeCommandProvider":{"commands":["shiki.explainCopy"]},
        "completionProvider":{"triggerCharacters":[".","@","(",","]},
        "documentFormattingProvider":true,"documentRangeFormattingProvider":true,
        "codeActionProvider":{"codeActionKinds":["quickfix"]},
        "documentSymbolProvider":true,"workspaceSymbolProvider":true,
        "semanticTokensProvider":{"legend":symbols::legend(),"full":true,"range":false}},
        "serverInfo":{"name":"shiki","version":env!("CARGO_PKG_VERSION")}
    })
}

// The language uses byte spans. LSP's default character count is UTF-16.
fn position(text: &str, byte: usize) -> Value {
    let (line, prefix) = crate::line_prefix(text, byte);
    json!({"line":line,"character":prefix.encode_utf16().count()})
}

/// The LSP positions of many spans in one text: its line starts are found
/// once, so a reply with a position per token or diagnostic stays linear
/// in the size of the text (ADR 0213).
pub(super) struct Positions<'a>(crate::Lines<'a>);

impl<'a> Positions<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self(crate::Lines::new(text))
    }

    pub(super) fn position(&self, byte: usize) -> Value {
        let (line, prefix) = self.0.prefix(byte);
        json!({"line":line,"character":prefix.encode_utf16().count()})
    }

    pub(super) fn range(&self, span: Span) -> Value {
        json!({"start":self.position(span.start),"end":self.position(span.end)})
    }
}
fn offset(text: &str, position: &Value) -> Option<usize> {
    let line = usize::try_from(position["line"].as_u64()?).ok()?;
    let column = usize::try_from(position["character"].as_u64()?).ok()?;
    let start = crate::line_starts(text).nth(line)?;
    let row = text[start..].split(['\r', '\n']).next()?;
    let mut n = 0;
    for (i, c) in row.char_indices() {
        if n == column {
            return Some(start + i);
        }
        n += c.len_utf16();
    }
    (column >= n).then_some(start + row.len())
}
fn range(text: &str, span: Span) -> Value {
    Positions::new(text).range(span)
}

impl Server {
    /// Read the client capabilities and workspace folders of `initialize`.
    fn configure(&mut self, params: &Value) {
        let capabilities = &params["capabilities"];
        self.cow_lenses = params["initializationOptions"]["cowCodeLens"] == true;
        self.versioned_edits =
            capabilities["workspace"]["workspaceEdit"]["documentChanges"] == true;
        self.snippets =
            capabilities["textDocument"]["completion"]["completionItem"]["snippetSupport"] == true;
        self.markdown = capabilities["textDocument"]["hover"]["contentFormat"]
            .as_array()
            .and_then(|formats| formats.first())
            .is_some_and(|f| f == "markdown");
        self.register_watchers =
            capabilities["workspace"]["didChangeWatchedFiles"]["dynamicRegistration"] == true;
        let mut roots: Vec<PathBuf> = params["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f["uri"].as_str())
            .chain(params["rootUri"].as_str())
            .filter_map(|u| Url::parse(u).ok()?.to_file_path().ok())
            .collect();
        for root in &mut roots {
            let canonical = workspace::identity(root);
            self.folders.insert(canonical.clone(), root.clone());
            *root = canonical;
        }
        roots.dedup();
        self.roots = roots;
    }

    /// Answer a request after initialize.
    fn request(&mut self, id: lsp_server::RequestId, method: &str, params: &Value) -> Response {
        let result = match method {
            "textDocument/prepareRename" | "textDocument/rename" => {
                return match self.rename_request(method, params) {
                    Ok(result) => Response::new_ok(id, result),
                    // RequestFailed: the client shows the reason.
                    Err(message) => Response::new_err(id, -32803, message),
                };
            }
            "textDocument/foldingRange" => file(params)
                .and_then(|path| self.docs.get(&path))
                .map_or_else(|| json!([]), |d| structure::folds(&d.text)),
            "textDocument/codeLens" => self.copy_lenses(params).unwrap_or(json!([])),
            "textDocument/codeAction" => self.seed_actions(params),
            "textDocument/documentSymbol" => self.document_symbols(params).unwrap_or(Value::Null),
            "workspace/symbol" => self.workspace_symbols(params),
            "textDocument/semanticTokens/full" => {
                self.semantic_tokens(params).unwrap_or(Value::Null)
            }
            "textDocument/rangeFormatting" => self.range_formatting(params).unwrap_or(json!([])),
            "shiki/source"
            | "shiki/proof"
            | "textDocument/documentHighlight"
            | "textDocument/implementation"
            | "textDocument/inlayHint"
            | "textDocument/signatureHelp"
            | "textDocument/hover"
            | "textDocument/references"
            | "textDocument/definition"
            | "textDocument/formatting"
            | "textDocument/completion" => self.query(method, params).unwrap_or(Value::Null),
            _ => {
                return Response::new_err(id, -32601, format!("unknown method {method}"));
            }
        };
        Response::new_ok(id, result)
    }

    fn client_uri(&self, p: &Path) -> String {
        let p = workspace::identity(p);
        if let Some(url) = self.open_uris.get(&p) {
            return url.clone();
        }
        if let Some((root, folder)) = self
            .folders
            .iter()
            .filter(|(r, _)| p.starts_with(r))
            .max_by_key(|(r, _)| r.components().count())
        {
            return uri(&folder.join(p.strip_prefix(root).unwrap()));
        }
        // Without workspaceFolders, keep the client's spelling of the
        // containing directory for unopened siblings as well. A symlink
        // to a single file must never redirect a sibling's location.
        for (open, url) in &self.open_uris {
            if open.parent() == p.parent()
                && let Some(name) = p.file_name()
                && let Some(path) = Url::parse(url).ok().and_then(|u| u.to_file_path().ok())
                && path.parent() != open.parent()
            {
                let sibling = path.with_file_name(name);
                if workspace::identity(&sibling) == p {
                    return uri(&sibling);
                }
            }
        }
        uri(&p)
    }

    fn overlay(&self, path: &Path) -> Option<&str> {
        self.docs
            .get(path)
            .or_else(|| self.docs.get(&workspace::identity(path)))
            .map(|doc| doc.text.as_str())
    }

    fn read(&self, path: &Path) -> io::Result<String> {
        if let Some(text) = self.overlay(path) {
            return Ok(text.to_owned());
        }
        // A document without a file imports standard modules only (ADR
        // 0130): its directory is a made-up path, never read from disk.
        if path.starts_with(virtual_root()) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "a document without a file imports only standard modules",
            ));
        }
        fs::read_to_string(path)
    }
    fn project(&self, entry: &Path) -> Result<Project, package::Error> {
        if entry.starts_with(virtual_root()) {
            return Ok(Project::file(entry.to_str().expect("UTF-8 path")));
        }
        for dir in entry.ancestors().skip(1) {
            if dir.join("shiki.toml").is_file() && entry.starts_with(dir.join("src")) {
                let mut project = package::open_readonly(Some(dir))?;
                // A path dependency may also have a locked snapshot. Let both
                // frontends read its live overlay, including speculative edits.
                for package in &mut project.packages {
                    if !package.registry {
                        package.snapshot = None;
                    }
                }
                project.entry = entry.to_owned();
                return Ok(project);
            }
        }
        Ok(Project::file(entry.to_str().expect("UTF-8 file URI")))
    }
    fn program(&self, entry: &Path, loaded: &mut Loaded) -> Fallible<Program> {
        self.program_source(entry, &self.docs[entry].text, loaded)
    }
    /// Load `source` as the text of `entry`. Replaces what `loaded` holds.
    fn program_source(&self, entry: &Path, source: &str, loaded: &mut Loaded) -> Fallible<Program> {
        *loaded = Loaded::default();
        let Loaded {
            files,
            report,
            lint,
        } = loaded;
        files.push((self.client_uri(entry), source.to_owned()));
        let project = self.project(entry).map_err(|e| {
            Diagnostic::new(
                "SHK-I004",
                Span::default(),
                format!("{}: {}", e.file.display(), e.message),
            )
        })?;
        *lint = project.lint.clone();
        report.vectors = Some(Default::default());
        let result = crate::load_snapshot(
            &project,
            files,
            source.to_owned(),
            false,
            Some(report),
            |path| self.read(path),
        );
        for (id, (location, text)) in files.iter_mut().enumerate().skip(1) {
            let path = Path::new(location);
            let original = report
                .original
                .get(id)
                .map_or(text.as_str(), |(_, s)| s.as_str());
            *location = if !path.is_absolute() || report.virtual_files.contains(&id) {
                source_uri(original)
            } else {
                self.client_uri(path)
            };
        }
        result
    }
    fn publish(&mut self, output: &mut impl Write) -> io::Result<()> {
        let mut messages = BTreeMap::<String, Vec<Value>>::new();
        for (path, doc) in &self.docs {
            messages.entry(self.client_uri(path)).or_default();
            let mut loaded = Loaded::default();
            let result = self.program(path, &mut loaded);
            let Loaded {
                mut files,
                report,
                lint: lint_config,
            } = loaded;
            let lint_key = format!("{:?}", lint_config.rules);
            let key = if result.is_ok()
                && report.bindings.is_empty()
                && !shiki_compiler::incremental::disabled()
            {
                let mut fields = vec!["editor", lint_key.as_str()];
                for (name, source) in &report.original {
                    fields.extend([name.as_str(), source.as_str()]);
                }
                shiki_compiler::incremental::key(&fields)
            } else {
                None
            };
            if let Some((previous, diagnostics)) = self.checks.get(path)
                && key.as_ref() == Some(previous)
            {
                messages
                    .entry(self.client_uri(path))
                    .or_default()
                    .extend_from_slice(diagnostics);
                continue;
            }
            // A document that checks shows its lint warnings instead.
            if report.bindings.is_empty()
                && let Ok(program) = &result
                && let Ok(checked) = shiki_interpreter::check(program)
            {
                let list = messages.entry(self.client_uri(path)).or_default();
                let start = list.len();
                let lines = Positions::new(&doc.text);
                for mut f in crate::development::findings(&files[0].1, program, &checked) {
                    if f.suppressed.is_none()
                        && lint_config.get(f.code) != Some(package::LintSeverity::Allow)
                    {
                        let severity =
                            if lint_config.get(f.code) == Some(package::LintSeverity::Deny) {
                                1
                            } else {
                                2
                            };
                        f.span = report.closest_span(&files, f.span);
                        list.push(actions::diagnostic(&lines, &f, severity));
                    }
                }
                if let Some(key) = key {
                    self.checks
                        .insert(path.clone(), (key, list[start..].to_vec()));
                }
                continue;
            }
            let errors = report.merge(crate::collect_diagnostics(result, &files), &mut files);
            let lines: Vec<Positions> = files.iter().map(|(_, s)| Positions::new(s)).collect();
            for d in errors {
                let file = &files[d.span.file].0;
                let list = messages.entry(file.clone()).or_default();
                let item = json!({"source":"Shiki","severity":1,"code":d.code,"message":d.message,"range":lines[d.span.file].range(d.span)});
                if !list.contains(&item) {
                    list.push(item);
                }
            }
        }
        self.publish_messages(messages, output)
    }

    fn publish_messages(
        &mut self,
        mut messages: BTreeMap<String, Vec<Value>>,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let mut versions = BTreeMap::new();
        for (path, doc) in &self.docs {
            versions.insert(self.client_uri(path), doc.version);
            messages.entry(self.client_uri(path)).or_default();
        }
        let current = messages.keys().cloned().collect();
        for old in std::mem::replace(&mut self.published, current) {
            messages.entry(old).or_default();
        }
        for (path, diagnostics) in messages {
            let mut params = json!({"uri":path,"diagnostics":diagnostics});
            if let Some(version) = versions.get(&path) {
                params["version"] = json!(version);
            }
            Message::Notification(Notification::new(
                "textDocument/publishDiagnostics".into(),
                params,
            ))
            .write(output)?;
        }
        Ok(())
    }
    fn update(&mut self, method: &str, p: &Value) -> bool {
        let Some(path) = file(p) else { return false };
        let doc = &p["textDocument"];
        let version = doc["version"].as_i64().unwrap_or_default();
        match method {
            "textDocument/didOpen" => {
                let Some(text) = doc["text"].as_str() else {
                    return false;
                };
                self.open_uris
                    .insert(path.clone(), doc["uri"].as_str().unwrap().to_owned());
                self.docs.insert(
                    path,
                    Document {
                        text: text.into(),
                        version,
                    },
                );
            }
            "textDocument/didChange" => {
                let Some(old) = self.docs.get_mut(&path) else {
                    return false;
                };
                if version <= old.version {
                    return false;
                }
                let Some(changes) = p["contentChanges"].as_array() else {
                    return false;
                };
                let mut text = old.text.clone();
                for change in changes {
                    let Some(new) = change["text"].as_str() else {
                        return false;
                    };
                    if let Some(r) = change.get("range") {
                        let (Some(a), Some(b)) =
                            (offset(&text, &r["start"]), offset(&text, &r["end"]))
                        else {
                            return false;
                        };
                        if a > b {
                            return false;
                        }
                        text.replace_range(a..b, new);
                    } else {
                        text = new.to_owned();
                    }
                }
                *old = Document { text, version };
            }
            "textDocument/didClose" => {
                self.docs.remove(&path);
                self.open_uris.remove(&path);
                self.checks.remove(&path);
            }
            "textDocument/didSave" => {}
            _ => return false,
        }
        true
    }
    fn navigation<'a>(
        &self,
        path: &Path,
        loaded: &'a Loaded,
        program: &'a Program,
        checked: Option<&'a shiki_interpreter::Checked<'a>>,
    ) -> navigate::Index<'a> {
        let files = &loaded.files;
        let project = self.project(path).ok();
        // An import resolves in the package of the file that declares it:
        // the open document's, or the package whose sources hold the file.
        let module_file = |file: usize, import: &str| {
            let project = project.as_ref()?;
            let from = if file == 0 {
                0
            } else {
                let path = workspace::path(&files.get(file)?.0)?;
                project
                    .packages
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| path.starts_with(&p.src))
                    .max_by_key(|(_, p)| p.src.components().count())?
                    .0
            };
            let (id, module) = project.resolve(from, import);
            Some(self.client_uri(&project.module_file(id, &module)))
        };
        navigate::Index::new(loaded, program, checked, &module_file)
    }
    fn query(&self, method: &str, p: &Value) -> Option<Value> {
        if method == "shiki/source" {
            // Only return verified modules reachable from an open document. Never
            // interpret a client-supplied virtual URI as a filesystem path.
            let requested = p["uri"].as_str()?.strip_prefix("shiki-source:/")?;
            for path in self.docs.keys() {
                let mut loaded = Loaded::default();
                let _ = self.program(path, &mut loaded);
                let file = loaded
                    .files
                    .iter()
                    .position(|(url, _)| url.strip_prefix("shiki-source:/") == Some(requested));
                if let Some(file) = file {
                    return Some(json!(loaded.text(file)));
                }
            }
            return None;
        }
        let path = file(p)?;
        let text = &self.docs.get(&path)?.text;
        if method == "textDocument/formatting" {
            let Some(new) = format(text) else {
                return Some(json!([]));
            };
            let all = Span {
                file: 0,
                start: 0,
                end: text.len(),
            };
            return Some(if *text == new {
                json!([])
            } else {
                json!([{"range":range(text,all),"newText":new}])
            });
        }
        if method == "textDocument/inlayHint" {
            let mut loaded = Loaded::default();
            let program = self.program(&path, &mut loaded).ok()?;
            let checked = shiki_interpreter::check(&program).ok()?;
            return editor::hints(&loaded, &checked, &p["range"]);
        }
        let cursor = offset(text, &p["position"])?;
        if method == "textDocument/signatureHelp" {
            return self.signature_help(&path, text, cursor);
        }
        if text[..cursor].contains('@')
            && let Ok(snapshot) = self.snapshot(&path, 0)
            && let Some(result) = attributes::request(&snapshot.modules, cursor, method)
        {
            return Some(result);
        }
        if method == "textDocument/completion" {
            return Some(self.complete(&path, text, cursor));
        }
        let mut loaded = Loaded::default();
        let program = self.program(&path, &mut loaded).ok()?;
        let cursor = loaded.checked_offset(navigate::normalize(text, cursor));
        let files = &loaded.files;
        if method == "textDocument/definition"
            && let Some(expansion) = program.expansions.iter().find(|m| {
                m.reference.file == 0 && (m.reference.start..m.reference.end).contains(&cursor)
            })
        {
            // Keep the original reference, even if comptime folded the
            // expression away. Argument references still use the checker.
            let target = loaded.written(expansion.definition.name.span)?;
            let file = &files[target.file].0;
            return Some(json!({"uri":file,"range":range(loaded.text(target.file),target)}));
        }
        // Still answer from the declarations while the file has errors.
        let checked = shiki_interpreter::check(&program).ok();
        if method == "shiki/proof" {
            return editor::proof(&loaded, &program, checked.as_ref()?, cursor);
        }
        let index = self.navigation(&path, &loaded, &program, checked.as_ref());
        let lines: Vec<Positions> = (0..files.len())
            .map(|file| Positions::new(loaded.text(file)))
            .collect();
        // Text that only the frozen parser reads has no location.
        let location = |s: Span| {
            let s = loaded.written(s)?;
            Some(json!({"uri":files[s.file].0,"range":lines[s.file].range(s)}))
        };
        let resolved = index.resolve(0, cursor);
        match method {
            "textDocument/definition" => location(resolved?.1),
            "textDocument/documentHighlight" => {
                let (_, decl) = resolved?;
                let sites = std::iter::once(decl)
                    .chain(index.uses(decl))
                    .filter_map(|s| Some((loaded.written(s)?, s == decl)));
                // Local and parameter bindings are absent from the item index.
                let assignable = index
                    .decl(decl)
                    .is_none_or(|d| d.item == navigate::Item::Field);
                Some(structure::highlights(text, assignable, sites))
            }
            "textDocument/implementation" => Some(Value::Array(
                structure::seed_implementations(&index, resolved?.1)
                    .into_iter()
                    .filter_map(location)
                    .collect(),
            )),
            "textDocument/references" => {
                let (_, decl) = resolved?;
                let mut sites = index.uses(decl);
                if p["context"]["includeDeclaration"] == true {
                    sites.insert(0, decl);
                }
                // A rewritten form can read one name twice.
                let mut found: Vec<Value> = vec![];
                for site in sites.into_iter().filter_map(location) {
                    if !found.contains(&site) {
                        found.push(site);
                    }
                }
                Some(Value::Array(found))
            }
            "textDocument/hover" => self.hover(&index, cursor, resolved),
            _ => None,
        }
    }

    /// A resolved name shows its type, or its declaration as written for a
    /// type, constant, variant or trait method, then its `///`
    /// documentation and contracts. Any other expression shows its type.
    fn hover(
        &self,
        index: &navigate::Index<'_>,
        cursor: usize,
        resolved: Option<(Span, Span)>,
    ) -> Option<Value> {
        let loaded = index.loaded;
        let typed = index.checked.and_then(|c| c.symbol_at(0, cursor));
        let (span, label, docs) = match resolved {
            // Generated layout code (ADR 0108) shows its type alone.
            _ if let Some((span, Some(raw), Some(ty))) = typed
                && raw.is_synthetic() =>
            {
                (span, ty.to_string(), String::new())
            }
            Some((site, decl)) => {
                let item = index.decls.iter().find(|d| d.span == decl).map(|d| d.item);
                let ty = index.checked.and_then(|c| {
                    let read = || {
                        let (span, _, ty) = c.definition(site).and(typed)?;
                        Some(loaded.type_name(span, ty?))
                    };
                    let declared = c.type_at(decl).map(|ty| loaded.type_name(decl, ty));
                    declared.or_else(read)
                });
                let declared = matches!(
                    item,
                    Some(
                        navigate::Item::Type
                            | navigate::Item::Const
                            | navigate::Item::Variant
                            | navigate::Item::TraitMethod
                    )
                );
                let label = match ty {
                    Some(ty) if !declared => match loaded.slice(decl) {
                        Some(name) if !decl.is_synthetic() => format!("{name}: {ty}"),
                        _ => ty,
                    },
                    _ => index.signature(decl),
                };
                (site, label, index.documentation(decl))
            }
            None => {
                let (span, _, ty) = typed?;
                (span, loaded.type_name(span, ty?), String::new())
            }
        };
        let value = if self.markdown {
            let mut value = format!("```shiki\n{label}\n```");
            if !docs.is_empty() {
                value.push_str("\n\n");
                value.push_str(&docs);
            }
            json!({"kind":"markdown","value":value})
        } else if docs.is_empty() {
            json!({"kind":"plaintext","value":label})
        } else {
            json!({"kind":"plaintext","value":format!("{label}\n\n{docs}")})
        };
        let span = loaded.written(span)?;
        Some(json!({"contents":value,"range":range(loaded.text(0),span)}))
    }
}

/// The frozen formatter first: it handles every form that it can parse.
fn format(text: &str) -> Option<String> {
    crate::fmt::format_host(text)
        .ok()
        .or_else(|| crate::frontend::format_host(text))
}

/// One framed message: the JSON body, or `None` at the end of the input.
/// A malformed header cannot be resynchronized and ends the session; a
/// body that is not a JSON-RPC message is answered and skipped.
fn read_frame(input: &mut impl io::BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut size = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let Some(header) = line.strip_suffix("\r\n") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("malformed header: {line:?}"),
            ));
        };
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            size = Some(value.trim().parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
            })?);
        }
    }
    let size =
        size.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no Content-Length"))?;
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0; size];
    input.read_exact(&mut body)?;
    Ok(Some(body))
}

/// A JSON-RPC error that answers no particular request (`id` null).
fn error_without_id(output: &mut impl Write, code: i32, message: &str) -> io::Result<()> {
    let body =
        json!({"jsonrpc":"2.0","id":null,"error":{"code":code,"message":message}}).to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())
}

/// Decode a frame. `Err` is the JSON-RPC error to answer it with: Parse
/// error (-32700) for text that is not JSON, Invalid Request (-32600) for
/// JSON that is not a request, response or notification.
fn decode(body: &[u8]) -> Result<Message, (i32, String)> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| (-32700, format!("parse error: {e}")))?;
    serde_json::from_value(value).map_err(|e| (-32600, format!("invalid request: {e}")))
}

fn protocol() -> io::Result<()> {
    use std::sync::mpsc;
    use transport::Event;
    let (tx, rx) = mpsc::channel();
    let mut queue =
        (crate::frontend::primary() == "stage2").then(|| worker::Queue::new(tx.clone()));
    std::thread::Builder::new()
        .name("shiki-lsp-input".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                let frame = read_frame(&mut input, usize::MAX);
                let done = !matches!(frame, Ok(Some(_)));
                if tx.send(Event::Input(frame)).is_err() || done {
                    break;
                }
            }
        })?;
    let mut output = io::stdout().lock();
    let mut state = Server::default();
    let mut initialized = false;
    let mut shutdown = false;
    let mut deferred = std::collections::VecDeque::new();
    loop {
        let deadline = match &mut queue {
            Some(q) => q.drive(&mut state, &mut output)?,
            None => None,
        };
        output.flush()?;
        let event = if let Some(event) = deferred.pop_front() {
            event
        } else if let Some(deadline) = deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        } else {
            let Ok(e) = rx.recv() else { break };
            e
        };
        let body = match event {
            Event::Input(frame) => match frame? {
                Some(b) => b,
                None => break,
            },
            Event::Reply(id, result) => {
                if let Some(q) = &mut queue {
                    q.reply(id, result, &state, &mut output)?;
                }
                continue;
            }
            Event::Diagnostics(generation, messages) => {
                if let Some(q) = &mut queue {
                    q.publish(generation, messages, &mut state, &mut output)?;
                }
                continue;
            }
            Event::Deadline(id) => {
                if let Some(q) = &mut queue {
                    q.expire(id, &mut output)?;
                }
                continue;
            }
            Event::Answer(id, response) => {
                if let Some(q) = &mut queue {
                    q.answer(id, response, &mut output)?;
                }
                continue;
            }
        };
        let message = match decode(&body) {
            Ok(message) => message,
            Err((code, reason)) => {
                error_without_id(&mut output, code, &reason)?;
                output.flush()?;
                continue;
            }
        };
        match message {
            Message::Request(req) => {
                let method = req.method.as_str();
                if initialized
                    && !shutdown
                    && matches!(
                        method,
                        "textDocument/prepareRename"
                            | "textDocument/rename"
                            | "textDocument/implementation"
                            | "workspace/symbol"
                            | "textDocument/references"
                    )
                    && state.revalidate_workspace()
                    && let Some(q) = &mut queue
                {
                    q.update(&state, "workspace/didChangeWatchedFiles", &mut output)?;
                }
                let response = match method {
                    "initialize" if initialized => Response::new_err(
                        req.id,
                        -32600,
                        "the server is already initialized".into(),
                    ),
                    "initialize" => {
                        initialized = true;
                        state.configure(&req.params);
                        Response::new_ok(req.id, capabilities())
                    }
                    // ServerNotInitialized
                    _ if !initialized => Response::new_err(
                        req.id,
                        -32002,
                        "the server is not initialized; send initialize first".into(),
                    ),
                    "shutdown" => {
                        shutdown = true;
                        if let Some(mut q) = queue.take() {
                            q.shutdown(&mut state, &rx, &mut deferred, &mut output)?;
                        }
                        Response::new_ok(req.id, Value::Null)
                    }
                    _ if shutdown => Response::new_err(req.id, -32600, "server shut down".into()),
                    "workspace/executeCommand" if req.params["command"] == "shiki.explainCopy" => {
                        if let Some(message) = req.params["arguments"][0].as_str() {
                            Message::Notification(Notification::new(
                                "window/showMessage".into(),
                                json!({"type":3,"message":message}),
                            ))
                            .write(&mut output)?;
                        }
                        Response::new_ok(req.id, Value::Null)
                    }
                    // These triggers are exclusively for attributes. An ordinary call
                    // must neither open global completions nor flush the edit debounce.
                    "textDocument/completion"
                        if matches!(
                            req.params["context"]["triggerCharacter"].as_str(),
                            Some("(" | "," | "@")
                        ) =>
                    {
                        Response::new_ok(
                            req.id,
                            attributes::triggered(&state, &req.params).unwrap_or_else(|| json!([])),
                        )
                    }
                    "shiki/source"
                        if let Some(q) = &queue
                            && let Some(source) = q.source(&req.params) =>
                    {
                        Response::new_ok(req.id, source)
                    }
                    "textDocument/hover"
                    | "textDocument/definition"
                    | "textDocument/completion"
                    | "textDocument/rename"
                    | "textDocument/prepareRename"
                    | "textDocument/codeAction"
                    | "textDocument/references"
                    | "textDocument/documentHighlight"
                    | "textDocument/implementation"
                    | "textDocument/inlayHint"
                    | "textDocument/semanticTokens/full"
                        if let Some(q) = &mut queue
                            && let Some(path) = file(&req.params)
                            && state.docs.contains_key(&path) =>
                    {
                        q.enqueue(req, path);
                        continue;
                    }
                    "textDocument/references"
                    | "textDocument/rename"
                    | "textDocument/prepareRename"
                        if queue.is_none()
                            && let Some(result) =
                                state.seed_search(method, &req.params, &mut output)? =>
                    {
                        match result {
                            Ok(value) => Response::new_ok(req.id, value),
                            Err(reason) => Response::new_err(req.id, -32803, reason),
                        }
                    }
                    _ => state.request(req.id, method, &req.params),
                };
                Message::Response(response).write(&mut output)?;
            }
            Message::Notification(n) if n.method == "exit" => {
                return if shutdown {
                    Ok(())
                } else {
                    Err(io::Error::other("exit without shutdown"))
                };
            }
            // Notifications before initialize are dropped (LSP 3.17).
            Message::Notification(n) if initialized && !shutdown => {
                if n.method == "initialized" && std::mem::take(&mut state.register_watchers) {
                    let watchers =
                        json!([{"globPattern":"**/*.shiki"},{"globPattern":"**/shiki.toml"}]);
                    let registration = json!({
                        "id":"shiki-watch", "method":"workspace/didChangeWatchedFiles",
                        "registerOptions":{"watchers":watchers}
                    });
                    Message::Request(lsp_server::Request::new(
                        "shiki-watch".to_string().into(),
                        "client/registerCapability".into(),
                        json!({"registrations":[registration]}),
                    ))
                    .write(&mut output)?;
                } else if n.method == "$/cancelRequest" {
                    if let Some(q) = &mut queue {
                        q.cancel(&n.params["id"], &mut output)?;
                    }
                } else if state.update(&n.method, &n.params)
                    || matches!(
                        n.method.as_str(),
                        "workspace/didChangeConfiguration" | "workspace/didChangeWatchedFiles"
                    )
                {
                    state.refresh_workspace(&n.method, &n.params);
                    if let Some(q) = &mut queue {
                        q.update(&state, &n.method, &mut output)?;
                    } else {
                        state.publish(&mut output)?;
                    }
                }
            }
            _ => {}
        }
        output.flush()?;
    }
    Ok(())
}

pub fn serve() -> ExitCode {
    match protocol() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("shiki lsp: {e}");
            ExitCode::FAILURE
        }
    }
}
