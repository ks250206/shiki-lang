//! Target-independent typed IR (ADR 0258). Construction does not certify
//! well-formedness. Consumers must verify a complete program before execution.
use shiki_syntax::Span;
use std::collections::BTreeSet;

pub mod core;
pub mod hir;

macro_rules! indices {
    ($($id:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $id(pub usize);
    )*};
}
indices!(
    ModuleId,
    FnId,
    AdtId,
    VariantId,
    FieldId,
    EffectOpId,
    TraitId,
    TypeParamId,
    RowParamId,
    LocalId,
    ScopeId,
    BlockId,
    ValueId
);

/// File numbers in spans index the original source table. All other
/// declaration IDs index the corresponding vector in declaration order.
#[derive(Debug)]
pub struct Program<F> {
    pub modules: Vec<Named>,
    pub traits: Vec<Named>,
    pub operations: Vec<Named>,
    pub adts: Vec<Adt>,
    pub functions: Vec<F>,
}

#[derive(Debug)]
pub struct Named {
    pub name: String,
    pub span: Span,
}

#[derive(Debug)]
pub struct Adt {
    pub module: ModuleId,
    pub item: Named,
    pub params: Vec<Named>,
    pub shape: Shape,
}

#[derive(Debug)]
pub enum Shape {
    Record(Vec<Field>),
    Enum(Vec<(Named, Vec<Field>)>),
}

#[derive(Debug)]
pub struct Field {
    pub item: Named,
    pub ty: IrTy,
}

/// Structural equality after resolution. Parameters are scoped to the
/// enclosing declaration. Core instances must be closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrTy {
    Unit,
    Never,
    Int,
    Bool,
    String,
    Param(TypeParamId),
    Adt(AdtId, Vec<IrTy>),
    Dyn(TraitId, Vec<IrTy>),
    Array(Box<IrTy>),
    Slice(Box<IrTy>),
    StrView,
    Function(Vec<IrTy>, Box<IrTy>, Effects),
    Environment(FnId),
}

/// Concrete capabilities in stable order plus the optional rank-one tail.
/// An empty row alone proves neither termination nor freedom from traps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub operations: BTreeSet<EffectOpId>,
    pub tail: Option<RowParamId>,
}

#[derive(Debug)]
pub struct Signature {
    pub module: ModuleId,
    pub item: Named,
    pub result: IrTy,
    pub effects: Effects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Literal {
    Unit,
    Int(i64),
    Bool(bool),
}
