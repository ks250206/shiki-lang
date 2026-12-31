//! A task owns its arguments, never a reference to the caller's mutable environment.
use super::*;
use crate::check::effects::substitutions;
use crate::host::{Cell, Deadline};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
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
    Call {
        callee: Name,
        args: Vec<Value>,
    },
    /// `Task.join`, `Task.select` or `Task.zip` (`tuple`, ADR 0166).
    Group {
        tasks: Vec<Task>,
        select: bool,
        tuple: bool,
    },
    Timeout(i64, Box<Task>),
    Guarded(Value, Box<Task>),
    Update(Value, Value),
    Handled(Box<Task>, Vec<(String, Value)>),
    Console {
        task: Box<Task>,
        handler: Option<Value>,
    },
    /// A call of an async closure (ADR 0199).
    Apply(Value, Vec<Value>),
    /// A call of an async method (ADR 0200).
    Method(Value, Name, Vec<Value>),
}

impl Vm<'_> {
    fn prepare(&mut self, expr: &Expr, env: &mut Env) -> Result<Task, Exit> {
        // A method under its qualified runtime name (ADR 0160).
        let globals = self.globals;
        if !globals.rewrites.is_empty()
            && let Some(replacement) = globals.rewrites.get(&(std::ptr::from_ref(expr) as usize))
        {
            return self.prepare(replacement, env);
        }
        if let ExprKind::Method(base, name, args) = &expr.kind
            && !crate::check::handler_shape(base, name)
        {
            // A call of an async method (ADR 0200): the receiver and the
            // arguments are evaluated before the task starts. A variable
            // receiver is read after arguments that cannot assign, as in
            // `Vm::eval`: they may read it too, and only its last use moves
            // the value (ADR 0105).
            let late = crate::uniqueness::late_receiver(base, args);
            let early = if late {
                None
            } else {
                Some(self.expr(base, env)?)
            };
            let args = args
                .iter()
                .map(|e| self.expr(e, env))
                .collect::<Result<_, _>>()?;
            let receiver = match early {
                Some(receiver) => receiver,
                None => self.expr(base, env)?,
            };
            return Ok(Task {
                job: Job::Method(receiver, name.clone(), args),
                span: expr.span,
            });
        }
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
        } else if matches!(n.text.as_str(), "Console.capture" | "Console.handle") {
            let task = self.prepare(&args[0], env)?;
            let handler = (n.text == "Console.handle")
                .then(|| self.expr(&args[1], env))
                .transpose()?;
            Job::Console {
                task: Box::new(task),
                handler,
            }
        } else if matches!(n.text.as_str(), "Task.join" | "Task.select" | "Task.zip") {
            Job::Group {
                tasks: args
                    .iter()
                    .map(|e| self.prepare(e, env))
                    .collect::<Result<_, _>>()?,
                select: n.text == "Task.select",
                tuple: n.text == "Task.zip",
            }
        } else if n.text == "Task.timeout" {
            Job::Timeout(
                self.expr(&args[0], env)?.integer(),
                Box::new(self.prepare(&args[1], env)?),
            )
        } else if matches!(n.text.as_str(), "Mutex.with" | "Semaphore.with") {
            let gate = self.expr(&args[0], env)?;
            if Cell::from_handle(&gate).is_some() {
                Job::Update(gate, self.expr(&args[1], env)?)
            } else {
                Job::Guarded(gate, Box::new(self.prepare(&args[1], env)?))
            }
        } else {
            let mut callee = n.name.clone();
            match env.iter().rev().find_map(|scope| scope.get(&n.text)) {
                Some(Value::NamedFn(target)) => callee.text = target.clone(),
                Some(closure @ Value::Closure(..)) => {
                    let closure = closure.clone();
                    let args = args
                        .iter()
                        .map(|e| self.expr(e, env))
                        .collect::<Result<_, _>>()?;
                    return Ok(Task {
                        job: Job::Apply(closure, args),
                        span: expr.span,
                    });
                }
                _ => {}
            }
            // A moved variable argument is read after the others (ADR 0240).
            let late = self.late_arguments(expr.span, args);
            Job::Call {
                callee,
                args: crate::uniqueness::evaluate_arguments(args, late, |e| self.expr(e, env))?,
            }
        };
        Ok(Task {
            job,
            span: expr.span,
        })
    }

    /// The task of one `Task.all` item: a call of the named worker, or the
    /// task that the body of a worker closure names (ADR 0170). The
    /// closure's arguments are evaluated here, in the task that runs
    /// `Task.all`.
    fn worker_task(&mut self, worker: &Value, item: Value, span: Span) -> Fallible<Task> {
        match worker {
            Value::NamedFn(name) => Ok(Task {
                span,
                job: Job::Call {
                    callee: Name {
                        text: name.clone(),
                        span,
                        public: false,
                    },
                    args: vec![item],
                },
            }),
            // An async closure is a worker like a named one (ADR 0199).
            Value::Closure(c, ..) if c.effects.async_callback => Ok(Task {
                span,
                job: Job::Apply(worker.clone(), vec![item]),
            }),
            Value::Closure(c, captures, _) => {
                let Some((destructure, task)) = crate::check::worker_body(c) else {
                    unreachable!("checked worker closure")
                };
                let mut env: Env = Vec::with_capacity(3);
                if !captures.is_empty() {
                    env.push(ScopeFrame::shared(Arc::clone(captures)));
                }
                env.push(ScopeFrame::Args(Names::Closure(Arc::clone(c)), vec![item]));
                // A pattern parameter binds its names first (ADR 0223).
                let bound = if destructure.is_empty() {
                    Ok(())
                } else {
                    env.push(ScopeFrame::new());
                    destructure
                        .iter()
                        .try_for_each(|stmt| self.statement(stmt, &mut env))
                };
                match bound.and_then(|()| self.prepare(task, &mut env)) {
                    Ok(task) => Ok(task),
                    Err(Exit::Trap(error)) => Err(error),
                    Err(_) => unreachable!("checked worker closure"),
                }
            }
            _ => unreachable!("checked Task.all worker"),
        }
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
            (_, Value::Lit(Literal::String(message))) => Err(message.as_str().to_owned()),
            _ => unreachable!("checked handler error"),
        };
        crate::host::outcome(mock_reply(&callee.text, &args, reply, schema), span)
    }

    fn start(&mut self, t: Task) -> Fallible<Value> {
        let mark = self.opened();
        let result = self.start_task(t);
        if result.is_err() {
            self.abandon(mark);
        }
        result
    }

    fn start_task(&mut self, t: Task) -> Fallible<Value> {
        self.control.held = false;
        if self.control.cancelled() {
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        let signal = t.waits_for_signal();
        let value = match t.job {
            Job::Group {
                tasks,
                select,
                tuple,
            } => self.group(tasks, select, tuple, t.span)?,
            Job::Timeout(ms, task) => self.timeout(ms, *task, t.span)?,
            Job::Handled(task, handlers) => {
                let outer = self.control.clock_depth;
                if handlers.iter().any(|(name, _)| name == "Task.sleep") {
                    self.control.clock_depth += 1;
                }
                let base = self.handlers.len();
                self.handlers.extend(handlers);
                let result = self.start(*task);
                self.handlers.truncate(base);
                self.control.clock_depth = outer;
                result?
            }
            Job::Console { task, handler } => {
                let frame = match handler {
                    Some(cb) => crate::operations::Console::Handle(cb),
                    None => crate::operations::Console::Capture(String::new()),
                };
                self.console.push(frame);
                let result = self.start(*task);
                let frame = self.console.pop().unwrap();
                frame.finish(result?, t.span)?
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
            Job::Method(receiver, name, args) => match self.method(receiver, &name, args, t.span) {
                Ok(value) => value,
                Err(Exit::Trap(error)) => return Err(error),
                Err(_) => unreachable!("checked async method"),
            },
            Job::Apply(callee, args) => match self.apply(&callee, args, t.span) {
                Ok(value) => value,
                Err(Exit::Trap(error)) => return Err(error),
                Err(_) => unreachable!("checked async closure"),
            },
            Job::Call { callee, args } => {
                if let Some(op) = crate::sync_api::operation(&callee.text)
                    .or_else(|| crate::host::web_operation(&callee.text))
                {
                    crate::host::outcome(self.policy.call(&self.control, &op, &args, None), t.span)?
                } else if let Some(op) = crate::sync_api::tcp_operation(&callee.text) {
                    let result = self.host_operation(op, &args);
                    crate::host::outcome(result, t.span)?
                } else if crate::sync_api::stub(&callee.text) {
                    let result = self.host_operation(&callee.text, &args);
                    crate::host::outcome(result, t.span)?
                } else if let Some(sig) = self.globals.functions.get(&callee.text) {
                    self.invoke_at(sig.function, args, t.span)?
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
                    let [Value::Array(items, _), limit, worker] = args.as_slice() else {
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
                        // A closure worker names the task of each item. It is
                        // applied just before its chunk starts (ADR 0170).
                        let tasks = chunk
                            .iter()
                            .map(|item| self.worker_task(worker, item.clone(), t.span))
                            .collect::<Fallible<_>>()?;
                        let Value::Array(values, _) = self.group(tasks, false, false, t.span)?
                        else {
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
                } else if callee.text.starts_with("Io.") || crate::host::wraps(&callee.text, &args)
                {
                    let result = self.host_operation(&callee.text, &args);
                    crate::host::outcome(result, t.span)?
                } else {
                    let schema = self.globals.codecs.get(&callee.span);
                    let result = self.policy.call(&self.control, &callee.text, &args, schema);
                    if callee.text == "Wit.call"
                        && let Ok(value) = &result
                    {
                        self.open(&args[1], value);
                    }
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

    /// An operation on a stream. The wrapped stream of ADR 0382 performs the
    /// operations on its own stream through this function too.
    fn host_operation(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        if crate::sync_api::stream_operation(name) || crate::host::wraps(name, args) {
            let policy = self.policy;
            return policy.wrapped_stream(name, args, &mut |name, args| {
                self.host_operation(name, args)
            });
        }
        if name.starts_with("Io.") && matches!(args.first(), Some(Value::Handle("Stdout", _))) {
            // `Io` operations on Stdout share the sink of println
            // (ADR 0082). Other tasks, such as `Mutex.new(out)`,
            // only carry the handle.
            return crate::host::io_stdout(self.out, name, args);
        }
        self.policy.call(&self.control, name, args, None)
    }

    pub(super) fn await_task(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        if let ExprKind::Call(n, args) = &expr.kind
            && n.text == "Http.while_open"
        {
            let server = self.expr(&args[0], env)?;
            let stop = crate::host::server_stop(&server);
            let max_handlers = crate::host::server_max_handlers(&server);
            let task = self.prepare(&args[1], env)?;
            // A width-one cancellation scope is shared by all nested workers.
            // Unlike Task.select it does not consume an extra worker.
            let depth = self.depth;
            let measures = self.measures.len();
            let saved_limit = self.control.task_limit;
            // A binary tree of `avail` leaves has depth ceil(log2(avail)),
            // requiring avail.next_power_of_two() * outer_product budget so
            // non-power-of-two lane counts (e.g., 37 or 40) keep every lane
            // without altering power-of-two defaults like 32.
            let outer_product = self
                .control
                .groups
                .iter()
                .fold(1usize, |p, s| p.saturating_mul(s.width));
            let avail = (max_handlers / outer_product).max(1);
            let tree_budget = avail.next_power_of_two().saturating_mul(outer_product);
            self.control.task_limit = self.control.effective_task_limit().max(tree_budget);
            let scope = crate::host::Scope::new(stop.clone(), 1);
            self.control.groups.push(scope.clone());
            let result = self.start(task);
            self.control.groups.pop();
            self.control.task_limit = saved_limit;
            if result.is_ok() {
                scope.leave();
            }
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
        let task = self.prepare(expr, env)?;
        // A C call never suspends, so awaiting one is no cancellation point
        // (ADR 0375). The caller must see the result of a constructor whose
        // deadline passed, or nothing could release the C object.
        let foreign = match &task.job {
            Job::Call { callee, .. } => self.globals.functions.get(&callee.text),
            _ => None,
        }
        .map(|sig| sig.function)
        .filter(|f| crate::is_c_import(f));
        match (foreign, task.job) {
            (Some(f), Job::Call { args, .. }) => {
                let value = self.invoke_at(f, args, task.span)?;
                self.control.held = true;
                Ok(value)
            }
            (_, job) => Ok(self.start(Task { job, ..task })?),
        }
    }

    fn timeout(&mut self, ms: i64, task: Task, span: Span) -> Fallible<Value> {
        let signal = task.waits_for_signal();
        let Ok(ms) = u64::try_from(ms) else {
            return crate::host::outcome(Err("negative timeout".into()), span);
        };
        let Some(deadline) = self.control.deadline(ms) else {
            return crate::host::outcome(Err("invalid timeout".into()), span);
        };
        self.control.deadlines.push(deadline.clone());
        let depth = self.depth;
        let measures = self.measures.len();
        let value = self.start(task);
        self.depth = depth;
        self.measures.truncate(measures);
        self.control.deadlines.pop();
        let result = match value {
            // Only the deadline installed by this scope becomes Err(timeout).
            Err(e) if e.code != "SHK-R009" => return Err(e),
            value if self.control.cancelled() => {
                if let Ok(value) = &value {
                    discard(signal, value);
                }
                return Err(Diagnostic::new("SHK-R009", span, "task cancelled"));
            }
            value if deadline.expired() => {
                if let Ok(value) = &value {
                    discard(signal, value);
                }
                deadline.end();
                Err("timeout".into())
            }
            other => Ok(other?),
        };
        crate::host::outcome(result, span)
    }

    fn group(
        &mut self,
        tasks: Vec<Task>,
        select: bool,
        tuple: bool,
        span: Span,
    ) -> Fallible<Value> {
        // A binary tree used to be limited to depth five. Bound the product
        // instead, so wider groups cannot multiply the old 32-worker limit.
        let width = tasks.len();
        if width > self.control.worker_limit() {
            return Err(Diagnostic::new("SHK-R005", span, WORKER_LIMIT));
        }
        // A bounded, immediately ready first branch wins before siblings
        // are started. Never serialize a loop, await or user function call.
        if select
            && let Some(Task {
                job: Job::Call { callee, .. },
                ..
            }) = tasks.first()
            && let Some(sig) = self.globals.functions.get(&callee.text)
            && !sig.function.body.any(&mut |e| match &e.kind {
                ExprKind::Block(..) | ExprKind::Lit(_) | ExprKind::Var(_) | ExprKind::Return(_) => {
                    false
                }
                ExprKind::Unary(op, _) => op != "defer",
                ExprKind::Call(c, _) => {
                    !matches!(c.name.text.as_str(), "print" | "println")
                        || self.globals.functions.contains_key(&c.name.text)
                }
                _ => true,
            })
        {
            let value = self.start(tasks.into_iter().next().unwrap())?;
            return Value::variant(TUPLE, vec![Value::Lit(Literal::Int(0)), value], span);
        }
        let signals: Vec<bool> = tasks.iter().map(Task::waits_for_signal).collect();
        let stop = Arc::new(OnceLock::new());
        let control = self.control.clone();
        let types = self.types;
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let measures = &self.measures;
        let handlers = &self.handlers;
        let call_stack = &self.call_stack;
        let capturing_console = !self.console.is_empty();
        let capture_stderr = self.capture_stderr || capturing_console;
        let capture_cap = match self.console.last() {
            Some(crate::operations::Console::Capture(buf)) => {
                Some(65_536usize.saturating_sub(buf.len()))
            }
            _ => None,
        };
        let error = || Diagnostic::new("SHK-R010", span, "task worker failed");
        let winner = AtomicUsize::new(usize::MAX);
        // The branches of a select start in argument order (ADR 0462).
        let turns = select.then(Arc::<crate::host::Turns>::default);
        let turns = turns.as_ref();
        // Output streams in argument order while the tasks run (ADR 0166).
        let relay = Relay::new(width, capture_cap);
        let relay = &relay;
        let parent_chain = crate::host::current_task_chain();
        let chains: Vec<Vec<u64>> = (0..width)
            .map(|_| crate::host::child_task_chain(&parent_chain))
            .collect();
        let run = |i: usize, t, out: &mut dyn Write| {
            let turn = turns.map(|turns| {
                turns.wait(i);
                crate::host::Turn::new(turns.clone())
            });
            let mut scope = crate::host::Scope::new(stop.clone(), width);
            if let Some(turn) = &turn {
                scope = scope.with_turn(turn.clone());
            }
            let mut control = control.clone();
            control.groups.push(scope.clone());
            let mut vm = Vm {
                globals,
                types,
                captures,
                policy,
                depth,
                expr_depth: 0,
                console: vec![],
                capture_stderr,
                handlers: handlers.clone(),
                measures: measures.clone(),
                control,
                cells: None,
                widgets: None,
                out,
                numeric_cache: Default::default(),
                constants: Default::default(),
                resolved: Default::default(),
                owners: Default::default(),
                envs: Vec::new(),
                fuel: None,
                call_stack: call_stack.clone(),
            };
            let chain = &chains[i];
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::host::with_task_chain(chain, || vm.start(t))
            }))
            .unwrap_or_else(|_| Err(error()));
            if res.is_ok() {
                scope.leave();
            }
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
            if let Some(turn) = turn {
                turn.pass();
            }
            // Before the change that wakes the parent.
            relay.finish(i);
            res
        };
        let running = &AtomicUsize::new(0);
        let mut captured_console = BoundedChunks {
            chunks: Vec::new(),
            bytes: 0,
            cap: capture_cap,
        };
        let out: &mut dyn Write = if capturing_console {
            &mut captured_console
        } else {
            &mut *self.out
        };
        let mut written = Ok(());
        let jobs = std::thread::scope(|s| -> Fallible<_> {
            let mut tasks = tasks.into_iter();
            let first = tasks.next().expect("checked join arity");
            let mut children = Vec::with_capacity(width - 1);
            let waits = &control.waits;
            for (i, task) in tasks.enumerate() {
                let i = i + 1;
                waits.spawned();
                running.fetch_add(1, Ordering::SeqCst);
                let worker = std::thread::Builder::new()
                    .spawn_scoped(s, move || {
                        // Also on a panic, so the parent's wait ends.
                        let _done = Finished(waits, running);
                        run(
                            i,
                            task,
                            &mut Streamed {
                                relay,
                                waits,
                                index: i,
                            },
                        )
                    })
                    .map_err(|_| {
                        drop(Finished(waits, running));
                        // The scope will still wait for already-started children.
                        stop.get_or_init(Instant::now);
                        if let Some(turns) = turns {
                            turns.open_all();
                        }
                        error()
                    })?;
                children.push(worker);
            }
            // The first task leads the output: it writes through directly.
            let current = run(0, first, &mut *out);
            // Waiting for children is not progress (ADR 0136); their output
            // in order is not either, but the parent writes it as it comes.
            loop {
                let ready = relay.take_ready();
                if written.is_ok() && !ready.is_empty() {
                    for chunk in &ready {
                        written = out.write_all(chunk);
                        if written.is_err() {
                            break;
                        }
                    }
                    if written.is_ok() {
                        written = out.flush();
                    }
                }
                if running.load(Ordering::SeqCst) == 0 {
                    break;
                }
                waits.wait_until(|| running.load(Ordering::SeqCst) == 0 || relay.has_ready());
            }
            let ready = relay.take_ready();
            if written.is_ok() && !ready.is_empty() {
                for chunk in &ready {
                    written = out.write_all(chunk);
                    if written.is_err() {
                        break;
                    }
                }
            }
            let mut results = Vec::with_capacity(width);
            results.push(current);
            let joined: Vec<_> = children.into_iter().map(|child| child.join()).collect();
            for child in joined {
                results.push(child.map_err(|_| error())?);
            }
            Ok(results)
        })?;
        written.map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
        if capturing_console && !captured_console.chunks.is_empty() {
            for chunk in &captured_console.chunks {
                if let Some(mut frame) = self.console.pop() {
                    let res = frame.write_text(self, chunk, span);
                    self.console.push(frame);
                    match res {
                        Ok(_) => {}
                        Err(Exit::Trap(e)) => return Err(e),
                        Err(_) => unreachable!("checked console handler"),
                    }
                }
            }
        }
        let mut values = Vec::with_capacity(width);
        let mut kept = Vec::with_capacity(width);
        let mut failure: Option<Diagnostic> = None;
        let first = winner.load(Ordering::Acquire);
        for (i, result) in jobs.into_iter().enumerate() {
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
            None if tuple => Value::variant(TUPLE, values, span),
            None => Value::array(values, span),
        }
    }
}

struct BoundedChunks {
    chunks: Vec<String>,
    bytes: usize,
    cap: Option<usize>,
}

impl Write for BoundedChunks {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(cap) = self.cap
            && self.bytes + buf.len() > cap
        {
            return Err(std::io::Error::other("Console.capture exceeds 64 KiB"));
        }
        self.bytes += buf.len();
        self.chunks.push(String::from_utf8_lossy(buf).into_owned());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The output of a task group in argument order while its tasks run
/// (ADR 0166), preserving per-write boundaries for Console.handle.
struct Relay {
    state: std::sync::Mutex<RelayState>,
}

struct RelayState {
    head: usize,
    done: Vec<bool>,
    pending: Vec<Vec<Vec<u8>>>,
    ready: Vec<Vec<u8>>,
    buffered_bytes: usize,
    cap: Option<usize>,
}

impl Relay {
    fn new(width: usize, cap: Option<usize>) -> Self {
        Self {
            state: std::sync::Mutex::new(RelayState {
                head: 0,
                done: vec![false; width],
                pending: vec![vec![]; width],
                ready: vec![],
                buffered_bytes: 0,
                cap,
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, RelayState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the bytes are ready for the parent.
    fn write(&self, index: usize, bytes: &[u8]) -> std::io::Result<bool> {
        let mut state = self.state();
        if let Some(cap) = state.cap
            && state.buffered_bytes + bytes.len() > cap
        {
            return Err(std::io::Error::other("Console.capture exceeds 64 KiB"));
        }
        state.buffered_bytes += bytes.len();
        if index == state.head {
            state.ready.push(bytes.to_vec());
            Ok(true)
        } else {
            state.pending[index].push(bytes.to_vec());
            Ok(false)
        }
    }

    fn finish(&self, index: usize) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.done[index] = true;
        while state.head < state.done.len() && state.done[state.head] {
            state.head += 1;
            if let Some(next) = state.pending.get_mut(state.head) {
                state.ready.append(next);
            }
        }
    }

    fn has_ready(&self) -> bool {
        !self.state().ready.is_empty()
    }

    fn take_ready(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.state().ready)
    }
}

/// The output of a task on a worker thread.
struct Streamed<'a> {
    relay: &'a Relay,
    waits: &'a crate::host::Waits,
    index: usize,
}

impl Write for Streamed<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.relay.write(self.index, buf)? {
            // Wake the parent, which writes the output in order.
            self.waits.progress();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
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
