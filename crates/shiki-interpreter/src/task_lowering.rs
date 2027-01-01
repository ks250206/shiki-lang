//! Host bridge for ADR 0323. Keep the seed checker unchanged. A timeout in
//! a worker position becomes a call to an async function whose body awaits
//! the timeout at its root. All generated names are outside source syntax.
use shiki_syntax::{
    Callee, Closure, EffectRow, Expr, ExprKind as E, Function, Name, Place, Program, Span,
    Statement as S, Type,
};
use std::{collections::HashMap, sync::Arc};

/// The frozen parser reads the static builtins added after it as a method of
/// a variable `Array` or `String`. Name them like the older ones (ADR 0115),
/// unless the function binds that name.
fn static_calls(program: &mut Program) {
    const TYPES: [(&str, &str); 2] = [
        ("Array", "Array.with_capacity"),
        ("String", "String.with_capacity"),
    ];
    for f in crate::simd::all_functions_mut(program) {
        let mut found = false;
        let mut bound = f
            .params
            .iter()
            .map(|(n, _)| n.text.clone())
            .collect::<Vec<_>>();
        crate::simd::walk(&mut f.body, &mut |e| match &e.kind {
            E::Method(_, n, _) => found |= n.text == "with_capacity",
            E::Block(stmts, _) => {
                for s in stmts {
                    match s {
                        S::Let { name, .. } => bound.push(name.text.clone()),
                        S::Bind(p, ..) => {
                            bound.extend(p.bindings().iter().map(|n| n.text.clone()));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        });
        if !found {
            continue;
        }
        crate::simd::walk(&mut f.body, &mut |e| {
            if let E::Method(base, n, args) = &mut e.kind
                && n.text == "with_capacity"
                && let E::Var(v) = &base.kind
                && let Some((ty, call)) = TYPES.iter().find(|(ty, _)| *ty == v.text)
                && !bound.iter().any(|b| b == ty)
            {
                let mut name = v.clone();
                name.text = (*call).into();
                name.span.end = n.span.end;
                e.kind = E::Call(name.into(), std::mem::take(args));
            }
        });
    }
}

pub fn prepare_host(mut program: Program) -> Program {
    crate::c_import::prepare(&mut program);
    static_calls(&mut program);
    let mut pass = Lower {
        signatures: HashMap::new(),
        helpers: vec![],
        origins: vec![],
        scopes: vec![],
    };
    for f in &program.functions {
        if f.asynchronous && f.generics.is_empty() && f.effects.tail.is_none() {
            pass.signatures.insert(
                f.name.text.clone(),
                Signature {
                    params: f.params.iter().map(|(_, t)| t.clone()).collect(),
                    result: f.result.clone(),
                    effects: f.effects.clone(),
                },
            );
        }
    }
    for f in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
    {
        if f.body.any(&mut |e| matches!(&e.kind, E::Call(n, _) if matches!(n.text.as_str(), "Task.timeout" | "Task.join"))) {
            pass.visit(&mut f.body, &f.effects);
        }
    }
    program.synthetic.extend(pass.origins);
    program.functions.extend(pass.helpers);
    program
}

#[derive(Clone)]
struct Signature {
    params: Vec<Type>,
    result: Option<Type>,
    effects: EffectRow,
}

struct Lower {
    signatures: HashMap<String, Signature>,
    helpers: Vec<Function>,
    origins: Vec<(Span, Span)>,
    // Enclosing operation handlers of the task being lowered, outermost
    // first: the handler name and its callbacks.
    scopes: Vec<(Callee, Vec<Expr>)>,
}

// Preserve the scope of non-clock handlers across lifted closures. Both the
// effect checker and the bundle reachability check need to see the handler
// around the operation, including random bytes provided by a mock.
fn operation_handler(op: &str) -> bool {
    matches!(
        op,
        "Random.handle"
            | "Fs.handle_read"
            | "Fs.handle_read_bytes"
            | "Http.handle"
            | "Http.handle_request"
            | "Db.handle"
    )
}

fn name(text: &str, span: Span) -> Name {
    Name {
        text: text.into(),
        span,
        public: false,
    }
}

fn ty(text: &str, span: Span) -> Type {
    Type::Named(name(text, span), vec![])
}

impl Lower {
    fn span(&mut self, source: Span) -> Span {
        let end = u32::MAX as usize - self.origins.len() * 2;
        let span = Span {
            file: source.file,
            start: end - 1,
            end,
        };
        self.origins.push((span, source));
        span
    }

    fn visit(&mut self, e: &mut Expr, row: &EffectRow) {
        let mut visit = |x: &mut Expr| self.visit(x, row);
        match &mut e.kind {
            E::Unary(op, task) if op == "await" => {
                visit(task);
                let mut bindings = vec![];
                self.task(task, true, row, &mut bindings);
                if !bindings.is_empty() {
                    let kind = std::mem::replace(&mut e.kind, E::Return(None));
                    e.kind = E::Block(
                        bindings,
                        Some(Box::new(Expr {
                            kind,
                            span: self.span(e.span),
                        })),
                    );
                }
            }
            E::Block(stmts, tail) => {
                for s in stmts {
                    match s {
                        S::Assert(x)
                        | S::Bind(_, _, x)
                        | S::Let { value: x, .. }
                        | S::Discard(x) => visit(x),
                        S::Assign(_, path, _, x) => {
                            for p in path {
                                if let Place::Index(i) = p {
                                    visit(i)
                                }
                            }
                            visit(x)
                        }
                    }
                }
                if let Some(x) = tail {
                    visit(x)
                }
            }
            E::If(x, y, z) => {
                visit(x);
                visit(y);
                if let Some(z) = z {
                    visit(z)
                }
            }
            E::Match(x, arms) => {
                visit(x);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        visit(g)
                    }
                    visit(&mut a.body)
                }
            }
            E::While(x, _, y) | E::For(_, x, _, y) | E::Binary(_, x, y) | E::Index(x, y) => {
                visit(x);
                visit(y)
            }
            E::Method(x, _, args) | E::Apply(x, args) => {
                visit(x);
                args.iter_mut().for_each(visit)
            }
            E::Call(_, args) | E::Array(args) => args.iter_mut().for_each(visit),
            E::Closure(c) => {
                let c = Arc::make_mut(c);
                self.visit(&mut c.body, &c.effects)
            }
            E::Struct(_, fields) | E::Validated(_, fields) | E::DefaultStruct(_, fields) => {
                for (_, x) in fields {
                    visit(x)
                }
            }
            E::Update(_, fields, x) => {
                visit(x);
                for (_, x) in fields {
                    visit(x)
                }
            }
            E::Unary(_, x)
            | E::Construct(_, x, _)
            | E::Field(x, _)
            | E::Try(x)
            | E::Return(Some(x))
            | E::Break(_, Some(x))
            | E::Quantifier(_, _, _, x) => visit(x),
            _ => {}
        }
    }

    fn task(&mut self, e: &mut Expr, root: bool, row: &EffectRow, bindings: &mut Vec<S>) {
        if let E::Method(base, n, args) = &mut e.kind
            && crate::handler_shape(base, n)
            && let Some(task) = args.first_mut()
        {
            let mut inner = row.clone();
            if let E::Var(op) = &base.kind {
                inner.labels.insert(op.text.clone());
            }
            self.task(task, false, &inner, bindings);
            return;
        }
        let E::Call(n, args) = &mut e.kind else {
            return;
        };
        // Move only bindings that cannot affect the deadline's clock.
        if operation_handler(&n.text)
            && let Some(Expr {
                kind: E::Call(timeout, inner),
                ..
            }) = args.first()
            && timeout.text == "Task.timeout"
            && inner.len() == 2
        {
            let mut timed = args.remove(0);
            let E::Call(_, inner) = &mut timed.kind else {
                unreachable!()
            };
            args.insert(0, inner.pop().unwrap());
            inner.push(Expr {
                span: timed.span,
                kind: std::mem::replace(&mut e.kind, E::Return(None)),
            });
            e.kind = timed.kind;
            self.task(e, root, row, bindings);
            return;
        }
        match n.text.as_str() {
            "Task.join" | "Task.select" | "Task.zip" => {
                if n.text == "Task.join"
                    && let [
                        Expr {
                            kind: E::Array(items),
                            ..
                        },
                    ] = args.as_mut_slice()
                {
                    *args = std::mem::take(items);
                }
                for a in args {
                    self.task(a, false, row, bindings)
                }
            }
            "Mutex.with" | "Semaphore.with" | "Http.while_open" if args.len() == 2 => {
                self.task(&mut args[1], false, row, bindings)
            }
            "Task.timeout" if args.len() == 2 => {
                self.task(&mut args[1], false, row, bindings);
                if !root {
                    self.lift(e, row, bindings)
                }
            }
            "Task.all" if args.len() == 3 => {
                if let E::Closure(c) = &mut args[2].kind
                    && !c.effects.async_callback
                {
                    let c = Arc::make_mut(c);
                    let mut body = &mut c.body;
                    while let E::Block(_, Some(tail)) = &mut body.kind {
                        if !matches!(tail.kind, E::Block(..)) {
                            let mut local = vec![];
                            self.task(tail, false, row, &mut local);
                            if !local.is_empty() {
                                c.effects = EffectRow {
                                    async_callback: true,
                                    ..row.clone()
                                };
                                let span = self.span(tail.span);
                                let task = std::mem::replace(
                                    tail,
                                    Box::new(Expr {
                                        span,
                                        kind: E::Return(None),
                                    }),
                                );
                                **tail = Expr {
                                    span,
                                    kind: E::Block(
                                        local,
                                        Some(Box::new(Expr {
                                            span: self.span(span),
                                            kind: E::Unary("await".into(), task),
                                        })),
                                    ),
                                };
                            }
                            break;
                        }
                        body = tail;
                    }
                }
            }
            op if !args.is_empty()
                && (crate::host_operations(op).is_some()
                    || matches!(op, "Console.handle" | "Console.capture")) =>
            {
                let mut inner = row.clone();
                if let Some((label, _)) = op.split_once('.')
                    && matches!(label, "Clock" | "Random" | "Console")
                {
                    inner.labels.insert(label.into());
                }
                // A timeout lifted below this handler leaves its scope, and a
                // label cannot discharge these operations. Such a timeout
                // reinstalls the handler around its own task instead.
                let scoped = operation_handler(op);
                if scoped {
                    self.scopes.push((n.clone(), args[1..].to_vec()));
                }
                self.task(&mut args[0], false, &inner, bindings);
                if scoped {
                    self.scopes.pop();
                }
            }
            _ => {}
        }
    }

    fn signature(&self, op: &str, source: Span) -> Option<Signature> {
        let (params, result) = match op {
            "Task.sleep" => (vec![ty("Int", source)], "Unit"),
            "Clock.now_millis" | "Clock.monotonic_nanos" => (vec![], "Int"),
            _ => return self.signatures.get(op).cloned(),
        };
        Some(Signature {
            params,
            result: Some(Type::Named(
                name("Result", source),
                vec![ty(result, source), ty("String", source)],
            )),
            effects: EffectRow {
                labels: ["Async".into(), "Clock".into()].into(),
                ..Default::default()
            },
        })
    }

    fn lift(&mut self, e: &mut Expr, row: &EffectRow, bindings: &mut Vec<S>) {
        let E::Call(_, args) = &mut e.kind else {
            unreachable!()
        };
        let source = e.span;
        let id = format!("__shiki_timeout#{}", self.origins.len());
        let mut params = vec![];
        let mut actual = vec![];
        let mut bind = |arg: &mut Expr, t: Type, pass: &mut Self| {
            let n = name(&format!("__arg#{}", params.len()), pass.span(source));
            params.push((n.clone(), t));
            let span = pass.span(source);
            actual.push(std::mem::replace(
                arg,
                Expr {
                    span,
                    kind: E::Var(name(&n.text, span)),
                },
            ));
        };
        bind(&mut args[0], ty("Int", source), self);
        // Forward direct call operands eagerly, in source order. The same
        // lowering works for a previously lifted timeout and Task.all's item.
        let sig = if let E::Call(n, values) = &mut args[1].kind
            && let Some(sig) = self.signature(&n.text, source)
            && sig.params.len() == values.len()
        {
            for (arg, t) in values.iter_mut().zip(&sig.params) {
                bind(arg, t.clone(), self)
            }
            Some(sig)
        } else {
            None
        };
        if sig.is_none() {
            // Innermost handler closest to the task, as in the source.
            for (handler, callbacks) in self.scopes.clone().into_iter().rev() {
                let span = self.span(source);
                let task = std::mem::replace(
                    &mut args[1],
                    Expr {
                        span,
                        kind: E::Return(None),
                    },
                );
                let mut operands = vec![task];
                operands.extend(callbacks);
                args[1].kind = E::Call(handler, operands);
            }
        }
        let call = E::Call(name(&id, source).into(), actual);
        let task = Expr {
            span: self.span(source),
            kind: std::mem::replace(&mut e.kind, call),
        };
        let body = Expr {
            span: self.span(source),
            kind: E::Block(
                vec![],
                Some(Box::new(Expr {
                    span: self.span(source),
                    kind: E::Unary("await".into(), Box::new(task)),
                })),
            ),
        };
        let definition = name(&id, self.span(source));
        if let Some(sig) = sig {
            let result = Type::Named(
                name("Result", source),
                vec![
                    sig.result.unwrap_or_else(|| ty("Unit", source)),
                    ty("String", source),
                ],
            );
            self.signatures.insert(
                id,
                Signature {
                    params: params.iter().map(|(_, t)| t.clone()).collect(),
                    result: Some(result.clone()),
                    effects: sig.effects.clone(),
                },
            );
            self.helpers.push(Function {
                name: definition,
                params,
                result: Some(result),
                effects: sig.effects,
                body,
                asynchronous: true,
                test: false,
                testing: None,
                ghost: false,
                lemma: false,
                extern_c: false,
                generator: false,
                no_alloc: false,
                generics: vec![],
                bounds: vec![],
                equations: vec![],
                local_params: vec![],
                requires: vec![],
                ensures: vec![],
                decreases: None,
            });
        } else {
            // Generic, host and compound tasks need the enclosing inference
            // context. A local async closure lets the checker infer captures,
            // generic instantiations and the result without printing types.
            let closure = Closure {
                effects: EffectRow {
                    async_callback: true,
                    ..row.clone()
                },
                params: params.into_iter().map(|(n, t)| (n, Some(t))).collect(),
                result: None,
                body,
                from_use: false,
            };
            bindings.push(S::Let {
                mutable: false,
                local: false,
                name: definition,
                annotation: None,
                value: Expr {
                    span: self.span(source),
                    kind: E::Closure(Arc::new(closure)),
                },
            });
        }
    }
}
