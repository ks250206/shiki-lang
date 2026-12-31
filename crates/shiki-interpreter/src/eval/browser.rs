//! Only async functions need frames on the Wasm heap. Ordinary calls, methods,
//! closures, contracts, generators and operations still use the synchronous VM.
use super::*;
use crate::portable::{self, Job, Output};
use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    pin::Pin,
};

// The WASI scheduler can interleave sibling jobs on the same thread. Install
// callbacks only for the child's poll, after evaluating all task arguments.
thread_local! {
    static HANDLERS: RefCell<Vec<(String, Value)>> = const { RefCell::new(Vec::new()) };
}

fn handled(frames: Vec<(String, Value)>, mut job: Job<'_>) -> Job<'_> {
    let clock = frames.iter().any(|(op, _)| op == "Task.sleep");
    Box::pin(poll_fn(move |cx| {
        let base = HANDLERS.with_borrow_mut(|stack| {
            let base = stack.len();
            stack.extend(frames.iter().cloned());
            base
        });
        let result = if clock {
            portable::with_clock(|| job.as_mut().poll(cx))
        } else {
            job.as_mut().poll(cx)
        };
        HANDLERS.with_borrow_mut(|stack| stack.truncate(base));
        result
    }))
}

type Suspended<'a, T> = Pin<Box<dyn Future<Output = Result<T, Exit>> + 'a>>;

impl Checked<'_> {
    /// Run in a browser worker. The caller polls until completion, scheduling
    /// the requested timer between polls. No external host policy is installed.
    pub async fn run_playground(&self) -> Fallible<()> {
        let Some(sig) = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
        else {
            return self.run(&mut Output);
        };
        if !sig.function.asynchronous || !sig.params.is_empty() {
            return self.run(&mut Output);
        }
        let value = Vm {
            globals: &self.globals,
            types: &self.types,
            cells: None,
            widgets: None,
            captures: &self.captures,
            out: &mut Output,
            depth: 0,
            expr_depth: 0,
            console: vec![],
            handlers: HANDLERS.with_borrow(Clone::clone),
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: None,
            call_stack: Vec::new(),
        }
        .invoke_async(sig.function, vec![])
        .await?;
        check_main_result(sig.function, &sig.result, value)
    }
}

impl<'a> Vm<'a> {
    pub(super) async fn invoke_async(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        portable::check(f.name.span)?;
        if crate::is_c_import(f) {
            return Err(Diagnostic::new(
                "SHK-B001",
                f.name.span,
                "extern C requires the native interpreter",
            ));
        }
        if self.depth >= crate::CALL_DEPTH_LIMIT {
            return Err(Diagnostic::new(
                "SHK-R005",
                f.name.span,
                "call depth limit exceeded",
            ));
        }
        let mut env = self.parameters(f, args)?;
        let value = match self.suspend(&f.body, &mut env).await {
            Ok(v) | Err(Exit::Return(v)) => v,
            Err(Exit::Trap(e)) => return Err(e),
            _ => unreachable!("checked loop control"),
        };
        self.postconditions(f, &mut env, &value)?;
        Ok(value)
    }

    /// The body of an async closure (ADR 0199), run as its task.
    async fn apply_async(
        &mut self,
        c: Arc<Closure>,
        captured: Arc<std::collections::HashMap<String, Value>>,
        args: Vec<Value>,
        span: Span,
    ) -> Fallible<Value> {
        portable::check(span)?;
        if self.depth >= crate::CALL_DEPTH_LIMIT {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "call depth limit exceeded",
            ));
        }
        self.depth += 1;
        let mut env: Env = vec![
            ScopeFrame::shared(captured),
            ScopeFrame::Args(Names::Closure(Arc::clone(&c)), args),
        ];
        match self.suspend(&c.body, &mut env).await {
            Ok(v) | Err(Exit::Return(v)) => Ok(v),
            Err(Exit::Trap(e)) => Err(e),
            _ => unreachable!("checked loop control"),
        }
    }

    // Evaluate arguments in the caller before making any group member runnable.
    // Each child owns its context, including the recursion and decreases limits.
    fn prepare<'b>(&'b mut self, expr: &'b Expr, env: &'b mut Env) -> Suspended<'b, Job<'a>> {
        Box::pin(async move {
            // A method under its qualified runtime name (ADR 0160).
            let globals = self.globals;
            let types = self.types;
            let expr = match globals.rewrites.get(&(std::ptr::from_ref(expr) as usize)) {
                Some(replacement) if !globals.rewrites.is_empty() => replacement,
                _ => expr,
            };
            let span = expr.span;
            // A call of an async method (ADR 0200).
            if let ExprKind::Method(base, method, args) = &expr.kind
                && !crate::check::handler_shape(base, method)
            {
                // As in `suspend`: the arguments may read a variable receiver
                // too, and only its last use moves the value (ADR 0105).
                let values = if crate::uniqueness::late_receiver(base, args) {
                    let mut values = self.arguments(args, env).await?;
                    values.insert(0, self.suspend(base, env).await?);
                    values
                } else {
                    let mut values = vec![self.suspend(base, env).await?];
                    values.extend(self.arguments(args, env).await?);
                    values
                };
                let f = self
                    .user_method(&values[0], &method.text)
                    .expect("checked async method");
                let (captures, depth) = (self.captures, self.depth);
                let measures = self.measures.clone();
                return Ok(Box::pin(async move {
                    Vm {
                        globals,
                        types,
                        captures,
                        depth,
                        expr_depth: 0,
                        measures,
                        cells: None,
                        widgets: None,
                        out: &mut Output,
                        console: vec![],
                        handlers: HANDLERS.with_borrow(Clone::clone),
                        numeric_cache: Default::default(),
                        constants: Default::default(),
                        resolved: Default::default(),
                        owners: Default::default(),
                        envs: Vec::new(),
                        fuel: None,
                        call_stack: Vec::new(),
                    }
                    .invoke_async(f, values)
                    .await
                }) as Job<'a>);
            }
            if let ExprKind::Method(base, _, args) = &expr.kind
                && let ExprKind::Var(op) = &base.kind
            {
                let task = self.prepare(&args[0], env).await?;
                let callback = self.suspend(&args[1], env).await?;
                return Ok(handled(vec![(op.text.clone(), callback)], task));
            }
            let ExprKind::Call(name, args) = &expr.kind else {
                return Err(Diagnostic::new(
                    "SHK-B001",
                    span,
                    "task handlers require the native interpreter",
                )
                .into());
            };
            if let Some(operations) = crate::host_operations(&name.text) {
                let task = self.prepare(&args[0], env).await?;
                let callbacks = self.arguments(&args[1..], env).await?;
                let frames = operations
                    .iter()
                    .map(|op| op.to_string())
                    .zip(callbacks)
                    .collect();
                return Ok(handled(frames, task));
            }
            let job: Job<'a> = match name.text.as_str() {
                "Task.join" | "Task.select" | "Task.zip" => {
                    let mut jobs = vec![];
                    for arg in args {
                        jobs.push(self.prepare(arg, env).await?);
                    }
                    if name.text == "Task.zip" {
                        portable::zip(jobs, span)
                    } else {
                        portable::group(jobs, name.text == "Task.select", span)
                    }
                }
                "Task.all" => {
                    let items = self.suspend(&args[0], env).await?;
                    let limit = self.suspend(&args[1], env).await?;
                    let worker = self.suspend(&args[2], env).await?;
                    let (globals, captures, depth) = (self.globals, self.captures, self.depth);
                    let measures = self.measures.clone();
                    // Each item's task is made just before its group starts.
                    // A worker closure evaluates the arguments of the task its
                    // body names (ADR 0170).
                    portable::all(
                        items,
                        limit,
                        move |item| {
                            let worker = worker.clone();
                            let mut vm = Vm {
                                globals,
                                types,
                                captures,
                                depth,
                                expr_depth: 0,
                                measures: measures.clone(),
                                cells: None,
                                widgets: None,
                                // `Output` has no state: leaking it allocates nothing.
                                out: Box::leak(Box::new(Output)),
                                console: vec![],
                                handlers: HANDLERS.with_borrow(Clone::clone),
                                numeric_cache: Default::default(),
                                constants: Default::default(),
                                resolved: Default::default(),
                                owners: Default::default(),
                                envs: Vec::new(),
                                fuel: None,
                                call_stack: Vec::new(),
                            };
                            async move {
                                let job: Job<'a> = match worker {
                                    // An async closure is a worker like a
                                    // named one (ADR 0199).
                                    Value::Closure(c, captured, _) if c.effects.async_callback => {
                                        Box::pin(async move {
                                            vm.apply_async(c, captured, vec![item], span).await
                                        })
                                    }
                                    Value::NamedFn(name) => {
                                        let f = globals.functions[&name].function;
                                        Box::pin(
                                            async move { vm.invoke_async(f, vec![item]).await },
                                        )
                                    }
                                    Value::Closure(c, captured, _) => {
                                        let Some((destructure, task)) =
                                            crate::check::worker_body(&c)
                                        else {
                                            unreachable!("checked worker closure")
                                        };
                                        let mut env: Env = vec![
                                            ScopeFrame::shared(captured),
                                            ScopeFrame::Args(
                                                Names::Closure(Arc::clone(&c)),
                                                vec![item],
                                            ),
                                        ];
                                        // A pattern parameter binds its
                                        // names first (ADR 0223).
                                        if !destructure.is_empty() {
                                            env.push(ScopeFrame::new());
                                        }
                                        for stmt in destructure {
                                            if let Err(exit) =
                                                vm.async_statement(stmt, &mut env).await
                                            {
                                                let Exit::Trap(error) = exit else {
                                                    unreachable!("checked worker closure")
                                                };
                                                return Err(error);
                                            }
                                        }
                                        match vm.prepare(task, &mut env).await {
                                            Ok(job) => job,
                                            Err(Exit::Trap(error)) => return Err(error),
                                            Err(_) => unreachable!("checked worker closure"),
                                        }
                                    }
                                    _ => unreachable!("checked Task.all worker"),
                                };
                                Ok(job)
                            }
                        },
                        span,
                    )
                }
                "Task.timeout" => {
                    let ms = self.suspend(&args[0], env).await?.integer();
                    portable::timeout(ms, self.prepare(&args[1], env).await?, span)
                }
                "Task.sleep"
                | "Clock.now_millis"
                | "Clock.monotonic_nanos"
                | "Fs.read_text"
                | "Fs.read_bytes"
                | "Http.get"
                | "Http.request"
                | "Uuid.v4"
                | "Random.bytes" => {
                    let op = name.text.clone();
                    let args = self.arguments(args, env).await?;
                    let (captures, depth, measures) =
                        (self.captures, self.depth, self.measures.clone());
                    Box::pin(async move {
                        portable::check(span)?;
                        let handlers = HANDLERS.with_borrow(Clone::clone);
                        if handlers.iter().any(|(key, _)| *key == op) {
                            return Vm {
                                globals,
                                types,
                                captures,
                                depth,
                                measures,
                                handlers,
                                expr_depth: 0,
                                cells: None,
                                widgets: None,
                                out: &mut Output,
                                console: vec![],
                                numeric_cache: Default::default(),
                                constants: Default::default(),
                                resolved: Default::default(),
                                owners: Default::default(),
                                envs: Vec::new(),
                                fuel: None,
                                call_stack: Vec::new(),
                            }
                            .substitute(&op, args, span);
                        }
                        if matches!(
                            op.as_str(),
                            "Task.sleep" | "Clock.now_millis" | "Clock.monotonic_nanos"
                        ) {
                            portable::clock(&op, args, span).await
                        } else {
                            Err(Diagnostic::new(
                                "SHK-B001",
                                span,
                                format!("{op} requires the native interpreter"),
                            ))
                        }
                    })
                }
                s if crate::sync_api::file_operation(s) || crate::sync_api::stream_operation(s) => {
                    return Err(Diagnostic::new(
                        "SHK-B001",
                        span,
                        format!("{s} requires the native interpreter"),
                    )
                    .into());
                }
                s if crate::sync_api::operation(s).is_some() => portable::channel(
                    &crate::sync_api::operation(s).unwrap(),
                    self.arguments(args, env).await?,
                    span,
                ),
                // Cooperative channels (ADR 0181).
                "Channel.new" | "Channel.send" | "Channel.recv" | "Channel.select"
                | "Channel.close" => {
                    portable::channel(&name.text, self.arguments(args, env).await?, span)
                }
                // Locks and atomics (ADR 0186).
                "Mutex.new"
                | "Semaphore.new"
                | "Atomic.new"
                | "Atomic.load"
                | "Atomic.store"
                | "Atomic.fetch_add"
                | "Atomic.compare_exchange" => {
                    portable::lock(&name.text, self.arguments(args, env).await?, span)
                }
                "Mutex.with" | "Semaphore.with" => {
                    let gate = self.suspend(&args[0], env).await?;
                    if portable::holds_state(&gate) {
                        let update = self.suspend(&args[1], env).await?;
                        let mut vm = Vm {
                            globals: self.globals,
                            types: self.types,
                            captures: self.captures,
                            depth: self.depth,
                            expr_depth: 0,
                            measures: self.measures.clone(),
                            cells: None,
                            widgets: None,
                            out: Box::leak(Box::new(Output)),
                            console: vec![],
                            handlers: HANDLERS.with_borrow(Clone::clone),
                            numeric_cache: Default::default(),
                            constants: Default::default(),
                            resolved: Default::default(),
                            owners: Default::default(),
                            envs: Vec::new(),
                            fuel: None,
                            call_stack: Vec::new(),
                        };
                        portable::update(
                            gate,
                            move |state| match vm.apply(&update, vec![state], span) {
                                Ok(pair) => Ok(pair),
                                Err(Exit::Trap(error)) => Err(error),
                                Err(_) => unreachable!("checked mutex update"),
                            },
                            span,
                        )
                    } else {
                        let job = self.prepare(&args[1], env).await?;
                        portable::guarded(gate, job, span)
                    }
                }
                _ => {
                    // A call of an async closure (ADR 0199).
                    if let Some(Value::Closure(c, captured, _)) =
                        env.iter().rev().find_map(|scope| scope.get(&name.text))
                    {
                        let (c, captured) = (Arc::clone(c), Arc::clone(captured));
                        let args = self.arguments(args, env).await?;
                        let (globals, captures, depth) = (self.globals, self.captures, self.depth);
                        let measures = self.measures.clone();
                        return Ok(Box::pin(async move {
                            Vm {
                                globals,
                                types,
                                captures,
                                depth,
                                expr_depth: 0,
                                measures,
                                cells: None,
                                widgets: None,
                                out: &mut Output,
                                console: vec![],
                                handlers: HANDLERS.with_borrow(Clone::clone),
                                numeric_cache: Default::default(),
                                constants: Default::default(),
                                resolved: Default::default(),
                                owners: Default::default(),
                                envs: Vec::new(),
                                fuel: None,
                                call_stack: Vec::new(),
                            }
                            .apply_async(c, captured, args, span)
                            .await
                        }) as Job<'a>);
                    }
                    let target = match env.iter().rev().find_map(|scope| scope.get(&name.text)) {
                        Some(Value::NamedFn(target)) => target,
                        _ => &name.text,
                    };
                    // A TCP server call has a signature only (ADR 0377).
                    let operation = crate::sync_api::tcp_operation(target);
                    let sig = self.globals.functions.get(target);
                    let Some(sig) = sig.filter(|_| operation.is_none()) else {
                        let name_text = operation.unwrap_or(&name.text);
                        return Err(Diagnostic::new(
                            "SHK-B001",
                            name.span,
                            format!("{name_text} requires the native interpreter"),
                        )
                        .into());
                    };
                    let f = sig.function;
                    let args = self.call_arguments(span, args, env).await?;
                    let (globals, captures, depth) = (self.globals, self.captures, self.depth);
                    let measures = self.measures.clone();
                    Box::pin(async move {
                        Vm {
                            globals,
                            types,
                            captures,
                            depth,
                            expr_depth: 0,
                            measures,
                            cells: None,
                            widgets: None,
                            out: &mut Output,
                            console: vec![],
                            handlers: HANDLERS.with_borrow(Clone::clone),
                            numeric_cache: Default::default(),
                            constants: Default::default(),
                            resolved: Default::default(),
                            owners: Default::default(),
                            envs: Vec::new(),
                            fuel: None,
                            call_stack: Vec::new(),
                        }
                        .invoke_async(f, args)
                        .await
                    })
                }
            };
            Ok(job)
        })
    }

    /// The arguments of the call at `call`: a moved variable argument is
    /// read after the others where the analysis assumed so, as in
    /// `Vm::eval` (ADR 0240).
    async fn call_arguments(
        &mut self,
        call: Span,
        args: &[Expr],
        env: &mut Env,
    ) -> Result<Vec<Value>, Exit> {
        if !self.late_arguments(call, args) {
            return self.arguments(args, env).await;
        }
        let mut values: Vec<Option<Value>> = args.iter().map(|_| None).collect();
        for i in crate::uniqueness::argument_order(args) {
            values[i] = Some(self.suspend(&args[i], env).await?);
        }
        Ok(values.into_iter().flatten().collect())
    }

    async fn arguments(&mut self, args: &[Expr], env: &mut Env) -> Result<Vec<Value>, Exit> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.suspend(arg, env).await?);
        }
        Ok(values)
    }

    async fn async_statement(&mut self, stmt: &Statement, env: &mut Env) -> Result<(), Exit> {
        match stmt {
            Statement::Bind(p, _, value) => {
                let v = self.suspend(value, env).await?;
                assert!(matches_pattern(
                    self.globals,
                    p,
                    &v,
                    env.last_mut().unwrap()
                ));
            }
            Statement::Let { name, value, .. } => {
                let v = self.suspend(value, env).await?;
                if name.text != "_" {
                    env.last_mut().unwrap().insert(name.text.clone(), v);
                }
            }
            Statement::Assign(name, path, op, value)
                if op == "="
                    && path.is_empty()
                    && self.async_mutate_in_place(name, value, env).await? => {}
            Statement::Assign(name, path, op, value) if let Some(index) = Place::element(path) => {
                let index = if let Some(i) = index {
                    Some((self.suspend(i, env).await?, i.span))
                } else {
                    None
                };
                let old = if op == "=" {
                    if let Some((ref i, span)) = index {
                        lookup(env, name).check_index(i, span)?;
                    }
                    None
                } else {
                    let slot = lookup(env, name);
                    Some(if let Some((ref i, span)) = index {
                        slot.index(i, span)?
                    } else {
                        slot.clone()
                    })
                };
                let rhs = self.suspend(value, env).await?;
                let new = match old {
                    Some(old) if op != "=" => {
                        crate::standard::exact::binary(old, &op[..1], rhs, name.span)?
                    }
                    _ => rhs,
                };
                let slot = lookup(env, name);
                if let Some((i, span)) = index {
                    slot.replace_index(i, new, span)?;
                } else {
                    *slot = new;
                }
            }
            // The same order as `Vm::statement`: indices, old value, RHS, write.
            Statement::Assign(name, path, op, value) => {
                let mut steps = Vec::with_capacity(path.len());
                for place in path {
                    match place {
                        Place::Field(field) => steps.push(Step::Field(&field.text)),
                        Place::Index(i) => {
                            let index = self.suspend(i, env).await?;
                            steps.push(Step::from_index(index, i.span));
                            lookup(env, name).check_place(&steps)?;
                        }
                    }
                }
                let old = if op == "=" {
                    None
                } else {
                    Some(lookup(env, name).read_place(&steps)?)
                };
                let rhs = self.suspend(value, env).await?;
                let new = match old {
                    Some(old) => crate::standard::exact::binary(old, &op[..1], rhs, name.span)?,
                    None => rhs,
                };
                lookup(env, name).assign_place(&steps, new, name.span)?;
            }
            Statement::Assert(test) if self.globals.ghost_clause(test) => {}
            Statement::Assert(
                test @ Expr {
                    kind: ExprKind::Binary(op, l, r),
                    span,
                },
            ) if crate::value::is_comparison(op)
                && !self
                    .globals
                    .rewrites
                    .contains_key(&(std::ptr::from_ref(test) as usize)) =>
            {
                portable::check(*span)?;
                let left = self.suspend(l, env).await?;
                let right = self.suspend(r, env).await?;
                if !crate::standard::exact::compare(&left, op, &right, *span)? {
                    let message = crate::value::assertion_failed(op, &left, &right);
                    return Err(Diagnostic::new("SHK-R003", *span, message).into());
                }
            }
            Statement::Assert(test) => {
                if !self.suspend(test, env).await?.truth() {
                    return Err(Diagnostic::new("SHK-R003", test.span, "assertion failed").into());
                }
            }
            Statement::Discard(e) => {
                self.suspend(e, env).await?;
            }
        }
        Ok(())
    }

    async fn async_mutate_in_place(
        &mut self,
        name: &Name,
        value: &Expr,
        env: &mut Env,
    ) -> Result<bool, Exit> {
        let Some(kind) = self_mutate(name, value) else {
            return Ok(false);
        };
        match kind {
            SelfMut::StringAdd(rhs) => {
                if !matches!(lookup(env, name), Value::Lit(Literal::String(_))) {
                    return Ok(false);
                }
                let rhs = self.suspend(rhs, env).await?;
                lookup(env, name).string_append_in_place(rhs);
                Ok(true)
            }
            SelfMut::Method(op, args) => match (lookup(env, name), op, args.len()) {
                (Value::Array(..), "push" | "concat" | "extend", 1) => {
                    let arg = self.suspend(&args[0], env).await?;
                    lookup(env, name).grow_in_place(op, arg, value.span)?;
                    Ok(true)
                }
                (Value::Map(..), "insert", 2) => {
                    let k = self.suspend(&args[0], env).await?;
                    let v = self.suspend(&args[1], env).await?;
                    lookup(env, name).map_insert_in_place(k, v, value.span)?;
                    Ok(true)
                }
                (Value::Map(..), "remove", 1) => {
                    let k = self.suspend(&args[0], env).await?;
                    lookup(env, name).map_remove_in_place(k, value.span)?;
                    Ok(true)
                }
                (Value::Set(_), "insert" | "remove", 1) => {
                    let k = self.suspend(&args[0], env).await?;
                    lookup(env, name).set_mutate_in_place(op, k);
                    Ok(true)
                }
                (Value::EnumSet(_), "insert" | "remove", 1) => {
                    let k = self.suspend(&args[0], env).await?;
                    lookup(env, name).enum_set_mutate_in_place(op, k);
                    Ok(true)
                }
                // `xs = xs.set(i, x)` writes the element (ADR 0143).
                (Value::Array(..), "set", 2) => {
                    let k = self.suspend(&args[0], env).await?;
                    let v = self.suspend(&args[1], env).await?;
                    lookup(env, name).replace_index(k, v, value.span)?;
                    Ok(true)
                }
                (Value::EnumMap(..), "set" | "with", 2) => {
                    let k = self.suspend(&args[0], env).await?;
                    let v = self.suspend(&args[1], env).await?;
                    lookup(env, name).enum_map_set_in_place(k, v, value.span)?;
                    Ok(true)
                }
                (Value::Soa(..), "push", 1) => {
                    let row = self.suspend(&args[0], env).await?;
                    lookup(env, name).soa_push_in_place(row, value.span)?;
                    Ok(true)
                }
                (Value::Queue(..), "push" | "push_front" | "push_back", 1) => {
                    let item = self.suspend(&args[0], env).await?;
                    let mut q = std::mem::replace(lookup(env, name), UNIT);
                    let res = q.queue_push_in_place(self, op, item, value.span);
                    *lookup(env, name) = q;
                    res?;
                    Ok(true)
                }
                _ => Ok(false),
            },
        }
    }

    async fn async_block(
        &mut self,
        stmts: &[Statement],
        tail: Option<&Expr>,
        env: &mut Env,
    ) -> Eval {
        let base = env.len();
        env.push(ScopeFrame::new());
        let mut stack = vec![];
        let mut result = async {
            for stmt in stmts {
                if let Some((body, on_error_only)) = deferred(stmt) {
                    stack.push((env.len(), body, on_error_only));
                    env.push(ScopeFrame::new());
                } else {
                    self.async_statement(stmt, env).await?;
                }
            }
            if let Some(t) = tail {
                self.suspend(t, env).await
            } else {
                Ok(UNIT)
            }
        }
        .await;
        for (level, body, on_error_only) in stack.into_iter().rev() {
            env.truncate(level);
            if !on_error_only || should_run_errdefer(&result) {
                let _grace = portable::cleanup();
                result = cleaned(result, self.suspend(body, env).await.map(|_| ()));
            }
        }
        env.truncate(base);
        result
    }

    fn suspend<'b>(&'b mut self, expr: &'b Expr, env: &'b mut Env) -> Suspended<'b, Value> {
        Box::pin(async move {
            use ExprKind::*;
            let globals = self.globals;
            if !globals.rewrites.is_empty()
                && let Some(replacement) =
                    globals.rewrites.get(&(std::ptr::from_ref(expr) as usize))
            {
                return self.suspend(replacement, env).await;
            }
            let span = expr.span;
            portable::check(span)?;
            Ok(match &expr.kind {
                Lit(_) | Var(_) | Closure(_) | Continue(_) | Quantifier(..) => {
                    self.eval(expr, env)?
                }
                Construct(spec, v, csv) => crate::science::construct(
                    spec.clone(),
                    self.suspend(v, env).await?,
                    *csv,
                    span,
                )?,
                // A lemma call is a proof step, never run (ADR 0089).
                Call(..) if self.globals.erased_call(expr) => UNIT,
                Call(name, args) => {
                    let local = env.iter().rev().find_map(|s| s.get(&name.text)).cloned();
                    let args = self.call_arguments(span, args, env).await?;
                    self.call(name, local, args, span)?
                }
                Apply(f, args) => {
                    let fun = self.suspend(f, env).await?;
                    let args = self.arguments(args, env).await?;
                    self.apply(&fun, args, span)?
                }
                // A variable receiver is read after arguments that cannot
                // assign, as in `Vm::eval`: unobservable, and its last use
                // then moves the value (ADR 0105).
                Method(base, n, args) if crate::uniqueness::late_receiver(base, args) => {
                    let args = self.arguments(args, env).await?;
                    let receiver = self.suspend(base, env).await?;
                    self.method(receiver, n, args, span)?
                }
                Method(base, n, args) => {
                    let receiver = self.suspend(base, env).await?;
                    let args = self.arguments(args, env).await?;
                    self.method(receiver, n, args, span)?
                }
                Array(items) => Value::array(self.arguments(items, env).await?, span)?,
                Index(base, i) if crate::uniqueness::late_base(base, i) => {
                    let idx = self.suspend(i, env).await?;
                    self.suspend(base, env).await?.into_index(&idx, i.span)?
                }
                Index(base, i) => {
                    let a = self.suspend(base, env).await?;
                    let idx = self.suspend(i, env).await?;
                    a.into_index(&idx, i.span)?
                }
                Struct(n, fields) | Validated(n, fields) => {
                    if let Some(slots) = self.globals.enum_map_slots.get(&n.span) {
                        let layout = self.globals.enum_layouts[&n.span].clone();
                        let mut values = vec![UNIT; layout.variants.len()];
                        for ((_, e), &slot) in fields.iter().zip(slots) {
                            values[slot] = self.suspend(e, env).await?;
                        }
                        Value::enum_map(layout, values, span)?
                    } else {
                        let mut values = BTreeMap::new();
                        for (name, e) in fields {
                            values.insert(name.text.clone(), self.suspend(e, env).await?);
                        }
                        let value = Value::record(&n.text, values, span)?;
                        if matches!(expr.kind, Struct(..)) && self.globals.guarded(&n.text) {
                            self.checked_record(value, span)?
                        } else {
                            value
                        }
                    }
                }
                DefaultStruct(..) => unreachable!("elaborated by checker"),
                Update(_, fields, base) => {
                    let mut values = Vec::with_capacity(fields.len());
                    for (name, e) in fields {
                        values.push((name.text.clone(), self.suspend(e, env).await?));
                    }
                    let value = self.suspend(base, env).await?.update_record(values, span)?;
                    self.checked_update(value, span)?
                }
                Field(base, n) => self.suspend(base, env).await?.into_field(&n.text),
                Unary(op, v) if op == "await" => {
                    let task = self.prepare(v, env).await?;
                    task.await?
                }
                Unary(op, v) => self.suspend(v, env).await?.unary(op, span)?,
                Binary(op, l, r) => {
                    let left = self.suspend(l, env).await?;
                    match op.as_str() {
                        "&&" if !left.truth() => left,
                        "||" if left.truth() => left,
                        "&&" | "||" => self.suspend(r, env).await?,
                        _ => crate::standard::exact::binary(
                            left,
                            op,
                            self.suspend(r, env).await?,
                            span,
                        )?,
                    }
                }
                Block(..) if let Some((label, arg)) = crate::debug_block(&expr.kind) => {
                    let label = self.suspend(label, env).await?;
                    let value = match arg {
                        Some(arg) => Some(self.suspend(arg, env).await?),
                        None => None,
                    };
                    debug_value(label, value)
                }
                Block(stmts, tail) => self.async_block(stmts, tail.as_deref(), env).await?,
                If(cond, yes, no) => {
                    if self.suspend(cond, env).await?.truth() {
                        self.suspend(yes, env).await?
                    } else if let Some(no) = no {
                        self.suspend(no, env).await?
                    } else {
                        UNIT
                    }
                }
                Match(value, arms) => {
                    let v = self.suspend(value, env).await?;
                    for arm in arms {
                        let mut bindings = ScopeFrame::new();
                        if !matches_pattern(self.globals, &arm.pattern, &v, &mut bindings) {
                            continue;
                        }
                        env.push(bindings);
                        if let Some(g) = &arm.guard
                            && !self.suspend(g, env).await?.truth()
                        {
                            env.pop();
                            continue;
                        }
                        let result = self.suspend(&arm.body, env).await;
                        env.pop();
                        return result;
                    }
                    unreachable!("checked match")
                }
                While(cond, spec, body) => {
                    self.contract(&spec.invariants, env, "invariant")?;
                    while self.suspend(cond, env).await?.truth() {
                        portable::checkpoint(span).await?;
                        let old = spec
                            .decreases
                            .as_ref()
                            .map(|m| self.measure(m, env, None))
                            .transpose()?;
                        match self.suspend(body, env).await {
                            Ok(_) => {}
                            Err(Exit::Continue(l)) if own_exit(&l, spec.label.as_ref()) => {}
                            Err(Exit::Break(l, v)) if own_exit(&l, spec.label.as_ref()) => {
                                return Ok(v);
                            }
                            Err(exit) => return Err(exit),
                        }
                        self.contract(&spec.invariants, env, "invariant")?;
                        if let Some(m) = &spec.decreases {
                            self.measure(m, env, old)?;
                        }
                    }
                    UNIT
                }
                For(pattern, items, spec, body) => {
                    let (p, _) = self.suspend(items, env).await?.pipeline();
                    let mut cursor = generator::Cursor::new(self, &p, span);
                    let base = env.len();
                    let result = async {
                        let mut previous = None;
                        while let Some(item) = cursor.next(self)? {
                            portable::checkpoint(span).await?;
                            let mut bindings = ScopeFrame::new();
                            assert!(matches_pattern(self.globals, pattern, &item, &mut bindings));
                            env.push(bindings);
                            self.contract(&spec.invariants, env, "invariant")?;
                            if let Some(m) = &spec.decreases {
                                previous = Some(self.measure(m, env, previous)?);
                            }
                            let result = self.suspend(body, env).await;
                            env.truncate(base);
                            match result {
                                Ok(_) => {}
                                Err(Exit::Continue(l)) if own_exit(&l, spec.label.as_ref()) => {}
                                Err(Exit::Break(l, _)) if own_exit(&l, spec.label.as_ref()) => {
                                    break;
                                }
                                Err(exit) => return Err(exit),
                            }
                        }
                        Ok(UNIT)
                    }
                    .await;
                    env.truncate(base);
                    cleaned(result, cursor.close(self))?
                }
                Try(value) => {
                    let v = self.suspend(value, env).await?;
                    let Value::Variant(name, fields, _) = &v else {
                        unreachable!("checked '?'")
                    };
                    if matches!(name.as_str(), "Err" | "None") {
                        return Err(Exit::Return(v));
                    }
                    fields[0].clone()
                }
                Break(label, e) => {
                    let value = if let Some(x) = e {
                        self.suspend(x, env).await?
                    } else {
                        UNIT
                    };
                    return Err(Exit::Break(label.as_ref().map(|l| l.text.clone()), value));
                }
                Return(e) => {
                    let v = if let Some(e) = e {
                        self.suspend(e, env).await?
                    } else {
                        UNIT
                    };
                    return Err(Exit::Return(v));
                }
            })
        })
    }
}
