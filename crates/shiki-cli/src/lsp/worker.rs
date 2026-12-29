//! Single owner of document generations, client requests, and the child.
//! All publications happen here, after the last freshness check.
use super::{
    transport::{Analysis, Event, Packet, Worker},
    *,
};
use lsp_server::Request;
use std::{
    collections::VecDeque,
    sync::mpsc,
    time::{Duration, Instant},
};

fn milliseconds(key: &str, default: u64) -> Duration {
    Duration::from_millis(
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
            .min(600_000),
    )
}

// Additional analysis is demand-driven. A request can be cancelled between
// any two callers, and speculative rename results never enter the cache.
#[derive(Default)]
struct Work {
    roots: BTreeSet<PathBuf>,
    imports: Vec<fixes::Import>,
    incomplete: Option<String>,
    edit: Option<rename::Edit>,
    verify: BTreeSet<PathBuf>,
    affected: BTreeSet<PathBuf>,
    declaration: Option<String>,
    lookup_attempted: bool,
}

impl Work {
    fn plan(state: &mut Server, path: &Path, req: &Request, result: &Analysis) -> Self {
        let mut work = Self::default();
        match req.method.as_str() {
            "textDocument/implementation"
            | "textDocument/references"
            | "textDocument/rename"
            | "textDocument/prepareRename" => {
                if let Some((_, decl)) = result.target(&req.params)
                    && result.shared_target(decl)
                {
                    let url = &result.request.modules[decl.file].path;
                    if let Some(target) = workspace::path(url) {
                        let index = state.workspace();
                        work.declaration = Some(url.clone());
                        work.incomplete = index.coverage(&target);
                        work.roots = index.callers(&target);
                        if index.sources.contains_key(&target) {
                            work.roots.insert(target);
                        }
                        if req.method == "textDocument/rename" {
                            work.affected.clone_from(&work.roots);
                        }
                    } else {
                        work.incomplete = Some("external or standard library declaration".into());
                    }
                }
            }
            "textDocument/codeAction" if result.has_errors() => {
                state.workspace();
                for d in &result.response.diagnostics {
                    if d.span.is_some_and(|s| s.file == 0)
                        && let Some(import) = fixes::Import::discover(
                            state,
                            path,
                            &req.params,
                            result.diagnostic(d).1,
                        )
                    {
                        work.roots.extend(import.candidates.keys().cloned());
                        work.imports.push(import);
                    }
                }
            }
            _ => (),
        }
        work
    }

    fn next(
        &mut self,
        results: &BTreeMap<PathBuf, Box<Analysis>>,
        errors: &BTreeMap<String, Vec<Value>>,
    ) -> Option<PathBuf> {
        while let Some(p) = self.roots.first() {
            if let Some(r) = results.get(p) {
                if r.has_errors()
                    || r.response.editor.is_none()
                    || self
                        .declaration
                        .as_ref()
                        .is_some_and(|url| !r.request.modules.iter().any(|m| &m.path == url))
                {
                    self.incomplete
                        .get_or_insert_with(|| format!("analysis failed for {}", p.display()));
                }
            } else if errors.contains_key(&uri(p)) {
                self.incomplete.get_or_insert_with(|| {
                    format!(
                        "could not load {}: {}",
                        p.display(),
                        errors[&uri(p)][0]["message"]
                    )
                });
            } else {
                return Some(p.clone());
            }
            self.roots.pop_first();
        }
        None
    }
}
struct Active {
    candidate: bool,
    trial: bool,
    id: i64,
    path: PathBuf,
    deadline: Instant,
    obsolete: bool,
    deadline_queued: bool,
}

pub(super) struct Queue {
    events: mpsc::Sender<Event>,
    worker: Option<Worker>,
    lookup: Option<Worker>,
    lookup_failures: BTreeSet<PathBuf>,
    active: Option<Active>,
    serial: i64,
    generation: i64,
    queries: VecDeque<(PathBuf, Request)>,
    work: Option<Work>,
    answering: Option<i64>,
    // All documents may depend on the changed overlay. Publish the graph
    // atomically so errors in closed imports are also cleared correctly.
    due: Option<Instant>,
    publishing: bool,
    pending: BTreeSet<PathBuf>,
    results: BTreeMap<PathBuf, Box<Analysis>>,
    // Quarantined until an exact re-resolution of the entire graph. A burst
    // need not load packages or parse imports until its debounce expires.
    previous: BTreeMap<PathBuf, Box<Analysis>>,
    closed_bytes: usize,
    // Never publish diagnostics or answer navigation from repaired text.
    completions: BTreeMap<PathBuf, Box<Analysis>>,
    errors: BTreeMap<String, Vec<Value>>,
    failures: VecDeque<Instant>,
    debounce: Duration,
    timeout: Duration,
    grace: Duration,
}

const LIMIT: usize = 3;
const WINDOW: Duration = Duration::from_secs(30);

impl Drop for Queue {
    fn drop(&mut self) {
        if self.active.is_none()
            && let Some(worker) = &mut self.worker
        {
            worker.close_idle();
        }
    }
}

impl Queue {
    pub fn new(events: mpsc::Sender<Event>) -> Self {
        Self {
            events,
            worker: None,
            lookup: None,
            lookup_failures: BTreeSet::new(),
            active: None,
            serial: 0,
            generation: 0,
            queries: VecDeque::new(),
            work: None,
            answering: None,
            due: None,
            publishing: false,
            pending: BTreeSet::new(),
            results: BTreeMap::new(),
            previous: BTreeMap::new(),
            closed_bytes: 0,
            completions: BTreeMap::new(),
            errors: BTreeMap::new(),
            failures: VecDeque::new(),
            debounce: milliseconds("SHIKI_LSP_DEBOUNCE_MS", 75),
            timeout: milliseconds("SHIKI_LSP_TIMEOUT_MS", 10000),
            grace: milliseconds("SHIKI_LSP_CANCEL_MS", 100),
        }
    }

    pub fn enqueue(&mut self, req: Request, path: PathBuf) {
        self.queries.push_back((path, req));
    }

    pub fn source(&self, params: &Value) -> Option<&str> {
        let uri = params["uri"].as_str()?;
        uri.strip_prefix("shiki-source:/")?;
        self.results
            .values()
            .flat_map(|a| &a.request.modules)
            .find(|m| m.path == uri)
            .map(|m| m.source.as_str())
    }

    // Clients may pipeline didOpen, shutdown and exit. Finish an outstanding
    // diagnostic batch without waiting a full watchdog interval for a hang.
    pub fn shutdown(
        &mut self,
        state: &mut Server,
        rx: &mpsc::Receiver<Event>,
        deferred: &mut VecDeque<Event>,
        output: &mut impl Write,
    ) -> io::Result<()> {
        self.reject(-32800, "server shutting down", output)?;
        let stop = Instant::now() + Duration::from_secs(2);
        while (self.due.is_some() || self.publishing)
            && Instant::now() < stop
            && self.failures.len() < LIMIT
        {
            let until = self.drive(state, output)?.unwrap_or(stop).min(stop);
            if self.due.is_none() && !self.publishing {
                break;
            }
            match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Event::Diagnostics(generation, messages)) => {
                    self.publish(generation, messages, state, output)?
                }
                Ok(Event::Reply(id, result)) => self.reply(id, result, state, output)?,
                Ok(Event::Deadline(id))
                    if self
                        .active
                        .as_ref()
                        .is_some_and(|a| a.id == id && !a.obsolete) =>
                {
                    break;
                }
                Ok(Event::Deadline(id)) => self.expire(id, output)?,
                Ok(input @ Event::Input(_)) => deferred.push_back(input),
                Ok(Event::Answer(..)) | Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    }

    pub fn publish(
        &mut self,
        generation: i64,
        messages: BTreeMap<String, Vec<Value>>,
        state: &mut Server,
        output: &mut impl Write,
    ) -> io::Result<()> {
        if self.generation == generation {
            self.publishing = false;
            state.publish_messages(messages, output)?;
        }
        Ok(())
    }

    pub fn answer(
        &mut self,
        serial: i64,
        response: Response,
        output: &mut impl Write,
    ) -> io::Result<()> {
        if self.answering == Some(serial) {
            self.answering = None;
            self.work = None;
            self.queries.pop_front();
            Message::Response(response).write(output)?;
        }
        Ok(())
    }

    fn supersede(&mut self) {
        if let Some(active) = &mut self.active {
            active.obsolete = true;
            active.deadline = active.deadline.min(Instant::now() + self.grace);
        }
    }

    pub fn cancel(&mut self, id: &Value, output: &mut impl Write) -> io::Result<()> {
        if let Some(i) = self.queries.iter().position(|(_, r)| json!(r.id) == *id) {
            if i == 0 {
                self.answering = None;
                self.work = None;
                if self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.trial || !self.pending.contains(&a.path))
                {
                    self.supersede()
                }
            }
            let (path, req) = self.queries.remove(i).unwrap();
            Message::Response(Response::new_err(
                req.id,
                -32800,
                "request cancelled".into(),
            ))
            .write(output)?;
            if self.active.as_ref().is_some_and(|a| a.path == path)
                && !self.pending.contains(&path)
                && !self.queries.iter().any(|(p, _)| *p == path)
            {
                self.supersede();
            }
        }
        Ok(())
    }

    fn reject(&mut self, code: i32, reason: &str, output: &mut impl Write) -> io::Result<()> {
        self.answering = None;
        self.work = None;
        for (_, req) in self.queries.drain(..) {
            Message::Response(Response::new_err(req.id, code, reason.into())).write(output)?;
        }
        Ok(())
    }

    pub fn update(
        &mut self,
        state: &Server,
        method: &str,
        output: &mut impl Write,
    ) -> io::Result<()> {
        self.generation += 1;
        self.lookup_failures.clear();
        self.reject(-32801, "document graph changed", output)?;
        self.supersede();
        self.publishing = false;
        self.previous.append(&mut self.results);
        self.previous
            .retain(|path, _| state.docs.contains_key(path));
        if method == "workspace/didChangeConfiguration" || shiki_compiler::incremental::disabled() {
            self.previous.clear();
        }
        self.closed_bytes = 0;
        self.completions.clear();
        self.errors.clear();
        self.pending = state.docs.keys().cloned().collect();
        let edit = method == "textDocument/didChange";
        self.due = Some(Instant::now() + if edit { self.debounce } else { Duration::ZERO });
        if matches!(
            method,
            "textDocument/didSave" | "workspace/didChangeConfiguration"
        ) {
            self.failures.clear();
        }
        Ok(())
    }

    pub fn expire(&mut self, id: i64, output: &mut impl Write) -> io::Result<()> {
        if self.active.as_ref().is_some_and(|a| a.id == id) {
            self.failed("response timeout", output)?;
        }
        Ok(())
    }

    // Keep the optional projection out of the diagnostics circuit breaker.
    // Retry each failed root only after a graph change, logging once per generation.
    fn lookup_failed(
        failures: &mut BTreeSet<PathBuf>,
        path: &Path,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let first = failures.is_empty();
        failures.insert(path.to_owned());
        if first {
            let message = "Shiki analysis.lookup failed. Using editor information until the next document update.";
            Message::Notification(Notification::new(
                "window/logMessage".into(),
                json!({"type":2,"message":message}),
            ))
            .write(output)?;
        }
        Ok(())
    }

    fn failed(&mut self, reason: &str, output: &mut impl Write) -> io::Result<()> {
        if self.lookup.take().is_some() {
            if let Some(active) = self.active.take()
                && !active.obsolete
            {
                Self::lookup_failed(&mut self.lookup_failures, &active.path, output)?;
            }
            return Ok(());
        }
        self.worker.take();
        if let Some(active) = self.active.take() {
            if active.obsolete {
                return Ok(());
            }
            if active.candidate {
                // Cache the failed unopened candidate for this generation.
                // Speculative work must not disable diagnostics or navigation.
                self.errors
                    .insert(uri(&active.path), vec![json!({"message":reason})]);
                return Ok(());
            }
        }
        let now = Instant::now();
        self.failures.retain(|t| now.duration_since(*t) < WINDOW);
        self.failures.push_back(now);
        let open = self.failures.len() >= LIMIT;
        let status = if open {
            "circuit open for 30s or until save/reload"
        } else {
            "retrying diagnostics"
        };
        let message = format!("Shiki analysis worker: {reason} ({status})");
        Message::Notification(Notification::new(
            "window/logMessage".into(),
            json!({"type":1,"message":message}),
        ))
        .write(output)?;
        self.reject(-32803, &message, output)?;
        // Keep unfinished roots, including through the breaker cooldown.
        if !self.pending.is_empty() {
            self.due = Some(now + Duration::from_millis(250));
        }
        Ok(())
    }

    pub fn reply(
        &mut self,
        id: i64,
        reply: io::Result<Box<Analysis>>,
        state: &Server,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let Some(active) = &self.active else {
            return Ok(());
        };
        if id != active.id {
            return Ok(());
        }
        if self.lookup.take().is_some() {
            let active = self.active.take().unwrap();
            if active.obsolete {
                return Ok(());
            }
            if let Ok(mut projection) = reply
                && let Some(lookup) = projection.response.lookup.take()
                && projection.request.graph_generation == self.generation
                && let Some(analysis) = self.results.get_mut(&active.path)
                && analysis.request == projection.request
            {
                analysis.response.lookup = Some(lookup);
            } else {
                Self::lookup_failed(&mut self.lookup_failures, &active.path, output)?;
            }
            return Ok(());
        }
        let result = match reply {
            Ok(r) => r,
            Err(e) => return self.failed(&e.to_string(), output),
        };
        let active = self.active.take().unwrap();
        if !active.obsolete
            && result.request.graph_generation == self.generation
            && state.docs.get(&active.path).map_or(0, |d| d.version.max(0))
                == result.request.document_version
        {
            if active.trial {
                if let Some(work) = &mut self.work {
                    work.verify.remove(&active.path);
                    if result.has_errors()
                        || work.edit.as_ref().is_none_or(|edit| {
                            !edit.preserves_bindings(&self.results[&active.path], &result)
                        })
                    {
                        work.verify.clear();
                        work.incomplete = Some(format!(
                            "rename would change what names refer to or fail analysis in {}",
                            active.path.display()
                        ));
                    }
                }
            } else if self.pending.remove(&active.path) || !state.docs.contains_key(&active.path) {
                self.results.insert(active.path, result);
            } else {
                self.completions.insert(active.path, result);
            }
        }
        Ok(())
    }

    // No sleeps or blocking pipe operations on the protocol thread. At
    // most one analysis runs, shared by interactive and diagnostic users.
    pub fn drive(
        &mut self,
        state: &mut Server,
        output: &mut impl Write,
    ) -> io::Result<Option<Instant>> {
        loop {
            let now = Instant::now();
            self.failures.retain(|t| now.duration_since(*t) < WINDOW);
            if self.failures.len() >= LIMIT {
                self.reject(-32803, "analysis worker circuit open", output)?;
                return Ok(self.due.map(|_| self.failures[0] + WINDOW));
            }
            if let Some(active) = &mut self.active
                && now >= active.deadline
            {
                // Place expiry behind any reply already received during a
                // synchronous editor handler, preserving FIFO edit order.
                if !active.deadline_queued {
                    self.events
                        .send(Event::Deadline(active.id))
                        .map_err(|_| io::Error::other("LSP event loop closed"))?;
                    active.deadline_queued = true;
                }
                return Ok(None);
            }
            if self.answering.is_some() || self.lookup.is_some() {
                return Ok(self.active.as_ref().map(|a| a.deadline));
            }
            let repair = self.queries.front().and_then(|(path, req)| {
                if req.method != "textDocument/completion" {
                    return None;
                }
                self.results.get(path)?.repair(&req.params)
            });
            let path = if let Some((path, req)) = self.queries.front() {
                if let Some(result) = self.results.get(path)
                    && self.work.is_none()
                {
                    self.work = Some(Work::plan(state, path, req, result));
                }
                if let Some(next) = self.work.as_mut().and_then(|w| {
                    w.next(&self.results, &self.errors)
                        .or_else(|| w.verify.first().cloned())
                }) {
                    next
                } else if matches!(
                    req.method.as_str(),
                    "textDocument/references" | "textDocument/implementation"
                ) && self.results.contains_key(path)
                    && let Some(next) = self.pending.first()
                {
                    next.clone()
                } else if let Some(source) = &repair
                    && self
                        .completions
                        .get(path)
                        .is_none_or(|r| &r.request.modules[0].source != source)
                {
                    path.clone()
                } else if self.results.contains_key(path) || self.errors.contains_key(&uri(path)) {
                    // One lookup includes all visible impls. Keep it with
                    // the exact graph that was used for editor navigation.
                    if let Some(result) = self.results.get(path)
                        && let Some(work) = &mut self.work
                        && !work.lookup_attempted
                        && !self.lookup_failures.contains(path)
                        && let Some(name) = result.lookup_name(req)
                    {
                        if let Some(active) = &self.active {
                            return Ok(Some(active.deadline));
                        }
                        work.lookup_attempted = true;
                        self.serial += 1;
                        if let Ok(packet) =
                            Packet::encode(self.serial, result.request.clone(), Some(name))
                            && let Ok(child) = Worker::start(self.events.clone(), true)
                            && child.send(self.serial, packet).is_ok()
                        {
                            self.lookup = Some(child);
                            self.active = Some(Active {
                                id: self.serial,
                                candidate: false,
                                trial: false,
                                path: path.clone(),
                                deadline: now + self.timeout.min(Duration::from_millis(750)),
                                obsolete: false,
                                deadline_queued: false,
                            });
                            return Ok(self.active.as_ref().map(|a| a.deadline));
                        }
                        Self::lookup_failed(&mut self.lookup_failures, path, output)?;
                    }
                    let response = match self.results.get(path) {
                        Some(result)
                            if repair.is_some()
                                && let Some(recovered) = self.completions.get(path)
                                && let Some(at) = offset(
                                    &result.request.modules[0].source,
                                    &req.params["position"],
                                ) =>
                        {
                            Response::new_ok(
                                req.id.clone(),
                                recovered.completions(
                                    &result.request.modules[0].source,
                                    at,
                                    state.snippets,
                                    Some(result),
                                ),
                            )
                        }
                        Some(result)
                            if matches!(
                                req.method.as_str(),
                                "textDocument/rename" | "textDocument/prepareRename"
                            ) =>
                        {
                            let work = self.work.as_mut().unwrap();
                            if let Some(reason) = &work.incomplete {
                                Response::new_err(
                                    req.id.clone(),
                                    -32803,
                                    format!("this item cannot be renamed: {reason}"),
                                )
                            } else if let Some(edit) = work.edit.take() {
                                Response::new_ok(req.id.clone(), edit.value)
                            } else {
                                match result.rename(state, req, &self.results) {
                                    Err(reason) => {
                                        Response::new_err(req.id.clone(), -32803, reason)
                                    }
                                    Ok(edit) => {
                                        work.verify.append(&mut work.affected);
                                        work.verify.extend(edit.sources.keys().cloned());
                                        work.edit = Some(edit);
                                        continue;
                                    }
                                }
                            }
                        }
                        Some(result) if req.method == "textDocument/codeAction" => {
                            Response::new_ok(
                                req.id.clone(),
                                result.fixes(
                                    state,
                                    &req.params,
                                    &self.results,
                                    &self.work.as_ref().unwrap().imports,
                                ),
                            )
                        }
                        Some(result) => {
                            if req.method == "textDocument/references"
                                && let Some(reason) =
                                    self.work.as_ref().and_then(|w| w.incomplete.as_deref())
                            {
                                workspace::warn(output, reason)?;
                            }
                            Response::new_ok(
                                req.id.clone(),
                                result
                                    .answer(req, state, &self.results)
                                    .unwrap_or(Value::Null),
                            )
                        }
                        None => {
                            let error = &self.errors[&uri(path)][0];
                            Response::new_err(
                                req.id.clone(),
                                -32803,
                                error["message"]
                                    .as_str()
                                    .unwrap_or("invalid analysis snapshot")
                                    .to_owned(),
                            )
                        }
                    };
                    // A Rust editor adapter (e.g. completion in incomplete
                    // code) can take time. Process edits and cancellations
                    // received during that work before emitting its answer.
                    self.serial += 1;
                    self.answering = Some(self.serial);
                    self.events
                        .send(Event::Answer(self.serial, response))
                        .map_err(|_| io::Error::other("LSP event loop closed"))?;
                    continue;
                } else {
                    path.clone()
                }
            } else if let Some(active) = &self.active {
                return Ok(Some(active.deadline));
            } else if self.due.is_some_and(|due| due <= now) {
                let Some(path) = self.pending.first() else {
                    let mut messages = BTreeMap::new();
                    for path in state.docs.keys().cloned().collect::<Vec<_>>() {
                        if let Some(analysis) = self.results.get(&path) {
                            state.worker_diagnostics(&path, analysis, &mut messages);
                        } else if let Some(errors) = self.errors.get(&uri(&path)) {
                            messages.insert(state.client_uri(&path), errors.clone());
                        }
                    }
                    self.due = None;
                    // Linting can take time. Observe edits queued during it
                    // before publishing this generation.
                    self.publishing = true;
                    self.events
                        .send(Event::Diagnostics(self.generation, messages))
                        .map_err(|_| io::Error::other("LSP event loop closed"))?;
                    continue;
                };
                path.clone()
            } else {
                return Ok(self.due);
            };
            if let Some(active) = &self.active {
                return Ok(Some(active.deadline));
            }
            self.serial += 1;
            let trial = self.work.as_ref().and_then(|w| w.edit.as_ref());
            let snapshot = if let Some(edit) = trial {
                let Some(original) = self.results.get(&path) else {
                    self.reject(-32803, "missing analysis for rename", output)?;
                    continue;
                };
                let mut request = original.request.clone();
                for m in &mut request.modules {
                    if let Some(p) = workspace::path(&m.path)
                        && let Some(source) = edit.sources.get(&p)
                    {
                        m.source.clone_from(source);
                    }
                }
                Ok(request)
            } else if let Some(source) = repair {
                let mut request = self.results[&path].request.clone();
                request.modules[0].source = source;
                Ok(request)
            } else {
                state.snapshot(&path, self.generation).and_then(|request| {
                    // A common dependency can be repeated in many worker results.
                    // Bound the retained closed graphs separately from the disk scan.
                    if !state.docs.contains_key(&path) {
                        let size = request
                            .modules
                            .iter()
                            .map(|m| m.source.len())
                            .sum::<usize>();
                        if self.closed_bytes + size > 32 << 20 {
                            return Err("closed analysis graph size limit reached".into());
                        }
                        self.closed_bytes += size;
                    }
                    Ok(request)
                })
            };
            if trial.is_none()
                && self.pending.contains(&path)
                && let Some(mut prior) = self.previous.remove(&path)
                && let Ok(current) = &snapshot
                && prior.request.document_version == current.document_version
                && prior.request.modules == current.modules
            {
                // Keys include package identities and aliases. Paths and text
                // cover unsaved, newly resolvable and removed imports too.
                prior.request.graph_generation = self.generation;
                prior.response.graph_generation = self.generation;
                self.pending.remove(&path);
                self.results.insert(path, prior);
                continue;
            }
            let packet = snapshot
                .map_err(|msg| ("SHK-I004", msg))
                .and_then(|req| Packet::new(self.serial, req).map_err(|msg| ("SHK-B001", msg)));
            let request = match packet {
                Ok(req) => req,
                Err((code, message)) => {
                    if trial.is_some()
                        || (state.docs.contains_key(&path) && !self.pending.remove(&path))
                    {
                        self.reject(-32803, &message, output)?;
                        continue;
                    }
                    self.errors.insert(
                        uri(&path),
                        vec![json!({"source":"Shiki","code":code,"severity":1,
                        "message":message,"range":range("", Span::default())})],
                    );
                    continue;
                }
            };
            self.active = Some(Active {
                id: self.serial,
                candidate: !state.docs.contains_key(&path)
                    && self
                        .queries
                        .front()
                        .is_some_and(|(_, r)| r.method == "textDocument/codeAction"),
                trial: trial.is_some(),
                path,
                deadline: Instant::now() + self.timeout,
                obsolete: false,
                deadline_queued: false,
            });
            if self.worker.is_none() {
                match Worker::start(self.events.clone(), false) {
                    Ok(w) => self.worker = Some(w),
                    Err(e) => {
                        self.failed(&e.to_string(), output)?;
                        continue;
                    }
                }
            }
            if let Err(e) = self.worker.as_ref().unwrap().send(self.serial, request) {
                self.failed(&e.to_string(), output)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: String) -> (Server, PathBuf) {
        let mut state = Server::default();
        let path = virtual_path("untitled:queue-test.shiki");
        state
            .docs
            .insert(path.clone(), Document { text, version: 1 });
        (state, path)
    }

    #[test]
    fn a_reply_queued_during_a_slow_handler_precedes_expiry() {
        let (mut state, path) = document("fn main() {}".into());
        let (tx, rx) = mpsc::channel();
        let mut queue = Queue::new(tx.clone());
        let mut output = vec![];
        queue
            .update(&state, "textDocument/didOpen", &mut output)
            .unwrap();
        let request = state.snapshot(&path, queue.generation).unwrap();
        let response = serde_json::from_value(json!({
            "schemaVersion":1,"documentVersion":1,"graphGeneration":queue.generation,
            "files":[{"file":0,"key":"@","path":uri(&path)}],
            "diagnostics":[],"symbols":[],"types":[],"references":[]
        }))
        .unwrap();
        queue.active = Some(Active {
            candidate: false,
            trial: false,
            id: 1,
            path: path.clone(),
            deadline: Instant::now() + Duration::from_secs(10),
            obsolete: false,
            deadline_queued: false,
        });
        tx.send(Event::Reply(
            1,
            Ok(Box::new(Analysis {
                request,
                response,
                index: Default::default(),
            })),
        ))
        .unwrap();
        // Simulate returning from a synchronous editor handler after the
        // watchdog interval, without a timing-dependent thread sleep.
        queue.active.as_mut().unwrap().deadline = Instant::now();
        queue.drive(&mut state, &mut output).unwrap();
        let Event::Reply(id, result) = rx.try_recv().unwrap() else {
            panic!("expiry overtook reply")
        };
        queue.reply(id, result, &state, &mut output).unwrap();
        let Event::Deadline(id) = rx.try_recv().unwrap() else {
            panic!("missing deadline")
        };
        queue.expire(id, &mut output).unwrap();
        assert!(queue.results.contains_key(&path));
        assert!(queue.failures.is_empty() && output.is_empty());
    }

    #[test]
    fn oversized_snapshot_is_a_local_diagnostic_not_a_crash() {
        // Escaped control characters expand to six bytes apiece on the wire.
        let (mut state, path) = document(format!("// {}", "\u{1}".repeat(3 << 20)));
        let (tx, rx) = mpsc::channel();
        let mut queue = Queue::new(tx);
        let mut output = vec![];
        for _ in 0..LIMIT {
            queue
                .update(&state, "textDocument/didOpen", &mut output)
                .unwrap();
            queue.drive(&mut state, &mut output).unwrap();
            let Event::Diagnostics(generation, messages) = rx.try_recv().unwrap() else {
                panic!("missing diagnostic")
            };
            let error = &messages[&uri(&path)][0];
            assert_eq!(error["code"], "SHK-B001");
            assert!(error["message"].as_str().unwrap().contains("16 MiB"));
            queue
                .publish(generation, messages, &mut state, &mut output)
                .unwrap();
            assert!(queue.failures.is_empty() && queue.worker.is_none());
        }
    }
}
