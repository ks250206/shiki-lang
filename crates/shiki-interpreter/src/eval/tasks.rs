//! A task owns its arguments, never a reference to the caller's mutable environment.
use super::*;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Task {
    job: Job,
    span: Span,
}

enum Job {
    Call { callee: Name, args: Vec<Value> },
    Join(Vec<Task>),
}

impl Vm<'_> {
    fn prepare(&mut self, expr: &Expr, env: &mut Env) -> Result<Task, Exit> {
        let ExprKind::Call(n, args) = &expr.kind else {
            unreachable!("checked task")
        };
        let job = if n.text == "Task.join" {
            Job::Join(
                args.iter()
                    .map(|e| self.prepare(e, env))
                    .collect::<Result<_, _>>()?,
            )
        } else {
            let callee: &Name = n;
            Job::Call {
                callee: callee.clone(),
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

    fn start(&mut self, t: Task) -> Fallible<Value> {
        if self.control.cancelled() {
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        let value = match t.job {
            Job::Join(tasks) => self.join(tasks, t.span)?,
            Job::Call { callee, args } => {
                if let Some(sig) = self.globals.functions.get(&callee.text) {
                    self.invoke(sig.function, args)?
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
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        Ok(value)
    }

    pub(super) fn await_task(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        let ExprKind::Call(n, args) = &expr.kind else {
            unreachable!("checked task")
        };
        match n.text.as_str() {
            "Task.timeout" => {
                let ms = self.expr(&args[0], env)?.integer();
                let task = self.prepare(&args[1], env)?;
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
                let old = self.control.deadline;
                self.control.deadline = Some(old.map_or(end, |d| d.min(end)));
                let depth = self.depth;
                let measures = self.measures.len();
                let value = self.start(task);
                self.depth = depth;
                self.measures.truncate(measures);
                self.control.deadline = old;
                let result = match value {
                    // Only the deadline installed by this scope becomes Err(timeout).
                    Err(e) if e.code != "SHK-R009" => return Err(e.into()),
                    _ if self.control.cancelled() => {
                        return Err(Diagnostic::new("SHK-R009", expr.span, "task cancelled").into());
                    }
                    _ if Instant::now() >= end => Err("timeout".into()),
                    other => Ok(other?),
                };
                Ok(crate::host::outcome(result, expr.span)?)
            }
            _ => {
                let task = self.prepare(expr, env)?;
                Ok(self.start(task)?)
            }
        }
    }

    fn join(&mut self, mut tasks: Vec<Task>, span: Span) -> Fallible<Value> {
        // A binary tree used to be limited to depth five. Bound the product
        // instead, so wider groups cannot multiply the old 32-worker limit.
        let width = tasks.len();
        let workers = self
            .control
            .groups
            .iter()
            .fold(width, |n, (_, size)| n * size);
        if workers > crate::check::MAX_TASKS {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "join worker limit exceeded",
            ));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut control = self.control.clone();
        control.groups.push((stop.clone(), width));
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let measures = &self.measures;
        let error = || Diagnostic::new("SHK-R010", span, "task worker failed");
        let run = |t| {
            let mut out = vec![];
            let mut vm = Vm {
                globals,
                captures,
                policy,
                depth,
                measures: measures.clone(),
                control: control.clone(),
                cells: None,
                out: &mut out,
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.start(t)))
                .unwrap_or_else(|_| Err(error()));
            if res.is_err() {
                stop.store(true, Ordering::Release);
            }
            (res, out)
        };
        let jobs = std::thread::scope(|s| -> Fallible<_> {
            let last = tasks.pop().expect("checked join arity");
            let mut children = Vec::with_capacity(width - 1);
            for task in tasks {
                let worker = std::thread::Builder::new()
                    .spawn_scoped(s, || run(task))
                    .map_err(|_| {
                        // The scope will still wait for already-started children.
                        stop.store(true, Ordering::Release);
                        error()
                    })?;
                children.push(worker);
            }
            let current = run(last);
            let mut results = Vec::with_capacity(width);
            for child in children {
                results.push(child.join().map_err(|_| error())?);
            }
            results.push(current);
            Ok(results)
        })?;
        let mut values = Vec::with_capacity(width);
        let mut failure: Option<Diagnostic> = None;
        for (result, bytes) in jobs {
            self.out
                .write_all(&bytes)
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
            match result {
                Ok(value) => values.push(value),
                // A sibling observing cancellation must never hide the cause.
                Err(e) if failure.as_ref().is_none_or(|d| d.code == "SHK-R009") => {
                    failure = Some(e)
                }
                Err(_) => {}
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Value::array(values, span),
        }
    }
}
