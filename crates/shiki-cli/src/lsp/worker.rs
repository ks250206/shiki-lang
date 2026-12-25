//! Single owner of document generations, client requests, and the child.
//! All publications happen here, after the last freshness check.
use super::{
    transport::{Analysis, Event, Worker},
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

struct Active {
    id: i64,
    path: PathBuf,
    deadline: Instant,
    obsolete: bool,
}

pub(super) struct Queue {
    events: mpsc::Sender<Event>,
    worker: Option<Worker>,
    active: Option<Active>,
    serial: i64,
    generation: i64,
    queries: VecDeque<(PathBuf, Request)>,
    answering: Option<i64>,
    // All documents may depend on the changed overlay. Publish the graph
    // atomically so errors in closed imports are also cleared correctly.
    due: Option<Instant>,
    pending: BTreeSet<PathBuf>,
    results: BTreeMap<PathBuf, Box<Analysis>>,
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
            active: None,
            serial: 0,
            generation: 0,
            queries: VecDeque::new(),
            answering: None,
            due: None,
            pending: BTreeSet::new(),
            results: BTreeMap::new(),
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

    pub fn shutdown(&mut self, output: &mut impl Write) -> io::Result<()> {
        self.reject(-32800, "server shutting down", output)
    }

    pub fn answer(
        &mut self,
        serial: i64,
        response: Response,
        output: &mut impl Write,
    ) -> io::Result<()> {
        if self.answering == Some(serial) {
            self.answering = None;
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
            }
            let (path, req) = self.queries.remove(i).unwrap();
            Message::Response(Response::new_err(
                req.id,
                -32800,
                "request cancelled".into(),
            ))
            .write(output)?;
            if self.active.as_ref().is_some_and(|a| a.path == path)
                && !self.queries.iter().any(|(p, _)| *p == path)
            {
                self.supersede();
            }
        }
        Ok(())
    }

    fn reject(&mut self, code: i32, reason: &str, output: &mut impl Write) -> io::Result<()> {
        self.answering = None;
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
        self.reject(-32801, "document graph changed", output)?;
        self.supersede();
        self.results.clear();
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

    fn failed(&mut self, reason: &str, output: &mut impl Write) -> io::Result<()> {
        self.worker.take();
        let obsolete = self.active.take().is_some_and(|a| a.obsolete);
        let now = Instant::now();
        self.failures.retain(|t| now.duration_since(*t) < WINDOW);
        self.failures.push_back(now);
        let open = self.failures.len() >= LIMIT;
        let status = if open {
            "circuit open for 30s or until save/reload"
        } else {
            "restarting on next request"
        };
        let message = format!("Shiki analysis worker: {reason} ({status})");
        Message::Notification(Notification::new(
            "window/logMessage".into(),
            json!({"type":1,"message":message}),
        ))
        .write(output)?;
        if open || !obsolete {
            self.reject(-32803, &message, output)?;
            self.due = None;
            self.pending.clear();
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
        let result = match reply {
            Ok(r) => r,
            Err(e) => return self.failed(&e.to_string(), output),
        };
        let active = self.active.take().unwrap();
        if !active.obsolete
            && result.request.graph_generation == self.generation
            && state
                .docs
                .get(&active.path)
                .is_some_and(|d| d.version.max(0) == result.request.document_version)
        {
            self.pending.remove(&active.path);
            self.results.insert(active.path, result);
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
            if let Some(active) = &self.active
                && now >= active.deadline
            {
                let reason = if active.obsolete {
                    "cancel timeout"
                } else {
                    "response timeout"
                };
                self.failed(reason, output)?;
                continue;
            }
            if self.answering.is_some() {
                return Ok(self.active.as_ref().map(|a| a.deadline));
            }
            let path = if let Some((path, req)) = self.queries.front() {
                if self.results.contains_key(path) || self.errors.contains_key(&uri(path)) {
                    let response = match self.results.get(path) {
                        Some(result) => match result.answer(req, state.markdown) {
                            Some(answer) => Response::new_ok(req.id.clone(), answer),
                            None => state.request(req.id.clone(), &req.method, &req.params),
                        },
                        None => Response::new_ok(req.id.clone(), Value::Null),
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
                }
                path.clone()
            } else if let Some(active) = &self.active {
                return Ok(Some(active.deadline));
            } else if self.due.is_some_and(|due| due <= now) {
                let Some(path) = self.pending.first() else {
                    let mut messages = std::mem::take(&mut self.errors);
                    for analysis in self.results.values() {
                        analysis.diagnostics(&mut messages);
                    }
                    self.due = None;
                    state.publish_messages(messages, output)?;
                    continue;
                };
                path.clone()
            } else {
                return Ok(self.due);
            };
            if let Some(active) = &self.active {
                return Ok(Some(active.deadline));
            }
            let request = match state.snapshot(&path, self.generation) {
                Ok(req) => req,
                Err(message) => {
                    self.pending.remove(&path);
                    self.errors.insert(
                        uri(&path),
                        vec![json!({"source":"Shiki","code":"SHK-I004","severity":1,
                        "message":message,"range":range("", Span::default())})],
                    );
                    continue;
                }
            };
            self.serial += 1;
            self.active = Some(Active {
                id: self.serial,
                path,
                deadline: Instant::now() + self.timeout,
                obsolete: false,
            });
            if self.worker.is_none() {
                match Worker::start(self.events.clone()) {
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
