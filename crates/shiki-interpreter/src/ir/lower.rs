//! Pure, whole-program lowering of the basic subset (ADR 0260).
use super::*;
use crate::{Checked, Ty};
use hir::{Expr, ExprKind as H};
use shiki_syntax as ast;
use std::collections::HashMap;

mod cfg;
pub use cfg::lower_to_core;

type Result<T> = std::result::Result<T, Unsupported>;

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

/// Run both lowering stages without executing or verifying the result.
pub fn lower_checked_to_core(checked: &Checked<'_>) -> Result<Program<core::Function>> {
    lower_to_core(&lower_to_hir(checked)?)
}

fn named(n: &ast::Name) -> Named {
    Named {
        name: n.text.clone(),
        span: n.span,
    }
}

fn basic_ty(t: &Ty, span: Span) -> Result<IrTy> {
    match t {
        Ty::Unit => Ok(IrTy::Unit),
        Ty::Int => Ok(IrTy::Int),
        Ty::Bool => Ok(IrTy::Bool),
        _ => Err(unsupported(span, "type")),
    }
}

/// Resolve the entire checked program into the basic HIR subset.
pub fn lower_to_hir(checked: &Checked<'_>) -> Result<Program<hir::Function>> {
    let p = checked.program;
    macro_rules! reject {
        ($($field:ident.$name:ident),*) => {
            $(
                if let Some(item) = p.$field.first() {
                    return Err(unsupported(item.$name.span, stringify!($field)));
                }
            )*
        };
    }
    reject!(
        imports.alias,
        aliases.name,
        traits.name,
        templates.name,
        impls.target,
        operations.name,
        proofs.name,
        structs.name,
        enums.name,
        consts.name
    );
    if let Some(m) = p.expansions.first() {
        return Err(unsupported(m.call, "macro"));
    }
    let module_name = |f: &ast::Function| {
        f.name
            .text
            .rsplit_once("::")
            .map(|(m, _)| m.to_owned())
            .unwrap_or_else(|| p.module.clone().unwrap_or_else(|| "main".into()))
    };
    let mut ids = HashMap::new();
    let mut modules = std::collections::BTreeMap::new();
    for (i, f) in p.functions.iter().enumerate() {
        let s = f.name.span;
        ids.insert(s, FnId(i));
        modules.entry(module_name(f)).or_insert(s);
    }
    let source_file_count = p
        .file_packages
        .keys()
        .copied()
        .chain(p.functions.iter().map(|f| f.name.span.file))
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let mut module_ids = HashMap::new();
    let modules = modules
        .into_iter()
        .enumerate()
        .map(|(i, (name, span))| {
            module_ids.insert(name.clone(), ModuleId(i));
            Named { name, span }
        })
        .collect();
    let functions = p
        .functions
        .iter()
        .map(|f| {
            let b = Builder {
                checked,
                ids: &ids,
                bindings: HashMap::new(),
                locals: hir::Locals::default(),
                scopes: vec![],
            };
            b.function(f, module_ids[&module_name(f)])
        })
        .collect::<Result<_>>()?;
    Ok(Program {
        source_file_count,
        modules,
        functions,
        traits: vec![],
        operations: vec![],
        adts: vec![],
    })
}

struct Builder<'a> {
    checked: &'a Checked<'a>,
    ids: &'a HashMap<Span, FnId>,
    // Definition spans distinguish shadowed names even after leaving a block.
    bindings: HashMap<Span, LocalId>,
    locals: hir::Locals,
    scopes: Vec<hir::Scope>,
}

impl Builder<'_> {
    fn bind(&mut self, n: &ast::Name, ty: IrTy, scope: ScopeId) -> LocalId {
        let id = self.locals.bind(hir::Local {
            item: named(n),
            ty,
            scope,
            local: false,
            affine: false,
        });
        self.bindings.insert(n.span, id);
        id
    }

    fn function(mut self, f: &ast::Function, module: ModuleId) -> Result<hir::Function> {
        let span = f.name.span;
        if let Some(t) = f.generics.first() {
            return Err(unsupported(t.name.span, "generic"));
        }
        if let Some(e) = f
            .requires
            .iter()
            .chain(&f.ensures)
            .chain(&f.decreases)
            .next()
        {
            return Err(unsupported(e.span, "contract"));
        }
        if !f.effects.is_empty() || f.effects.async_callback {
            return Err(unsupported(span, "effects"));
        }
        if f.test
            || f.testing.is_some()
            || f.ghost
            || f.lemma
            || f.asynchronous
            || f.extern_c
            || f.generator
            || f.no_alloc
            || !f.bounds.is_empty()
            || !f.equations.is_empty()
            || !f.local_params.is_empty()
        {
            return Err(unsupported(span, "function modifiers"));
        }
        let Some(Ty::Function(inputs, output, _)) = self.checked.type_at(span) else {
            return Err(unsupported(span, "signature"));
        };
        self.scopes.push(hir::Scope {
            span: f.body.span,
            parent: None,
        });
        let mut params = vec![];
        let mut formals = vec![];
        for ((n, annotation), t) in f.params.iter().zip(inputs) {
            let ty = basic_ty(t, annotation.span().unwrap_or(n.span))?;
            params.push(self.bind(n, ty.clone(), ScopeId(0)));
            formals.push(Param {
                item: named(n),
                ty,
                local: false,
            });
        }
        let result = basic_ty(
            output,
            f.result.as_ref().and_then(ast::Type::span).unwrap_or(span),
        )?;
        let body = self.expr(&f.body, ScopeId(0))?;
        Ok(hir::Function {
            signature: Signature {
                module,
                item: named(&f.name),
                params: formals,
                result,
                effects: Effects::default(),
            },
            params,
            body,
            locals: self.locals,
            scopes: self.scopes,
            type_params: vec![],
            row_params: vec![],
            obligations: vec![],
            requires: vec![],
            ensures: vec![],
        })
    }

    fn statement(&mut self, s: &ast::Statement, scope: ScopeId) -> Result<hir::Statement> {
        use ast::Statement::*;
        use hir::StatementKind as S;
        let (span, kind) = match s {
            Let {
                mutable: false,
                local: false,
                name,
                value,
                ..
            } => {
                let init = self.expr(value, scope)?;
                let id = self.bind(name, init.ty.clone(), scope);
                let pat = hir::Pattern {
                    span: name.span,
                    ty: init.ty.clone(),
                    kind: hir::PatternKind::Bind(id),
                };
                (
                    Span {
                        end: value.span.end,
                        ..name.span
                    },
                    S::Let(pat, init),
                )
            }
            Discard(e) => (e.span, S::Eval(self.expr(e, scope)?)),
            Let { name, .. } | Assign(name, ..) => {
                return Err(unsupported(name.span, "mutable or local binding"));
            }
            Bind(p, ..) => return Err(unsupported(p.span, "pattern")),
            Assert(e) => return Err(unsupported(e.span, "assert")),
        };
        Ok(hir::Statement { span, kind })
    }

    fn expr(&mut self, e: &ast::Expr, scope: ScopeId) -> Result<Expr> {
        use ast::{ExprKind as A, Literal as L};
        let span = e.span;
        let unit = || Box::new(Expr::new(span, IrTy::Unit, H::Literal(Literal::Unit)));
        // Rewrites are keyed by original node address; only folded literals
        // need no further resolution of synthetic children.
        let node = match self.checked.rewrite(e) {
            Some(r) if matches!(r.kind, A::Lit(_)) => r,
            Some(_) => return Err(unsupported(span, "rewrite")),
            None => e,
        };
        let kind = match &node.kind {
            A::Lit(L::Unit) => H::Literal(Literal::Unit),
            A::Lit(L::Int(i)) => H::Literal(Literal::Int(*i)),
            A::Lit(L::Bool(b)) => H::Literal(Literal::Bool(*b)),
            A::Var(n) => match self.checked.definition(n.span) {
                Some(d) => H::Read(
                    *self
                        .bindings
                        .get(&d)
                        .ok_or(unsupported(span, "non-local read"))?,
                ),
                None if n.text == "Int.MAX" => H::Literal(Literal::Int(i64::MAX)),
                None if n.text == "Int.MIN" => H::Literal(Literal::Int(i64::MIN)),
                _ => return Err(unsupported(span, "variable")),
            },
            A::Binary(op, a, b) if op == "+" => {
                let a = self.expr(a, scope)?;
                let b = self.expr(b, scope)?;
                if a.ty != IrTy::Int || b.ty != IrTy::Int {
                    return Err(unsupported(span, "non-integer addition"));
                }
                H::CheckedAdd(Box::new(a), Box::new(b))
            }
            A::Block(ss, tail) => {
                let child = ScopeId(self.scopes.len());
                self.scopes.push(hir::Scope {
                    parent: Some(scope),
                    span,
                });
                let statements = ss
                    .iter()
                    .map(|s| self.statement(s, child))
                    .collect::<Result<_>>()?;
                let tail = match tail {
                    Some(t) => Box::new(self.expr(t, child)?),
                    None => unit(),
                };
                H::Block(child, statements, tail)
            }
            A::If(c, t, f) => H::If {
                condition: Box::new(self.expr(c, scope)?),
                then_: Box::new(self.expr(t, scope)?),
                else_: match f {
                    Some(f) => Box::new(self.expr(f, scope)?),
                    None => unit(),
                },
            },
            A::Return(v) => H::Return(match v {
                Some(v) => Box::new(self.expr(v, scope)?),
                None => unit(),
            }),
            A::Call(n, args) if n.type_args.is_empty() => {
                let id = self
                    .checked
                    .definition(n.span)
                    .and_then(|s| self.ids.get(&s))
                    .ok_or(unsupported(span, "indirect or builtin call"))?;
                H::Call {
                    target: hir::Dispatch::Direct(*id),
                    args: args
                        .iter()
                        .map(|a| self.expr(a, scope))
                        .collect::<Result<_>>()?,
                    types: vec![],
                    effects: Effects::default(),
                }
            }
            A::Unary(op, _) if op == "defer" => return Err(unsupported(span, "defer")),
            A::Unary(op, _) if op == "errdefer" => return Err(unsupported(span, "errdefer")),
            _ => return Err(unsupported(span, "expression")),
        };
        let t = self
            .checked
            .type_at(span)
            .ok_or(unsupported(span, "missing checked type"))?;
        let ty = if *t == Ty::Never {
            IrTy::Never
        } else {
            basic_ty(t, span)?
        };
        Ok(Expr::new(span, ty, kind))
    }
}
