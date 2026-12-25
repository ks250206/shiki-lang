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

struct Active {
    id: i64,
    path: PathBuf,
    deadline: Instant,
    obsolete: bool,
    deadline_queued: bool,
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
    publishing: bool,
    pending: BTreeSet<PathBuf>,
    results: BTreeMap<PathBuf, Box<Analysis>>,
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
            active: None,
            serial: 0,
            generation: 0,
            queries: VecDeque::new(),
            answering: None,
            due: None,
            publishing: false,
            pending: BTreeSet::new(),
            results: BTreeMap::new(),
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
        self.publishing = false;
        self.results.clear();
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

    fn failed(&mut self, reason: &str, output: &mut impl Write) -> io::Result<()> {
        self.worker.take();
        if self.active.take().is_some_and(|a| a.obsolete) {
            // Deliberately retiring superseded work is normal while typing.
            return Ok(());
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
            if self.pending.remove(&active.path) {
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
            if self.answering.is_some() {
                return Ok(self.active.as_ref().map(|a| a.deadline));
            }
            let repair = self.queries.front().and_then(|(path, req)| {
                if req.method != "textDocument/completion" {
                    return None;
                }
                self.results.get(path)?.repair(&req.params)
            });
            let path = if let Some((path, req)) = self.queries.front() {
                // A declaration can be used by another open root which
                // imports it. Wait only for this generation's open roots.
                if req.method == "textDocument/references"
                    && self.results.contains_key(path)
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
                                ),
                            )
                        }
                        Some(result) => Response::new_ok(
                            req.id.clone(),
                            result
                                .answer(req, state, &self.results)
                                .unwrap_or(Value::Null),
                        ),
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
                    let mut messages = std::mem::take(&mut self.errors);
                    for (path, analysis) in &self.results {
                        state.worker_diagnostics(path, analysis, &mut messages);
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
            let snapshot = if let Some(source) = repair {
                let mut request = self.results[&path].request.clone();
                request.modules[0].source = source;
                Ok(request)
            } else {
                state.snapshot(&path, self.generation)
            };
            let packet = snapshot
                .map_err(|msg| ("SHK-I004", msg))
                .and_then(|req| Packet::new(self.serial, req).map_err(|msg| ("SHK-B001", msg)));
            let request = match packet {
                Ok(req) => req,
                Err((code, message)) => {
                    if !self.pending.remove(&path) {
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
                path,
                deadline: Instant::now() + self.timeout,
                obsolete: false,
                deadline_queued: false,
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
