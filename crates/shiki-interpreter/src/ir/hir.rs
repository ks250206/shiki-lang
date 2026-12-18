//! Structured checked bodies. Each binding has a unique function-local ID.
use super::*;

#[derive(Debug)]
pub struct Function {
    pub signature: Signature,
    pub type_params: Vec<Named>,
    pub row_params: Vec<Named>,
    pub obligations: Vec<Obligation>,
    pub scopes: Vec<Scope>,
    pub locals: Locals,
    pub params: Vec<LocalId>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Expr,
}

/// Collect bindings while building the body, before a Function exists.
#[derive(Debug, Default)]
pub struct Locals(Vec<Local>);

impl Locals {
    pub fn get(&self, id: LocalId) -> Option<&Local> {
        self.0.get(id.0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (LocalId, &Local)> {
        self.0
            .iter()
            .enumerate()
            .map(|(i, local)| (LocalId(i), local))
    }

    /// Append even when an outer binding has the same spelling.
    pub fn bind(&mut self, local: Local) -> LocalId {
        let id = LocalId(self.0.len());
        self.0.push(local);
        id
    }
}

#[derive(Debug)]
pub struct Obligation {
    pub span: Span,
    pub trait_id: TraitId,
    pub receiver: IrTy,
    pub arguments: Vec<IrTy>,
}

#[derive(Debug)]
pub struct Scope {
    pub span: Span,
    pub parent: Option<ScopeId>,
}

#[derive(Debug)]
pub struct Local {
    pub item: Named,
    pub ty: IrTy,
    pub scope: ScopeId,
    pub local: bool,
    pub affine: bool,
}

#[derive(Debug)]
pub struct Expr {
    pub span: Span,
    pub ty: IrTy,
    /// Sorted, deduplicated union of borrow origins across incoming paths.
    pub origins: Vec<LocalId>,
    pub kind: ExprKind,
}

impl Expr {
    pub fn new(span: Span, ty: IrTy, kind: ExprKind) -> Self {
        Self {
            span,
            ty,
            origins: Vec::new(),
            kind,
        }
    }
}

#[derive(Debug)]
pub enum ExprKind {
    Literal(Literal),
    Read(LocalId),
    ResultValue,
    CheckedAdd(Box<Expr>, Box<Expr>),
    If {
        condition: Box<Expr>,
        then_: Box<Expr>,
        else_: Box<Expr>,
    },
    Block(ScopeId, Vec<Statement>, Box<Expr>),
    Return(Box<Expr>),
    Call {
        target: Dispatch,
        types: Vec<IrTy>,
        args: Vec<Expr>,
        effects: Effects,
    },
    Match(Box<Expr>, Vec<Arm>),
    Closure(FnId, Vec<LocalId>),
    Perform(EffectOpId, Vec<Expr>),
}

#[derive(Debug)]
pub enum Dispatch {
    Direct(FnId),
    Static {
        obligation: Obligation,
        method: FnId,
    },
    Dyn {
        trait_id: TraitId,
        method: FnId,
    },
    Closure(Box<Expr>),
}

#[derive(Debug)]
pub struct Statement {
    pub span: Span,
    pub kind: StatementKind,
}

#[derive(Debug)]
pub enum StatementKind {
    Let(Pattern, Expr),
    Eval(Expr),
    Defer(Expr),
    ErrDefer(Expr),
}

#[derive(Debug)]
pub struct Arm {
    pub span: Span,
    pub scope: ScopeId,
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug)]
pub struct Pattern {
    pub span: Span,
    pub ty: IrTy,
    pub kind: PatternKind,
}

#[derive(Debug)]
pub enum PatternKind {
    Wildcard,
    Bind(LocalId),
    Literal(Literal),
    Variant(VariantId, Vec<Pattern>),
    Prefix(String, Box<Pattern>),
}
