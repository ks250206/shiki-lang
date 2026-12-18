//! Rank-one effect rows. A declaration binds its tail. In its body the
//! same variable is rigid, including when a callback is stored or forwarded.
use super::*;

// Each handler installs one callback per concrete operation, in order.
// These names are shared with the task evaluator.
pub(crate) fn substitutions(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "Clock.handle" => &["Clock.now_millis", "Clock.monotonic_nanos", "Task.sleep"],
        "Random.handle" => &["Uuid.v4", "Random.bytes"],
        "Fs.handle_read" => &["Fs.read_text"],
        "Fs.handle_read_bytes" => &["Fs.read_bytes"],
        "Http.handle" => &["Http.get"],
        "Http.handle_request" => &["Http.request"],
        // One callback answers every `Db.*` operation (ADR 0102).
        "Db.handle" => &["Db"],
        _ => return None,
    })
}

/// Whether a handler installed for `operations` answers the host call `op`.
pub(crate) fn handles(operations: &[&str], op: &str) -> bool {
    operations.contains(&op)
        || operations.contains(&"Db") && op.starts_with("Db.") && op != "Db.handle"
}

fn substitute_type(name: &str) -> Ty {
    use Ty::{Int, String as Str};
    let bytes = || Ty::Array(Box::new(Int));
    let headers = || Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Str, Str])));
    let (params, ok) = match name {
        "Clock.now_millis" | "Clock.monotonic_nanos" => (vec![], Int),
        "Task.sleep" => (vec![Int], Ty::Unit),
        "Uuid.v4" => (vec![], Str),
        "Random.bytes" => (vec![Int], bytes()),
        "Fs.read_text" => (vec![Str], Str),
        "Fs.read_bytes" => (vec![Str], bytes()),
        "Http.get" => (vec![Str, Str], Str),
        // (operation, database, statement, parameters in PostgreSQL text
        // format) -> (affected rows, column names, rows of text cells).
        "Db" => {
            let cells = || Ty::Array(Box::new(Ty::Option(Box::new(Str))));
            (
                vec![Str, Str, Str, cells()],
                Ty::Named(
                    TUPLE.into(),
                    vec![Int, Ty::Array(Box::new(Str)), Ty::Array(Box::new(cells()))],
                ),
            )
        }
        "Http.request" => (
            vec![Str, Str, Str, headers(), bytes()],
            Ty::Named(TUPLE.into(), vec![Int, headers(), bytes()]),
        ),
        _ => unreachable!("known substitution"),
    };
    Ty::pure_fn(params, Box::new(Ty::Result(Box::new(ok), Box::new(Str))))
}

pub(super) const TASK_ALL_WORKER: &str = "Task.all expects a named async fn or a closure literal whose body is one async call, as in fn(x) { work(x) }";

impl Checker<'_> {
    // Task groups inherit these callbacks, even through an intervening
    // async function. An arbitrary function value can hide local captures.
    pub(super) fn check_substitution(&mut self, operation: &str, expr: &Expr) -> Fallible<()> {
        self.expect(expr, &substitute_type(operation))?;
        self.transfer_handler(expr)
    }

    pub(super) fn transfer_handler(&mut self, expr: &Expr) -> Fallible<()> {
        match &expr.kind {
            ExprKind::Var(name)
                if self.globals.functions.get(&name.text).is_some_and(|sig| {
                    self.definitions.get(&name.span) == Some(&sig.function.name.span)
                }) || self
                    .globals
                    .operations
                    .get(&name.text)
                    .is_some_and(|(decl, _)| self.definitions.get(&name.span) == Some(decl)) => {}
            ExprKind::Closure(_) => {
                for name in self.captures.get(&expr.span).into_iter().flatten() {
                    let (_, ty, _, _) = self
                        .locals
                        .iter()
                        .rev()
                        .find(|(local, ..)| local == name)
                        .expect("resolved capture");
                    self.transfers.push((expr.span, ty.clone(), true));
                }
            }
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T007",
                    expr.span,
                    "a task handler needs a named function or a closure literal with transferable captures",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn apply_declared(&mut self, name: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        self.apply_rows(name, ty, args, true, &[])
    }

    pub(super) fn apply(&mut self, name: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        self.apply_rows(name, ty, args, false, &[])
    }

    pub(super) fn apply_task(
        &mut self,
        name: &Name,
        ty: Ty,
        args: &[Expr],
        handlers: &[&str],
    ) -> Fallible<Ty> {
        self.apply_rows(name, ty, args, true, handlers)
    }

    // A named async function may only enter a callback slot that requires
    // this calling convention. It cannot be stored as a pending task or
    // widened into a synchronous function with the same effect labels.
    pub(super) fn async_argument(&mut self, arg: &Expr, param: &Ty) -> Fallible<Ty> {
        let expected = || Diagnostic::new("SHK-E002", arg.span, "expected a named async callback");
        // An async closure literal (ADR 0199) takes omitted parameter
        // types from the slot it enters.
        if let ExprKind::Closure(c) = &arg.kind
            && (c.effects.async_callback || c.from_use)
        {
            return self.hinted(arg, param);
        }
        let ExprKind::Var(n) = &arg.kind else {
            return Err(expected());
        };
        let ty = if let Some((ty, _)) = self.lookup(n)? {
            self.inf.resolve(&ty)
        } else {
            let sig = self
                .globals
                .functions
                .get(&n.text)
                .filter(|sig| sig.function.asynchronous && sig.function.effects.tail.is_none())
                .ok_or_else(expected)?;
            self.reject_stream_value(sig.function, n.span)?;
            if traits::has_witness(sig.function) {
                let shown = crate::types::display_name(&n.text);
                let visible: Vec<&str> = sig
                    .function
                    .params
                    .iter()
                    .filter(|(p, _)| !p.text.starts_with('@'))
                    .map(|(p, _)| p.text.as_str())
                    .collect();
                let params = visible.join(", ");
                let mut effs: Vec<&str> = sig
                    .function
                    .effects
                    .labels
                    .iter()
                    .map(|e| e.as_str())
                    .collect();
                if effs.is_empty() {
                    effs.push("Async");
                }
                let effects = effs.join(", ");
                return Err(Diagnostic::new(
                    "SHK-T007",
                    n.span,
                    format!(
                        "'{shown}' has a generic bound that needs its concrete type at each call site and cannot be passed directly as an async callback; wrap the call in an async closure, as in async fn({params}) effects {{ {effects} }} {{ await {shown}({params}) }}"
                    ),
                ));
            }
            self.definitions.insert(n.span, sig.function.name.span);
            let mut ty = sig.instantiate(&mut self.inf, n.span, &[]);
            let Ty::Function(_, _, row) = &mut ty else {
                unreachable!()
            };
            row.async_callback = true;
            ty
        };
        if !matches!(&ty, Ty::Function(_, _, row) if row.async_callback) {
            return Err(expected());
        }
        self.types.push((arg.span, ty.clone()));
        Ok(ty)
    }

    /// Bind a worker closure's pattern parameters (ADR 0223): each
    /// statement is `let pattern = param$i` or `let mut x = x`, which the
    /// parser wrote, and is checked as in the body of any other closure
    /// with a pattern parameter (ADR 0118).
    fn worker_destructure(&mut self, statements: &[Statement]) -> Fallible<()> {
        for stmt in statements {
            match stmt {
                Statement::Bind(pattern, _, value) => {
                    let ty = self.expr(value)?;
                    self.bind_pattern(pattern, &ty)?;
                    coverage::irrefutable(
                        self.globals,
                        self.literals,
                        pattern,
                        "let pattern must match every value; handle the other cases with let-else (`let pattern = value else { return }`) or match",
                    )?;
                }
                Statement::Let {
                    mutable,
                    name,
                    value,
                    ..
                } => {
                    let ty = self.expr(value)?;
                    self.bind(name, ty, *mutable);
                }
                _ => unreachable!("worker_body accepts only destructuring statements"),
            }
        }
        Ok(())
    }

    /// The worker of `Task.all` written as a closure literal (ADR 0170):
    /// `fn(x) { work(x, k) }`. Its body is one task expression, as one
    /// argument of `Task.join` would be, checked in the caller's effect row.
    /// The closure itself is never a value that holds a pending task: each
    /// application only evaluates the arguments of the task it names.
    pub(super) fn worker_closure(
        &mut self,
        expr: &Expr,
        c: &Closure,
        item: &Ty,
        handlers: &[&str],
    ) -> Fallible<Ty> {
        let [(param, annotation)] = c.params.as_slice() else {
            return Err(Diagnostic::new(
                "SHK-T002",
                expr.span,
                "Task.all expects a unary async worker",
            ));
        };
        if !c.effects.labels.is_empty() || c.effects.tail.is_some() {
            return Err(Diagnostic::new(
                "SHK-E002",
                expr.span,
                "a Task.all worker closure has no effects clause: the effects of the task it names count for the caller",
            ));
        }
        let (destructure, task) = match super::worker_body(c) {
            Some((statements, task))
                if matches!(
                    Self::task_target(task).kind,
                    ExprKind::Call(..) | ExprKind::Method(..)
                ) =>
            {
                (statements, task)
            }
            _ => {
                return Err(Diagnostic::new("SHK-E002", c.body.span, TASK_ALL_WORKER));
            }
        };
        let base = self.locals.len();
        self.closures.push((expr.span, base));
        let ty = match annotation {
            Some(t) => self.globals.ty(t, self.scope),
            None => {
                self.inferred_params.insert(param.span);
                Ok(item.clone())
            }
        };
        let outer_loops = std::mem::take(&mut self.loops);
        let deferred = std::mem::take(&mut self.deferred);
        let task_closure = std::mem::replace(&mut self.task_closure, true);
        let result = ty.and_then(|ty| {
            self.inf.unify(item, &ty, param.span)?;
            self.bind(param, ty, false);
            self.worker_destructure(destructure)?;
            self.worker(task, handlers)
        });
        self.task_closure = task_closure;
        self.deferred = deferred;
        self.loops = outer_loops;
        self.locals.truncate(base);
        self.closures.pop();
        let target = Self::task_target(task).span;
        let result = result.map_err(|e| {
            if e.code == "SHK-E002"
                && e.message == "expected a direct async call"
                && (e.span == task.span || e.span == target)
            {
                Diagnostic::new("SHK-E002", e.span, TASK_ALL_WORKER)
            } else {
                e
            }
        })?;
        if let Some(t) = &c.result {
            let declared = self.globals.ty(t, self.scope)?;
            self.inf.unify(&declared, &result, c.body.span)?;
        }
        // Captures stay transferable, as for a task handler closure, so
        // the task that applies the closure is not tied to one thread.
        self.transfer_handler(expr)?;
        // The async callback convention keeps the closure from being
        // called synchronously, as for a named worker.
        let row = EffectRow {
            async_callback: true,
            ..EffectRow::default()
        };
        let ty = Ty::Function(vec![item.clone()], Box::new(result.clone()), row);
        self.types.push((expr.span, ty));
        Ok(result)
    }

    pub(super) fn apply_callback_task(
        &mut self,
        name: &Name,
        mut ty: Ty,
        args: &[Expr],
        handlers: &[&str],
    ) -> Fallible<Ty> {
        let Ty::Function(_, _, row) = &mut ty else {
            unreachable!()
        };
        row.async_callback = false;
        // A forwarded callback keeps the caller's symbolic effect tail.
        self.apply_rows(name, ty, args, false, handlers)
    }

    /// The signature of an async method called as a task (ADR 0200), in
    /// the handlers that the task request names.
    #[inline(never)]
    fn apply_task_method(
        &mut self,
        name: &Name,
        ty: Ty,
        args: &[Expr],
        declaration: bool,
        request: Vec<String>,
    ) -> Fallible<Ty> {
        self.async_method_called = true;
        let handlers: Vec<&str> = request.iter().map(String::as_str).collect();
        self.apply_rows(name, ty, args, declaration, &handlers)
    }

    fn apply_rows(
        &mut self,
        name: &Name,
        ty: Ty,
        args: &[Expr],
        declaration: bool,
        handlers: &[&str],
    ) -> Fallible<Ty> {
        let Ty::Function(params, result, mut row) = ty else {
            return Err(Diagnostic::new(
                "SHK-T001",
                name.span,
                format!("{ty} is not callable"),
            ));
        };
        // An async method awaited or joined directly (ADR 0200) runs in
        // the handlers around its task.
        if let Some(request) = self.async_method.take()
            && row.async_callback
        {
            row.async_callback = false;
            return self.apply_task_method(
                name,
                Ty::Function(params, result, row),
                args,
                declaration,
                request,
            );
        }
        if row.async_callback {
            return Err(Diagnostic::new(
                "SHK-E002",
                name.span,
                "async callback requires await",
            ));
        }
        arity(name, params.len(), args.len())?;
        let variable = if declaration { row.tail.take() } else { None };
        let mut diverges = false;
        for (arg, param) in args.iter().zip(params) {
            let mut actual = if matches!(&param, Ty::Function(_, _, limit) if limit.async_callback)
            {
                self.async_argument(arg, &param)?
            } else {
                self.hinted(arg, &param)?
            };
            if actual == Ty::Never {
                diverges = true;
                continue;
            }
            if let Ty::Function(_, _, limit) = &param
                && let Ty::Function(_, _, supplied) = &mut actual
            {
                if supplied.async_callback != limit.async_callback {
                    return Err(Diagnostic::new(
                        "SHK-E002",
                        arg.span,
                        "callback calling convention mismatch",
                    ));
                }
                if variable.is_some() && limit.tail == variable {
                    // Least solution of all callback subset constraints.
                    // Only the fixed part of this particular callback is
                    // discharged. A forwarded tail stays symbolic.
                    row.labels
                        .extend(supplied.labels.difference(&limit.labels).cloned());
                    if let Some(tail) = &supplied.tail {
                        row.tail = Some(tail.clone());
                    }
                } else if !supplied.labels.is_subset(&limit.labels)
                    || (supplied.tail.is_some() && supplied.tail != limit.tail)
                {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        arg.span,
                        format!("expected callback {param}, found {actual}"),
                    ));
                }
                // Widen just this argument, never the type of its binding
                // or any nested function type.
                *supplied = limit.clone();
            }
            // A user type that implements Iterator enters an Iterator
            // parameter (`xs.iter().zip(Up { n: 0 })`) as its iteration.
            if matches!(self.inf.resolve(&param), Ty::Iterator(_))
                && let Some(element) = self.trait_iterable(arg, &actual)?
            {
                actual = Ty::Iterator(Box::new(element));
            }
            self.inf.unify(&param, &actual, arg.span)?;
        }
        if !row.labels.is_empty() || row.tail.is_some() {
            self.performs();
        }
        // Discharge complete labels only after solving the callback row.
        // An async task with Network or FileSystem may perform other real
        // operations even when individual calls have been substituted.
        for label in &row.labels {
            let handled = match label.as_str() {
                "Clock" => handlers.contains(&"Clock.handle"),
                "Random" => handlers.contains(&"Random.handle"),
                label => handlers.contains(&label),
            };
            if !handled {
                self.require(label, name.span)?;
            }
        }
        if let Some(tail) = &row.tail
            && (self.contract || row.tail != self.effects.tail)
        {
            return Err(Diagnostic::new(
                "SHK-E001",
                name.span,
                format!("call requires the effect row '| {tail}'"),
            ));
        }
        self.inf.solve_items(self.globals)?;
        let result = self.inf.resolve(&result);
        result.check_shapes(name.span)?;
        Ok(if diverges { Ty::Never } else { result })
    }

    pub(super) fn task_operation_handler(
        &mut self,
        op: &Name,
        ty: Ty,
        expr: &Expr,
        outer: &[&str],
    ) -> Fallible<()> {
        let Ty::Function(params, output, _) = ty else {
            unreachable!()
        };
        let row = EffectRow {
            async_callback: false,
            labels: Effects::new(),
            tail: Some("e".into()),
        };
        let callback = Ty::Function(params, output, row.clone());
        let signature = Ty::Function(vec![callback], Box::new(Ty::Unit), row);
        self.apply_task(op, signature, std::slice::from_ref(expr), outer)?;
        self.transfer_handler(expr)
    }

    // The body may perform the operation. The handler itself runs with
    // the outer binding, so its own effects remain in the result row.
    pub(super) fn operation_handler(&mut self, op: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        // The handled effects still happen inside the call.
        self.performs();
        let Ty::Function(params, output, mut handled) = ty else {
            unreachable!()
        };
        let result = self.inf.fresh();
        let row = EffectRow {
            async_callback: false,
            labels: Effects::new(),
            tail: Some("e".into()),
        };
        handled.tail = row.tail.clone();
        let body = Ty::Function(vec![], Box::new(result.clone()), handled);
        let handler = Ty::Function(params, output, row.clone());
        self.apply_declared(
            op,
            Ty::Function(vec![body, handler], Box::new(result), row),
            args,
        )
    }

    // capture : (fn() -> T ! {Console | e}) -> (T, String) ! e
    // handle  : (fn() -> T ! {Console | e}, fn(String) -> Unit ! e) -> T ! e
    pub(super) fn console_handler(&mut self, name: &Name, args: &[Expr]) -> Fallible<Ty> {
        // The handled effects still happen inside the call.
        self.performs();
        let result = self.inf.fresh();
        let row = EffectRow {
            async_callback: false,
            labels: Effects::new(),
            tail: Some("e".into()),
        };
        let mut handled = row.clone();
        handled.labels.insert("Console".into());
        let mut params = vec![Ty::Function(vec![], Box::new(result.clone()), handled)];
        let output = if name.text == "Console.capture" {
            Ty::Named(TUPLE.into(), vec![result, Ty::String])
        } else {
            params.push(Ty::Function(
                vec![Ty::String],
                Box::new(Ty::Unit),
                row.clone(),
            ));
            result
        };
        self.apply_declared(name, Ty::Function(params, Box::new(output), row), args)
    }
}
