//! Early exits and cleanup in Core IR (ADR 0269, #468).
//!
//! `defer` and `errdefer` share one stack per block, in registration order.
//! Every exit expands the cleanups it leaves at the exit itself, innermost
//! block first and each block's stack in reverse order, exactly as the
//! evaluator's `deferring_region` runs them:
//!
//! - falling out of a block runs its `defer`s, and its `errdefer`s only when
//!   the block's value is an `Err` variant (tested once, at run time when
//!   the type has one);
//! - `return v` and a `?` early return run the cleanups of every enclosing
//!   block of the function, `errdefer`s when `v` is an `Err`; `?` on `None`
//!   never runs them and `?` on `Err` always does;
//! - `break` and `continue` run the `defer`s of the blocks inside the loop
//!   they leave, never an `errdefer`;
//! - a trap enters the cleanup handler of the block it happens in, which
//!   runs every cleanup in effect, `defer` and `errdefer` alike, then
//!   resumes the trap. A cleanup that traps while a trap is in flight is cut
//!   short and the remaining ones still run; the first trap wins.
//!
//! A handler is shared by every protected block that has the same cleanups
//! in effect and the same values of the `let mut` bindings they may read.
//! Preconditions run before the body and postconditions after the body's
//! cleanups, at the single return block, with `result` bound to the value.
use super::core::{Exit, Op, SwitchCase};
use super::hir::{self, Expr, ExprKind as H, LoopId, StatementKind as S};
use super::lower::cfg::{Builder, edge};
use super::{BlockId, IrTy, Literal, LocalId, Shape, Span, Unsupported, ValueId, VariantId};
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, Unsupported>;

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// A registered `defer` (`err` false) or `errdefer` body.
#[derive(Clone, Copy)]
pub(in crate::ir) struct Cleanup<'a> {
    uid: usize,
    err: bool,
    body: &'a Expr,
}

/// A loop being lowered.
pub(in crate::ir) struct LoopCtx {
    id: LoopId,
    /// The cleanup frames outside the loop: a `break` or `continue` runs
    /// those above.
    depth: usize,
    /// The `let mut` bindings the loop assigns, carried around it.
    carried: Vec<LocalId>,
    /// Where `continue` goes: the header of a `while`, the latch of a
    /// `for` (made on first use).
    next: Option<BlockId>,
    exit: Option<BlockId>,
    /// The type of a `break` value, when the loop has one beyond Unit.
    value: Option<IrTy>,
    span: Span,
}

/// Which `errdefer`s an exit runs.
#[derive(Clone, Copy)]
pub(in crate::ir) enum Mode {
    Never,
    Always,
    /// When this Bool is true: the exit's value is an `Err`.
    When(ValueId),
}

/// Whether `e` assigns a `let mut` binding anywhere inside it.
pub(in crate::ir) fn assigns(e: &Expr) -> bool {
    let mut out = BTreeSet::new();
    assigned(e, &mut out);
    !out.is_empty()
}

/// The bindings that `e` assigns anywhere inside it, cleanup bodies too.
fn assigned(e: &Expr, out: &mut BTreeSet<LocalId>) {
    fn each<'e>(es: impl IntoIterator<Item = &'e Expr>, out: &mut BTreeSet<LocalId>) {
        es.into_iter().for_each(|x| assigned(x, out));
    }
    match &e.kind {
        H::StaticTrap { .. }
        | H::Literal(_)
        | H::Read(_)
        | H::ResultValue
        | H::Continue(_)
        | H::Closure(..)
        | H::Text(_) => {}
        H::Coerce(x) => assigned(x, out),
        H::Array(xs) | H::Seq(_, xs) | H::Intrinsic(_, xs) => each(xs, out),
        H::CheckedAdd(a, b) | H::Binary(_, a, b) => each([&**a, &**b], out),
        H::Unary(_, x)
        | H::Field(x, _)
        | H::Return(x)
        | H::Break(_, x)
        | H::Try(x)
        | H::Trap(x) => assigned(x, out),
        H::Record(fs) => each(fs.iter().map(|(_, x)| x), out),
        H::Handle(_, body, handler) => each([&**body, &**handler], out),
        H::Variant(_, xs) | H::Perform(_, xs) => each(xs, out),
        H::Call { target, args, .. } => {
            if let hir::Dispatch::Closure(c) = target {
                assigned(c, out);
            }
            each(args, out);
        }
        H::If {
            condition,
            then_,
            else_,
        } => each([&**condition, &**then_, &**else_], out),
        H::Block(_, ss, tail) => {
            for s in ss {
                match &s.kind {
                    S::Assign(id, x) => {
                        out.insert(*id);
                        assigned(x, out);
                    }
                    S::Let(_, x) | S::Eval(x) | S::Defer(x) | S::ErrDefer(x) | S::Assert(x) => {
                        assigned(x, out)
                    }
                }
            }
            assigned(tail, out);
        }
        H::Match(x, arms) => {
            assigned(x, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    assigned(g, out);
                }
                assigned(&a.body, out);
            }
        }
        H::Loop {
            condition, body, ..
        } => {
            if let Some(c) = condition {
                assigned(c, out);
            }
            assigned(body, out);
        }
        H::ForRange {
            start, end, body, ..
        } => each([&**start, &**end, &**body], out),
    }
}

impl<'a> Builder<'a> {
    // ---- registration and normal exits ---------------------------------

    /// Register a cleanup in the innermost block. Its body is checked here
    /// even if no exit ever runs it.
    pub(in crate::ir) fn register(&mut self, body: &'a Expr, err: bool) -> Result<()> {
        let live = self.current.take();
        self.cleanup_body(body)?;
        self.current = live;
        if live.is_some() {
            let uid = self.next_cleanup;
            self.next_cleanup += 1;
            let frame = self.frames.last_mut().expect("block frame");
            frame.push(Cleanup { uid, err, body });
        }
        Ok(())
    }

    /// Run a cleanup body for its effects. No exit may leave it.
    fn cleanup_body(&mut self, body: &'a Expr) -> Result<()> {
        let floor = std::mem::replace(&mut self.loop_floor, self.loops.len());
        self.cleanup_depth += 1;
        let result = self.expr(body);
        self.cleanup_depth -= 1;
        self.loop_floor = floor;
        result.map(|_| ())
    }

    /// The `errdefer` mode of an exit with value `v` of type `ty` out of the
    /// frames from `depth` up: tested only when one of them is an
    /// `errdefer` and `ty` has an `Err` variant.
    pub(in crate::ir) fn mode_of(
        &mut self,
        v: ValueId,
        ty: &IrTy,
        depth: usize,
        span: Span,
    ) -> Mode {
        let errdefer = self.frames[depth..].iter().flatten().any(|c| c.err);
        match self.variant_named(ty, "Err") {
            Some((err, _)) if errdefer => {
                match self.emit(span, IrTy::Bool, Op::IsVariant(v, err)) {
                    Ok(Some(flag)) => Mode::When(flag),
                    _ => Mode::Never,
                }
            }
            _ => Mode::Never,
        }
    }

    /// Run the cleanups of frames `depth..`, innermost first, for an exit
    /// that is not a trap. The frames stay registered for other exits.
    pub(in crate::ir) fn unwind(&mut self, depth: usize, mode: Mode, span: Span) -> Result<()> {
        let saved = self.frames.clone();
        'frames: for f in (depth..self.frames.len()).rev() {
            while let Some(c) = self.frames[f].pop() {
                if self.current.is_none() {
                    break 'frames;
                }
                match (c.err, mode) {
                    (false, _) | (true, Mode::Always) => self.cleanup_body(c.body)?,
                    (true, Mode::Never) => {}
                    (true, Mode::When(flag)) => self.conditional(flag, c.body, span)?,
                }
            }
            self.frames.truncate(f);
        }
        self.frames = saved;
        Ok(())
    }

    /// `if flag { body }`, merging the `let mut` bindings it assigns.
    fn conditional(&mut self, flag: ValueId, body: &'a Expr, span: Span) -> Result<()> {
        let yes = self.out.block(body.span, []);
        let no = self.out.block(span, []);
        self.finish(
            span,
            Exit::Branch {
                condition: flag,
                then_: edge(yes, vec![]),
                else_: edge(no, vec![]),
            },
        );
        let before = self.values.clone();
        let carried = self.carried(&before);
        let mut join = None;
        self.current = Some(yes);
        self.cleanup_body(body)?;
        self.reach(&mut join, span, body.span, None, &carried);
        self.values = before.clone();
        self.current = Some(no);
        self.reach(&mut join, span, span, None, &carried);
        self.enter(join, before, &carried, false);
        Ok(())
    }

    /// `return v`: the cleanups of every block, then the postconditions.
    pub(in crate::ir) fn return_value(&mut self, v: ValueId, ty: &IrTy, span: Span) -> Result<()> {
        let mode = self.mode_of(v, ty, 0, span);
        self.unwind(0, mode, span)?;
        self.leave(v, span);
        Ok(())
    }

    /// Leave the function with `v` once every cleanup has run: through the
    /// block that checks `ensures`, when there is one.
    pub(in crate::ir) fn leave(&mut self, v: ValueId, span: Span) {
        if self.current.is_none() {
            return;
        }
        if self.ensures.is_empty() {
            return self.finish(span, Exit::Return(v));
        }
        let ret = match self.ret {
            Some(r) => r,
            None => {
                let ty = self.out.signature.result.clone();
                let r = self.out.block(span, [(span, ty)]);
                self.ret = Some(r);
                r
            }
        };
        self.finish(span, Exit::Jump(edge(ret, vec![v])));
    }

    /// The `ensures` clauses at the return block, with `result` its
    /// parameter. They are still checked when no path returns.
    pub(in crate::ir) fn postconditions(&mut self) -> Result<()> {
        let ensures = self.ensures;
        // Postconditions see only the parameters and `result`.
        self.values = self.params.clone();
        self.frames.clear();
        self.current = self.ret;
        self.result_value = self.ret.map(|r| self.out.param(r, 0));
        for clause in ensures {
            self.contract(clause, "postcondition failed")?;
        }
        if let (Some(v), Some(r)) = (self.result_value, self.ret) {
            let span = self.out.blocks[r.0].span;
            self.finish(span, Exit::Return(v));
        }
        Ok(())
    }

    /// `requires` or `ensures`: a false clause traps with `SHK-R004` at its
    /// span; a clause that traps keeps its own trap.
    pub(in crate::ir) fn contract(&mut self, clause: &'a Expr, message: &str) -> Result<()> {
        let Some(holds) = self.expr(clause)? else {
            return Ok(());
        };
        let ok = self.out.block(clause.span, []);
        let fail = self.out.block(clause.span, []);
        self.finish(
            clause.span,
            Exit::Branch {
                condition: holds,
                then_: edge(ok, vec![]),
                else_: edge(fail, vec![]),
            },
        );
        self.current = Some(fail);
        self.protect(clause.span)?;
        self.finish(
            clause.span,
            Exit::Trap {
                code: "SHK-R004".into(),
                message: message.into(),
            },
        );
        self.current = Some(ok);
        Ok(())
    }

    // ---- traps ----------------------------------------------------------

    /// Before an instruction or exit that may trap: make the current block
    /// one whose handler runs exactly the cleanups in effect, splitting the
    /// block when its handler differs.
    pub(in crate::ir) fn protect(&mut self, span: Span) -> Result<()> {
        let Some(b) = self.current else {
            return Ok(());
        };
        let want = self.handler(span)?;
        let block = &self.out.blocks[b.0];
        if block.unwind == want {
            return Ok(());
        }
        // Only values available at entry may reach the handler.
        if block.unwind.is_none() && block.instructions.is_empty() {
            self.out.set_unwind(b, want);
            return Ok(());
        }
        let next = self.out.block(span, []);
        self.finish(span, Exit::Jump(edge(next, vec![])));
        self.out.set_unwind(next, want);
        self.current = Some(next);
        Ok(())
    }

    /// The handler for the cleanups now in effect, made on first use: each
    /// cleanup in turn, innermost first, then `resume`. None without any.
    fn handler(&mut self, span: Span) -> Result<Option<BlockId>> {
        let active: Vec<Cleanup<'a>> = self.frames.iter().flatten().copied().collect();
        let Some(innermost) = active.last() else {
            return Ok(None);
        };
        let snapshot: Vec<(LocalId, ValueId)> = self
            .values
            .iter()
            .filter(|(id, _)| self.locals.get(**id).is_some_and(|l| l.mutable))
            .map(|(id, v)| (*id, *v))
            .collect();
        let key = (active.iter().map(|c| c.uid).collect(), snapshot);
        if let Some(h) = self.handlers.get(&key) {
            return Ok(Some(*h));
        }
        let at = if innermost.body.span.is_synthetic() {
            span
        } else {
            innermost.body.span
        };
        let saved = (
            self.current.take(),
            self.values.clone(),
            std::mem::take(&mut self.frames),
        );
        let h = self.out.block(at, []);
        self.current = Some(h);
        // Run the cleanups as their own frames, so that each one's traps
        // enter the handler of those still to run.
        self.frames = vec![active];
        while let Some(c) = self.frames[0].pop() {
            self.cleanup_body(c.body)?;
            if self.current.is_none() {
                break;
            }
        }
        self.finish(at, Exit::Resume);
        (self.current, self.values, self.frames) = saved;
        self.handlers.insert(key, h);
        Ok(Some(h))
    }

    // ---- `?` -------------------------------------------------------------

    /// `x?`: switch once on the operand; `Some`/`Ok` continue with the
    /// payload, `None`/`Err` return the same variant of the result type.
    pub(in crate::ir) fn try_(&mut self, e: &'a Expr, x: &'a Expr) -> Result<Option<ValueId>> {
        if self.cleanup_depth > 0 {
            return Err(unsupported(e.span, "exit from cleanup"));
        }
        let result = self.out.signature.result.clone();
        let (xty, ety) = (self.ty(&x.ty), self.ty(&e.ty));
        let (ok, fail, err) = match (
            self.variant_named(&xty, "Some"),
            self.variant_named(&xty, "Ok"),
        ) {
            (Some(some), _) => (some, "None", false),
            (None, Some(ok)) => (ok, "Err", true),
            _ => return Err(unsupported(e.span, "`?` operand")),
        };
        let failed = self.variant_named(&xty, fail);
        let returned = self.variant_named(&result, fail);
        let (Some((failed, payload)), Some((returned, expected))) = (failed, returned) else {
            return Err(unsupported(e.span, "`?` in this function"));
        };
        if payload != expected || ok.1 != vec![ety.clone()] {
            return Err(unsupported(e.span, "`?` conversion"));
        }
        let Some(value) = self.expr(x)? else {
            return Ok(None);
        };
        let span = e.span;
        let cont = self.out.block(span, [(span, ety)]);
        let early = self
            .out
            .block(span, payload.iter().map(|t| (span, t.clone())));
        self.finish(
            span,
            Exit::Switch {
                value,
                cases: vec![
                    SwitchCase {
                        variant: ok.0,
                        edge: edge(cont, vec![]),
                    },
                    SwitchCase {
                        variant: failed,
                        edge: edge(early, vec![]),
                    },
                ],
                default: None,
            },
        );
        let before = self.values.clone();
        self.current = Some(early);
        let parts = (0..payload.len())
            .map(|i| self.out.param(early, i))
            .collect();
        if let Some(r) = self.emit(span, result, Op::Variant(returned, parts))? {
            let mode = if err { Mode::Always } else { Mode::Never };
            self.unwind(0, mode, span)?;
            self.leave(r, span);
        }
        self.values = before;
        self.current = Some(cont);
        let v = self.out.param(cont, 0);
        self.bound.insert(v);
        Ok(Some(v))
    }

    /// The variant spelled `name` of the enum instance `ty`, with its
    /// payload types.
    fn variant_named(&self, ty: &IrTy, name: &str) -> Option<(VariantId, Vec<IrTy>)> {
        let IrTy::Adt(id, args) = ty else {
            return None;
        };
        let Shape::Enum(variants) = &self.adts.get(id.0)?.shape else {
            return None;
        };
        let k = variants.iter().position(|(v, _)| v.name == name)?;
        let payload = variants[k]
            .1
            .iter()
            .map(|f| super::verify::subst(&f.ty, args))
            .collect();
        Some((VariantId(k), payload))
    }

    // ---- loops ------------------------------------------------------------

    /// Start a loop: the bindings it assigns become header parameters.
    fn enter_loop(
        &mut self,
        e: &'a Expr,
        id: LoopId,
        parts: &[&'a Expr],
        counter: bool,
    ) -> (BlockId, Vec<LocalId>) {
        let mut assigned_here = BTreeSet::new();
        for p in parts {
            assigned(p, &mut assigned_here);
        }
        let carried: Vec<LocalId> = self
            .carried(&self.values)
            .into_iter()
            .filter(|l| assigned_here.contains(l))
            .collect();
        let params = counter
            .then_some((e.span, IrTy::Int))
            .into_iter()
            .chain(carried.iter().map(|l| (e.span, self.local_ty(*l))))
            .collect::<Vec<_>>();
        let header = self.out.block(e.span, params);
        let ety = self.ty(&e.ty);
        let value = (ety != IrTy::Unit && ety != IrTy::Never).then_some(ety);
        self.loops.push(LoopCtx {
            id,
            depth: self.frames.len(),
            carried: carried.clone(),
            next: None,
            exit: None,
            value,
            span: e.span,
        });
        (header, carried)
    }

    /// A loop in dead code: its body is still checked.
    fn dead_loop(&mut self, e: &'a Expr, id: LoopId, body: &'a Expr) -> Result<Option<ValueId>> {
        self.loops.push(LoopCtx {
            id,
            depth: self.frames.len(),
            carried: vec![],
            next: None,
            exit: None,
            value: None,
            span: e.span,
        });
        let result = self.expr(body);
        self.loops.pop();
        result.map(|_| None)
    }

    /// Continue in `header` with the carried bindings as its parameters
    /// from `skip` on.
    fn at_header(&mut self, header: BlockId, carried: &[LocalId], skip: usize) {
        self.current = Some(header);
        for (k, l) in carried.iter().enumerate() {
            let p = self.out.param(header, k + skip);
            self.bound.insert(p);
            self.values.insert(*l, p);
        }
    }

    fn carried_args(&self, carried: &[LocalId]) -> Vec<ValueId> {
        carried.iter().map(|l| self.values[l]).collect()
    }

    /// The exit block of loop `k`, made on first use.
    fn exit_of(&mut self, k: usize) -> BlockId {
        if let Some(b) = self.loops[k].exit {
            return b;
        }
        let ctx = &self.loops[k];
        let span = ctx.span;
        let params = ctx
            .value
            .clone()
            .map(|t| (span, t))
            .into_iter()
            .chain(ctx.carried.iter().map(|l| (span, self.local_ty(*l))))
            .collect::<Vec<_>>();
        let b = self.out.block(span, params);
        self.loops[k].exit = Some(b);
        b
    }

    /// Leave loop `k` normally (its condition failed): jump to its exit.
    fn exit_edge(&mut self, k: usize) -> super::core::Edge {
        let exit = self.exit_of(k);
        let args = self.carried_args(&self.loops[k].carried.clone());
        edge(exit, args)
    }

    /// Finish a loop: continue after it, in its exit block when reached.
    fn leave_loop(&mut self, header_values: super::lower::cfg::Values) -> Result<Option<ValueId>> {
        let ctx = self.loops.pop().expect("loop");
        let Some(exit) = ctx.exit else {
            self.values = header_values;
            self.current = None;
            return Ok(None);
        };
        let valued = ctx.value.is_some();
        let v = self.enter(Some(exit), header_values, &ctx.carried, valued);
        match v {
            Some(v) => Ok(Some(v)),
            None => self.emit(ctx.span, IrTy::Unit, Op::Literal(Literal::Unit)),
        }
    }

    /// `while condition { body }` and `loop { body }`: the header tests the
    /// condition; the body's end and `continue` jump back to it.
    pub(in crate::ir) fn while_(
        &mut self,
        e: &'a Expr,
        id: LoopId,
        condition: Option<&'a Expr>,
        body: &'a Expr,
    ) -> Result<Option<ValueId>> {
        if self.current.is_none() {
            if let Some(c) = condition {
                self.expr(c)?;
            }
            return self.dead_loop(e, id, body);
        }
        let mut parts = vec![body];
        parts.extend(condition);
        let (header, carried) = self.enter_loop(e, id, &parts, false);
        let k = self.loops.len() - 1;
        let args = self.carried_args(&carried);
        self.finish(e.span, Exit::Jump(edge(header, args)));
        self.at_header(header, &carried, 0);
        self.loops[k].next = Some(header);
        let header_values = self.values.clone();
        if let Some(c) = condition
            && let Some(holds) = self.expr(c)?
        {
            let run = self.out.block(body.span, []);
            let out = self.exit_edge(k);
            self.finish(
                c.span,
                Exit::Branch {
                    condition: holds,
                    then_: edge(run, vec![]),
                    else_: out,
                },
            );
            self.current = Some(run);
        }
        if self.expr(body)?.is_some() {
            let args = self.carried_args(&carried);
            // Native cancellation polls can trap even in an otherwise
            // infallible loop body. Attach the handler for the next iteration.
            self.protect(body.span)?;
            self.finish(body.span, Exit::Jump(edge(header, args)));
        }
        self.leave_loop(header_values)
    }

    /// `for x in start..<end` (`..=` when `inclusive`): a counter header
    /// parameter, tested before each iteration; the latch after the body
    /// and `continue` advances it without overflowing past `end`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::ir) fn for_(
        &mut self,
        e: &'a Expr,
        id: LoopId,
        binding: Option<LocalId>,
        start: &'a Expr,
        end: &'a Expr,
        inclusive: bool,
        body: &'a Expr,
    ) -> Result<Option<ValueId>> {
        let first = self.expr(start)?;
        let last = self.expr(end)?;
        let (Some(first), Some(last), Some(_)) = (first, last, self.current) else {
            self.current = None;
            return self.dead_loop(e, id, body);
        };
        let (header, carried) = self.enter_loop(e, id, &[body], true);
        let k = self.loops.len() - 1;
        let args = std::iter::once(first)
            .chain(self.carried_args(&carried))
            .collect();
        self.finish(e.span, Exit::Jump(edge(header, args)));
        self.at_header(header, &carried, 1);
        let counter = self.out.param(header, 0);
        self.bound.insert(counter);
        let header_values = self.values.clone();
        let cmp = if inclusive {
            super::core::Compare::Le
        } else {
            super::core::Compare::Lt
        };
        let more = self
            .emit(e.span, IrTy::Bool, Op::Compare(cmp, counter, last))?
            .expect("open header");
        let run = self.out.block(body.span, []);
        let out = self.exit_edge(k);
        self.finish(
            e.span,
            Exit::Branch {
                condition: more,
                then_: edge(run, vec![]),
                else_: out,
            },
        );
        self.current = Some(run);
        if let Some(b) = binding {
            self.define(b, counter, &IrTy::Int, e.span, e.span);
        }
        if self.expr(body)?.is_some() {
            let latch = self.next_of(k);
            let args = self.carried_args(&carried);
            self.finish(body.span, Exit::Jump(edge(latch, args)));
        }
        if let Some(latch) = self.loops[k].next {
            self.values = header_values.clone();
            self.at_header(latch, &carried, 0);
            if inclusive {
                let done = self
                    .emit(
                        e.span,
                        IrTy::Bool,
                        Op::Compare(super::core::Compare::Eq, counter, last),
                    )?
                    .expect("open latch");
                let step = self.out.block(e.span, []);
                let out = self.exit_edge(k);
                self.finish(
                    e.span,
                    Exit::Branch {
                        condition: done,
                        then_: out,
                        else_: edge(step, vec![]),
                    },
                );
                self.current = Some(step);
            }
            let one = self
                .emit(e.span, IrTy::Int, Op::Literal(Literal::Int(1)))?
                .expect("open latch");
            let next = self
                .emit(e.span, IrTy::Int, Op::CheckedAdd(counter, one))?
                .expect("open latch");
            let args = std::iter::once(next)
                .chain(self.carried_args(&carried))
                .collect();
            self.finish(e.span, Exit::Jump(edge(header, args)));
        }
        self.leave_loop(header_values)
    }

    /// Where `continue` goes in loop `k`: the latch of a `for` is made on
    /// first use, with the carried bindings as parameters.
    fn next_of(&mut self, k: usize) -> BlockId {
        if let Some(b) = self.loops[k].next {
            return b;
        }
        let ctx = &self.loops[k];
        let params = ctx
            .carried
            .iter()
            .map(|l| (ctx.span, self.local_ty(*l)))
            .collect::<Vec<_>>();
        let span = ctx.span;
        let b = self.out.block(span, params);
        self.loops[k].next = Some(b);
        b
    }

    /// The loop `id` that a `break` or `continue` at `span` may leave.
    fn loop_index(&self, id: LoopId, span: Span) -> Result<usize> {
        match self.loops.iter().rposition(|l| l.id == id) {
            Some(k) if k >= self.loop_floor => Ok(k),
            _ => Err(unsupported(span, "exit from cleanup")),
        }
    }

    pub(in crate::ir) fn break_(
        &mut self,
        id: LoopId,
        x: &'a Expr,
        span: Span,
    ) -> Result<Option<ValueId>> {
        let k = self.loop_index(id, span)?;
        let Some(value) = self.expr(x)? else {
            return Ok(None);
        };
        self.unwind(self.loops[k].depth, Mode::Never, span)?;
        if self.current.is_some() {
            let exit = self.exit_of(k);
            let value = self.loops[k].value.as_ref().map(|_| value);
            let args = value
                .into_iter()
                .chain(self.carried_args(&self.loops[k].carried.clone()))
                .collect();
            self.finish(span, Exit::Jump(edge(exit, args)));
        }
        Ok(None)
    }

    pub(in crate::ir) fn continue_(&mut self, id: LoopId, span: Span) -> Result<Option<ValueId>> {
        let k = self.loop_index(id, span)?;
        if self.current.is_none() {
            return Ok(None);
        }
        self.unwind(self.loops[k].depth, Mode::Never, span)?;
        if self.current.is_some() {
            let next = self.next_of(k);
            let args = self.carried_args(&self.loops[k].carried.clone());
            // The iteration-local cleanups have already run.
            let inner = self.frames.split_off(self.loops[k].depth);
            self.protect(span)?;
            self.frames.extend(inner);
            self.finish(span, Exit::Jump(edge(next, args)));
        }
        Ok(None)
    }
}
