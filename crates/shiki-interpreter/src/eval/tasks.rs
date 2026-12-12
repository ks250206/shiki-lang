//! A task owns its arguments, never a reference to the caller's mutable environment.
use super::*;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Task {
    callee: String,
    args: Vec<Value>,
    span: Span,
}

impl Vm<'_> {
    fn prepare(&mut self, expr: &Expr, env: &mut Env) -> Result<Task, Exit> {
        let ExprKind::Call(n, args) = &expr.kind else {
            unreachable!("checked task")
        };
        let args = args
            .iter()
            .map(|e| self.expr(e, env))
            .collect::<Result<_, _>>()?;
        Ok(Task {
            callee: n.text.clone(),
            args,
            span: expr.span,
        })
    }

    fn start(&mut self, t: Task) -> Fallible<Value> {
        if self.control.cancelled() {
            return Err(Diagnostic::new("SHK-R009", t.span, "task cancelled"));
        }
        let value = if let Some(sig) = self.globals.functions.get(&t.callee) {
            self.invoke(sig.function, t.args)?
        } else {
            let result = self.policy.call(&self.control, &t.callee, &t.args);
            crate::host::outcome(result, t.span)?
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
            "Task.join" => {
                let left = self.prepare(&args[0], env)?;
                let right = self.prepare(&args[1], env)?;
                Ok(self.join(left, right, expr.span)?)
            }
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

    fn join(&mut self, left: Task, right: Task, span: Span) -> Fallible<Value> {
        if self.control.groups.len() >= 5 {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "join nesting limit exceeded",
            ));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut control = self.control.clone();
        control.groups.push(stop.clone());
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let measures = &self.measures;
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
            let res = vm.start(t);
            if res.is_err() {
                stop.store(true, Ordering::Release);
            }
            (res, out)
        };
        let error = || Diagnostic::new("SHK-R010", span, "task worker failed");
        let ((a, first), (b, second)) = std::thread::scope(|s| -> Fallible<_> {
            let worker = std::thread::Builder::new()
                .spawn_scoped(s, || run(left))
                .map_err(|_| error())?;
            let b = run(right);
            Ok((worker.join().map_err(|_| error())?, b))
        })?;
        for bytes in [first, second] {
            self.out
                .write_all(&bytes)
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
        }
        match (a, b) {
            (Ok(x), Ok(y)) => Value::array(vec![x, y], span),
            (Err(e), Err(f)) if e.code == "SHK-R009" => Err(f),
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    }
}
