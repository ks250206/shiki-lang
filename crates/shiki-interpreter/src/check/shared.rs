//! Synchronized host primitives. The payload is part of the handle type,
//! even for operations where it does not occur in the result.
use super::*;

impl Checker<'_> {
    pub(super) fn shared_task(&mut self, n: &Callee, args: &[Expr]) -> Fallible<Ty> {
        self.require("Async", n.span)?;
        let op = n.text.as_str();
        let payload = match n.type_args.as_slice() {
            [] if op == "Channel.new" => Ty::String,
            [] if op == "Channel.select"
                && args
                    .first()
                    .is_some_and(|e| matches!(&e.kind, ExprKind::Array(v) if v.is_empty())) =>
            {
                Ty::String
            }
            [] if op == "Atomic.fetch_add" => Ty::Int,
            [] => self.inf.fresh(),
            [t] if matches!(
                op,
                "Channel.new" | "Channel.select" | "Mutex.new" | "Atomic.new"
            ) =>
            {
                self.globals.ty(t, self.scope)?
            }
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    n.span,
                    "unexpected type arguments for this host task",
                ));
            }
        };
        let handle = |kind| Ty::Shared(kind, Box::new(payload.clone()));
        let option = || Ty::Option(Box::new(payload.clone()));
        let (params, result) = match op {
            "Channel.new" => (vec![Ty::Int], handle("Channel")),
            "Channel.send" => (vec![handle("Channel"), payload.clone()], Ty::Unit),
            "Channel.recv" => (vec![handle("Channel")], option()),
            "Channel.close" => (vec![handle("Channel")], Ty::Unit),
            "Channel.select" => (
                vec![Ty::Array(Box::new(handle("Channel")))],
                Ty::Named(TUPLE.into(), vec![Ty::Int, option()]),
            ),
            "Mutex.new" if args.is_empty() && n.type_args.is_empty() => {
                (vec![], Ty::Resource("Mutex"))
            }
            "Mutex.new" => (vec![payload.clone()], handle("Mutex")),
            "Atomic.new" => (vec![payload.clone()], handle("Atomic")),
            "Atomic.load" => (vec![handle("Atomic")], payload.clone()),
            "Atomic.store" => (vec![handle("Atomic"), payload.clone()], Ty::Unit),
            "Atomic.fetch_add" => (vec![handle("Atomic"), Ty::Int], Ty::Int),
            "Atomic.compare_exchange" => (
                vec![handle("Atomic"), payload.clone(), payload.clone()],
                Ty::Bool,
            ),
            _ => {
                return Err(Diagnostic::new(
                    "SHK-E002",
                    n.span,
                    "expected a direct async call",
                ));
            }
        };
        let result = Ty::Result(Box::new(result), Box::new(Ty::String));
        self.apply(n, Ty::pure_fn(params, Box::new(result)), args)
    }

    pub(super) fn guarded_task(
        &mut self,
        n: &Callee,
        args: &[Expr],
        handlers: &[&str],
    ) -> Fallible<Ty> {
        arity(n, 2, args.len())?;
        let gate = self.expr(&args[0])?;
        let result = if n.text == "Mutex.with"
            && let Ty::Shared("Mutex", value) = self.inf.resolve(&gate)
        {
            let output = self.inf.fresh();
            let pair = Ty::Named(TUPLE.into(), vec![*value.clone(), output.clone()]);
            self.expect(&args[1], &Ty::pure_fn(vec![*value], Box::new(pair)))?;
            self.inf.resolve(&output)
        } else {
            let kind = if n.text == "Mutex.with" {
                "Mutex"
            } else {
                "Semaphore"
            };
            if gate != Ty::Never {
                self.inf.unify(&Ty::Resource(kind), &gate, args[0].span)?;
            }
            self.scoped_task(&args[1], false, handlers)?
        };
        Ok(Ty::Result(Box::new(result), Box::new(Ty::String)))
    }
}

impl Globals<'_> {
    // Validate declared signatures even if their body never uses the handle.
    // Check inferred types after unification, including constructors.
    pub(super) fn shared_types(
        &self,
        ty: &Ty,
        span: Span,
        bounds: &[(Name, Name)],
    ) -> Fallible<()> {
        let check = |inner: &Ty| self.shared_types(inner, span, bounds);
        match ty {
            Ty::Shared("Atomic", t) if !matches!(**t, Ty::Int | Ty::Bool | Ty::F64) => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    "Atomic requires Int, Bool or F64",
                ));
            }
            Ty::Shared("Cell", t) => {
                self.copyable(t, span, "Cell state must be copyable")?;
                if let Some(reason) = self.cell_payload(t, bounds) {
                    return Err(Diagnostic::new("SHK-T007", span, reason));
                }
                check(t)?;
            }
            Ty::Shared(kind, t) => {
                if *kind == "Mutex" {
                    self.copyable(t, span, "mutex state must be reusable")?;
                }
                if !self.transfer(t, "Send", bounds) {
                    return Err(Diagnostic::new(
                        "SHK-T007",
                        span,
                        format!("{t} does not implement Send"),
                    ));
                }
                check(t)?;
            }
            Ty::Named(_, args) => args.iter().try_for_each(check)?,
            Ty::Function(args, ret, _) => {
                args.iter().try_for_each(check)?;
                check(ret)?;
            }
            Ty::Option(t)
            | Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Iterator(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Set(t)
            | Ty::EnumSet(t) => check(t)?,
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::EnumMap(a, b) => {
                check(a)?;
                check(b)?;
            }
            _ => {}
        }
        Ok(())
    }
}
