//! A task owns its arguments, never a reference to the caller's mutable environment.
use super::*;
use crate::check::effects::substitutions;
use crate::host::{Cell, Deadline};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const WORKER_LIMIT: &str = "join worker limit exceeded";

struct Task {
    job: Job,
    span: Span,
}

impl Task {
    /// A direct `Signal.next()` task. When the VM drops its value unseen,
    /// the signal is queued again (ADR 0081).
    fn waits_for_signal(&self) -> bool {
        matches!(&self.job, Job::Call { callee, .. } if callee.text == "Signal.next")
    }
}

fn discard(signal: bool, value: &Value) {
    if signal {
        crate::host::requeue_signal(value);
    }
}

enum Job {
    Call { callee: Name, args: Vec<Value> },
    Group { tasks: Vec<Task>, select: bool },
    Guarded(Value, Box<Task>),
    Update(Value, Value),
    Handled(Box<Task>, Vec<(String, Value)>),
}

impl Vm<'_> {
    fn prepare(&mut self, expr: &Expr, env: &mut Env) -> Result<Task, Exit> {
        if let ExprKind::Method(base, _, args) = &expr.kind {
            let ExprKind::Var(op) = &base.kind else {
                unreachable!("checked operation")
            };
            let task = self.prepare(&args[0], env)?;
            let callback = self.expr(&args[1], env)?;
            return Ok(Task {
                job: Job::Handled(Box::new(task), vec![(op.text.clone(), callback)]),
                span: expr.span,
            });
        }
        let ExprKind::Call(n, args) = &expr.kind else {
            unreachable!("checked task")
        };
        let job = if let Some(operations) = substitutions(&n.text) {
            let task = self.prepare(&args[0], env)?;
            let mut bindings = Vec::with_capacity(operations.len());
            for (operation, expr) in operations.iter().zip(&args[1..]) {
                bindings.push((operation.to_string(), self.expr(expr, env)?));
            }
            Job::Handled(Box::new(task), bindings)
        } else if matches!(n.text.as_str(), "Task.join" | "Task.select") {
            Job::Group {
                tasks: args
                    .iter()
                    .map(|e| self.prepare(e, env))
                    .collect::<Result<_, _>>()?,
                select: n.text == "Task.select",
            }
        } else if matches!(n.text.as_str(), "Mutex.with" | "Semaphore.with") {
            let gate = self.expr(&args[0], env)?;
            if Cell::from_handle(&gate).is_some() {
                Job::Update(gate, self.expr(&args[1], env)?)
            } else {
                Job::Guarded(gate, Box::new(self.prepare(&args[1], env)?))
            }
        } else {
            let mut callee = n.name.clone();
            if let Some(Value::NamedFn(target)) =
                env.iter().rev().find_map(|scope| scope.get(&n.text))
            {
                callee.text = target.clone();
            }
            Job::Call {
                callee,
                args: args
                    .iter()
                    .map(|e| self.expr(e, env))
                    .collect::<Result<_, _>>()?,
            }
        };
        Ok(Task {
            job,
            span: expr.span,
        })
    }

    fn substitute(&mut self, operation: &str, args: Vec<Value>, span: Span) -> Fallible<Value> {
        let count = (operation == "Random.bytes").then(|| args[0].integer());
        if count.is_some_and(|n| !(0..=65_536).contains(&n)) {
            return crate::host::outcome(
                Err("expected a random byte count of 0..65536".into()),
                span,
            );
        }
        let value = match self.perform(operation, args, span) {
            Ok(value) => value,
            Err(Exit::Trap(error)) => return Err(error),
            _ => unreachable!("checked host handler"),
        };
        // Array[Int] alone cannot enforce the byte contract.
        if matches!(operation, "Random.bytes" | "Fs.read_bytes")
            && let Value::Variant(tag, fields, _) = &value
            && tag == "Ok"
        {
            let bytes = match crate::standard::bytes(&fields[0]) {
                Ok(bytes) => bytes,
                Err(message) => return crate::host::outcome(Err(message), span),
            };
            if count.is_some_and(|n| bytes.len() != n as usize) {
                return crate::host::outcome(Err("random byte count mismatch".into()), span);
            }
        }
        Ok(value)
    }

    /// A `Db.*` call inside `Db.handle` (ADR 0102). The handler receives
    /// text parameters and answers with text cells, which decode into the
    /// declared row type exactly like a PostgreSQL reply.
    fn database_mock(&mut self, callee: &Name, args: Vec<Value>, span: Span) -> Fallible<Value> {
        use crate::host::db::{Mock, mock_reply, mock_request};
        let globals = self.globals;
        let schema = globals.codecs.get(&callee.span);
        let request = match mock_request(&callee.text, &args) {
            Mock::Fail(message) => return crate::host::outcome(Err(message), span),
            Mock::Handler(request) => request,
        };
        let reply = match self.perform("Db", request, span) {
            Ok(value) => value,
            Err(Exit::Trap(error)) => return Err(error),
            _ => unreachable!("checked database handler"),
        };
        let Value::Variant(tag, fields, _) = &reply else {
            unreachable!("checked handler result")
        };
        let reply = match (tag.as_str(), &fields[0]) {
            ("Ok", value) => Ok(value),
            (_, Value::Lit(Literal::String(message))) => Err(String::clone(message)),
            _ => unreachable!("checked handler error"),
        };
        crate::host::outcome(mock_reply(&callee.text, &args, reply, schema), span)
    }

    fn start(&mut self, t: Task) -> Fallible<Value> {
        if self.control.cancelled() {
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        let signal = t.waits_for_signal();
        let value = match t.job {
            Job::Group { tasks, select } => self.group(tasks, select, t.span)?,
            Job::Handled(task, handlers) => {
                let base = self.handlers.len();
                self.handlers.extend(handlers);
                let result = self.start(*task);
                self.handlers.truncate(base);
                result?
            }
            Job::Update(gate, callback) => {
                let result = match self.control.acquire(&gate) {
                    Ok(_permit) => {
                        // Run guest code under the cancellable permit, never
                        // while holding the Rust lock. A trap leaves the prior
                        // state intact and releases the permit on unwind.
                        let cell = Cell::from_handle(&gate).unwrap();
                        match self.apply(&callback, vec![cell.read()], t.span) {
                            Ok(Value::Variant(_, pair, _)) => cell
                                .commit(&self.control, &pair[0])
                                .map(|()| pair[1].clone()),
                            Err(Exit::Trap(error)) => return Err(error),
                            _ => unreachable!("checked mutex callback"),
                        }
                    }
                    Err(message) => Err(message),
                };
                crate::host::outcome(result, t.span)?
            }
            Job::Guarded(gate, task) => {
                let result = match self.control.acquire(&gate) {
                    Ok(_permit) => Ok(self.start(*task)?),
                    Err(message) => Err(message),
                };
                crate::host::outcome(result, t.span)?
            }
            Job::Call { callee, args } => {
                if let Some(sig) = self.globals.functions.get(&callee.text) {
                    self.invoke(sig.function, args)?
                } else if self.handlers.iter().any(|(name, _)| *name == callee.text) {
                    self.substitute(&callee.text, args, t.span)?
                } else if callee.text.starts_with("Db.")
                    && self.handlers.iter().any(|(name, _)| name == "Db")
                {
                    self.database_mock(&callee, args, t.span)?
                } else if callee.text == "Cli.parse" {
                    self.policy.cli_parse(
                        &self.control,
                        &self.globals.cli_commands[&callee.span],
                        self.out,
                        t.span,
                    )?
                } else if callee.text == "Cli.exit" {
                    let code = u8::try_from(args[0].integer()).map_err(|_| {
                        Diagnostic::new("SHK-R011", t.span, "exit code must be 0..255")
                    })?;
                    return Err(self.control.cli_exit(code, t.span));
                } else if callee.text == "Task.all" {
                    let [Value::Array(items, _), limit, Value::NamedFn(worker)] = args.as_slice()
                    else {
                        unreachable!("checked Task.all arguments")
                    };
                    let limit = usize::try_from(limit.integer())
                        .ok()
                        .filter(|n| (1..=crate::check::MAX_TASKS).contains(n))
                        .ok_or_else(|| {
                            Diagnostic::new("SHK-R005", t.span, "Task.all limit must be 1..32")
                        })?;
                    let mut output = Vec::with_capacity(items.len());
                    for chunk in items.chunks(limit) {
                        let tasks = chunk
                            .iter()
                            .map(|item| Task {
                                span: t.span,
                                job: Job::Call {
                                    callee: Name {
                                        text: worker.clone(),
                                        span: t.span,
                                        public: false,
                                    },
                                    args: vec![item.clone()],
                                },
                            })
                            .collect();
                        let Value::Array(values, _) = self.group(tasks, false, t.span)? else {
                            unreachable!()
                        };
                        output.extend(values.iter().cloned());
                    }
                    Value::array(output, t.span)?
                } else if callee.text == "Http.serve_once" {
                    // A synchronous pure handler can loop without yielding to
                    // Tokio. Give its VM the same hard deadline as the socket.
                    let end = Instant::now() + self.policy.timeout();
                    self.control.deadlines.push(Deadline::new(end));
                    let depth = self.depth;
                    let measures = self.measures.len();
                    let control = self.control.clone();
                    let policy = self.policy;
                    let mut trap = None;
                    let response = policy.serve(&control, &args[0], |request| {
                        match self.apply(&args[1], request, t.span) {
                            Ok(Value::Lit(Literal::String(body))) => Ok(body.into_string()),
                            Err(Exit::Trap(err)) => {
                                trap = Some(err);
                                Err(())
                            }
                            _ => unreachable!("checked HTTP handler"),
                        }
                    });
                    self.depth = depth;
                    self.measures.truncate(measures);
                    self.control.deadlines.pop();
                    if let Some(error) = trap
                        && (error.code != "SHK-R009" || self.control.cancelled())
                    {
                        return Err(error);
                    }
                    crate::host::outcome(response, t.span)?
                } else if callee.text.starts_with("Io.")
                    && matches!(args.first(), Some(Value::Handle("Stdout", _)))
                {
                    // `Io` operations on Stdout share the sink of println
                    // (ADR 0082). Other tasks, such as `Mutex.new(out)`,
                    // only carry the handle.
                    let result = crate::host::io_stdout(self.out, &callee.text, &args);
                    crate::host::outcome(result, t.span)?
                } else {
                    let schema = self.globals.codecs.get(&callee.span);
                    let result = self.policy.call(&self.control, &callee.text, &args, schema);
                    crate::host::outcome(result, t.span)?
                }
            }
        };
        // A suspended operation can finish because its enclosing scope was
        // cancelled. Don't hand its host error back to a cancelled continuation.
        if self.control.cancelled() {
            discard(signal, &value);
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        Ok(value)
    }

    pub(super) fn await_task(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        if let ExprKind::Call(n, args) = &expr.kind
            && n.text == "Http.while_open"
        {
            let server = self.expr(&args[0], env)?;
            let stop = crate::host::server_stop(&server);
            let task = self.prepare(&args[1], env)?;
            // A width-one cancellation scope is shared by all nested workers.
            // Unlike Task.select it does not consume an extra worker.
            let depth = self.depth;
            let measures = self.measures.len();
            self.control.groups.push((stop.clone(), 1));
            let result = self.start(task);
            self.control.groups.pop();
            self.depth = depth;
            self.measures.truncate(measures);
            let result = match result {
                Err(e)
                    if e.code == "SHK-R009"
                        && stop.get().is_some()
                        && !self.control.cancelled() =>
                {
                    Err("HTTP server closed".into())
                }
                Err(e) if e.code == "SHK-R005" && e.message == WORKER_LIMIT => Err(e.message),
                other => Ok(other?),
            };
            return Ok(crate::host::outcome(result, expr.span)?);
        }
        if let ExprKind::Call(n, args) = &expr.kind
            && n.text == "Task.timeout"
        {
            let ms = self.expr(&args[0], env)?.integer();
            let task = self.prepare(&args[1], env)?;
            let signal = task.waits_for_signal();
            let Ok(ms) = u64::try_from(ms) else {
                return Ok(crate::host::outcome(
                    Err("negative timeout".into()),
                    expr.span,
                )?);
            };
            let now = Instant::now();
            let Some(end) = now.checked_add(Duration::from_millis(ms)) else {
                return Ok(crate::host::outcome(
                    Err("invalid timeout".into()),
                    expr.span,
                )?);
            };
            self.control.deadlines.push(Deadline::new(end));
            let depth = self.depth;
            let measures = self.measures.len();
            let value = self.start(task);
            self.depth = depth;
            self.measures.truncate(measures);
            self.control.deadlines.pop();
            let result = match value {
                // Only the deadline installed by this scope becomes Err(timeout).
                Err(e) if e.code != "SHK-R009" => return Err(e.into()),
                value if self.control.cancelled() => {
                    if let Ok(value) = &value {
                        discard(signal, value);
                    }
                    return Err(Diagnostic::new("SHK-R009", expr.span, "task cancelled").into());
                }
                value if Instant::now() >= end => {
                    if let Ok(value) = &value {
                        discard(signal, value);
                    }
                    Err("timeout".into())
                }
                other => Ok(other?),
            };
            Ok(crate::host::outcome(result, expr.span)?)
        } else {
            let task = self.prepare(expr, env)?;
            Ok(self.start(task)?)
        }
    }

    fn group(&mut self, mut tasks: Vec<Task>, select: bool, span: Span) -> Fallible<Value> {
        // A binary tree used to be limited to depth five. Bound the product
        // instead, so wider groups cannot multiply the old 32-worker limit.
        let width = tasks.len();
        if width > self.control.worker_limit() {
            return Err(Diagnostic::new("SHK-R005", span, WORKER_LIMIT));
        }
        let signals: Vec<bool> = tasks.iter().map(Task::waits_for_signal).collect();
        let stop = Arc::new(OnceLock::new());
        let mut control = self.control.clone();
        control.groups.push((stop.clone(), width));
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let measures = &self.measures;
        let handlers = &self.handlers;
        let error = || Diagnostic::new("SHK-R010", span, "task worker failed");
        let winner = AtomicUsize::new(usize::MAX);
        let run = |i, t| {
            let mut out = vec![];
            let mut vm = Vm {
                globals,
                captures,
                policy,
                depth,
                expr_depth: 0,
                console: vec![],
                handlers: handlers.clone(),
                measures: measures.clone(),
                control: control.clone(),
                cells: None,
                widgets: None,
                out: &mut out,
                numeric_cache: std::collections::HashMap::new(),
                constants: Default::default(),
                envs: Vec::new(),
                fuel: None,
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.start(t)))
                .unwrap_or_else(|_| Err(error()));
            if select {
                // Publish exactly one winner before cancelling its siblings.
                if winner
                    .compare_exchange(usize::MAX, i, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    stop.get_or_init(Instant::now);
                }
            } else if res.is_err() {
                stop.get_or_init(Instant::now);
            }
            (res, out)
        };
        let running = &AtomicUsize::new(0);
        let jobs = std::thread::scope(|s| -> Fallible<_> {
            let last = tasks.pop().expect("checked join arity");
            let mut children = Vec::with_capacity(width - 1);
            let waits = &control.waits;
            for (i, task) in tasks.into_iter().enumerate() {
                waits.spawned();
                running.fetch_add(1, Ordering::SeqCst);
                let worker = std::thread::Builder::new()
                    .spawn_scoped(s, move || {
                        // Also on a panic, so the parent's wait ends.
                        let _done = Finished(waits, running);
                        run(i, task)
                    })
                    .map_err(|_| {
                        drop(Finished(waits, running));
                        // The scope will still wait for already-started children.
                        stop.get_or_init(Instant::now);
                        error()
                    })?;
                children.push(worker);
            }
            let current = run(width - 1, last);
            let mut results = Vec::with_capacity(width);
            // Waiting for children is not progress (ADR 0136).
            waits.wait_until(|| running.load(Ordering::SeqCst) == 0);
            let joined: Vec<_> = children.into_iter().map(|child| child.join()).collect();
            for child in joined {
                results.push(child.map_err(|_| error())?);
            }
            results.push(current);
            Ok(results)
        })?;
        let mut values = Vec::with_capacity(width);
        let mut kept = Vec::with_capacity(width);
        let mut failure: Option<Diagnostic> = None;
        let first = winner.load(Ordering::Acquire);
        for (i, (result, bytes)) in jobs.into_iter().enumerate() {
            self.out
                .write_all(&bytes)
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
            match result {
                Ok(value) if !select || i == first => {
                    kept.push(signals[i]);
                    values.push(value)
                }
                // A losing branch's value is dropped; a signal goes back.
                Ok(value) => discard(signals[i], &value),
                Err(e) if select && i != first && e.code == "SHK-R009" => {}
                // A sibling observing cancellation must never hide the cause.
                Err(e) if failure.as_ref().is_none_or(|d| d.code == "SHK-R009") => {
                    failure = Some(e)
                }
                Err(_) => {}
            }
        }
        match failure {
            Some(e) => {
                for (signal, value) in kept.into_iter().zip(&values) {
                    discard(signal, value);
                }
                Err(e)
            }
            None if select => {
                values.insert(0, Value::Lit(Literal::Int(first as i64)));
                Value::variant(TUPLE, values, span)
            }
            None => Value::array(values, span),
        }
    }
}

/// Marks a task-group worker as finished when dropped: first the group's
/// running count, then the change that wakes its parent (ADR 0136).
struct Finished<'a>(&'a crate::host::Waits, &'a AtomicUsize);

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        self.1.fetch_sub(1, Ordering::SeqCst);
        self.0.finished();
    }
}
