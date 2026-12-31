use super::super::cleanup::Cleanup;
use super::super::core::{Behavior, Callee, Edge, Exit, Function, Op};
use super::super::intrinsic::Intrinsic;
use super::*;
use hir::{BinaryOp, UnaryOp};
use std::collections::BTreeMap;

/// Make control flow and evaluation order explicit for the basic HIR
/// subset, monomorphizing from [`super::super::roots`] without traits.
pub fn lower_to_core(p: &Program<hir::Function>) -> Result<Program<Function>> {
    let traits = hir::Traits::default();
    super::super::monomorphize(p, &traits, &super::super::roots(p, &traits))
}

/// What a trait method call becomes once its receiver type is closed.
pub(in crate::ir) enum Resolved {
    Direct(FnId),
    /// A trait object receiver: the Core method declaration.
    Dyn(FnId),
}

/// Monomorphization services the body lowering asks for (ADR 0265). Every
/// returned FnId is a Core index, registered before its body is lowered.
pub(in crate::ir) trait Resolve {
    /// The specialization of HIR function `f` at closed `types`.
    fn instance(&mut self, f: FnId, types: Vec<IrTy>, span: Span) -> Result<FnId>;
    /// The implementation of method `slot` of `trait_id` for `receiver`.
    fn method(
        &mut self,
        trait_id: TraitId,
        slot: usize,
        receiver: &IrTy,
        span: Span,
    ) -> Result<Resolved>;
    /// The method table of `value` as an object of `trait_id`.
    fn table(&mut self, trait_id: TraitId, value: &IrTy, span: Span) -> Result<Vec<FnId>>;
    /// The specialization of lifted HIR function `f` created inside an
    /// instance at `enclosing`: a lambda shares those type arguments, a
    /// function item has none (ADR 0267).
    fn lifted(&mut self, f: FnId, enclosing: &[IrTy], span: Span) -> Result<FnId>;
}

/// Core types are closed: Unit, Int, Bool, the sequences of ADR 0268,
/// trait objects, environments and function values over them with a
/// closed effect row, and closed instances of declared ADTs (#465).
/// Whether the names of the fields and variants inside `t` ascend. Then the
/// order of `Map` keys (ADR 0104) is that of `value.cmp`, which every
/// backend has; Stage 2 makes the same choice. The names belong to the
/// declarations, so visit each declaration once with its parameters open: the
/// instances of a polymorphically recursive type have no end.
fn declared_key_order(adts: &[Adt], t: &IrTy, seen: &mut Vec<AdtId>) -> bool {
    match t {
        IrTy::Array(x) => declared_key_order(adts, x, seen),
        IrTy::Adt(id, args) => {
            if !args.iter().all(|t| declared_key_order(adts, t, seen)) {
                return false;
            }
            if seen.contains(id) {
                return true;
            }
            seen.push(*id);
            let adt = &adts[id.0];
            let (names, fields): (Vec<&str>, Vec<&IrTy>) = match &adt.shape {
                Shape::Record(fs) => (
                    fs.iter()
                        .filter(|_| adt.item.name != ast::TUPLE)
                        .map(|f| f.item.name.as_str())
                        .collect(),
                    fs.iter().map(|f| &f.ty).collect(),
                ),
                Shape::Enum(vs) => (
                    vs.iter()
                        .map(|(name, _)| shiki_syntax::variant_name(&name.name))
                        .collect(),
                    vs.iter()
                        .flat_map(|(_, fs)| fs.iter().map(|f| &f.ty))
                        .collect(),
                ),
            };
            names.is_sorted() && fields.iter().all(|f| declared_key_order(adts, f, seen))
        }
        _ => true,
    }
}

fn basic(t: &IrTy, adts: &[Adt]) -> bool {
    match t {
        IrTy::Int
        | IrTy::Bool
        | IrTy::Unit
        | IrTy::Never
        | IrTy::Tensor(..)
        | IrTy::F32
        | IrTy::F64
        | IrTy::Char
        | IrTy::String
        | IrTy::Octets
        | IrTy::StrView
        | IrTy::Environment(_) => true,
        IrTy::Array(t) | IrTy::Slice(t) => basic(t, adts),
        IrTy::Dyn(_, args) => args.is_empty(),
        IrTy::Function(ps, r, e) => {
            ps.iter().all(|t| basic(t, adts)) && basic(r, adts) && e.tail.is_none()
        }
        IrTy::Adt(id, args) => {
            adts.get(id.0).is_some_and(|a| a.params.len() == args.len())
                && args.iter().all(|t| basic(t, adts))
        }
        _ => false,
    }
}

/// Substitute `args`, and give the function's own environment its Core ID:
/// only a lifted function's `$env` parameter has an environment type.
fn close(t: &IrTy, args: &[IrTy], own: FnId) -> IrTy {
    match super::subst(t, args) {
        IrTy::Environment(_) => IrTy::Environment(own),
        other => other,
    }
}

/// Lower one HIR function at closed type arguments `args` as Core `own`.
pub(in crate::ir) fn lower_function<'a>(
    f: &'a hir::Function,
    adts: &'a [Adt],
    own: FnId,
    args: &'a [IrTy],
    name: String,
    resolve: &'a mut dyn Resolve,
) -> Result<Function> {
    let sig = &f.signature;
    if f.type_params.len() != args.len()
        || !f.row_params.is_empty()
        || sig.effects.tail.is_some()
        || sig.params.len() != f.params.len()
    {
        return Err(unsupported(sig.item.span, "signature"));
    }
    let sub = |t: &IrTy| close(t, args, own);
    let signature = Signature {
        module: sig.module,
        item: Named {
            name,
            span: sig.item.span,
        },
        params: sig
            .params
            .iter()
            .map(|p| Param {
                item: p.item.clone(),
                ty: sub(&p.ty),
                local: p.local,
            })
            .collect(),
        result: sub(&sig.result),
        effects: sig.effects.clone(),
    };
    if !basic(&signature.result, adts) {
        return Err(unsupported(sig.item.span, "signature"));
    }
    // `local` is checked on the source and again by the verifier on Core
    // (ADR 0268); it changes no value, so it lowers like any binding.
    for param in &signature.params {
        if !basic(&param.ty, adts) {
            return Err(unsupported(param.item.span, "parameter"));
        }
    }
    for (_, l) in f.locals.iter() {
        if l.affine || !basic(&sub(&l.ty), adts) {
            return Err(unsupported(l.item.span, "local"));
        }
    }
    let mut out = Function::new(signature);
    out.lifted = f.lifted;
    let entry = out.block(
        f.body.span,
        out.signature
            .params
            .iter()
            .map(|p| (p.item.span, p.ty.clone()))
            .collect::<Vec<_>>(),
    );
    let values = f
        .params
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, out.param(entry, i)))
        .collect();
    let mut b = Builder {
        adts,
        locals: &f.locals,
        out,
        values,
        bound: BTreeSet::new(),
        current: Some(entry),
        frames: vec![],
        loops: vec![],
        handlers: BTreeMap::new(),
        next_cleanup: 0,
        cleanup_depth: 0,
        loop_floor: 0,
        ensures: &f.ensures,
        ret: None,
        result_value: None,
        params: Values::new(),
        args,
        own,
        resolve,
    };
    for (i, &id) in f.captures.iter().enumerate() {
        let local = f
            .locals
            .get(id)
            .ok_or(unsupported(sig.item.span, "capture"))?;
        if f.params.is_empty() {
            return Err(unsupported(sig.item.span, "environment"));
        }
        let ty = b.ty(&local.ty);
        let env = b.out.param(entry, 0);
        b.out.captures.push(ty.clone());
        let value = b
            .out
            .emit(entry, local.item.span, ty, Op::Capture(env, FieldId(i)));
        b.values.insert(id, value);
    }
    b.params = b.values.clone();
    b.bound.extend(b.values.values().copied());
    // Preconditions run before the body, outside every cleanup scope.
    for clause in &f.requires {
        b.contract(clause, "precondition failed")?;
    }
    if let Some(value) = b.expr(&f.body)? {
        b.leave(value, f.body.span);
    }
    b.postconditions()?;
    Ok(b.out)
}

pub(in crate::ir) type Values = BTreeMap<LocalId, ValueId>;

/// A cleanup handler's key: the active cleanup ids and the `let mut` values
/// they may read (#468).
pub(in crate::ir) type HandlerKey = (Vec<usize>, Vec<(LocalId, ValueId)>);

pub(in crate::ir) struct Builder<'a> {
    pub(in crate::ir) adts: &'a [Adt],
    pub(in crate::ir) locals: &'a hir::Locals,
    pub(in crate::ir) out: Function,
    /// The current value of each binding in scope; a `let mut` binding
    /// takes a new value at each assignment and join (#468).
    pub(in crate::ir) values: Values,
    pub(in crate::ir) bound: BTreeSet<ValueId>,
    // None after return. Still visit dead syntax to reject unsupported HIR.
    pub(in crate::ir) current: Option<BlockId>,
    /// The cleanups registered in each enclosing block, outermost first,
    /// each in registration order (#468).
    pub(in crate::ir) frames: Vec<Vec<Cleanup<'a>>>,
    pub(in crate::ir) loops: Vec<super::super::cleanup::LoopCtx>,
    /// Cleanup handlers by the cleanups they run and the mutable values
    /// those see.
    pub(in crate::ir) handlers: BTreeMap<HandlerKey, BlockId>,
    pub(in crate::ir) next_cleanup: usize,
    /// Inside a cleanup body, which no exit may leave.
    pub(in crate::ir) cleanup_depth: usize,
    /// The loops that a `break` or `continue` in that body may leave.
    pub(in crate::ir) loop_floor: usize,
    pub(in crate::ir) ensures: &'a [Expr],
    /// The block that checks `ensures` for every return, with the result as
    /// its parameter.
    pub(in crate::ir) ret: Option<BlockId>,
    pub(in crate::ir) result_value: Option<ValueId>,
    /// The parameters' values, all that `ensures` sees besides `result`.
    pub(in crate::ir) params: Values,
    /// The instance's type arguments, substituted into every HIR type.
    args: &'a [IrTy],
    /// This function's Core ID, for its own environment type.
    own: FnId,
    resolve: &'a mut dyn Resolve,
}

pub(in crate::ir) fn edge(target: BlockId, args: Vec<ValueId>) -> Edge {
    Edge { target, args }
}

impl<'a> Builder<'a> {
    /// A HIR type of this instance, closed.
    pub(in crate::ir) fn ty(&self, t: &IrTy) -> IrTy {
        close(t, self.args, self.own)
    }

    /// Name `value` `id`. A value that already names a binding gets a
    /// distinct definition without inventing a copy op.
    pub(in crate::ir) fn define(
        &mut self,
        id: LocalId,
        mut value: ValueId,
        ty: &IrTy,
        span: Span,
        at: Span,
    ) {
        if self.bound.contains(&value) {
            let next = self.out.block(span, [(span, ty.clone())]);
            self.finish(at, Exit::Jump(edge(next, vec![value])));
            self.current = Some(next);
            value = self.out.param(next, 0);
        }
        self.bound.insert(value);
        self.values.insert(id, value);
    }

    /// Evaluate in order; None once any of them diverges.
    fn all(&mut self, es: &[&'a Expr]) -> Result<Option<Vec<ValueId>>> {
        let mut values = Vec::with_capacity(es.len());
        let mut live = true;
        for e in es {
            match self.expr(e)? {
                Some(v) => values.push(v),
                None => live = false,
            }
        }
        Ok(live.then_some(values))
    }

    pub(in crate::ir) fn finish(&mut self, span: Span, exit: Exit) {
        if let Some(block) = self.current.take() {
            self.out.finish(block, span, exit)
        }
    }

    pub(in crate::ir) fn expr(&mut self, e: &'a Expr) -> Result<Option<ValueId>> {
        let span = e.span;
        let ty = self.ty(&e.ty);
        if !basic(&ty, self.adts) {
            return Err(unsupported(span, "expression type"));
        }
        let op = match &e.kind {
            H::Literal(l) => Op::Literal(*l),
            H::Read(_) if ty == IrTy::Never => {
                self.finish(span, Exit::Unreachable);
                return Ok(None);
            }
            H::Read(id) => {
                return self
                    .current
                    .map(|_| {
                        self.values
                            .get(id)
                            .copied()
                            .ok_or(unsupported(span, "unbound local"))
                    })
                    .transpose();
            }
            H::CheckedAdd(a, b) => {
                let left = self.expr(a)?;
                let right = self.expr(b)?;
                let Some((a, b)) = left.zip(right) else {
                    return Ok(None);
                };
                Op::CheckedAdd(a, b)
            }
            H::Closure(id, locals) => {
                if self.current.is_none() {
                    return Ok(None);
                }
                let fields = locals
                    .iter()
                    .map(|v| {
                        self.values
                            .get(v)
                            .copied()
                            .ok_or(unsupported(span, "capture"))
                    })
                    .collect::<Result<_>>()?;
                let id = self.resolve.lifted(*id, self.args, span)?;
                let Some(env) =
                    self.emit(span, IrTy::Environment(id), Op::Environment(id, fields))?
                else {
                    return Ok(None);
                };
                Op::Closure(id, env)
            }
            H::Call {
                target,
                types,
                args,
                effects,
            } if effects.tail.is_none() => {
                // A closure callee is evaluated before its arguments.
                let closure = match target {
                    hir::Dispatch::Closure(c) => Some(self.expr(c)?),
                    _ => None,
                };
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.extend(self.expr(a)?);
                }
                if self.current.is_none() || values.len() != args.len() {
                    return Ok(None);
                }
                if let Some(callee) = closure {
                    let Some(callee) = callee else {
                        return Ok(None);
                    };
                    if !types.is_empty() {
                        return Err(unsupported(span, "closure call"));
                    }
                    let op = Op::Call {
                        target: Callee::Closure(callee),
                        args: values,
                        effects: effects.clone(),
                    };
                    return self.emit(span, ty, op);
                }
                let (trait_id, slot, receiver) = match target {
                    hir::Dispatch::Hook { receiver, choices } => {
                        let concrete = self.ty(receiver);
                        let (_, id) = choices
                            .iter()
                            .find(|(t, _)| *t == concrete)
                            .ok_or(unsupported(span, "standard trait hook"))?;
                        let callee = self.resolve.instance(*id, vec![], span)?;
                        return self.emit(
                            span,
                            ty,
                            Op::Call {
                                target: Callee::Direct(callee),
                                args: values,
                                effects: effects.clone(),
                            },
                        );
                    }
                    hir::Dispatch::Direct(id) => {
                        let types = types.iter().map(|t| self.ty(t)).collect();
                        let callee = self.resolve.instance(*id, types, span)?;
                        let op = Op::Call {
                            target: Callee::Direct(callee),
                            args: values,
                            effects: effects.clone(),
                        };
                        return self.emit(span, ty, op);
                    }
                    hir::Dispatch::Static { obligation, method } => {
                        (obligation.trait_id, *method, self.ty(&obligation.receiver))
                    }
                    hir::Dispatch::Dyn { trait_id, method } => {
                        (*trait_id, *method, IrTy::Dyn(*trait_id, vec![]))
                    }
                    hir::Dispatch::Closure(_) => unreachable!("lowered above"),
                };
                if !types.is_empty() || values.is_empty() {
                    return Err(unsupported(span, "method call"));
                }
                match self.resolve.method(trait_id, slot, &receiver, span)? {
                    Resolved::Direct(callee) => Op::Call {
                        target: Callee::Direct(callee),
                        args: values,
                        effects: effects.clone(),
                    },
                    Resolved::Dyn(method) => Op::Call {
                        target: Callee::Dyn {
                            receiver: values[0],
                            method,
                        },
                        args: values[1..].to_vec(),
                        effects: effects.clone(),
                    },
                }
            }
            H::Coerce(x) => {
                let Some(value) = self.expr(x)? else {
                    return Ok(None);
                };
                let from = self.ty(&x.ty);
                if from == ty {
                    return Ok(Some(value));
                }
                let IrTy::Dyn(trait_id, _) = ty else {
                    return Err(unsupported(span, "coercion"));
                };
                let methods = self.resolve.table(trait_id, &from, span)?;
                Op::MakeDyn { value, methods }
            }
            H::Text(t) => Op::Text(t.clone()),
            H::Array(items) => {
                let es: Vec<_> = items.iter().collect();
                match self.all(&es)? {
                    Some(values) => Op::Array(values),
                    None => return Ok(None),
                }
            }
            H::Seq(op, parts) => return self.seq(e, *op, parts),
            H::Intrinsic(i, parts) => {
                let es: Vec<_> = parts.iter().collect();
                match self.all(&es)? {
                    // Names that ascend give the order of declaration.
                    Some(values)
                        if *i == Intrinsic::ValueKey
                            && declared_key_order(
                                self.adts,
                                &self.ty(&parts[0].ty),
                                &mut vec![],
                            ) =>
                    {
                        Op::Intrinsic(Intrinsic::ValueCmp, values)
                    }
                    Some(values) => Op::Intrinsic(*i, values),
                    None => return Ok(None),
                }
            }
            H::Handle(op, body, handler) => {
                let Some(b) = self.expr(body)? else {
                    return Ok(None);
                };
                let Some(h) = self.expr(handler)? else {
                    return Ok(None);
                };
                Op::Handle(*op, b, h)
            }
            H::Perform(op, args) => {
                let es: Vec<_> = args.iter().collect();
                let Some(values) = self.all(&es)? else {
                    return Ok(None);
                };
                Op::Perform(*op, values)
            }
            H::ResultValue => {
                return match self.result_value {
                    Some(v) => Ok(self.current.map(|_| v)),
                    None if self.current.is_none() => Ok(None),
                    None => Err(unsupported(span, "result")),
                };
            }
            H::Return(x) => {
                if self.cleanup_depth > 0 {
                    return Err(unsupported(span, "exit from cleanup"));
                }
                if let Some(value) = self.expr(x)? {
                    let ty = self.ty(&x.ty);
                    self.return_value(value, &ty, span)?;
                }
                return Ok(None);
            }
            H::Try(x) => return self.try_(e, x),
            H::StaticTrap { code, message } => {
                self.protect(span)?;
                self.finish(
                    span,
                    Exit::Trap {
                        code: (*code).into(),
                        message: message.clone(),
                    },
                );
                return Ok(None);
            }
            H::Trap(x) => {
                if let Some(text) = self.expr(x)? {
                    let op = Op::Intrinsic(Intrinsic::TrapText, vec![text]);
                    if self.emit(span, IrTy::Unit, op)?.is_some() {
                        self.finish(
                            span,
                            Exit::Trap {
                                code: "SHK-R012".into(),
                                message: "computed".into(),
                            },
                        );
                    }
                }
                return Ok(None);
            }
            H::Loop {
                id,
                condition,
                body,
            } => return self.while_(e, *id, condition.as_deref(), body),
            H::ForRange {
                id,
                binding,
                start,
                end,
                inclusive,
                body,
            } => return self.for_(e, *id, *binding, start, end, *inclusive, body),
            H::Break(id, x) => return self.break_(*id, x, span),
            H::Continue(id) => return self.continue_(*id, span),
            H::Block(_, ss, tail) => return self.block(ss, tail),
            H::If {
                condition,
                then_,
                else_,
            } => return self.branch(e, condition, then_, else_),
            H::Binary(op @ (BinaryOp::And | BinaryOp::Or), a, b) => {
                return self.short_circuit(*op == BinaryOp::And, e, a, b);
            }
            H::Binary(op, a, b) => {
                let Some([a, b]) = self.all(&[a, b])?.map(|v| [v[0], v[1]]) else {
                    return Ok(None);
                };
                match op {
                    BinaryOp::Sub => Op::CheckedSub(a, b),
                    BinaryOp::Mul => Op::CheckedMul(a, b),
                    BinaryOp::Div => Op::CheckedDiv(a, b),
                    BinaryOp::Rem => Op::CheckedRem(a, b),
                    BinaryOp::Compare(c) => Op::Compare(*c, a, b),
                    BinaryOp::And | BinaryOp::Or => unreachable!("short circuit"),
                }
            }
            H::Unary(op, x) => {
                let Some(x) = self.expr(x)? else {
                    return Ok(None);
                };
                match op {
                    UnaryOp::Neg => Op::CheckedNeg(x),
                    UnaryOp::Not => Op::Not(x),
                }
            }
            H::Record(fields) => {
                let es: Vec<_> = fields.iter().map(|(_, x)| x).collect();
                let Some(values) = self.all(&es)? else {
                    return Ok(None);
                };
                Op::Record(fields.iter().map(|(f, _)| *f).zip(values).collect())
            }
            H::Field(base, f) => {
                let Some(base) = self.expr(base)? else {
                    return Ok(None);
                };
                Op::Field(base, *f)
            }
            H::Variant(v, args) => {
                let es: Vec<_> = args.iter().collect();
                let Some(values) = self.all(&es)? else {
                    return Ok(None);
                };
                Op::Variant(*v, values)
            }
            H::Match(scrutinee, arms) => return self.match_(e, scrutinee, arms),
            _ => return Err(unsupported(span, "HIR expression")),
        };
        self.emit(span, ty, op)
    }

    // Header parameters hold the next offset and the collected prefix.
    // A rejected element carries the unchanged prefix around the back edge.
    fn collect_stage(
        &mut self,
        e: &'a Expr,
        input: &Expr,
        source: ValueId,
        callback: ValueId,
        filter: bool,
    ) -> Result<Option<ValueId>> {
        let s = e.span;
        let ty = self.ty(&e.ty);
        let (IrTy::Array(item) | IrTy::Slice(item)) = self.ty(&input.ty) else {
            return Err(unsupported(s, "iterator source"));
        };
        let IrTy::Array(output) = &ty else {
            return Err(unsupported(s, "collect result"));
        };
        let len = self.emit(s, IrTy::Int, Op::Length(source))?.unwrap();
        let zero = self
            .emit(s, IrTy::Int, Op::Literal(Literal::Int(0)))?
            .unwrap();
        let empty = self.emit(s, ty.clone(), Op::Array(vec![]))?.unwrap();
        let header = self.out.block(s, [(s, IrTy::Int), (s, ty.clone())]);
        let body = self.out.block(s, []);
        let done = self.out.block(s, []);
        self.finish(s, Exit::Jump(edge(header, vec![zero, empty])));
        self.current = Some(header);
        let i = self.out.param(header, 0);
        let acc = self.out.param(header, 1);
        let condition = self
            .emit(s, IrTy::Bool, Op::Compare(core::Compare::Lt, i, len))?
            .unwrap();
        self.finish(
            s,
            Exit::Branch {
                condition,
                then_: edge(body, vec![]),
                else_: edge(done, vec![]),
            },
        );
        self.current = Some(body);
        let x = self.emit(s, *item, Op::Index(source, i))?.unwrap();
        let y = self
            .emit(
                s,
                if filter { IrTy::Bool } else { *output.clone() },
                Op::Call {
                    target: Callee::Closure(callback),
                    args: vec![x],
                    effects: Effects::default(),
                },
            )?
            .unwrap();
        let one = self
            .emit(s, IrTy::Int, Op::Literal(Literal::Int(1)))?
            .unwrap();
        let next = self.emit(s, IrTy::Int, Op::CheckedAdd(i, one))?.unwrap();
        if filter {
            let push = self.out.block(s, []);
            self.finish(
                s,
                Exit::Branch {
                    condition: y,
                    then_: edge(push, vec![]),
                    else_: edge(header, vec![next, acc]),
                },
            );
            self.current = Some(push);
        }
        let updated = self
            .emit(s, ty, Op::Push(acc, if filter { x } else { y }))?
            .unwrap();
        self.finish(s, Exit::Jump(edge(header, vec![next, updated])));
        self.current = Some(done);
        Ok(Some(acc))
    }

    /// A sequence operation (ADR 0268). An instruction that can trap takes
    /// the span of the part that fails: the index of `xs[i]` and of an
    /// element assignment, the call of `view`.
    fn seq(&mut self, e: &'a Expr, op: seq::SeqOp, parts: &'a [Expr]) -> Result<Option<ValueId>> {
        use seq::SeqOp as S;
        let es: Vec<_> = parts.iter().collect();
        let Some(v) = self.all(&es)? else {
            return Ok(None);
        };
        if self.current.is_none() {
            return Ok(None);
        }
        let ty = self.ty(&e.ty);
        let (span, op) = match (op, v.as_slice()) {
            (S::CollectMap | S::CollectFilter, [x, f]) => {
                return self.collect_stage(e, &parts[0], *x, *f, op == S::CollectFilter);
            }
            (S::Length, [x]) => (e.span, Op::Length(*x)),
            (S::ByteLength, [x]) => (e.span, Op::ByteLength(*x)),
            (S::Index, [x, i]) => (parts[1].span, Op::Index(*x, *i)),
            // `as_slice()` and `as_view()`: the whole source.
            (S::View, [x]) => {
                let Some(start) = self.emit(e.span, IrTy::Int, Op::Literal(Literal::Int(0)))?
                else {
                    return Ok(None);
                };
                let Some(end) = self.emit(e.span, IrTy::Int, Op::Length(*x))? else {
                    return Ok(None);
                };
                let view = Op::View {
                    source: *x,
                    start,
                    end,
                };
                (e.span, view)
            }
            (S::View, [x, start, end]) => (
                e.span,
                Op::View {
                    source: *x,
                    start: *start,
                    end: *end,
                },
            ),
            (S::Update, [x, i, value]) => (
                parts[1].span,
                Op::Update {
                    source: *x,
                    index: *i,
                    value: *value,
                },
            ),
            (S::Push, [x, item]) => (e.span, Op::Push(*x, *item)),
            (S::Concat, [x, y]) => (e.span, Op::Concat(*x, *y)),
            (S::Own, [x]) => (e.span, Op::Own(*x)),
            _ => return Err(unsupported(e.span, "sequence operands")),
        };
        self.emit(span, ty, op)
    }

    /// Emit `op` in the current block, under the cleanup handler of the
    /// scopes in effect when it may trap (#468).
    pub(in crate::ir) fn emit(&mut self, span: Span, ty: IrTy, op: Op) -> Result<Option<ValueId>> {
        if self.current.is_none() {
            return Ok(None);
        }
        if op.behavior() != Behavior::Total {
            self.protect(span)?;
        }
        let diverges = ty == IrTy::Never;
        let result = self.current.map(|block| self.out.emit(block, span, ty, op));
        if diverges {
            self.finish(span, Exit::Unreachable);
            return Ok(None);
        }
        Ok(result)
    }

    /// The statements and tail of a block, then its cleanups when control
    /// falls out of it (#468).
    fn block(&mut self, ss: &'a [hir::Statement], tail: &'a Expr) -> Result<Option<ValueId>> {
        use hir::StatementKind as S;
        self.frames.push(vec![]);
        for s in ss {
            match &s.kind {
                S::Let(p, x) => {
                    let pty = self.ty(&p.ty);
                    if !basic(&pty, self.adts) {
                        return Err(unsupported(p.span, "pattern type"));
                    }
                    let value = self.expr(x)?;
                    if let hir::PatternKind::Bind(id) = p.kind {
                        // A read can alias an existing binding.
                        if let Some(value) = value {
                            self.define(id, value, &pty, p.span, x.span);
                        }
                    } else {
                        self.destructure(p, value)?;
                    }
                }
                S::Eval(x) => {
                    self.expr(x)?;
                }
                S::Assign(id, x) => {
                    if !self.locals.get(*id).is_some_and(|l| l.mutable) {
                        return Err(unsupported(s.span, "assignment target"));
                    }
                    if let Some(value) = self.expr(x)? {
                        let ty = self.local_ty(*id);
                        self.define(*id, value, &ty, s.span, x.span);
                    }
                }
                S::Defer(x) => self.register(x, false)?,
                S::ErrDefer(x) => self.register(x, true)?,
                S::Assert(x) => self.assert(x)?,
            }
        }
        let value = self.expr(tail)?;
        if let Some(v) = value {
            let depth = self.frames.len() - 1;
            let ty = self.ty(&tail.ty);
            let mode = self.mode_of(v, &ty, depth, tail.span);
            self.unwind(depth, mode, tail.span)?;
        }
        self.frames.pop();
        Ok(value.filter(|_| self.current.is_some()))
    }

    /// `assert x`: continue when it holds, else trap at its span the way
    /// the evaluator reports a failed assertion that is not a comparison.
    fn assert(&mut self, x: &'a Expr) -> Result<()> {
        let Some(condition) = self.expr(x)? else {
            return Ok(());
        };
        let holds = self.out.block(x.span, []);
        let fails = self.out.block(x.span, []);
        self.finish(
            x.span,
            Exit::Branch {
                condition,
                then_: edge(holds, vec![]),
                else_: edge(fails, vec![]),
            },
        );
        self.current = Some(fails);
        self.protect(x.span)?;
        self.finish(
            x.span,
            Exit::Trap {
                code: "SHK-R003".into(),
                message: "assertion failed".into(),
            },
        );
        self.current = Some(holds);
        Ok(())
    }

    fn branch(
        &mut self,
        e: &'a Expr,
        condition: &'a Expr,
        then_: &'a Expr,
        else_: &'a Expr,
    ) -> Result<Option<ValueId>> {
        let Some(condition) = self.expr(condition)? else {
            self.expr(then_)?;
            self.expr(else_)?;
            return Ok(None);
        };
        let yes = self.out.block(then_.span, []);
        let no = self.out.block(else_.span, []);
        self.finish(
            e.span,
            Exit::Branch {
                condition,
                then_: edge(yes, vec![]),
                else_: edge(no, vec![]),
            },
        );
        let before = self.values.clone();
        let carried = self.carried(&before);
        let ty = self.ty(&e.ty);
        let mut join = None;
        for (entry, arm) in [(yes, then_), (no, else_)] {
            self.values = before.clone();
            self.current = Some(entry);
            if let Some(value) = self.expr(arm)? {
                self.reach(&mut join, e.span, arm.span, Some((value, &ty)), &carried);
            }
        }
        Ok(self.enter(join, before, &carried, true))
    }

    /// `a && b` (`and`) or `a || b`: `b` runs only when `a` does not decide.
    fn short_circuit(
        &mut self,
        and: bool,
        e: &'a Expr,
        a: &'a Expr,
        b: &'a Expr,
    ) -> Result<Option<ValueId>> {
        let Some(left) = self.expr(a)? else {
            self.expr(b)?;
            return Ok(None);
        };
        let before = self.values.clone();
        let carried = self.carried(&before);
        let right = self.out.block(b.span, []);
        let params = std::iter::once((e.span, IrTy::Bool))
            .chain(carried.iter().map(|id| (e.span, self.local_ty(*id))))
            .collect::<Vec<_>>();
        let join = self.out.block(e.span, params);
        // The deciding left operand is itself the result.
        let decided = std::iter::once(left)
            .chain(carried.iter().map(|id| before[id]))
            .collect();
        let (then_, else_) = if and {
            (edge(right, vec![]), edge(join, decided))
        } else {
            (edge(join, decided), edge(right, vec![]))
        };
        self.finish(
            e.span,
            Exit::Branch {
                condition: left,
                then_,
                else_,
            },
        );
        self.current = Some(right);
        let mut reached = Some(join);
        if let Some(value) = self.expr(b)? {
            self.reach(
                &mut reached,
                e.span,
                b.span,
                Some((value, &IrTy::Bool)),
                &carried,
            );
        }
        Ok(self.enter(Some(join), before, &carried, true))
    }

    /// The closed type of binding `id`.
    pub(in crate::ir) fn local_ty(&self, id: LocalId) -> IrTy {
        self.locals.get(id).map_or(IrTy::Unit, |l| self.ty(&l.ty))
    }

    /// The `let mut` bindings in scope whose values a join must merge.
    pub(in crate::ir) fn carried(&self, values: &Values) -> Vec<LocalId> {
        values
            .keys()
            .copied()
            .filter(|id| self.locals.get(*id).is_some_and(|l| l.mutable))
            .collect()
    }

    /// Jump from the current block to the join block `join` (made on first
    /// use) with `value` and the current values of `carried`.
    pub(in crate::ir) fn reach(
        &mut self,
        join: &mut Option<BlockId>,
        span: Span,
        at: Span,
        value: Option<(ValueId, &IrTy)>,
        carried: &[LocalId],
    ) {
        if self.current.is_none() {
            return;
        }
        let args = value
            .map(|(v, _)| v)
            .into_iter()
            .chain(carried.iter().map(|id| self.values[id]))
            .collect();
        let target = match *join {
            Some(j) => j,
            None => {
                let params = value
                    .map(|(_, t)| (span, t.clone()))
                    .into_iter()
                    .chain(carried.iter().map(|id| (span, self.local_ty(*id))))
                    .collect::<Vec<_>>();
                let j = self.out.block(span, params);
                *join = Some(j);
                j
            }
        };
        self.finish(at, Exit::Jump(edge(target, args)));
    }

    /// Continue in `join` with the values of `before`, `carried` replaced by
    /// its parameters after the value one when `valued`.
    pub(in crate::ir) fn enter(
        &mut self,
        join: Option<BlockId>,
        before: Values,
        carried: &[LocalId],
        valued: bool,
    ) -> Option<ValueId> {
        self.values = before;
        self.current = join;
        let join = join?;
        let skip = usize::from(valued);
        for (k, id) in carried.iter().enumerate() {
            let p = self.out.param(join, k + skip);
            self.bound.insert(p);
            self.values.insert(*id, p);
        }
        valued.then(|| self.out.param(join, 0))
    }
}
