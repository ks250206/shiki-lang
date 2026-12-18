use super::super::core::{Callee, Edge, Exit, Function, Op};
use super::*;

/// Make control flow and evaluation order explicit for the basic HIR subset.
pub fn lower_to_core(p: &Program<hir::Function>) -> Result<Program<Function>> {
    if let Some(item) = p
        .traits
        .iter()
        .chain(&p.operations)
        .chain(p.adts.iter().map(|a| &a.item))
        .next()
    {
        return Err(unsupported(item.span, "declaration"));
    }
    let functions = p
        .functions
        .iter()
        .map(lower_function)
        .collect::<Result<_>>()?;
    Ok(Program {
        source_file_count: p.source_file_count,
        modules: p.modules.clone(),
        functions,
        traits: vec![],
        operations: vec![],
        adts: vec![],
    })
}

fn basic(t: &IrTy) -> bool {
    matches!(t, IrTy::Int | IrTy::Bool | IrTy::Unit)
}

fn lower_function(f: &hir::Function) -> Result<Function> {
    let sig = &f.signature;
    if let Some(e) = f.requires.iter().chain(&f.ensures).next() {
        return Err(unsupported(e.span, "contract"));
    }
    if !f.type_params.is_empty()
        || !f.row_params.is_empty()
        || !f.obligations.is_empty()
        || sig.effects != Effects::default()
        || !basic(&sig.result)
        || sig.params.len() != f.params.len()
    {
        return Err(unsupported(sig.item.span, "signature"));
    }
    for param in &sig.params {
        if param.local || !basic(&param.ty) {
            return Err(unsupported(param.item.span, "parameter"));
        }
    }
    for (_, l) in f.locals.iter() {
        if l.local || l.affine || !basic(&l.ty) {
            return Err(unsupported(l.item.span, "local"));
        }
    }
    let mut out = Function::new(sig.clone());
    let entry = out.block(
        f.body.span,
        sig.params.iter().map(|p| (p.item.span, p.ty.clone())),
    );
    let values = f
        .params
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, out.param(entry, i)))
        .collect();
    let mut b = Builder {
        out,
        values,
        bound: BTreeSet::new(),
        current: Some(entry),
    };
    b.bound.extend(b.values.values().copied());
    if let Some(value) = b.expr(&f.body)? {
        b.finish(f.body.span, Exit::Return(value));
    }
    Ok(b.out)
}

struct Builder {
    out: Function,
    values: std::collections::BTreeMap<LocalId, ValueId>,
    bound: BTreeSet<ValueId>,
    // None after return. Still visit dead syntax to reject unsupported HIR.
    current: Option<BlockId>,
}

fn edge(target: BlockId, args: Vec<ValueId>) -> Edge {
    Edge { target, args }
}

impl Builder {
    fn finish(&mut self, span: Span, exit: Exit) {
        if let Some(block) = self.current.take() {
            self.out.finish(block, span, exit)
        }
    }

    fn expr(&mut self, e: &Expr) -> Result<Option<ValueId>> {
        let span = e.span;
        if (!basic(&e.ty) && e.ty != IrTy::Never) || !e.origins.is_empty() {
            return Err(unsupported(span, "expression type"));
        }
        let op = match &e.kind {
            H::Literal(l) => Op::Literal(*l),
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
            H::Call {
                target: hir::Dispatch::Direct(id),
                types,
                args,
                effects,
            } if types.is_empty() && *effects == Effects::default() => {
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.extend(self.expr(a)?);
                }
                Op::Call {
                    target: Callee::Direct(*id),
                    args: values,
                    effects: Effects::default(),
                }
            }
            H::Return(x) => {
                if let Some(value) = self.expr(x)? {
                    self.finish(span, Exit::Return(value));
                }
                return Ok(None);
            }
            H::Block(_, ss, tail) => {
                use hir::StatementKind as S;
                for s in ss {
                    match &s.kind {
                        S::Let(p, x) => {
                            let hir::PatternKind::Bind(id) = p.kind else {
                                return Err(unsupported(p.span, "pattern"));
                            };
                            if !basic(&p.ty) {
                                return Err(unsupported(p.span, "pattern type"));
                            }
                            let Some(mut value) = self.expr(x)? else {
                                continue;
                            };
                            // A read can alias an existing binding. Give the new
                            // name a distinct definition without inventing a copy op.
                            if self.bound.contains(&value) {
                                let next = self.out.block(p.span, [(p.span, p.ty.clone())]);
                                self.finish(x.span, Exit::Jump(edge(next, vec![value])));
                                self.current = Some(next);
                                value = self.out.param(next, 0);
                            }
                            self.bound.insert(value);
                            self.values.insert(id, value);
                        }
                        S::Eval(x) => {
                            self.expr(x)?;
                        }
                        _ => return Err(unsupported(s.span, "defer")),
                    }
                }
                return self.expr(tail);
            }
            H::If {
                condition,
                then_,
                else_,
            } => return self.branch(e, condition, then_, else_),
            _ => return Err(unsupported(span, "HIR expression")),
        };
        Ok(self
            .current
            .map(|block| self.out.emit(block, span, e.ty.clone(), op)))
    }

    fn branch(
        &mut self,
        e: &Expr,
        condition: &Expr,
        then_: &Expr,
        else_: &Expr,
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
        let mut join = None;
        for (entry, arm) in [(yes, then_), (no, else_)] {
            self.current = Some(entry);
            if let Some(value) = self.expr(arm)? {
                let target =
                    *join.get_or_insert_with(|| self.out.block(e.span, [(e.span, e.ty.clone())]));
                self.finish(arm.span, Exit::Jump(edge(target, vec![value])));
            }
        }
        self.current = join;
        Ok(join.map(|id| self.out.param(id, 0)))
    }
}
