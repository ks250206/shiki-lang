//! Target-independent typed IR (ADR 0258). Construction does not certify
//! well-formedness. Consumers must verify a complete program before execution
//! (ADR 0261: [`verify`] and the canonical text of [`dump_core`]). Only
//! verified programs reach the Phase 0 VM ([`compile`], ADR 0263).
use shiki_syntax::Span;
use std::collections::BTreeSet;

mod asynchronous;
mod cleanup;
pub mod core;
mod dump;
pub mod hir;
pub mod intrinsic;
mod lower;
mod mono;
pub mod opt;
mod pattern;
pub mod prelude;
pub(crate) mod scientific;

pub use crate::value::{QUANTITY, QUANTITY_F32};
mod run;
pub mod seq;
mod verify;
pub use dump::{CORE_DUMP_HEADER, dump_core, ty as dump_ty};
#[cfg(not(target_family = "wasm"))]
pub(crate) use lower::lower_tests;
pub use lower::{
    CONSOLE, Extensions, lower_checked_to_core, lower_checked_to_core_with, lower_to_core,
    lower_to_hir, lower_to_hir_with, lower_to_hir_with_traits,
};
pub(crate) use mono::measure;
pub use mono::{
    MAX_INSTANCES, MAX_TYPE_DEPTH, MAX_TYPE_SIZE, lower_reachable, lower_reachable_with,
    monomorphize, roots,
};
pub use run::{
    CoreMain, Executable, compile, compile_with_config, has_async_main, prepare_main,
    prepare_main_with_config,
};
#[cfg(not(target_family = "wasm"))]
pub(crate) use verify::successors;
pub use verify::{Declaration, INTERNAL, Verified, Violation, ViolationKind, internal, verify};
pub(crate) use verify::{split_dominators_with, subst};

/// Pure lowering or eligibility failure, before execution has begun.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    pub span: Span,
    pub feature: &'static str,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported feature {} at {:?}", self.feature, self.span)
    }
}

impl std::error::Error for Unsupported {}

macro_rules! indices {
    ($($id:ident),*) => {$(
        #[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
    GroupId,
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
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Program<F> {
    pub source_file_count: usize,
    pub modules: Vec<Named>,
    pub traits: Vec<Named>,
    pub operations: Vec<Operation>,
    pub adts: Vec<Adt>,
    pub functions: Vec<F>,
    /// Ascending and disjoint. Only Stage 2 programs declare groups,
    /// and the JSON of any other program has no such field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
}

/// One closed instance of an effect with several operations, such as
/// `Store[Int]` (ADR 0398). Its operations are `first..first + count`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub item: Named,
    pub first: EffectOpId,
    pub count: usize,
}

impl Group {
    /// The position of `op` in the group, if `op` belongs to it.
    pub fn index(&self, op: EffectOpId) -> Option<usize> {
        op.0.checked_sub(self.first.0).filter(|i| *i < self.count)
    }
}

impl<F> Program<F> {
    /// The group which `op` belongs to.
    pub fn group_of(&self, op: EffectOpId) -> Option<GroupId> {
        let after = self.groups.partition_point(|g| g.first <= op);
        let id = after.checked_sub(1)?;
        self.groups[id].index(op).map(|_| GroupId(id))
    }
}

impl Program<core::Function> {
    /// Where the first provider call is.
    pub fn provider_call(&self) -> Option<Span> {
        use intrinsic::Intrinsic::{DenseExchange, ExactBinary, ProviderCall};
        self.functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
            .find(|i| {
                matches!(
                    i.op,
                    core::Op::Intrinsic(ProviderCall | DenseExchange | ExactBinary, _)
                )
            })
            .map(|i| i.result.span)
    }

    /// The provider domains that the program can call. Inlining can move a
    /// provider literal into user code. Its span still identifies the facade.
    /// Ignore the domain checks of std.wire and unrelated strings in user
    /// code, so that unused providers stay unlinked.
    pub fn provider_domains(&self) -> std::collections::BTreeSet<&str> {
        let facades: std::collections::BTreeSet<_> = self
            .modules
            .iter()
            .filter(|m| m.name.starts_with("std.") && m.name != "std.wire")
            .map(|m| m.span.file)
            .collect();
        self.functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.instructions)
            .filter(|i| facades.contains(&i.result.span.file))
            .filter_map(|i| match &i.op {
                // "pattern" is also an SVG element. Only std.regex
                // supplies this domain to the wire protocol.
                core::Op::Text(domain) if domain == "pattern" => self
                    .modules
                    .iter()
                    .any(|m| m.name == "std.regex" && m.span.file == i.result.span.file)
                    .then_some(domain.as_str()),
                core::Op::Intrinsic(intrinsic::Intrinsic::ExactBinary, _) => Some("exact"),
                core::Op::Text(domain) => Some(domain.as_str()),
                _ => None,
            })
            .filter(|domain| {
                matches!(
                    *domain,
                    "crypto"
                        | "calendar"
                        | "pattern"
                        | "formats"
                        | "compress"
                        | "binary"
                        | "raster"
                        | "exact"
                        | "science"
                        | "unicode"
                )
            })
            .collect()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub item: Named,
    /// Polymorphic host operations have no fixed signature.
    pub signature: Option<(Vec<IrTy>, IrTy)>,
}

impl Operation {
    /// Whether a scoped handler can handle this operation. An operation of the
    /// host has no signature. A C import has one, but always calls the C
    /// function through the policy-checked selector.
    pub fn handleable(&self) -> bool {
        self.signature.is_some() && !self.item.name.starts_with('$')
    }
}

/// The first of the two operations whose handlers the query `Console.route`
/// tells apart: `Console.write` and `Console.collect` (`shapes.CONSOLE_ROUTES`
/// of the compiler). The query is no operation for a handler itself.
pub(crate) fn routed<F>(p: &Program<F>, op: EffectOpId) -> Option<EffectOpId> {
    let first = op.0.checked_sub(2)?;
    let [write, collect, query] = p.operations.get(first..=op.0)? else {
        return None;
    };
    let asks = matches!(&query.signature, Some((params, IrTy::Int)) if params.is_empty());
    (asks
        && query.item.name == CONSOLE_ROUTE
        && write.item.name == "Console.write"
        && collect.item.name == "Console.collect"
        && write.handleable()
        && collect.handleable())
    .then_some(EffectOpId(first))
}

pub(crate) const CONSOLE_ROUTE: &str = "Console.route";

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub span: Span,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Adt {
    pub module: ModuleId,
    pub item: Named,
    pub params: Vec<Named>,
    pub shape: Shape,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub affine: bool,
    /// Tags with named fields, including empty record variants. Absent in
    /// legacy Core, which represents these as a single record payload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_variants: Vec<usize>,
}

impl Adt {
    /// Reserved types can carry runtime state absent from their Core fields.
    /// In particular, rebuilding an @host handle from its Int loses the owner.
    pub(crate) fn has_reserved_name(&self) -> bool {
        // The package frontend qualifies user types in the root module as @::T.
        let name = &self.item.name;
        name.strip_prefix("@::")
            .unwrap_or(name)
            .starts_with(['@', '$', '<'])
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub enum Shape {
    Record(Vec<Field>),
    Enum(Vec<(Named, Vec<Field>)>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Field {
    pub item: Named,
    pub ty: IrTy,
}

/// Structural equality after resolution. Parameters are scoped to the
/// enclosing declaration. Core instances must be closed. The order is
/// structural too, so instance keys sort the same on every run (ADR 0265).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrTy {
    Unit,
    Never,
    Int,
    Bool,
    String,
    /// IEEE 754 binary64 and Unicode scalar values (ADR 0288).
    F64,
    Char,
    Param(TypeParamId),
    Adt(AdtId, Vec<IrTy>),
    Dyn(TraitId, Vec<IrTy>),
    Array(Box<IrTy>),
    Slice(Box<IrTy>),
    StrView,
    Function(Vec<IrTy>, Box<IrTy>, Effects),
    Environment(FnId),
    Tensor(String, Vec<usize>),
    Octets,
    /// Rounded binary32, carried in a binary64 register (wire tag 17).
    F32,
}

/// Concrete capabilities in stable order plus the optional rank-one tail.
/// An empty row alone proves neither termination nor freedom from traps.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord,
)]
pub struct Effects {
    pub operations: BTreeSet<EffectOpId>,
    pub tail: Option<RowParamId>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub item: Named,
    pub ty: IrTy,
    pub local: bool,
}

/// Available before body lowering, including for declarations without bodies.
/// Core entry parameters must match params in count and type, in order.
/// No edge may target entry, including a self-tail call (use a loop header).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Signature {
    pub module: ModuleId,
    pub item: Named,
    pub params: Vec<Param>,
    pub result: IrTy,
    pub effects: Effects,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Literal {
    Unit,
    Int(i64),
    Bool(bool),
    /// The bits of an `F64`, so that literals compare and print exactly.
    F64(u64),
    Char(char),
}
