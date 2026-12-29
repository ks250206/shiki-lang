//! A traversal owns a stack of continuations. Yield leaves the remaining
//! statements, local bindings, loop cursors and cleanup scopes on that stack.
//! Only the immutable recipe is shared by copies of an Iterator value.
use super::*;
use crate::value::Pipeline;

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

pub(super) type Cursor<'a> = crate::cursor::Cursor<Machine<'a>>;

pub(super) struct Machine<'a> {
    env: Env,
    frames: Vec<Frame<'a>>,
}

enum Frame<'a> {
    Expr(&'a Expr),
    Block(&'a [Statement], Option<&'a Expr>),
    // Sits below a loop continuation, so both completion and unwinding
    // close the interval after cursor cleanup.
    #[cfg(not(target_family = "wasm"))]
    Profile(&'a Expr),
    While(&'a Expr, Option<i64>),
    For(&'a Expr, Box<Cursor<'a>>, Option<i64>),
    Scope(usize),
    Defer(usize, &'a Expr, bool),
}

impl<'a> Machine<'a> {
    pub(super) fn new(f: &'a Function, params: Scope) -> Self {
        Self {
            env: vec![ScopeFrame::from_map(params)],
            frames: vec![Frame::Expr(&f.body)],
        }
    }

    // Suspended generators have no active recorder frames. Reopen only
    // their own intervals, outermost first, including on early close.
    #[cfg(not(target_family = "wasm"))]
    fn resume_loops(&self, vm: &mut Vm<'a>) {
        if let Some(loops) = vm.loop_recorder() {
            for frame in &self.frames {
                if let Frame::Profile(expr) = frame {
                    loops.enter_tree(expr, true);
                }
            }
        }
    }

    pub(super) fn close(mut self, vm: &mut Vm<'a>) -> Result<(), Exit> {
        #[cfg(not(target_family = "wasm"))]
        self.resume_loops(vm);
        crate::reserve_stack(|| self.unwind(vm, Exit::Return(UNIT)))
    }

    pub(super) fn resume(&mut self, vm: &mut Vm<'a>) -> Result<Option<Value>, Exit> {
        #[cfg(not(target_family = "wasm"))]
        self.resume_loops(vm);
        while let Some(frame) = self.frames.pop() {
            match self.step(vm, frame) {
                Ok(None) => {}
                Ok(Some(value)) => {
                    #[cfg(not(target_family = "wasm"))]
                    if let Some(loops) = vm.loop_recorder() {
                        for frame in self.frames.iter().rev() {
                            if matches!(frame, Frame::Profile(_)) {
                                loops.exit();
                            }
                        }
                    }
                    return Ok(Some(value));
                }
                Err(exit) => self.unwind(vm, exit)?,
            }
        }
        Ok(None)
    }

    fn scope(&mut self, bindings: ScopeFrame) {
        self.frames.push(Frame::Scope(self.env.len()));
        self.env.push(bindings);
    }

    fn release(&mut self, vm: &mut Vm<'a>, frame: Frame<'a>, on_error: bool) -> Result<(), Exit> {
        match frame {
            Frame::Scope(base) => self.env.truncate(base),
            Frame::Defer(base, body, on_error_only) => {
                self.env.truncate(base);
                if !on_error_only || on_error {
                    vm.cleanup(body, &mut self.env)?;
                }
            }
            #[cfg(not(target_family = "wasm"))]
            Frame::Profile(_) => vm.loop_recorder().unwrap().exit(),
            Frame::For(_, cursor, _) => cursor.close(vm)?,
            _ => {}
        }
        Ok(())
    }

    fn unwind(&mut self, vm: &mut Vm<'a>, mut exit: Exit) -> Result<(), Exit> {
        while let Some(frame) = self.frames.pop() {
            // The loop this frame runs and its label, if any (ADR 0099).
            let own = match &frame {
                Frame::While(e, _) | Frame::For(e, ..) => match &e.kind {
                    ExprKind::While(_, spec, _) | ExprKind::For(_, _, spec, _) => {
                        Some(spec.label.as_ref())
                    }
                    _ => unreachable!("loop frame"),
                },
                _ => None,
            };
            if let (Some(label), Exit::Continue(target)) = (own, &exit)
                && super::own_exit(target, label)
            {
                self.frames.push(frame);
                return Ok(());
            }
            let on_error = matches!(&exit, Exit::Trap(_))
                || matches!(&exit, Exit::Return(v) if is_err_value(v));
            if let Err(error) = self.release(vm, frame, on_error)
                && !matches!(exit, Exit::Trap(_))
            {
                exit = error;
            }
            if let (Some(label), Exit::Break(target, _)) = (own, &exit)
                && super::own_exit(target, label)
            {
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
            #[cfg(not(target_family = "wasm"))]
            Frame::Profile(_) => self.release(vm, frame, false)?,
            Frame::Scope(_) | Frame::Defer(..) => self.release(vm, frame, false)?,
            Frame::Block(stmts, tail) => {
                for (i, stmt) in stmts.iter().enumerate() {
                    if let Some((body, on_error_only)) = deferred(stmt) {
                        #[cfg(not(target_family = "wasm"))]
                        if let Statement::Discard(e) = stmt
                            && let Some(probes) = &vm.control.coverage
                        {
                            probes.hit(e.span);
                        }
                        self.frames
                            .push(Frame::Defer(self.env.len(), body, on_error_only));
                        self.env.push(ScopeFrame::new());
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
                #[cfg(not(target_family = "wasm"))]
                if matches!(e.kind, While(..) | For(..))
                    && let Some(loops) = vm.loop_recorder()
                {
                    loops.enter_tree(e, false);
                    self.frames.push(Frame::Profile(e));
                }
                match &e.kind {
                    Unary(op, value) if op == "yield" => {
                        return vm.expr(value, &mut self.env).map(Some);
                    }
                    Block(stmts, tail) if crate::debug_block(&e.kind).is_none() => {
                        self.scope(ScopeFrame::new());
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
                            let mut bindings = ScopeFrame::new();
                            if !matches_pattern(vm.globals, &arm.pattern, &value, &mut bindings) {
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
                    #[cfg(not(target_family = "wasm"))]
                    if let Some(loops) = vm.loop_recorder() {
                        loops.iteration();
                    }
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
                let mut bindings = ScopeFrame::new();
                assert!(matches_pattern(vm.globals, pattern, &value, &mut bindings));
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
                #[cfg(not(target_family = "wasm"))]
                if let Some(loops) = vm.loop_recorder() {
                    loops.iteration();
                }
                self.frames.push(Frame::Expr(body));
            }
        }
        Ok(None)
    }
}
