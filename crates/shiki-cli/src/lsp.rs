//! Synchronous stdio LSP. Keep open buffers authoritative, including imports.
use crate::{Project, package};
use lsp_server::{Message, Notification, Response};
use serde_json::{Value, json};
use shiki_syntax::{Diagnostic, Fallible, Kind, Program, Span, format_source, lex, load_package};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use url::Url;
mod editor;

#[derive(Default)]
struct Server {
    docs: BTreeMap<PathBuf, Document>,
    published: BTreeSet<String>,
    versioned_edits: bool,
}
struct Document {
    text: String,
    version: i64,
}
type Sources = Vec<(String, String)>;

fn file(params: &Value) -> Option<PathBuf> {
    let url = Url::parse(params["textDocument"]["uri"].as_str()?).ok()?;
    url.to_file_path()
        .ok()
        .filter(|path| path.is_absolute() && path.to_str().is_some())
}
fn uri(path: &Path) -> String {
    Url::from_file_path(path)
        .expect("absolute document path")
        .to_string()
}

// The language uses byte spans. LSP's default character count is UTF-16.
fn position(text: &str, byte: usize) -> Value {
    let (line, prefix) = crate::line_prefix(text, byte);
    json!({"line":line,"character":prefix.encode_utf16().count()})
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
    json!({"start":position(text,span.start),"end":position(text,span.end)})
}

impl Server {
    fn read(&self, path: &Path) -> io::Result<String> {
        self.docs
            .get(path)
            .map_or_else(|| fs::read_to_string(path), |doc| Ok(doc.text.clone()))
    }
    fn project(&self, entry: &Path) -> Result<Project, package::Error> {
        for dir in entry.ancestors().skip(1) {
            if dir.join("shiki.toml").is_file() && entry.starts_with(dir.join("src")) {
                let mut project = package::open(Some(dir))?;
                project.entry = entry.to_owned();
                return Ok(project);
            }
        }
        Ok(Project::file(entry.to_str().expect("UTF-8 file URI")))
    }
    fn program(&self, entry: &Path, files: &mut Sources) -> Fallible<Program> {
        self.program_source(entry, &self.docs[entry].text, files)
    }
    fn program_source(&self, entry: &Path, source: &str, files: &mut Sources) -> Fallible<Program> {
        files.push((uri(entry), source.to_owned()));
        let project = self.project(entry).map_err(|e| {
            Diagnostic::new(
                "SHK-I004",
                Span::default(),
                format!("{}: {}", e.file.display(), e.message),
            )
        })?;
        load_package(
            source,
            |from, name| project.resolve(from, name),
            |package, module, id| {
                let path = project.module_file(package, module);
                let content = project.read_module(package, module, || self.read(&path))?;
                debug_assert_eq!(files.len(), id);
                let location = if project.packages[package].registry
                    || shiki_syntax::standard_module(module) == Some(content.as_str())
                {
                    use sha2::{Digest, Sha256};
                    format!(
                        "shiki-source:/{:x}.shiki",
                        Sha256::digest(content.as_bytes())
                    )
                } else {
                    uri(&path)
                };
                files.push((location, content.clone()));
                Ok(content)
            },
        )
    }
    fn publish(&mut self, output: &mut impl Write) -> io::Result<()> {
        let mut messages = BTreeMap::<String, Vec<Value>>::new();
        let mut versions = BTreeMap::new();
        for (path, doc) in &self.docs {
            versions.insert(uri(path), doc.version);
            messages.entry(uri(path)).or_default();
            let mut files = vec![];
            let result = self.program(path, &mut files);
            for d in crate::collect_diagnostics(result, &files) {
                let (file, source) = &files[d.span.file];
                let list = messages.entry(file.clone()).or_default();
                let item = json!({"source":"Shiki","severity":1,"code":d.code,"message":d.message,"range":range(source,d.span)});
                if !list.contains(&item) {
                    list.push(item);
                }
            }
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
            }
            "textDocument/didSave" => {}
            _ => return false,
        }
        true
    }
    fn query(&self, method: &str, p: &Value) -> Option<Value> {
        if method == "shiki/source" {
            // Only return verified modules reachable from an open document. Never
            // interpret a client-supplied virtual URI as a filesystem path.
            let requested = p["uri"].as_str()?.strip_prefix("shiki-source:/")?;
            for path in self.docs.keys() {
                let mut files = vec![];
                let _ = self.program(path, &mut files);
                if let Some((_, text)) = files
                    .into_iter()
                    .find(|(url, _)| url.strip_prefix("shiki-source:/") == Some(requested))
                {
                    return Some(Value::String(text));
                }
            }
            return None;
        }
        let path = file(p)?;
        let text = &self.docs.get(&path)?.text;
        if method == "textDocument/formatting" {
            let Ok(new) = format_source(text) else {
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
            let program = self.program(&path, &mut vec![]).ok()?;
            let checked = shiki_interpreter::check(&program).ok()?;
            return editor::hints(text, &checked, &p["range"]);
        }
        let cursor = offset(text, &p["position"])?;
        if method == "textDocument/signatureHelp" {
            return self.signature_help(&path, text, cursor);
        }
        if method == "textDocument/completion" {
            return Some(self.complete(&path, &text[..cursor]));
        }
        let mut files = vec![];
        let program = self.program(&path, &mut files).ok()?;
        if method == "textDocument/definition"
            && let Some(expansion) = program.expansions.iter().find(|m| {
                m.reference.file == 0 && (m.reference.start..m.reference.end).contains(&cursor)
            })
        {
            // Keep the original reference, even if comptime folded the
            // expression away. Argument references still use the checker.
            let target = expansion.definition.name.span;
            let (file, source) = &files[target.file];
            return Some(json!({"uri":file,"range":range(source,target)}));
        }
        let checked = shiki_interpreter::check(&program).ok()?;
        if method == "shiki/proof" {
            return editor::proof(&files, &program, &checked, cursor);
        }
        if matches!(method, "textDocument/rename" | "textDocument/prepareRename") {
            return self.rename(&path, &program, &checked, cursor, method, p);
        }
        let (span, decl, ty) = checked.symbol_at(0, cursor)?;
        if method == "textDocument/references" {
            let target = decl?;
            let mut refs = checked.references(target);
            if p["context"]["includeDeclaration"] == true {
                refs.insert(0, target);
            }
            return Some(Value::Array(
                refs.into_iter()
                    .map(|s| {
                        let (path, src) = &files[s.file];
                        json!({"uri":path,"range":range(src,s)})
                    })
                    .collect(),
            ));
        }
        if method == "textDocument/definition" {
            let target = decl?;
            let (file, source) = &files[target.file];
            return Some(json!({"uri":file,"range":range(source,target)}));
        }
        let label = decl.map(|d| &files[d.file].1[d.start..d.end]);
        let ty = ty?;
        let detail = match label {
            Some(n) => format!("{n}: {ty}"),
            None => ty.to_string(),
        };
        Some(json!({"contents":{"kind":"plaintext","value":detail},"range":range(text,span)}))
    }

    // Lex the prefix independently. Completion must work in incomplete calls.
    fn complete(&self, path: &Path, prefix: &str) -> Value {
        let mut items = BTreeMap::new();
        let mut add = |label: &str, kind: u8| {
            items.insert(label.to_string(), json!({"label":label,"kind":kind}));
        };
        let tokens = lex(prefix).unwrap_or_default();
        let words: Vec<_> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof))
            .map(|t| t.text(prefix))
            .collect();
        let receiver = words
            .iter()
            .rposition(|w| *w == ".")
            .filter(|i| *i > 0 && words.len() - i <= 2)
            .map(|i| words[i - 1]);
        if let Some(receiver) = receiver {
            if let Ok(project) = self.project(path)
                && let Ok(imports) = shiki_syntax::parse_imports(prefix)
                && let Some(import) = imports.iter().find(|i| i.alias.text == receiver)
            {
                let (id, name) = project.resolve(0, &import.path);
                if let Ok(source) =
                    project.read_module(id, &name, || self.read(&project.module_file(id, &name)))
                    && let Ok(module) = shiki_syntax::module_info(&source)
                {
                    for n in module.macros.iter().filter(|n| n.public) {
                        add(&format!("{}!", n.text), 3);
                    }
                    for n in module.values.iter().filter(|n| n.public) {
                        add(&n.text, 3);
                    }
                    for n in module.types.iter().filter(|n| n.public) {
                        add(&n.text, 7);
                    }
                    return json!(items.into_values().collect::<Vec<_>>());
                }
            }
            for name in shiki_interpreter::prelude::METHODS {
                add(name, 2);
            }
            for name in [
                "real",
                "rfft",
                "window",
                "imag",
                "abs",
                "conj",
                "arg",
                "is_finite",
                "in_milli",
                "in_micro",
                "in_kilo",
                "matmul",
                "solve",
                "least_squares",
                "inverse",
                "determinant",
                "lu",
                "cholesky",
                "eigh",
                "svd",
                "transpose",
                "shape",
                "data",
                "sum",
                "mean",
                "max",
                "row_sum",
                "row_mean",
                "row_max",
                "softmax",
                "to_csv",
                "value",
                "try_from",
            ] {
                add(name, 2);
            }
            let methods: &[&str] = match receiver {
                "F64" => &["PI", "E"],
                "Ai" => &[
                    "multi_head",
                    "chat",
                    "generate",
                    "generate_int",
                    "logits",
                    "logits_i8",
                    "quantize_i8",
                    "embed",
                    "embed_batch",
                    "rerank",
                    "stream",
                    "next",
                    "cancel",
                    "tool",
                ],
                "Task" => &["join", "select", "sleep", "timeout"],
                "Channel" => &["new", "send", "recv", "select", "close"],
                "Atomic" => &["new", "load", "store", "compare_exchange", "fetch_add"],
                "Mutex" | "Semaphore" => &["new", "with"],
                "Dns" => &["resolve"],
                "Smtp" => &["send"],
                "Https" => &["get", "listen", "connect", "request"],
                "Http2" => &["connect"],
                "Http3" => &["request"],
                "Http" => &[
                    "handle",
                    "handle_request",
                    "get",
                    "serve_once",
                    "connect",
                    "disconnect",
                    "send",
                    "protocol",
                    "listen",
                    "accept",
                    "respond",
                    "close",
                    "request",
                ],
                "Serial" => &["open", "open_with", "read", "write", "close"],
                "Tcp" => &[
                    "exchange",
                    "connect",
                    "read",
                    "write",
                    "send",
                    "send_text",
                    "send_binary",
                    "recv",
                    "recv_text",
                    "recv_binary",
                    "chunks",
                    "next",
                    "close",
                ],
                "WebSocket" => &[
                    "exchange",
                    "connect",
                    "connect_tls",
                    "accept",
                    "accept_tls",
                    "send",
                    "messages",
                    "next",
                    "send_text",
                    "send_binary",
                    "recv",
                    "recv_text",
                    "recv_binary",
                    "close",
                ],
                "WebRtc" => &["loopback", "loopback_bytes"],
                "Rpc" => &["call", "call_int", "call_json"],
                "EventStore" => &[
                    "append",
                    "read",
                    "subscribe",
                    "load",
                    "save",
                    "put",
                    "get",
                    "keys",
                    "remove",
                ],
                "Sql" => &[
                    "query",
                    "query_int",
                    "transaction",
                    "query_params",
                    "transaction_params",
                ],
                "Process" => &["run", "spawn"],
                "Console" => &["capture", "handle"],
                "Clock" => &["handle", "now_millis", "monotonic_nanos"],
                "Csv" => &[
                    "encode",
                    "decode",
                    "encode_with",
                    "decode_with",
                    "encode_sorted",
                    "encode_options",
                    "decode_options",
                    "decode_record",
                    "records",
                ],
                "Json" => &["encode", "decode", "encode_declared", "decode_lenient"],
                "Toml" | "Yaml" => &["encode", "decode"],
                "Cli" => &["args", "stdin", "stderr"],
                "Env" => &["get", "list"],
                "Random" => &[
                    "handle",
                    "bytes",
                    "uniform",
                    "integers",
                    "normal",
                    "bernoulli",
                    "sample_indices",
                    "next_u64",
                    "next_f64",
                    "next_int",
                    "next_range",
                    "next_bernoulli",
                    "next_normal",
                    "next_exponential",
                    "next_poisson",
                    "next_weighted",
                    "fill_uniform",
                    "fill_integers",
                    "fill_normal",
                    "fill_bernoulli",
                    "fill_exponential",
                    "fill_poisson",
                    "fill_weighted",
                    "fill_sample_indices",
                ],
                "Crypto" => &[
                    "hmac_sha256",
                    "hmac_sha256_verify",
                    "hmac_sha512",
                    "hmac_sha512_verify",
                    "hkdf_sha256",
                    "aes256gcm_seal",
                    "aes256gcm_open",
                    "ed25519_public",
                    "ed25519_sign",
                    "ed25519_verify",
                    "password_hash",
                    "password_verify",
                ],
                "Uuid" => &["parse", "bytes", "from_bytes", "v4", "v7"],
                "Regex" => &[
                    "is_match",
                    "find",
                    "find_all",
                    "replace_all",
                    "capture",
                    "capture_named",
                    "split",
                ],
                "WebFormat" => &["encode", "decode", "query", "form", "cookie"],
                "Bytes" => &[
                    "utf8",
                    "from_utf8",
                    "from_latin1",
                    "from_windows1252",
                    "from_shift_jis",
                    "hex",
                    "from_hex",
                    "base64",
                    "from_base64",
                ],
                "Hash" => &["sha256", "sha512"],
                "Digest" => &[
                    "hash",
                    "init",
                    "update",
                    "finish",
                    "algorithm",
                    "length",
                    "hmac",
                    "hmac_verify",
                    "siphash24",
                    "blake3_keyed",
                    "blake3_derive_key",
                    "blake3_xof",
                ],
                "Ident" => &[
                    "ulid_encode",
                    "ulid_decode",
                    "ulid_new",
                    "ulid_next",
                    "uuid_stamp",
                    "uuid_name",
                    "nanoid_step",
                    "nanoid",
                ],
                "Fs" => &[
                    "handle_read",
                    "handle_read_bytes",
                    "read_text",
                    "lines",
                    "next",
                    "close",
                    "csv",
                    "next_record",
                    "close_records",
                    "write_text",
                    "read_bytes",
                    "write_bytes",
                    "list",
                    "create_dir",
                    "exists",
                    "metadata",
                    "append_text",
                    "rename",
                    "remove",
                ],
                "C" => &["abs"],
                "Wit" => &["apply", "call", "call_unit"],
                name if words.windows(2).any(|p| p == ["effect", name]) => &["handle"],
                _ => &[],
            };
            for method in methods {
                add(method, 2);
            }
            if matches!(
                receiver,
                "Map" | "Set" | "SortedMap" | "SortedSet" | "Deque" | "BinaryHeap"
            ) {
                add("new", 2);
            }
        } else {
            for name in [
                "fn",
                "macro",
                "comptime",
                "theorem",
                "by",
                "symm",
                "rfl",
                "simp",
                "exact",
                "trans",
                "apply",
                "async",
                "await",
                "let",
                "mut",
                "if",
                "else",
                "while",
                "loop",
                "break",
                "continue",
                "for",
                "in",
                "return",
                "match",
                "affine",
                "struct",
                "enum",
                "trait",
                "impl",
                "import",
                "pub",
                "effect",
                "effects",
                "assert",
                "requires",
                "ensures",
                "decreases",
                "invariant",
                "newtype",
                "where",
                "true",
                "false",
            ] {
                add(name, 14);
            }
            for name in [
                "Int",
                "I8",
                "I16",
                "I32",
                "I64",
                "I128",
                "U8",
                "U16",
                "U32",
                "U64",
                "U128",
                "String",
                "Bool",
                "F64",
                "F32",
                "F16",
                "BF16",
                "Tensor",
                "Quantity",
                "Complex",
                "Char",
                "Array",
                "Map",
                "Set",
                "SortedMap",
                "SortedSet",
                "Deque",
                "BinaryHeap",
                "Csv",
                "Json",
                "Toml",
                "Yaml",
                "Clock",
                "Cli",
                "Fs",
                "Iterator",
                "Option",
                "Result",
                "Unit",
                "Env",
                "Uuid",
                "Random",
                "Crypto",
                "Regex",
                "Bytes",
                "WebFormat",
                "Hash",
                "Digest",
                "Ident",
                "Console",
                "Http",
                "Https",
                "Smtp",
                "Http2",
                "Http3",
                "WebRtc",
                "Tcp",
                "Serial",
                "SerialPort",
                "TcpStream",
                "TcpChunks",
                "WebSocket",
                "WebSocketMessages",
                "HttpClient",
                "HttpServer",
                "HttpExchange",
                "Rpc",
                "EventStore",
                "Sql",
                "Process",
                "ProcessOutput",
                "FileMetadata",
                "FileLines",
                "CsvRecords",
                "C",
                "Wit",
                "Task",
                "Channel",
                "Mutex",
                "Semaphore",
                "Atomic",
            ] {
                add(name, 7);
            }
            for name in [
                "println", "print", "eprintln", "format", "Some", "None", "Ok", "Err",
            ] {
                add(name, 3);
            }
            if let Ok(program) = shiki_syntax::module_info(&self.docs[path].text) {
                for n in program.macros.iter().filter(|n| n.span.end <= prefix.len()) {
                    add(&format!("{}!", n.text), 3);
                }
                for n in program.types {
                    add(&n.text, 7);
                }
                for n in program.values {
                    add(&n.text, 3);
                }
            }
            let mut scopes = vec![Vec::new()];
            for (i, word) in words.iter().enumerate() {
                match *word {
                    "{" => scopes.push(vec![]),
                    "}" if scopes.len() > 1 => {
                        scopes.pop();
                    }
                    "let" | "for" | "fn" | "effect" | "struct" | "enum" | "trait" => {
                        let mut next = i + 1;
                        if words.get(next) == Some(&"mut") {
                            next += 1;
                        }
                        if let Some(name) = words.get(next)
                            && !matches!(*name, "(" | "_")
                        {
                            scopes
                                .last_mut()
                                .unwrap()
                                .push((*name, if *word == "fn" { 3 } else { 6 }));
                        }
                    }
                    _ => {}
                }
            }
            for (label, kind) in scopes.into_iter().flatten() {
                add(label, kind);
            }
        }
        json!(items.into_values().collect::<Vec<_>>())
    }
}

fn protocol() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut state = Server::default();
    let mut shutdown = false;
    while let Some(message) = Message::read(&mut input)? {
        match message {
            Message::Request(req) => {
                let method = req.method.as_str();
                let response = match method {
                    "initialize" => {
                        state.versioned_edits = req.params["capabilities"]["workspace"]["workspaceEdit"]
                            ["documentChanges"]
                            == true;
                        Response::new_ok(
                            req.id,
                            json!({
                                "capabilities":{"positionEncoding":"utf-16","textDocumentSync":{"openClose":true,"change":2,"save":true},
                                "renameProvider":{"prepareProvider":true},
                                "signatureHelpProvider":{"triggerCharacters":["(",","]},
                                "inlayHintProvider":true,
                                "experimental":{"shikiProof":true},
                                "referencesProvider":true,"hoverProvider":true,"definitionProvider":true,"completionProvider":{"triggerCharacters":["."]},"documentFormattingProvider":true},
                                "serverInfo":{"name":"shiki","version":env!("CARGO_PKG_VERSION")}
                            }),
                        )
                    }
                    "shutdown" => {
                        shutdown = true;
                        Response::new_ok(req.id, Value::Null)
                    }
                    _ if shutdown => Response::new_err(req.id, -32600, "server shut down".into()),
                    "shiki/source"
                    | "shiki/proof"
                    | "textDocument/prepareRename"
                    | "textDocument/rename"
                    | "textDocument/inlayHint"
                    | "textDocument/signatureHelp"
                    | "textDocument/hover"
                    | "textDocument/references"
                    | "textDocument/definition"
                    | "textDocument/formatting"
                    | "textDocument/completion" => Response::new_ok(
                        req.id,
                        state.query(method, &req.params).unwrap_or(Value::Null),
                    ),
                    _ => Response::new_err(req.id, -32601, format!("unknown method {method}")),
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
            Message::Notification(n) if !shutdown && state.update(&n.method, &n.params) => {
                state.publish(&mut output)?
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
