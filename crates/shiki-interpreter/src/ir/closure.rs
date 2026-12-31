//! Closure conversion (ADR 0267). Resolve checked definition spans through
//! one frame at a time, so even a grandparent read initializes every link.
use super::*;

pub(super) enum Source<'a> {
    Lambda(&'a ast::Closure),
    Item(FnId),
    Operation(EffectOpId),
}

pub(super) trait Lookup {
    fn resolve(&mut self, def: Span) -> Result<(LocalId, IrTy)>;
}

#[derive(Default)]
pub(super) struct Frame<'a> {
    pub(super) bindings: HashMap<Span, LocalId>,
    pub(super) locals: hir::Locals,
    parent: Option<&'a mut dyn Lookup>,
    // (parent source, child destination), appended on first lexical use.
    captures: Vec<(LocalId, LocalId)>,
}

impl Frame<'_> {
    /// Whether `id` is this frame's copy of an enclosing binding.
    pub(super) fn is_capture(&self, id: LocalId) -> bool {
        self.captures.iter().any(|&(_, c)| c == id)
    }
}

impl Lookup for Frame<'_> {
    fn resolve(&mut self, def: Span) -> Result<(LocalId, IrTy)> {
        if let Some(&id) = self.bindings.get(&def) {
            return Ok((id, self.locals.get(id).unwrap().ty.clone()));
        }
        let (src, ty) = self
            .parent
            .as_mut()
            .ok_or(unsupported(def, "non-local read"))?
            .resolve(def)?;
        let id = self.locals.bind(hir::Local {
            item: Named {
                name: format!("$capture{}", self.captures.len()),
                span: def,
            },
            ty: ty.clone(),
            scope: ScopeId(0),
            local: false,
            affine: false,
            mutable: false,
        });
        self.bindings.insert(def, id);
        self.captures.push((src, id));
        Ok((id, ty))
    }
}

impl Builder<'_, '_> {
    /// Call a closure value, coercing each argument into its parameter.
    pub(super) fn call(
        &mut self,
        target: hir::Dispatch,
        args: &[ast::Expr],
        scope: ScopeId,
    ) -> Result<H> {
        let (params, effects) = match &target {
            hir::Dispatch::Closure(c) => match &c.ty {
                IrTy::Function(ps, _, row) if ps.len() == args.len() => (ps.clone(), row.clone()),
                _ => return Err(unsupported(c.span, "closure call")),
            },
            _ => return Err(unsupported(Span::default(), "dispatch")),
        };
        Ok(H::Call {
            target,
            args: self.args(args, &params, scope)?,
            types: vec![],
            effects,
        })
    }

    pub(super) fn lift(&mut self, span: Span, source: Source<'_>) -> Result<H> {
        let t = self
            .checked
            .type_at(span)
            .ok_or(unsupported(span, "closure type"))?;
        self.lift_typed(span, source, self.ty(t, span)?, false, vec![])
    }

    pub(super) fn lift_worker(&mut self, span: Span, c: &ast::Closure, ty: IrTy) -> Result<H> {
        self.lift_typed(span, Source::Lambda(c), ty, true, vec![])
    }

    pub(super) fn lift_job(
        &mut self,
        span: Span,
        id: FnId,
        ty: IrTy,
        types: Vec<IrTy>,
    ) -> Result<H> {
        self.lift_typed(span, Source::Item(id), ty, false, types)
    }

    fn lift_typed(
        &mut self,
        span: Span,
        source: Source<'_>,
        ty: IrTy,
        worker: bool,
        types: Vec<IrTy>,
    ) -> Result<H> {
        let IrTy::Function(inputs, result, effects) = ty else {
            return Err(unsupported(span, "closure signature"));
        };
        // A generic function value would need its own type arguments.
        if let Source::Item(target) = source
            && let Some(e) = &self.headers[target.0].error
        {
            return Err(e.clone());
        }
        if let Source::Item(target) = source
            && self.headers[target.0].type_params.len() != types.len()
        {
            return Err(unsupported(span, "generic function item"));
        }
        // Reserve before descent: top-level IDs stay fixed, lifted IDs are preorder.
        if let Source::Item(target) = source
            && types.is_empty()
            && let Some(&id) = self.allocation.thunks.get(&target)
        {
            return Ok(H::Closure(id, vec![]));
        }
        let slot = self.allocation.lifted.len();
        let id = self.allocation.reserve();
        self.allocation.lifted.push(None);
        let kind = match source {
            Source::Lambda(_) => core::LiftedKind::Lambda,
            Source::Operation(_) => core::LiftedKind::FunctionItem,
            Source::Item(target) => {
                if types.is_empty() {
                    self.allocation.thunks.insert(target, id);
                }
                core::LiftedKind::FunctionItem
            }
        };
        // A lambda shares the enclosing type parameters and bounds, so it is
        // specialized with its enclosing instance (ADR 0265, ADR 0267). A
        // job for a generic callee can also refer to the enclosing parameters.
        let generic = matches!(source, Source::Lambda(_)) || !types.is_empty();
        let header = Header {
            name: "<closure>".into(),
            type_params: if generic {
                self.header.type_params.clone()
            } else {
                vec![]
            },
            obligations: if generic {
                copy_obligations(&self.header.obligations)
            } else {
                vec![]
            },
            params: inputs.clone(),
            result: (*result).clone(),
            effects: effects.clone(),
            error: None,
        };
        let mut child = Builder {
            checked: self.checked,
            extensions: self.extensions,
            ids: self.ids,
            prelude: self.prelude,
            headers: self.headers,
            traits: self.traits,
            trait_ids: self.trait_ids,
            header: &header,
            module: self.module,
            allocation: self.allocation,
            frame: Frame {
                parent: Some(&mut self.frame),
                ..Default::default()
            },
            scopes: vec![hir::Scope { span, parent: None }],
            origins: Default::default(),
            adts: self.adts,
            operations: self.operations,
            // A closure body cannot leave an enclosing loop.
            loops: vec![],
            next_loop: 0,
            ensures: false,
        };
        let mut params = vec![];
        let mut formals = vec![];
        for (i, ty) in std::iter::once(IrTy::Environment(id))
            .chain(inputs)
            .enumerate()
        {
            let item = match (&source, i) {
                (_, 0) => Named {
                    name: "$env".into(),
                    span,
                },
                (Source::Lambda(c), _) => named(&c.params[i - 1].0),
                _ => Named {
                    name: format!("$arg{i}"),
                    span,
                },
            };
            let local = child.frame.locals.bind(hir::Local {
                item: item.clone(),
                ty: ty.clone(),
                scope: ScopeId(0),
                local: false,
                affine: false,
                mutable: false,
            });
            if i > 0 && matches!(source, Source::Lambda(_)) {
                child.frame.bindings.insert(item.span, local);
            }
            params.push(local);
            formals.push(Param {
                item,
                ty,
                local: false,
            });
        }
        let body = match source {
            Source::Lambda(c) if worker => {
                let (bindings, task) =
                    crate::worker_body(c).ok_or(unsupported(span, "Task.all worker"))?;
                let statements = bindings
                    .iter()
                    .map(|s| child.statement(s, ScopeId(0)))
                    .collect::<Result<Vec<_>>>()?;
                let job = child.js_job(task, ScopeId(0))?;
                Expr::new(
                    span,
                    job.ty.clone(),
                    H::Block(ScopeId(0), statements, Box::new(job)),
                )
            }
            Source::Lambda(c) => coerce(child.expr(&c.body, ScopeId(0))?, &result),
            Source::Item(_) | Source::Operation(_) => {
                let args = params
                    .iter()
                    .zip(&formals)
                    .skip(1)
                    .map(|(&v, p)| Expr::new(span, p.ty.clone(), H::Read(v)))
                    .collect();
                let op = match source {
                    Source::Operation(id) => H::Perform(id, args),
                    Source::Item(f) => H::Call {
                        target: hir::Dispatch::Direct(f),
                        types,
                        effects: effects.clone(),
                        args,
                    },
                    Source::Lambda(_) => unreachable!(),
                };
                Expr::new(span, (*result).clone(), op)
            }
        };
        let (sources, captures) = child.frame.captures.into_iter().unzip();
        child.allocation.lifted[slot] = Some(hir::Function {
            lifted: Some(kind),
            signature: Signature {
                module: self.module,
                item: Named {
                    name: match source {
                        Source::Lambda(_) => "<closure>",
                        Source::Item(_) | Source::Operation(_) => "<function item>",
                    }
                    .into(),
                    span,
                },
                params: formals,
                result: *result,
                effects,
            },
            params,
            captures,
            body,
            locals: child.frame.locals,
            scopes: child.scopes,
            type_params: header.type_params.clone(),
            row_params: vec![],
            obligations: copy_obligations(&header.obligations),
            requires: vec![],
            ensures: vec![],
        });
        Ok(H::Closure(id, sources))
    }
}
