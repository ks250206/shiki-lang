//! Verification boundary. The structural checks themselves belong to #462.
use super::{BlockId, FnId, Program, Span, ValueId, core};

/// Immutable evidence consumed by the VM and code generators.
#[derive(Debug)]
pub struct Verified<'a>(&'a Program<core::Function>);

impl<'a> Verified<'a> {
    /// Reserved for ir::verify after all checks succeed.
    #[allow(dead_code)] // #462
    pub(crate) fn new_checked(program: &'a Program<core::Function>) -> Self {
        Self(program)
    }

    pub fn program(&self) -> &'a Program<core::Function> {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub function: FnId,
    pub block: Option<BlockId>,
    /// None for declarations and parameters, instructions.len() for the exit.
    pub instruction_index: Option<usize>,
    pub value: Option<ValueId>,
    pub span: Span,
    pub kind: ViolationKind,
}

impl Violation {
    /// Stable sort in source traversal order for ties.
    pub fn sort_key(&self) -> (FnId, Option<BlockId>, Option<usize>) {
        (self.function, self.block, self.instruction_index)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ViolationKind {
    EntrySignatureMismatch,
    EdgeToEntry,
    MissingTerminator,
    UndefinedValue,
}
