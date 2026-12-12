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
        _ => return None,
    })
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
        "Http.request" => (
            vec![Str, Str, Str, headers(), bytes()],
            Ty::Named(TUPLE.into(), vec![Int, headers(), bytes()]),
        ),
        _ => unreachable!("known substitution"),
    };
    Ty::pure_fn(params, Box::new(Ty::Result(Box::new(ok), Box::new(Str))))
}

impl Checker<'_> {
    // Task groups inherit these callbacks, even through an intervening
    // async function. An arbitrary function value can hide local captures.
    pub(super) fn check_substitution(&mut self, operation: &str, expr: &Expr) -> Fallible<()> {
        self.expect(expr, &substitute_type(operation))?;
        self.transfer_handler(expr)
    }

    fn transfer_handler(&mut self, expr: &Expr) -> Fallible<()> {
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
                    let (ty, _, _) = self
                        .locals
                        .iter()
                        .rev()
                        .find_map(|scope| scope.get(name))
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
        arity(name, params.len(), args.len())?;
        let variable = if declaration { row.tail.take() } else { None };
        let mut diverges = false;
        for (arg, param) in args.iter().zip(params) {
            let mut actual = self.expr(arg)?;
            if actual == Ty::Never {
                diverges = true;
                continue;
            }
            if let Ty::Function(_, _, limit) = &param
                && let Ty::Function(_, _, supplied) = &mut actual
            {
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
            self.inf.unify(&param, &actual, arg.span)?;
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
        let Ty::Function(params, output, mut handled) = ty else {
            unreachable!()
        };
        let result = self.inf.fresh();
        let row = EffectRow {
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
        let result = self.inf.fresh();
        let row = EffectRow {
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
