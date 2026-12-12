//! A traversal owns a stack of continuations. Yield leaves the remaining
//! statements, local bindings, loop cursors and cleanup scopes on that stack.
//! Only the immutable recipe is shared by copies of an Iterator value.
use super::*;
use crate::value::{Key, Pipeline, Source, Stage};
use std::ops::Bound::{Excluded, Unbounded};

pub(super) fn traverse<'a>(
    vm: &mut Vm<'a>,
    pipeline: &Pipeline,
    span: Span,
    mut consume: impl FnMut(&mut Vm<'a>, Value) -> Result<bool, Exit>,
) -> Result<(), Exit> {
    let mut cursor = Cursor::new(vm, pipeline, span);
    let result = (|| {
        while let Some(value) = cursor.next(vm)? {
            if consume(vm, value)? {
                break;
            }
        }
        Ok(())
    })();
    cleaned(result, cursor.close(vm))
}

pub(super) struct Cursor<'a> {
    input: Input<'a>,
    stages: Vec<Stage>,
    span: Span,
}

enum Input<'a> {
    Generator(Machine<'a>),
    Items(Box<dyn Iterator<Item = Value>>),
}

impl<'a> Cursor<'a> {
    pub(super) fn new(vm: &Vm<'a>, pipeline: &Pipeline, span: Span) -> Self {
        let input = match &pipeline.source {
            Source::Generator(name, params) => {
                let f = vm.globals.functions[name].function;
                Input::Generator(Machine {
                    env: vec![(**params).clone()],
                    frames: vec![Frame::Expr(&f.body)],
                })
            }
            source => Input::Items(owned_items(source)),
        };
        Self {
            input,
            stages: pipeline.stages.clone(),
            span,
        }
    }

    pub(super) fn next(&mut self, vm: &mut Vm<'a>) -> Result<Option<Value>, Exit> {
        vm.next_item(&mut self.stages, self.span, |vm| match &mut self.input {
            Input::Items(items) => Ok(items.next()),
            Input::Generator(machine) => {
                if vm.depth >= 512 {
                    return Err(Diagnostic::new(
                        "SHK-R005",
                        self.span,
                        "call depth limit exceeded",
                    )
                    .into());
                }
                vm.depth += 1;
                let result =
                    stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, || machine.resume(vm));
                vm.depth -= 1;
                result
            }
        })
    }

    pub(super) fn close(self, vm: &mut Vm<'a>) -> Result<(), Exit> {
        if let Input::Generator(mut machine) = self.input {
            stacker::maybe_grow(1024 * 1024, 2 * 1024 * 1024, || {
                machine.unwind(vm, Exit::Return(UNIT))
            })?;
        }
        Ok(())
    }
}

// A for loop inside a suspended generator must own its input. Keep only the
// last key or array index, even if the loop consumes just one element.
fn owned_items(source: &Source) -> Box<dyn Iterator<Item = Value>> {
    let mut previous = None::<Key>;
    match source.clone() {
        Source::Array(xs) => Box::new((0..xs.len()).map(move |i| xs[i].clone())),
        Source::Chars(s) => {
            let mut offset = 0;
            Box::new(std::iter::from_fn(move || {
                let ch = s[offset..].chars().next()?;
                offset += ch.len_utf8();
                Some(Value::Lit(Literal::Char(ch)))
            }))
        }
        Source::Range(range) => Box::new(range.map(|n| Value::Lit(Literal::Int(n)))),
        Source::Inclusive(range) => Box::new(range.map(|n| Value::Lit(Literal::Int(n)))),
        Source::Keys(map) | Source::Values(map) => {
            let keys = matches!(source, Source::Keys(_));
            Box::new(std::iter::from_fn(move || {
                let start = previous.as_ref().map_or(Unbounded, Excluded);
                let (k, v) = map.range((start, Unbounded)).next()?;
                previous = Some(k.clone());
                Some(if keys { k.value() } else { v.clone() })
            }))
        }
        Source::Set(set) => Box::new(std::iter::from_fn(move || {
            let start = previous.as_ref().map_or(Unbounded, Excluded);
            let key = set.range((start, Unbounded)).next()?;
            previous = Some(key.clone());
            Some(key.value())
        })),
        Source::Generator(..) => unreachable!("handled by Cursor"),
    }
}

struct Machine<'a> {
    env: Env,
    frames: Vec<Frame<'a>>,
}

enum Frame<'a> {
    Expr(&'a Expr),
    Block(&'a [Statement], Option<&'a Expr>),
    While(&'a Expr, Option<i64>),
    For(&'a Expr, Box<Cursor<'a>>, Option<i64>),
    Scope(usize),
    Defer(usize, &'a Expr),
}

impl<'a> Machine<'a> {
    fn resume(&mut self, vm: &mut Vm<'a>) -> Result<Option<Value>, Exit> {
        while let Some(frame) = self.frames.pop() {
            match self.step(vm, frame) {
                Ok(None) => {}
                Ok(Some(value)) => return Ok(Some(value)),
                Err(exit) => self.unwind(vm, exit)?,
            }
        }
        Ok(None)
    }

    fn scope(&mut self, bindings: Scope) {
        self.frames.push(Frame::Scope(self.env.len()));
        self.env.push(bindings);
    }

    fn release(&mut self, vm: &mut Vm<'a>, frame: Frame<'a>) -> Result<(), Exit> {
        match frame {
            Frame::Scope(base) => self.env.truncate(base),
            Frame::Defer(base, body) => {
                self.env.truncate(base);
                vm.cleanup(body, &mut self.env)?;
            }
            Frame::For(_, cursor, _) => cursor.close(vm)?,
            _ => {}
        }
        Ok(())
    }

    fn unwind(&mut self, vm: &mut Vm<'a>, mut exit: Exit) -> Result<(), Exit> {
        while let Some(frame) = self.frames.pop() {
            let at_loop = matches!(frame, Frame::While(..) | Frame::For(..));
            if at_loop && matches!(exit, Exit::Continue) {
                self.frames.push(frame);
                return Ok(());
            }
            if let Err(error) = self.release(vm, frame)
                && !matches!(exit, Exit::Trap(_))
            {
                exit = error;
            }
            if at_loop && matches!(exit, Exit::Break(_)) {
                return Ok(());
            }
        }
        match exit {
            Exit::Return(_) => Ok(()),
            error => Err(error),
        }
    }

    fn step(&mut self, vm: &mut Vm<'a>, frame: Frame<'a>) -> Result<Option<Value>, Exit> {
        use ExprKind::*;
        match frame {
            Frame::Scope(_) | Frame::Defer(..) => self.release(vm, frame)?,
            Frame::Block(stmts, tail) => {
                for (i, stmt) in stmts.iter().enumerate() {
                    if let Some(body) = deferred(stmt) {
                        self.frames.push(Frame::Defer(self.env.len(), body));
                        self.env.push(Scope::new());
                    } else if let Statement::Discard(e) = stmt {
                        self.frames.push(Frame::Block(&stmts[i + 1..], tail));
                        self.frames.push(Frame::Expr(e));
                        return Ok(None);
                    } else {
                        vm.statement(stmt, &mut self.env)?;
                    }
                }
                if let Some(tail) = tail {
                    self.frames.push(Frame::Expr(tail));
                }
            }
            Frame::Expr(e) => {
                #[cfg(not(target_family = "wasm"))]
                vm.visit(e, &self.env)?;
                #[cfg(target_family = "wasm")]
                crate::portable::check(e.span)?;
                match &e.kind {
                    Unary(op, value) if op == "yield" => {
                        return vm.expr(value, &mut self.env).map(Some);
                    }
                    Block(stmts, tail) => {
                        self.scope(Scope::new());
                        self.frames.push(Frame::Block(stmts, tail.as_deref()));
                    }
                    If(condition, yes, no) => {
                        if vm.expr(condition, &mut self.env)?.truth() {
                            self.frames.push(Frame::Expr(yes));
                        } else if let Some(no) = no {
                            self.frames.push(Frame::Expr(no));
                        }
                    }
                    Match(value, arms) => {
                        let value = vm.expr(value, &mut self.env)?;
                        for arm in arms {
                            let mut bindings = Scope::new();
                            if !matches_pattern(&arm.pattern, &value, &mut bindings) {
                                continue;
                            }
                            self.scope(bindings);
                            if let Some(guard) = &arm.guard
                                && !vm.expr(guard, &mut self.env)?.truth()
                            {
                                self.frames.pop();
                                self.env.pop();
                                continue;
                            }
                            self.frames.push(Frame::Expr(&arm.body));
                            break;
                        }
                    }
                    While(..) => self.frames.push(Frame::While(e, None)),
                    For(_, items, ..) => {
                        let (pipeline, _) = vm.expr(items, &mut self.env)?.pipeline();
                        let cursor = Box::new(Cursor::new(vm, &pipeline, e.span));
                        self.frames.push(Frame::For(e, cursor, None));
                    }
                    _ => {
                        vm.eval(e, &mut self.env)?;
                    }
                }
            }
            Frame::While(e, previous) => {
                let While(cond, spec, body) = &e.kind else {
                    unreachable!()
                };
                vm.contract(&spec.invariants, &mut self.env, "invariant")?;
                if let (Some(measure), Some(_)) = (&spec.decreases, previous) {
                    vm.measure(measure, &mut self.env, previous)?;
                }
                if vm.expr(cond, &mut self.env)?.truth() {
                    let before = spec
                        .decreases
                        .as_ref()
                        .map(|m| vm.measure(m, &mut self.env, None))
                        .transpose()?;
                    self.frames.push(Frame::While(e, before));
                    self.frames.push(Frame::Expr(body));
                }
            }
            Frame::For(e, mut cursor, previous) => {
                let For(pattern, _, spec, body) = &e.kind else {
                    unreachable!()
                };
                let value = match cursor.next(vm) {
                    Ok(Some(value)) => value,
                    other => return cleaned(other, cursor.close(vm)),
                };
                let mut bindings = Scope::new();
                assert!(matches_pattern(pattern, &value, &mut bindings));
                let base = self.env.len();
                self.env.push(bindings);
                let contract = vm
                    .contract(&spec.invariants, &mut self.env, "invariant")
                    .and_then(|_| {
                        spec.decreases
                            .as_ref()
                            .map(|m| vm.measure(m, &mut self.env, previous))
                            .transpose()
                    });
                // Install the cursor before propagating a contract trap so
                // unwinding also closes a suspended inner generator.
                self.frames.push(Frame::For(
                    e,
                    cursor,
                    contract.as_ref().ok().copied().flatten(),
                ));
                self.frames.push(Frame::Scope(base));
                contract?;
                self.frames.push(Frame::Expr(body));
            }
        }
        Ok(None)
    }
}
