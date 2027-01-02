//! Core verifier (ADR 0258, ADR 0261). Declarations (modules, traits,
//! operations, ADTs) are checked first. Per function, one pass registers
//! every definition, a second checks uses, types, edges and exits. Dominance is required only
//! in blocks reachable from entry; every other check covers all blocks.
use super::core::{self, BasicBlock, Callee, Edge, Exit, Op};
use super::{
    Adt, AdtId, BlockId, CONSOLE_ROUTE, EffectOpId, Effects, FieldId, FnId, GroupId, IrTy, Literal,
    ModuleId, Named, Program, Shape, Span, TraitId, TypeParamId, Unsupported, ValueId, VariantId,
};
use crate::ir::opt::refusal::Report;
use shiki_syntax::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

/// Immutable evidence consumed by the VM and code generators.
#[derive(Debug)]
pub struct Verified<'a> {
    program: &'a Program<core::Function>,
    /// What the optimizer refused in this program, for the code generator.
    report: Option<Box<Report>>,
}

/// The fields are private to this module: [`verify`] is the only constructor.
impl<'a> Verified<'a> {
    pub fn program(&self) -> &'a Program<core::Function> {
        self.program
    }

    pub(crate) fn report(&self) -> Option<Box<Report>> {
        self.report.clone()
    }

    pub(crate) fn with_report(self, report: Option<Box<Report>>) -> Self {
        Self { report, ..self }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// None for a top-level declaration (see `declaration`).
    pub function: Option<FnId>,
    /// The module, trait, operation or ADT at fault when `function` is None.
    pub declaration: Option<Declaration>,
    pub block: Option<BlockId>,
    /// None for declarations and parameters, instructions.len() for the exit.
    pub instruction_index: Option<usize>,
    pub value: Option<ValueId>,
    pub span: Span,
    pub kind: ViolationKind,
}

impl Violation {
    /// Declarations sort before functions (None < Some), in declaration
    /// order; ties keep check order (the sort is stable).
    #[allow(clippy::type_complexity)]
    pub fn sort_key(
        &self,
    ) -> (
        Option<FnId>,
        Option<Declaration>,
        Option<BlockId>,
        Option<usize>,
    ) {
        (
            self.function,
            self.declaration,
            self.block,
            self.instruction_index,
        )
    }
}

/// The diagnostic code of an internal compiler error. It is final: another
/// pipeline would only hide it.
pub const INTERNAL: &str = "SHK-B006";

/// The report of a program that a compiler stage generated and `verify`
/// rejected. It keeps what the verifier knows about the first violation.
pub fn internal(errors: &[Violation]) -> Diagnostic {
    let Some(v) = errors.first() else {
        return bug(Span::default(), "Core", "no violation");
    };
    let mut detail = format!("{:?}", v.kind);
    if let Some(f) = v.function {
        detail += &format!(" in function {}", f.0);
    }
    if let Some(d) = v.declaration {
        detail += &format!(" in {d:?}");
    }
    if let Some(b) = v.block {
        detail += &format!(", block {}", b.0);
    }
    if let Some(i) = v.instruction_index {
        detail += &format!(", instruction {i}");
    }
    if let Some(value) = v.value {
        detail += &format!(", value {}", value.0);
    }
    if !v.span.is_synthetic() {
        detail += &format!(
            " at file {} bytes {}..{}",
            v.span.file, v.span.start, v.span.end
        );
    }
    if errors.len() > 1 {
        detail += &format!("; {} more", errors.len() - 1);
    }
    bug(v.span, "Core", &detail)
}

fn bug(span: Span, form: &str, detail: &str) -> Diagnostic {
    let span = if span.is_synthetic() {
        Span::default()
    } else {
        span
    };
    Diagnostic::new(
        INTERNAL,
        span,
        format!(
            "internal compiler error: invalid {form} was generated for this code; this is a bug in the compiler, not in the program ({form} verifier: {detail})"
        ),
    )
}

/// The lowering routes report every refusal as [`Unsupported`]. One that is
/// a compiler bug starts with [`INTERNAL`], and [`Unsupported::internal`]
/// tells it from a missing feature.
impl Unsupported {
    pub fn unverified(errors: &[Violation]) -> Self {
        Self::bug(internal(errors))
    }

    /// Cranelift rejected the function which was generated for `span`.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn invalid_clif(span: Span, detail: &str) -> Self {
        Self::bug(bug(span, "Cranelift IR", detail))
    }

    // The compiler stops after such an error, so the text is leaked once.
    fn bug(d: Diagnostic) -> Self {
        Self {
            span: d.span,
            feature: Box::leak(format!("{INTERNAL} {}", d.message).into_boxed_str()),
        }
    }

    pub fn internal(&self) -> Option<Diagnostic> {
        let message = self.feature.strip_prefix(INTERNAL)?.trim_start();
        Some(Diagnostic::new(INTERNAL, self.span, message))
    }

    /// `message` describes a missing feature.
    pub fn diagnostic(&self, message: impl FnOnce(&str) -> String) -> Diagnostic {
        self.internal()
            .unwrap_or_else(|| Diagnostic::new("SHK-B001", self.span, message(self.feature)))
    }
}

/// A top-level declaration, ordered as dump_core prints them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Declaration {
    Module(ModuleId),
    Trait(TraitId),
    Operation(EffectOpId),
    Group(GroupId),
    Adt(AdtId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ViolationKind {
    /// Entry parameters differ from signature.params in count or type.
    EntrySignatureMismatch,
    EdgeToEntry,
    /// A logical tail loop needs one site, no nested calls or effects and no unwind.
    InvalidTailLoop,
    /// A native edge crossed logical call frames inconsistently.
    InvalidInlinePath,
    MissingTerminator,
    /// A use names a value no block parameter or instruction defines.
    UndefinedValue,
    /// The function has no blocks, so no entry, and is no trait method
    /// declaration.
    MissingEntry,
    /// A trait method declaration marker that does not fit: the function
    /// has blocks, its first parameter is not that trait's object, or its
    /// slot is not its position among the trait's declarations (ADR 0265).
    InvalidDeclaration,
    /// A direct call, closure or environment names a bodiless trait method
    /// declaration, which only `Callee::Dyn` may target.
    DeclarationTarget(FnId),
    /// A second definition of the same ValueId; the first one wins.
    DuplicateDefinition,
    /// Definitions must number 0..n densely, n the count of definitions.
    ValueOutOfRange,
    /// Defined, but not available at the use: later in the same block, or
    /// in a block that does not strictly dominate the user.
    DominanceViolation,
    UnknownBlock(BlockId),
    UnknownModule(ModuleId),
    UnknownFunction(FnId),
    InvalidEnvironment(FnId),
    UnknownAdt(AdtId),
    UnknownTrait(TraitId),
    UnknownEffect(EffectOpId),
    HostOperationHandled(EffectOpId),
    /// `Console.route` without its two operations before it.
    InvalidRoute(EffectOpId),
    UnknownGroup(GroupId),
    /// The group is not a range of declared user operations after the
    /// range of the previous group (ADR 0398).
    InvalidGroup(GroupId),
    /// A handler of one operation of a group.
    PartialHandler(EffectOpId),
    /// The clause is outside the group or not in ascending order.
    InvalidClause(EffectOpId),
    DuplicateClause(EffectOpId),
    MissingClause(EffectOpId),
    UnknownVariant(VariantId),
    UnknownField(FieldId),
    /// Span.file is not below Program.source_file_count.
    SpanOutOfRange,
    /// A type parameter remains in a Core type.
    OpenType,
    /// An ADT field names a parameter its declaration does not have.
    UnknownTypeParam(TypeParamId),
    /// A row tail remains in a Core effect row.
    OpenEffectRow,
    TypeMismatch {
        expected: IrTy,
        found: IrTy,
    },
    /// Operand, argument, type-argument or parameter count differs.
    ArityMismatch {
        expected: usize,
        found: usize,
    },
    /// The type has the wrong form, e.g. a field read from a non-record.
    ShapeMismatch {
        expected: &'static str,
        found: IrTy,
    },
    DuplicateField(FieldId),
    MissingField(FieldId),
    DuplicateCase(VariantId),
    /// Switch without default leaves this variant unhandled.
    NonExhaustiveSwitch(VariantId),
    /// The call site row or the caller's declared row lacks this operation.
    UndeclaredEffect(EffectOpId),
    /// A value that may borrow from a `local` parameter is returned or
    /// passed where it may outlive the call (ADR 0252, ADR 0268).
    LocalEscape,
    /// A cleanup handler (`BasicBlock::unwind`) declares parameters; it is
    /// entered without arguments (ADR 0269).
    HandlerParams,
    /// `resume` in a block that ordinary control flow reaches from entry,
    /// or that no cleanup handler reaches: no trap is in flight there.
    ResumeOutsideHandler,
    /// `return` in a block reached through a cleanup handler: a trap in
    /// flight cannot be turned into a result.
    ReturnInHandler,
    /// The block's `unwind` handler leads back, through handlers and the
    /// blocks they reach, to a handler whose region contains the block, or
    /// an ordinary edge re-enters a handler from inside its own region: a
    /// trap there could unwind forever (ADR 0269).
    UnwindCycle,
}

/// Certify a whole Core program. Violations come back sorted by sort_key,
/// ties in check order.
pub fn verify(program: &Program<core::Function>) -> Result<Verified<'_>, Vec<Violation>> {
    let mut out = Vec::new();
    check_declarations(program, &mut out);
    // One borrow summary of the ADTs for every function (ADR 0268).
    let borrows = super::seq::Borrows::new(&program.adts);
    for (index, function) in program.functions.iter().enumerate() {
        FunctionCheck::new(program, FnId(index), function, &mut out).run(&borrows);
    }
    if out.is_empty() {
        Ok(Verified {
            program,
            report: None,
        })
    } else {
        out.sort_by_key(Violation::sort_key);
        Err(out)
    }
}

/// Modules, traits, operations, groups and ADTs, in that order.
fn check_declarations(program: &Program<core::Function>, out: &mut Vec<Violation>) {
    let mut report = |declaration, span, kind| {
        out.push(Violation {
            function: None,
            declaration: Some(declaration),
            block: None,
            instruction_index: None,
            value: None,
            span,
            kind,
        });
    };
    let mut named = |declaration, item: &Named| {
        if !span_ok(program, item.span) {
            report(declaration, item.span, ViolationKind::SpanOutOfRange);
        }
    };
    for (i, m) in program.modules.iter().enumerate() {
        named(Declaration::Module(ModuleId(i)), m);
    }
    for (i, t) in program.traits.iter().enumerate() {
        named(Declaration::Trait(TraitId(i)), t);
    }
    for (i, e) in program.operations.iter().enumerate() {
        named(Declaration::Operation(EffectOpId(i)), &e.item);
    }
    for (i, e) in program.operations.iter().enumerate() {
        if let Some((params, ret)) = &e.signature {
            let mut errors = vec![];
            for t in params.iter().chain([ret]) {
                ty_violations(program, t, None, &mut errors);
            }
            for kind in errors {
                report(Declaration::Operation(EffectOpId(i)), e.item.span, kind);
            }
        }
        let id = EffectOpId(i);
        if e.item.name == CONSOLE_ROUTE && super::routed(program, id).is_none() {
            report(
                Declaration::Operation(id),
                e.item.span,
                ViolationKind::InvalidRoute(id),
            );
        }
    }
    let mut from = 0;
    for (i, g) in program.groups.iter().enumerate() {
        let declaration = Declaration::Group(GroupId(i));
        if !span_ok(program, g.item.span) {
            report(declaration, g.item.span, ViolationKind::SpanOutOfRange);
        }
        // Groups follow each other, so none shares an operation.
        let end = g.first.0.checked_add(g.count);
        let valid = g.count > 0
            && g.first.0 >= from
            && end
                .and_then(|end| program.operations.get(g.first.0..end))
                .is_some_and(|ops| {
                    ops.iter()
                        .all(|o| o.handleable() && o.item.name != CONSOLE_ROUTE)
                });
        if !valid {
            report(
                declaration,
                g.item.span,
                ViolationKind::InvalidGroup(GroupId(i)),
            );
        }
        from = if g.first.0 > program.operations.len() || g.count > program.operations.len() {
            program.operations.len() + 1
        } else {
            g.first.0 + g.count
        };
    }
    for (i, adt) in program.adts.iter().enumerate() {
        check_adt(program, Declaration::Adt(AdtId(i)), adt, &mut report);
    }
}

fn check_adt(
    program: &Program<core::Function>,
    declaration: Declaration,
    adt: &Adt,
    report: &mut impl FnMut(Declaration, Span, ViolationKind),
) {
    let span = |report: &mut dyn FnMut(Declaration, Span, ViolationKind), s: Span| {
        if !span_ok(program, s) {
            report(declaration, s, ViolationKind::SpanOutOfRange);
        }
    };
    span(report, adt.item.span);
    if adt.module.0 >= program.modules.len() {
        report(
            declaration,
            adt.item.span,
            ViolationKind::UnknownModule(adt.module),
        );
    }
    for param in &adt.params {
        span(report, param.span);
    }
    let fields: Vec<_> = match &adt.shape {
        Shape::Record(fields) => fields.iter().collect(),
        Shape::Enum(variants) => variants
            .iter()
            .flat_map(|(variant, fields)| {
                span(report, variant.span);
                fields
            })
            .collect(),
    };
    for field in fields {
        span(report, field.item.span);
        let mut kinds = Vec::new();
        ty_violations(program, &field.ty, Some(adt.params.len()), &mut kinds);
        for kind in kinds {
            report(declaration, field.item.span, kind);
        }
    }
}

fn span_ok(program: &Program<core::Function>, span: Span) -> bool {
    let count = program.source_file_count;
    count == 0 || span.is_synthetic() || span.file < count
}

/// Every declaration a type names must exist. `scope` is the number of type
/// parameters in scope (an ADT field); None means Core, where none may occur.
fn ty_violations(
    program: &Program<core::Function>,
    ty: &IrTy,
    scope: Option<usize>,
    out: &mut Vec<ViolationKind>,
) {
    match ty {
        IrTy::Unit
        | IrTy::Never
        | IrTy::Int
        | IrTy::Bool
        | IrTy::F32
        | IrTy::F64
        | IrTy::Char
        | IrTy::String
        | IrTy::Octets
        | IrTy::StrView => {}
        IrTy::Tensor(..) => {
            if super::scientific::spec(ty).is_none() {
                out.push(ViolationKind::ShapeMismatch {
                    expected: "valid tensor dtype and shape",
                    found: ty.clone(),
                });
            }
        }
        IrTy::Param(p) => match scope {
            None => out.push(ViolationKind::OpenType),
            Some(n) if p.0 >= n => out.push(ViolationKind::UnknownTypeParam(*p)),
            Some(_) => {}
        },
        IrTy::Adt(id, args) => {
            match program.adts.get(id.0) {
                None => out.push(ViolationKind::UnknownAdt(*id)),
                Some(adt) if adt.params.len() != args.len() => {
                    out.push(ViolationKind::ArityMismatch {
                        expected: adt.params.len(),
                        found: args.len(),
                    })
                }
                Some(_) => {}
            }
            args.iter()
                .for_each(|t| ty_violations(program, t, scope, out));
        }
        IrTy::Dyn(id, args) => {
            if id.0 >= program.traits.len() {
                out.push(ViolationKind::UnknownTrait(*id));
            }
            args.iter()
                .for_each(|t| ty_violations(program, t, scope, out));
        }
        IrTy::Array(t) | IrTy::Slice(t) => ty_violations(program, t, scope, out),
        IrTy::Function(params, result, effects) => {
            params
                .iter()
                .for_each(|t| ty_violations(program, t, scope, out));
            ty_violations(program, result, scope, out);
            effects_violations(program, effects, out);
        }
        IrTy::Environment(f) => {
            if f.0 >= program.functions.len() {
                out.push(ViolationKind::UnknownFunction(*f));
            } else if program.functions[f.0]
                .signature
                .params
                .first()
                .map(|p| &p.ty)
                != Some(ty)
            {
                out.push(ViolationKind::InvalidEnvironment(*f));
            }
        }
    }
}

/// Every operation must be declared and the row closed.
fn effects_violations(
    program: &Program<core::Function>,
    effects: &Effects,
    out: &mut Vec<ViolationKind>,
) {
    for &op in &effects.operations {
        if op.0 >= program.operations.len() {
            out.push(ViolationKind::UnknownEffect(op));
        }
    }
    if effects.tail.is_some() {
        out.push(ViolationKind::OpenEffectRow);
    }
}

/// Where a value is defined. Position 0 is a block parameter, k + 1 the
/// result of instruction k.
#[derive(Clone, Copy)]
struct Site {
    block: usize,
    position: usize,
}

struct FunctionCheck<'p, 'o> {
    program: &'p Program<core::Function>,
    id: FnId,
    function: &'p core::Function,
    out: &'o mut Vec<Violation>,
    defs: BTreeMap<ValueId, (Site, &'p IrTy)>,
    /// Immediate dominator per node of the split graph (see
    /// [`split_dominators`]); None when unreachable from entry.
    idom: Vec<Option<usize>>,
    /// Blocks ordinary edges reach from entry, and blocks reached through
    /// a cleanup handler (ADR 0269).
    normal: Vec<bool>,
    unwinding: Vec<bool>,
    /// Blocks whose handler or ordinary edges close an unwind cycle.
    cyclic: Vec<bool>,
    /// Current location for reporting.
    block: Option<BlockId>,
    index: Option<usize>,
    span: Span,
}

impl<'p, 'o> FunctionCheck<'p, 'o> {
    fn new(
        program: &'p Program<core::Function>,
        id: FnId,
        function: &'p core::Function,
        out: &'o mut Vec<Violation>,
    ) -> Self {
        Self {
            program,
            id,
            function,
            out,
            defs: BTreeMap::new(),
            idom: Vec::new(),
            normal: Vec::new(),
            unwinding: Vec::new(),
            cyclic: Vec::new(),
            block: None,
            index: None,
            span: function.signature.item.span,
        }
    }

    fn report(&mut self, value: Option<ValueId>, kind: ViolationKind) {
        self.out.push(Violation {
            function: Some(self.id),
            declaration: None,
            block: self.block,
            instruction_index: self.index,
            value,
            span: self.span,
            kind,
        });
    }

    fn at(&mut self, block: Option<usize>, index: Option<usize>, span: Span) {
        self.block = block.map(BlockId);
        self.index = index;
        self.span = span;
    }

    fn run(mut self, borrows: &super::seq::Borrows<'_>) {
        let before = self.out.len();
        let f = self.function;
        let sig = &f.signature;
        self.at(None, None, sig.item.span);
        self.span_in_range(sig.item.span);
        if sig.module.0 >= self.program.modules.len() {
            self.report(None, ViolationKind::UnknownModule(sig.module));
        }
        for param in &sig.params {
            self.span = param.item.span;
            self.span_in_range(param.item.span);
            self.closed_ty(&param.ty);
        }
        self.span = sig.item.span;
        for t in &f.captures {
            self.closed_ty(t);
        }
        if let Some(instance) = &f.instance {
            for t in &instance.types {
                self.closed_ty(t);
            }
        }
        if f.lifted.is_some() || !f.captures.is_empty() {
            self.closed_ty(&IrTy::Environment(self.id));
        }
        self.closed_ty(&sig.result);
        self.closed_effects(&sig.effects);
        match (f.declaration, f.blocks.is_empty()) {
            // A trait method declaration has no body by design (ADR 0265).
            (Some((trait_id, slot)), true) => return self.check_declaration(trait_id, slot),
            (Some(_), false) => self.report(None, ViolationKind::InvalidDeclaration),
            (None, true) => return self.report(None, ViolationKind::MissingEntry),
            (None, false) => {}
        }
        let tails = f
            .blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.terminator.as_ref().map(|t| &t.kind),
                    Some(Exit::TailJump(_))
                )
            })
            .count();
        if tails > 1
            || (tails == 1
                && f.blocks.iter().any(|b| {
                    b.unwind.is_some()
                        || b.instructions.iter().any(|i| match &i.op {
                            Op::Call {
                                target: Callee::Direct(_),
                                effects,
                                ..
                            } if f.tail_calls => {
                                effects.tail.is_some() || !effects.operations.is_empty()
                            }
                            Op::Call { .. } | Op::Perform(..) | Op::HandleGroup(..) => true,
                            _ => false,
                        })
                }))
        {
            self.report(None, ViolationKind::InvalidTailLoop);
        }
        if !f.inline_paths.is_empty() {
            if f.inline_paths.len() != f.blocks.len() || !f.inline_path(0).is_empty() {
                self.report(None, ViolationKind::InvalidInlinePath);
            }
            for (bi, block) in f.blocks.iter().enumerate() {
                let path = f.inline_path(bi);
                let jump = matches!(
                    block.terminator.as_ref().map(|t| &t.kind),
                    Some(Exit::Jump(_))
                );
                let invalid = path.iter().any(|id| id.0 >= self.program.functions.len())
                    || block
                        .unwind
                        .is_some_and(|h| !path.starts_with(f.inline_path(h.0)))
                    || ordinary(block).iter().any(|e| {
                        let target = f.inline_path(e.0);
                        path != target
                            && !(jump
                                && path.len().abs_diff(target.len()) == 1
                                && (path.starts_with(target) || target.starts_with(path)))
                    })
                    || (!path.is_empty()
                        && matches!(
                            block.terminator.as_ref().map(|t| &t.kind),
                            Some(Exit::Return(_) | Exit::TailJump(_))
                        ));
                if invalid {
                    self.at(Some(bi), None, block.span);
                    self.report(None, ViolationKind::InvalidInlinePath);
                }
            }
        }
        self.register_definitions();
        self.idom = split_dominators(&f.blocks);
        (self.normal, self.unwinding) = regions(&f.blocks);
        self.cyclic = unwind_cycles(&f.blocks);
        for (b, block) in f.blocks.iter().enumerate() {
            self.check_block(b, block);
        }
        // Borrows are traced only through functions without any other
        // violation.
        if self.out.len() == before {
            for e in super::seq::local_escapes(self.program, borrows, f) {
                self.at(Some(e.block), Some(e.index), e.span);
                self.report(Some(e.value), ViolationKind::LocalEscape);
            }
        }
    }

    fn register_definitions(&mut self) {
        let blocks = &self.function.blocks;
        let count: usize = blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum();
        for (b, block) in blocks.iter().enumerate() {
            let params = block.params.iter().map(|d| (None, d));
            let results = block
                .instructions
                .iter()
                .enumerate()
                .map(|(i, inst)| (Some(i), &inst.result));
            for (index, def) in params.chain(results) {
                self.at(Some(b), index, def.span);
                if def.id.0 >= count {
                    self.report(Some(def.id), ViolationKind::ValueOutOfRange);
                }
                let site = Site {
                    block: b,
                    position: index.map_or(0, |i| i + 1),
                };
                if let std::collections::btree_map::Entry::Vacant(slot) = self.defs.entry(def.id) {
                    slot.insert((site, &def.ty));
                } else {
                    self.report(Some(def.id), ViolationKind::DuplicateDefinition);
                }
            }
        }
    }

    fn check_block(&mut self, b: usize, block: &'p BasicBlock) {
        let sig = &self.function.signature;
        self.at(Some(b), None, block.span);
        self.span_in_range(block.span);
        if b == 0 {
            let matches = block.params.len() == sig.params.len()
                && block
                    .params
                    .iter()
                    .zip(&sig.params)
                    .all(|(d, p)| d.ty == p.ty);
            if !matches {
                self.report(None, ViolationKind::EntrySignatureMismatch);
            }
        }
        for def in &block.params {
            self.span = def.span;
            self.span_in_range(def.span);
            self.closed_ty(&def.ty);
        }
        if let Some(h) = block.unwind {
            self.at(Some(b), None, block.span);
            if h.0 == 0 {
                self.report(None, ViolationKind::EdgeToEntry);
            } else {
                match self.function.blocks.get(h.0) {
                    None => self.report(None, ViolationKind::UnknownBlock(h)),
                    Some(t) if !t.params.is_empty() => {
                        self.report(None, ViolationKind::HandlerParams)
                    }
                    Some(_) => {}
                }
            }
        }
        if self.cyclic[b] {
            self.at(Some(b), None, block.span);
            self.report(None, ViolationKind::UnwindCycle);
        }
        for (i, inst) in block.instructions.iter().enumerate() {
            self.at(Some(b), Some(i), inst.result.span);
            self.span_in_range(inst.result.span);
            self.closed_ty(&inst.result.ty);
            self.check_op(b, i + 1, &inst.op, &inst.result.ty, inst.result.id);
        }
        let end = block.instructions.len();
        match &block.terminator {
            None => {
                self.at(Some(b), Some(end), block.span);
                self.report(None, ViolationKind::MissingTerminator);
            }
            Some(t) => {
                self.at(Some(b), Some(end), t.span);
                self.span_in_range(t.span);
                self.check_exit(b, end + 1, &t.kind);
            }
        }
    }

    // ---- values ---------------------------------------------------------

    /// Check availability of `v` at `position` of block `b` and return its
    /// type when defined.
    fn use_value(&mut self, b: usize, position: usize, v: ValueId) -> Option<&'p IrTy> {
        let Some(&(site, ty)) = self.defs.get(&v) else {
            self.report(Some(v), ViolationKind::UndefinedValue);
            return None;
        };
        let available = if site.block == b {
            site.position < position
        } else if self.idom[entry(b)].is_none() {
            // Unreachable users: any definition elsewhere is vacuously
            // dominating; see ADR 0261.
            true
        } else if site.position == 0 {
            // A parameter is defined on entering its block.
            self.dominates(entry(site.block), entry(b))
        } else {
            // An instruction result exists only once its block's body ran;
            // a trap enters the handler from the block's entry.
            self.dominates(body(site.block), entry(b))
        };
        if !available {
            self.report(Some(v), ViolationKind::DominanceViolation);
        }
        Some(ty)
    }

    /// Whether split node `d` dominates split node `b` (both reachable).
    fn dominates(&self, d: usize, mut b: usize) -> bool {
        loop {
            if b == d {
                return true;
            }
            match self.idom[b] {
                Some(parent) if parent != b => b = parent,
                _ => return false,
            }
        }
    }

    /// The type of a definition, without using it.
    fn peek(&self, v: ValueId) -> Option<&'p IrTy> {
        self.defs.get(&v).map(|&(_, t)| t)
    }

    /// Fixed operand types, or one shared type `T` without functions for
    /// the structural intrinsics (ADR 0288).
    fn check_intrinsic(
        &mut self,
        b: usize,
        position: usize,
        i: super::intrinsic::Intrinsic,
        args: &[ValueId],
        ty: &IrTy,
        result: ValueId,
    ) {
        let r = Some(result);
        if let super::intrinsic::Intrinsic::Js(id) = i {
            if let Some((params, output)) = self
                .program
                .operations
                .get(id.0)
                .filter(|op| op.item.name.starts_with("$js."))
                .and_then(|op| op.signature.as_ref())
            {
                self.args_against(b, position, args, params, r);
                self.same(r, output, ty);
            } else {
                self.shape(r, "checked JS import", ty);
            }
            return;
        }
        if i.scientific() {
            let types: Vec<_> = args
                .iter()
                .filter_map(|v| self.use_value(b, position, *v))
                .collect();
            if self.arity(r, i.arity(), args.len())
                && types.len() == args.len()
                && !super::scientific::valid(&self.program.adts, i, &types, ty)
            {
                self.shape(r, "scientific intrinsic signature", ty);
            }
            return;
        }
        if i == super::intrinsic::Intrinsic::ArrayFlatten {
            let params = vec![ty.clone(); args.len().max(1)];
            self.args_against(b, position, args, &params, r);
            if !matches!(ty, IrTy::Array(_)) {
                self.shape(r, "array", ty);
            }
            return;
        }
        let any = match args.first().and_then(|v| self.peek(*v)) {
            Some(t) if i.generic() => t.clone(),
            _ => IrTy::Unit,
        };
        if i == super::intrinsic::Intrinsic::EnumOrdinal
            && !matches!(&any, IrTy::Adt(id, _) if matches!(self.program.adts.get(id.0).map(|a| &a.shape), Some(Shape::Enum(vs)) if vs.iter().all(|(_, fields)| fields.is_empty())))
        {
            self.shape(args.first().copied(), "unit enum", &any);
        }
        if i.structural() && super::intrinsic::opaque(&self.program.adts, &any) {
            self.shape(args.first().copied(), "value without functions", &any);
        }
        // As in compiler/verify.shiki, arithmetic widens both operands.
        // The explicit conversion also marks a widened F32 -> F64 value.
        use super::intrinsic::Intrinsic as N;
        let (mut params, mut out) = i.signature(&any);
        if i == N::F64ToF32 && *ty == IrTy::F32 {
            out = IrTy::F32;
        } else if args.first().and_then(|v| self.peek(*v)) == Some(&IrTy::F32) {
            match i {
                N::F64Neg => {
                    params[0] = IrTy::F32;
                    out = IrTy::F32;
                }
                N::F64IsNan
                | N::F64IsFinite
                | N::F64IsInfinite
                | N::F64ToF32
                | N::F64Add
                | N::F64Sub
                | N::F64Mul
                | N::F64Div
                | N::F64Rem => params.fill(IrTy::F32),
                _ => {}
            }
        }
        self.args_against(b, position, args, &params, r);
        self.same(r, &out, ty);
    }

    /// Use and require an exact type.
    fn expect(&mut self, b: usize, position: usize, v: ValueId, expected: &IrTy) {
        if let Some(found) = self.use_value(b, position, v) {
            self.same(Some(v), expected, found);
        }
    }

    fn same(&mut self, value: Option<ValueId>, expected: &IrTy, found: &IrTy) {
        if expected != found {
            self.report(
                value,
                ViolationKind::TypeMismatch {
                    expected: expected.clone(),
                    found: found.clone(),
                },
            );
        }
    }

    fn arity(&mut self, value: Option<ValueId>, expected: usize, found: usize) -> bool {
        if expected != found {
            self.report(value, ViolationKind::ArityMismatch { expected, found });
        }
        expected == found
    }

    fn shape(&mut self, value: Option<ValueId>, expected: &'static str, found: &IrTy) {
        self.report(
            value,
            ViolationKind::ShapeMismatch {
                expected,
                found: found.clone(),
            },
        );
    }

    /// Use every argument, then match the defined ones against `params`.
    fn args_against(
        &mut self,
        b: usize,
        position: usize,
        args: &[ValueId],
        params: &[IrTy],
        result: Option<ValueId>,
    ) {
        let found: Vec<_> = args
            .iter()
            .map(|&v| (v, self.use_value(b, position, v)))
            .collect();
        if self.arity(result, params.len(), args.len()) {
            for ((v, ty), expected) in found.into_iter().zip(params) {
                if let Some(ty) = ty {
                    self.same(Some(v), expected, ty);
                }
            }
        }
    }

    // ---- instructions ---------------------------------------------------

    fn check_op(&mut self, b: usize, position: usize, op: &'p Op, ty: &'p IrTy, result: ValueId) {
        let r = Some(result);
        match op {
            Op::Literal(lit) => {
                let expected = match lit {
                    Literal::Unit => IrTy::Unit,
                    Literal::Int(_) => IrTy::Int,
                    Literal::Bool(_) => IrTy::Bool,
                    Literal::F64(_) => IrTy::F64,
                    Literal::Char(_) => IrTy::Char,
                };
                self.same(r, &expected, ty);
            }
            Op::CheckedAdd(x, y)
            | Op::CheckedDiv(x, y)
            | Op::CheckedSub(x, y)
            | Op::CheckedMul(x, y)
            | Op::CheckedRem(x, y) => {
                self.expect(b, position, *x, &IrTy::Int);
                self.expect(b, position, *y, &IrTy::Int);
                self.same(r, &IrTy::Int, ty);
            }
            Op::CheckedNeg(x) => {
                self.expect(b, position, *x, &IrTy::Int);
                self.same(r, &IrTy::Int, ty);
            }
            Op::Not(x) => {
                self.expect(b, position, *x, &IrTy::Bool);
                self.same(r, &IrTy::Bool, ty);
            }
            Op::Compare(c, x, y) => {
                // Orderings take Ints; equality takes two scalars of one type.
                // `F64` and `Char` order too (ADR 0288).
                let ordered = |t: &IrTy| matches!(t, IrTy::F64 | IrTy::F32 | IrTy::Char);
                if c.ordering() && !self.peek(*x).is_some_and(ordered) {
                    self.expect(b, position, *x, &IrTy::Int);
                    self.expect(b, position, *y, &IrTy::Int);
                } else if let Some(left) = self.use_value(b, position, *x) {
                    if !matches!(
                        left,
                        IrTy::Unit | IrTy::Int | IrTy::Bool | IrTy::F64 | IrTy::F32 | IrTy::Char
                    ) {
                        self.shape(Some(*x), "scalar", left);
                    }
                    let left = left.clone();
                    self.expect(b, position, *y, &left);
                } else {
                    self.use_value(b, position, *y);
                }
                self.same(r, &IrTy::Bool, ty);
            }
            Op::Call {
                target,
                args,
                effects,
            } => self.check_call(b, position, target, args, effects, ty, result),
            Op::Intrinsic(i, args) => self.check_intrinsic(b, position, *i, args, ty, result),
            Op::Handle(op, body, handler) => {
                let known = self.effect_known(*op);
                if known
                    && (!self.program.operations[op.0].handleable()
                        || self.operation_is(*op, &[CONSOLE_ROUTE]))
                {
                    self.report(None, ViolationKind::HostOperationHandled(*op));
                }
                if known && self.program.group_of(*op).is_some() {
                    self.report(None, ViolationKind::PartialHandler(*op));
                }
                // A handler of `Console.write` or `Console.collect` takes the
                // whole label.
                let label = self.operation_is(*op, &["Console.write", "Console.collect"]);
                self.handled_body(b, position, *body, ty, r, (*op, 1), label);
                let own = self.operation_is(*op, &["Console.collect"])
                    && self.own_buffer(*handler).is_some();
                self.handler_clause(b, position, *handler, Some(*op), own);
            }
            Op::HandleGroup(id, body, clauses) => {
                let Some(group) = self.program.groups.get(id.0) else {
                    self.report(None, ViolationKind::UnknownGroup(*id));
                    self.use_value(b, position, *body);
                    for (_, v) in clauses {
                        self.use_value(b, position, *v);
                    }
                    return;
                };
                let range = (group.first, group.count);
                self.handled_body(b, position, *body, ty, r, range, false);
                let mut seen = BTreeSet::new();
                let mut last = None;
                for &(op, v) in clauses {
                    let member = group.index(op).is_some();
                    if member && seen.contains(&op) {
                        self.report(Some(v), ViolationKind::DuplicateClause(op));
                    } else if !member || Some(op) < last {
                        self.report(Some(v), ViolationKind::InvalidClause(op));
                    }
                    seen.insert(op);
                    last = Some(op);
                    self.handler_clause(b, position, v, member.then_some(op), false);
                }
                // `check_declarations` reports a group that ends out of range.
                let end = group.first.0.saturating_add(group.count);
                let end = if end > self.program.operations.len() {
                    group.first.0
                } else {
                    end
                };
                for op in (group.first.0..end).map(EffectOpId) {
                    if !seen.contains(&op) {
                        self.report(None, ViolationKind::MissingClause(op));
                    }
                }
            }
            Op::Perform(op, args) => {
                if let Some((params, ret)) = self
                    .program
                    .operations
                    .get(op.0)
                    .and_then(|o| o.signature.as_ref())
                {
                    self.args_against(b, position, args, params, r);
                    self.same(r, ret, ty);
                } else {
                    for &v in args {
                        self.use_value(b, position, v);
                    }
                }
                // The scope of any function can end a session of `Wit.call`,
                // and a `Console.capture` reads its own buffer.
                if self.effect_known(*op)
                    && !self.operation_is(*op, &["$dbg", "Wit.end"])
                    && !self.reads_buffer(*op, args)
                {
                    self.declared_by_caller(*op);
                }
            }
            Op::Record(fields) => self.check_record(b, position, fields, ty, result),
            Op::Field(v, field) => {
                if let Some(found) = self.use_value(b, position, *v)
                    && let Some(fields) = self.record_fields(Some(*v), found)
                {
                    match fields.get(field.0) {
                        Some(expected) => self.same(r, expected, ty),
                        None => self.report(Some(*v), ViolationKind::UnknownField(*field)),
                    }
                }
            }
            Op::Variant(variant, args) => match self.enum_payload(r, ty, *variant).flatten() {
                Some(params) => self.args_against(b, position, args, &params, r),
                None => {
                    for &v in args {
                        self.use_value(b, position, v);
                    }
                }
            },
            Op::IsVariant(v, variant) => {
                if let Some(found) = self.use_value(b, position, *v) {
                    self.enum_payload(Some(*v), found, *variant);
                }
                self.same(r, &IrTy::Bool, ty);
            }
            Op::Array(elements) => {
                let element = match ty {
                    IrTy::Array(t) => Some(&**t),
                    _ => {
                        self.shape(r, "array", ty);
                        None
                    }
                };
                for &v in elements {
                    match element {
                        Some(t) => self.expect(b, position, v, t),
                        None => {
                            self.use_value(b, position, v);
                        }
                    }
                }
            }
            Op::Length(v) => {
                if let Some(found) = self.use_value(b, position, *v)
                    && !matches!(
                        found,
                        IrTy::Array(_) | IrTy::Slice(_) | IrTy::String | IrTy::StrView
                    )
                {
                    self.shape(Some(*v), "sequence", found);
                }
                self.same(r, &IrTy::Int, ty);
            }
            Op::Index(source, at) => {
                let source_ty = self.use_value(b, position, *source);
                self.expect(b, position, *at, &IrTy::Int);
                match source_ty {
                    Some(IrTy::Array(t) | IrTy::Slice(t)) => self.same(r, t, ty),
                    Some(other) => self.shape(Some(*source), "array or slice", other),
                    None => {}
                }
            }
            Op::View { source, start, end } => {
                let source_ty = self.use_value(b, position, *source);
                self.expect(b, position, *start, &IrTy::Int);
                self.expect(b, position, *end, &IrTy::Int);
                let expected = match source_ty {
                    Some(IrTy::Array(t) | IrTy::Slice(t)) => Some(IrTy::Slice(t.clone())),
                    Some(IrTy::String | IrTy::StrView) => Some(IrTy::StrView),
                    Some(other) => {
                        self.shape(Some(*source), "array, slice or string", other);
                        None
                    }
                    None => None,
                };
                if let Some(expected) = expected {
                    self.same(r, &expected, ty);
                }
            }
            Op::Text(_) => self.same(r, &IrTy::String, ty),
            Op::ByteLength(v) => {
                if let Some(found) = self.use_value(b, position, *v)
                    && !matches!(found, IrTy::String | IrTy::StrView)
                {
                    self.shape(Some(*v), "string", found);
                }
                self.same(r, &IrTy::Int, ty);
            }
            Op::Update {
                source,
                index,
                value,
            } => {
                let source_ty = self.use_value(b, position, *source);
                self.expect(b, position, *index, &IrTy::Int);
                self.array_with(b, position, *source, source_ty, *value, ty, result);
            }
            Op::Push(source, value) => {
                let source_ty = self.use_value(b, position, *source);
                self.array_with(b, position, *source, source_ty, *value, ty, result);
            }
            Op::NativeCallCheck(id) => {
                self.function_known(*id);
                self.same(r, &IrTy::Unit, ty);
            }
            Op::NativeText(parts) => {
                if let [xs] = parts.as_slice() {
                    self.expect(b, position, *xs, &IrTy::Array(Box::new(IrTy::Char)));
                } else if parts.is_empty() {
                    self.arity(r, 2, parts.len());
                } else {
                    for &v in parts {
                        if let Some(found) = self.use_value(b, position, v)
                            && !matches!(
                                found,
                                IrTy::String | IrTy::Int | IrTy::F32 | IrTy::F64 | IrTy::Char
                            )
                        {
                            self.shape(Some(v), "string, character or number", found);
                        }
                    }
                }
                self.same(r, &IrTy::String, ty);
            }
            Op::Concat(x, y) => {
                self.expect(b, position, *x, &IrTy::String);
                self.expect(b, position, *y, &IrTy::String);
                self.same(r, &IrTy::String, ty);
            }
            Op::Own(v) => match self.use_value(b, position, *v) {
                Some(IrTy::Slice(t)) => self.same(r, &IrTy::Array(t.clone()), ty),
                Some(IrTy::StrView) => self.same(r, &IrTy::String, ty),
                Some(other) => self.shape(Some(*v), "view", other),
                None => {}
            },
            Op::Environment(f, captures) => {
                let known = self.function_known(*f) && self.not_declaration(r, *f);
                let expected = IrTy::Environment(*f);
                if known && ty == &expected {
                    let fields = &self.program.functions[f.0].captures;
                    self.args_against(b, position, captures, fields, r);
                } else {
                    // No matching environment type. Check uses without
                    // cascading layout errors from an unrelated function.
                    for &v in captures {
                        self.use_value(b, position, v);
                    }
                    if known {
                        self.same(r, &expected, ty);
                    }
                }
            }
            Op::Capture(env, field) => match self.use_value(b, position, *env) {
                Some(IrTy::Environment(f)) => {
                    if let Some(owner) = self.program.functions.get(f.0) {
                        match owner.captures.get(field.0) {
                            Some(expected) => self.same(r, expected, ty),
                            None => self.report(r, ViolationKind::UnknownField(*field)),
                        }
                    }
                }
                Some(found) => self.shape(Some(*env), "environment", found),
                None => {}
            },
            Op::MakeDyn { value, methods } => {
                self.check_make_dyn(b, position, *value, methods, ty, result);
            }
            Op::Closure(f, env) => {
                let env_ty = self.use_value(b, position, *env);
                if !self.function_known(*f) || !self.not_declaration(r, *f) {
                    return;
                }
                let expected_env = IrTy::Environment(*f);
                if let Some(found) = env_ty {
                    self.same(Some(*env), &expected_env, found);
                }
                let sig = &self.program.functions[f.0].signature;
                match sig.params.split_first() {
                    Some((first, rest)) if first.ty == expected_env => {
                        let expected = IrTy::Function(
                            rest.iter().map(|p| p.ty.clone()).collect(),
                            Box::new(sig.result.clone()),
                            sig.effects.clone(),
                        );
                        self.same(r, &expected, ty);
                    }
                    Some((first, _)) => self.same(r, &expected_env, &first.ty),
                    None => {
                        self.arity(r, 1, 0);
                    }
                }
            }
        }
    }

    /// `Update` and `Push`: an array source, an element of its element
    /// type, and a result of the source's type.
    #[allow(clippy::too_many_arguments)]
    fn array_with(
        &mut self,
        b: usize,
        position: usize,
        source: ValueId,
        source_ty: Option<&'p IrTy>,
        value: ValueId,
        ty: &IrTy,
        result: ValueId,
    ) {
        match source_ty {
            Some(array @ IrTy::Array(t)) => {
                self.expect(b, position, value, t);
                self.same(Some(result), array, ty);
            }
            Some(other) => {
                self.shape(Some(source), "array", other);
                self.use_value(b, position, value);
            }
            None => {
                self.use_value(b, position, value);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_call(
        &mut self,
        b: usize,
        position: usize,
        target: &'p Callee,
        args: &[ValueId],
        effects: &Effects,
        ty: &IrTy,
        result: ValueId,
    ) {
        let r = Some(result);
        self.closed_effects(effects);
        // (parameter types, result type, callee row)
        let callee: Option<(Vec<IrTy>, IrTy, Effects)> = match target {
            Callee::Direct(f) => {
                (self.function_known(*f) && self.not_declaration(r, *f)).then(|| {
                    let sig = &self.program.functions[f.0].signature;
                    (
                        sig.params.iter().map(|p| p.ty.clone()).collect(),
                        sig.result.clone(),
                        sig.effects.clone(),
                    )
                })
            }
            Callee::Closure(v) => match self.use_value(b, position, *v) {
                Some(IrTy::Function(params, result, row)) => {
                    Some((params.clone(), (**result).clone(), row.clone()))
                }
                Some(other) => {
                    self.shape(Some(*v), "function", other);
                    None
                }
                None => None,
            },
            Callee::Dyn { receiver, method } => {
                match self.use_value(b, position, *receiver) {
                    Some(object @ IrTy::Dyn(..)) => {
                        // An object call targets the declaration of its
                        // trait's method, never a body (ADR 0265).
                        if let Some(m) = self.program.functions.get(method.0) {
                            if m.declaration.is_none() {
                                self.shape(r, "trait method declaration", object);
                            } else if let Some(first) = m.signature.params.first() {
                                self.same(Some(*receiver), &first.ty, object);
                            }
                        }
                    }
                    None => {}
                    Some(other) => self.shape(Some(*receiver), "dyn", other),
                }
                // The method's first parameter is the receiver (ADR 0258).
                if !self.function_known(*method) {
                    None
                } else {
                    let sig = &self.program.functions[method.0].signature;
                    if sig.params.is_empty() {
                        self.arity(r, 1, 0);
                        None
                    } else {
                        Some((
                            sig.params[1..].iter().map(|p| p.ty.clone()).collect(),
                            sig.result.clone(),
                            sig.effects.clone(),
                        ))
                    }
                }
            }
        };
        match callee {
            Some((params, expected, row)) => {
                self.args_against(b, position, args, &params, r);
                self.same(r, &expected, ty);
                for op in &row.operations {
                    if !effects.operations.contains(op) {
                        self.report(r, ViolationKind::UndeclaredEffect(*op));
                    }
                }
            }
            None => {
                for &v in args {
                    self.use_value(b, position, v);
                }
            }
        }
        for &op in &effects.operations {
            if self.effect_known(op) {
                self.declared_by_caller(op);
            }
        }
    }

    fn check_record(
        &mut self,
        b: usize,
        position: usize,
        fields: &[(FieldId, ValueId)],
        ty: &IrTy,
        result: ValueId,
    ) {
        let r = Some(result);
        let expected = self.record_fields(r, ty);
        let mut seen = BTreeSet::new();
        for &(field, v) in fields {
            let found = self.use_value(b, position, v);
            let Some(expected) = &expected else { continue };
            if !seen.insert(field) {
                self.report(Some(v), ViolationKind::DuplicateField(field));
            }
            match (expected.get(field.0), found) {
                (None, _) => self.report(Some(v), ViolationKind::UnknownField(field)),
                (Some(e), Some(found)) => self.same(Some(v), e, found),
                (Some(_), None) => {}
            }
        }
        if let Some(expected) = expected {
            for i in 0..expected.len() {
                if !seen.contains(&FieldId(i)) {
                    self.report(r, ViolationKind::MissingField(FieldId(i)));
                }
            }
        }
    }

    // ---- exits ----------------------------------------------------------

    fn check_exit(&mut self, b: usize, position: usize, exit: &'p Exit) {
        match exit {
            Exit::Return(v) => {
                let expected = &self.function.signature.result;
                self.expect(b, position, *v, expected);
                if self.unwinding[b] {
                    self.report(Some(*v), ViolationKind::ReturnInHandler);
                }
            }
            Exit::Resume => {
                if self.normal[b] || !self.unwinding[b] {
                    self.report(None, ViolationKind::ResumeOutsideHandler);
                }
            }
            Exit::Jump(edge) | Exit::TailJump(edge) => self.check_edge(b, position, edge, &[]),
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                self.expect(b, position, *condition, &IrTy::Bool);
                self.check_edge(b, position, then_, &[]);
                self.check_edge(b, position, else_, &[]);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                let scrutinee = self.use_value(b, position, *value);
                let variants = scrutinee.and_then(|ty| self.enum_variants(Some(*value), ty));
                let mut seen = BTreeSet::new();
                for case in cases {
                    if !seen.insert(case.variant) {
                        self.report(Some(*value), ViolationKind::DuplicateCase(case.variant));
                    }
                    let payload = match &variants {
                        Some(vs) => match vs.get(case.variant.0) {
                            Some(p) => Some(p.clone()),
                            None => {
                                self.report(
                                    Some(*value),
                                    ViolationKind::UnknownVariant(case.variant),
                                );
                                None
                            }
                        },
                        None => None,
                    };
                    match payload {
                        Some(p) => self.check_edge(b, position, &case.edge, &p),
                        // Unknown payload: still check the target and uses,
                        // skip arity and types.
                        None => {
                            self.edge_target(&case.edge);
                            self.edge_uses(b, position, &case.edge);
                        }
                    }
                }
                match default {
                    Some(edge) => self.check_edge(b, position, edge, &[]),
                    None => {
                        if let Some(vs) = &variants {
                            for i in 0..vs.len() {
                                if !seen.contains(&VariantId(i)) {
                                    self.report(
                                        Some(*value),
                                        ViolationKind::NonExhaustiveSwitch(VariantId(i)),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Exit::Trap { .. } | Exit::Unreachable => {}
        }
    }

    /// The target block, unless the edge enters entry or leaves the body.
    fn edge_target(&mut self, edge: &Edge) -> Option<&'p BasicBlock> {
        if edge.target.0 == 0 {
            self.report(None, ViolationKind::EdgeToEntry);
            return None;
        }
        let target = self.function.blocks.get(edge.target.0);
        if target.is_none() {
            self.report(None, ViolationKind::UnknownBlock(edge.target));
        }
        target
    }

    fn edge_uses(&mut self, b: usize, position: usize, edge: &Edge) {
        for &v in &edge.args {
            self.use_value(b, position, v);
        }
    }

    /// `implicit` types precede the explicit arguments (SwitchCase payload).
    fn check_edge(&mut self, b: usize, position: usize, edge: &Edge, implicit: &[IrTy]) {
        let Some(target) = self.edge_target(edge) else {
            return self.edge_uses(b, position, edge);
        };
        let found: Vec<_> = edge
            .args
            .iter()
            .map(|&v| (Some(v), self.use_value(b, position, v)))
            .collect();
        if !self.arity(None, target.params.len(), implicit.len() + edge.args.len()) {
            return;
        }
        let incoming = implicit.iter().map(|t| (None, Some(t))).chain(found);
        for ((v, ty), param) in incoming.zip(&target.params) {
            if let Some(ty) = ty {
                self.same(v, &param.ty, ty);
            }
        }
    }

    /// A declaration's receiver is its trait's object, and its slot is its
    /// position among that trait's declarations in FnId order.
    fn check_declaration(&mut self, trait_id: TraitId, slot: usize) {
        if trait_id.0 >= self.program.traits.len() {
            return self.report(None, ViolationKind::UnknownTrait(trait_id));
        }
        let object = IrTy::Dyn(trait_id, vec![]);
        let receiver = self.function.signature.params.first().map(|p| &p.ty);
        let position = self.program.functions[..self.id.0]
            .iter()
            .filter(|g| g.declaration.is_some_and(|(t, _)| t == trait_id))
            .count();
        if receiver != Some(&object) || slot != position {
            self.report(None, ViolationKind::InvalidDeclaration);
        }
    }

    /// Whether `f` is a bodiless declaration; reports the misuse if so.
    fn not_declaration(&mut self, value: Option<ValueId>, f: FnId) -> bool {
        let declared = self.program.functions[f.0].declaration.is_some();
        if declared {
            self.report(value, ViolationKind::DeclarationTarget(f));
        }
        !declared
    }

    /// `methods` must implement, in order, every declaration of the
    /// result's trait for the value's type (ADR 0265). The value is
    /// concrete: a trait object is two words, `make_dyn` wraps one.
    fn check_make_dyn(
        &mut self,
        b: usize,
        position: usize,
        value: ValueId,
        methods: &[FnId],
        ty: &IrTy,
        result: ValueId,
    ) {
        let r = Some(result);
        let found = self.use_value(b, position, value);
        let IrTy::Dyn(trait_id, _) = ty else {
            self.shape(r, "dyn", ty);
            return;
        };
        if let Some(object @ IrTy::Dyn(..)) = found {
            self.shape(Some(value), "concrete value", object);
            return;
        }
        let declarations: Vec<&'p core::Function> = self
            .program
            .functions
            .iter()
            .filter(|f| f.declaration.is_some_and(|(t, _)| t == *trait_id))
            .collect();
        if !self.arity(r, declarations.len(), methods.len()) {
            return;
        }
        // An implementation may perform a part of the declared effects.
        let rest = |sig: &super::Signature, declared: &super::Effects| {
            let part = sig.effects.tail == declared.tail
                && sig.effects.operations.is_subset(&declared.operations);
            IrTy::Function(
                sig.params.iter().skip(1).map(|p| p.ty.clone()).collect(),
                Box::new(sig.result.clone()),
                if part { declared } else { &sig.effects }.clone(),
            )
        };
        for (decl, &m) in declarations.into_iter().zip(methods) {
            if !self.function_known(m) {
                continue;
            }
            let imp = &self.program.functions[m.0];
            if imp.blocks.is_empty() || imp.declaration.is_some() {
                self.shape(r, "method implementation", ty);
                continue;
            }
            let Some(first) = imp.signature.params.first() else {
                self.arity(r, decl.signature.params.len(), 0);
                continue;
            };
            if let Some(found) = found {
                self.same(Some(value), &first.ty, found);
            }
            let row = &decl.signature.effects;
            self.same(r, &rest(&decl.signature, row), &rest(&imp.signature, row));
        }
    }

    // ---- declarations ---------------------------------------------------

    fn function_known(&mut self, f: FnId) -> bool {
        let known = f.0 < self.program.functions.len();
        if !known {
            self.report(None, ViolationKind::UnknownFunction(f));
        }
        known
    }

    fn effect_known(&mut self, op: EffectOpId) -> bool {
        let known = op.0 < self.program.operations.len();
        if !known {
            self.report(None, ViolationKind::UnknownEffect(op));
        }
        known
    }

    /// The body of a handler for the operations `first..first + count`. The
    /// caller needs every other operation of its row, unless `label` takes the
    /// console.
    #[allow(clippy::too_many_arguments)]
    fn handled_body(
        &mut self,
        b: usize,
        position: usize,
        v: ValueId,
        ty: &IrTy,
        r: Option<ValueId>,
        (first, count): (EffectOpId, usize),
        label: bool,
    ) {
        match self.use_value(b, position, v) {
            Some(IrTy::Function(params, res, row)) => {
                self.arity(r, 0, params.len());
                self.same(r, res, ty);
                for &e in &row.operations {
                    if (e < first || e.0 - first.0 >= count) && !(label && self.console_label(e)) {
                        self.declared_by_caller(e);
                    }
                }
            }
            Some(other) => self.shape(Some(v), "function", other),
            None => {}
        }
    }

    /// A clause has the signature of its operation. It runs without the
    /// handler, so the caller needs its whole row, but for `own` not the access
    /// to the one cell that a capture owns.
    fn handler_clause(
        &mut self,
        b: usize,
        position: usize,
        v: ValueId,
        op: Option<EffectOpId>,
        own: bool,
    ) {
        match self.use_value(b, position, v) {
            Some(IrTy::Function(params, res, row)) => {
                if let Some((expected, ret)) = op
                    .and_then(|op| self.program.operations.get(op.0))
                    .and_then(|o| o.signature.as_ref())
                {
                    if self.arity(Some(v), expected.len(), params.len()) {
                        for (a, b) in expected.iter().zip(params) {
                            self.same(Some(v), a, b);
                        }
                    }
                    self.same(Some(v), ret, res);
                }
                for &e in &row.operations {
                    if !(own && self.operation_is(e, &["$cell.get", "$cell.set", "$cell.take"])) {
                        self.declared_by_caller(e);
                    }
                }
            }
            Some(other) => self.shape(Some(v), "function", other),
            None => {}
        }
    }

    fn operation_is(&self, op: EffectOpId, names: &[&str]) -> bool {
        self.program
            .operations
            .get(op.0)
            .is_some_and(|o| names.contains(&o.item.name.as_str()))
    }

    /// The instruction that defines `v`. A block parameter has none.
    fn definition(&self, v: ValueId) -> Option<&'p Op> {
        let (site, _) = self.defs.get(&v)?;
        let block = &self.function.blocks[site.block];
        Some(&block.instructions[site.position.checked_sub(1)?].op)
    }

    /// The buffer of a `Console.capture`: a new `Cell[String]` of this function
    /// that is all that its clause can reach. The clause is the closure over
    /// the cell, or the result of a call with only the cell. State elsewhere
    /// cannot observe such a cell, so its use needs no effect.
    fn own_buffer(&self, clause: ValueId) -> Option<ValueId> {
        let made = match self.definition(clause)? {
            Op::Closure(_, env) => self.definition(*env)?,
            op => op,
        };
        let (Op::Environment(_, args)
        | Op::Call {
            target: Callee::Direct(_),
            args,
            ..
        }) = made
        else {
            return None;
        };
        let &[cell] = args.as_slice() else {
            return None;
        };
        let (IrTy::Adt(id, _), Op::Record(fields)) = (self.peek(cell)?, self.definition(cell)?)
        else {
            return None;
        };
        let [(_, text)] = fields.as_slice() else {
            return None;
        };
        (self.program.adts.get(id.0)?.item.name == "$Cell"
            && self.peek(*text) == Some(&IrTy::String))
        .then_some(cell)
    }

    /// Whether `$cell.get` reads the buffer of a capture in this function.
    fn reads_buffer(&self, op: EffectOpId, args: &[ValueId]) -> bool {
        let &[cell] = args else { return false };
        self.operation_is(op, &["$cell.get"])
            && self
                .function
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|i| {
                    matches!(i.op, Op::Handle(e, _, clause)
                        if self.operation_is(e, &["Console.collect"])
                            && self.own_buffer(clause) == Some(cell))
                })
    }

    /// What `effects { Console }` grants: the host operations of the label,
    /// and `Console.route` with the two operations that it tells apart.
    fn console_label(&self, op: EffectOpId) -> bool {
        self.program.operations.get(op.0).is_some_and(|o| {
            let name = o.item.name.as_str();
            let host = ["Console.", "Cli.", "Io.std"];
            o.signature.is_none() && host.iter().any(|p| name.starts_with(p))
                || matches!(name, "Console.write" | "Console.collect" | "Console.route")
        })
    }

    fn declared_by_caller(&mut self, op: EffectOpId) {
        if !self.function.signature.effects.operations.contains(&op) {
            self.report(None, ViolationKind::UndeclaredEffect(op));
        }
    }

    /// Instantiated field types of a record ADT.
    fn record_fields(&mut self, value: Option<ValueId>, ty: &IrTy) -> Option<Vec<IrTy>> {
        if let IrTy::Adt(id, args) = ty
            && let Some(adt) = self.program.adts.get(id.0)
            && let Shape::Record(fields) = &adt.shape
        {
            if adt.params.len() != args.len() {
                return None; // reported by closed_ty
            }
            return Some(fields.iter().map(|f| subst(&f.ty, args)).collect());
        }
        if !matches!(ty, IrTy::Adt(id, _) if id.0 >= self.program.adts.len()) {
            self.shape(value, "record", ty);
        }
        None
    }

    /// Instantiated payload types of every variant of an enum ADT.
    fn enum_variants(&mut self, value: Option<ValueId>, ty: &IrTy) -> Option<Vec<Vec<IrTy>>> {
        if let IrTy::Adt(id, args) = ty
            && let Some(adt) = self.program.adts.get(id.0)
            && let Shape::Enum(variants) = &adt.shape
        {
            if adt.params.len() != args.len() {
                return None;
            }
            return Some(
                variants
                    .iter()
                    .map(|(_, fields)| fields.iter().map(|f| subst(&f.ty, args)).collect())
                    .collect(),
            );
        }
        if !matches!(ty, IrTy::Adt(id, _) if id.0 >= self.program.adts.len()) {
            self.shape(value, "enum", ty);
        }
        None
    }

    /// Some(None) when the enum is known but the variant is not.
    fn enum_payload(
        &mut self,
        value: Option<ValueId>,
        ty: &IrTy,
        variant: VariantId,
    ) -> Option<Option<Vec<IrTy>>> {
        let mut variants = self.enum_variants(value, ty)?;
        if variant.0 < variants.len() {
            Some(Some(variants.swap_remove(variant.0)))
        } else {
            self.report(value, ViolationKind::UnknownVariant(variant));
            Some(None)
        }
    }

    /// Core types are closed and name only declared items.
    fn closed_ty(&mut self, ty: &IrTy) {
        let mut kinds = Vec::new();
        ty_violations(self.program, ty, None, &mut kinds);
        kinds.into_iter().for_each(|k| self.report(None, k));
    }

    fn closed_effects(&mut self, effects: &Effects) {
        let mut kinds = Vec::new();
        effects_violations(self.program, effects, &mut kinds);
        kinds.into_iter().for_each(|k| self.report(None, k));
    }

    fn span_in_range(&mut self, span: Span) {
        if !span_ok(self.program, span) {
            self.report(None, ViolationKind::SpanOutOfRange);
        }
    }
}

/// Replace declaration parameters by the instance's arguments.
pub(crate) fn subst(ty: &IrTy, args: &[IrTy]) -> IrTy {
    let all = |ts: &[IrTy]| ts.iter().map(|t| subst(t, args)).collect();
    match ty {
        IrTy::Param(p) => args.get(p.0).cloned().unwrap_or_else(|| ty.clone()),
        IrTy::Adt(id, ts) => IrTy::Adt(*id, all(ts)),
        IrTy::Dyn(id, ts) => IrTy::Dyn(*id, all(ts)),
        IrTy::Array(t) => IrTy::Array(Box::new(subst(t, args))),
        IrTy::Slice(t) => IrTy::Slice(Box::new(subst(t, args))),
        IrTy::Function(ps, r, e) => IrTy::Function(all(ps), Box::new(subst(r, args)), e.clone()),
        _ => ty.clone(),
    }
}

/// Successor blocks in exit order, including out-of-range targets.
/// The ordinary successors and then the cleanup handler, if any.
pub(crate) fn successors(block: &BasicBlock) -> Vec<BlockId> {
    let mut out = ordinary(block);
    out.extend(block.unwind);
    out
}

/// Which blocks ordinary edges reach from entry, and which are reached
/// through a cleanup handler, in any number of steps.
fn regions(blocks: &[BasicBlock]) -> (Vec<bool>, Vec<bool>) {
    let n = blocks.len();
    let walk = |starts: Vec<usize>, all: bool| {
        let mut seen = vec![false; n];
        let mut stack = starts;
        while let Some(b) = stack.pop() {
            if b >= n || seen[b] {
                continue;
            }
            seen[b] = true;
            let next = if all {
                successors(&blocks[b])
            } else {
                ordinary(&blocks[b])
            };
            stack.extend(next.into_iter().map(|t| t.0));
        }
        seen
    };
    let handlers = blocks
        .iter()
        .filter_map(|b| b.unwind.map(|h| h.0))
        .collect();
    (walk(vec![0], false), walk(handlers, true))
}

fn ordinary(block: &BasicBlock) -> Vec<BlockId> {
    match block.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Jump(e) | Exit::TailJump(e)) => vec![e.target],
        Some(Exit::Branch { then_, else_, .. }) => vec![then_.target, else_.target],
        Some(Exit::Switch { cases, default, .. }) => cases
            .iter()
            .map(|c| c.edge.target)
            .chain(default.iter().map(|e| e.target))
            .collect(),
        _ => vec![],
    }
}

/// Per block, whether it closes an unwind cycle: true when its `unwind` handler
/// leads back through the handler graph to a handler whose ordinary region
/// contains the block, or one of its ordinary edges enters a handler whose
/// region contains it. The handler graph has an edge `h -> h'` when a block
/// of `h`'s region names `h'` as its handler.
fn unwind_cycles(blocks: &[BasicBlock]) -> Vec<bool> {
    let n = blocks.len();
    let targets = |ts: Vec<BlockId>| -> Vec<usize> {
        ts.into_iter().map(|t| t.0).filter(|&t| t < n).collect()
    };
    let handler = |b: usize| blocks[b].unwind.map(|h| h.0).filter(|&h| h < n);
    let walk = |starts: Vec<usize>, next: &dyn Fn(usize) -> Vec<usize>| {
        let mut seen = vec![false; n];
        let mut stack = starts;
        while let Some(b) = stack.pop() {
            if !seen[b] {
                seen[b] = true;
                stack.extend(next(b));
            }
        }
        seen
    };
    let mut is_handler = vec![false; n];
    for b in 0..n {
        if let Some(h) = handler(b) {
            is_handler[h] = true;
        }
    }
    // The ordinary region of each handler.
    let region: Vec<Vec<bool>> = (0..n)
        .map(|h| {
            if is_handler[h] {
                walk(vec![h], &|b| targets(ordinary(&blocks[b])))
            } else {
                vec![false; n]
            }
        })
        .collect();
    let inner = |h: usize| -> Vec<usize> {
        (0..n)
            .filter(|&x| region[h][x])
            .filter_map(handler)
            .collect()
    };
    // `reaches[a][h]`: handler `h` is `a` or reached from it.
    let reaches: Vec<Vec<bool>> = (0..n)
        .map(|a| {
            if is_handler[a] {
                walk(vec![a], &inner)
            } else {
                vec![false; n]
            }
        })
        .collect();
    (0..n)
        .map(|x| {
            let closes =
                handler(x).is_some_and(|h2| (0..n).any(|h| region[h][x] && reaches[h2][h]));
            let reenters = targets(ordinary(&blocks[x]))
                .into_iter()
                .any(|t| is_handler[t] && region[t][x]);
            closes || reenters
        })
        .collect()
}

/// The entry and body nodes of block `b` in the split graph.
fn entry(b: usize) -> usize {
    2 * b
}

fn body(b: usize) -> usize {
    2 * b + 1
}

/// Dominators of the split graph: block `b` becomes `entry(b)`, where its
/// parameters are defined, and `body(b)`, past its instructions. `entry(b)`
/// leads to `body(b)` and, when `b` has a handler `h`, to `entry(h)`: a
/// trap anywhere in `b` enters `h` before any of `b`'s results exist.
/// `body(b)` leads to `entry(s)` for each ordinary successor `s`.
fn split_dominators(blocks: &[BasicBlock]) -> Vec<Option<usize>> {
    split_dominators_with(blocks, &[])
}

/// [`split_dominators`] for a backend whose block `from` can also enter the
/// handler `to` before running its own instructions, as `(from, to)` edges.
pub(crate) fn split_dominators_with(
    blocks: &[BasicBlock],
    handlers: &[(usize, usize)],
) -> Vec<Option<usize>> {
    let n = blocks.len();
    let mut succ = vec![Vec::new(); 2 * n];
    for (b, block) in blocks.iter().enumerate() {
        succ[entry(b)].push(body(b));
        if let Some(h) = block.unwind.filter(|h| h.0 < n) {
            succ[entry(b)].push(entry(h.0));
        }
        succ[body(b)] = ordinary(block)
            .into_iter()
            .filter(|t| t.0 < n)
            .map(|t| entry(t.0))
            .collect();
    }
    for &(from, to) in handlers {
        succ[entry(from)].push(entry(to));
    }
    dominators_of(&succ)
}

/// Dominators of the block graph, handlers included.
#[cfg(test)]
fn dominators(blocks: &[BasicBlock]) -> Vec<Option<usize>> {
    let n = blocks.len();
    let succ: Vec<Vec<usize>> = blocks
        .iter()
        .map(|b| {
            successors(b)
                .into_iter()
                .map(|t| t.0)
                .filter(|&t| t < n)
                .collect()
        })
        .collect();
    dominators_of(&succ)
}

/// Lengauer and Tarjan, "A Fast Algorithm for Finding Dominators in a
/// Flowgraph", with path compression alone: O(m log n) also for loops with
/// many latches or exits. Node 0 is the entry and successors are in range.
/// Entry is its own immediate dominator; unreachable nodes get None.
pub(in crate::ir) fn dominators_of(succ: &[Vec<usize>]) -> Vec<Option<usize>> {
    const NONE: usize = usize::MAX;
    let n = succ.len();
    if n == 0 {
        return Vec::new();
    }
    // Iterative depth-first preorder from entry. Everything below except
    // `succ` and the result uses these numbers.
    let mut order = vec![0];
    let mut number = vec![NONE; n];
    let mut parent = vec![0];
    let mut stack = vec![(0usize, 0usize)];
    number[0] = 0;
    while let Some(&mut (node, ref mut next)) = stack.last_mut() {
        if let Some(&s) = succ[node].get(*next) {
            *next += 1;
            if number[s] == NONE {
                number[s] = order.len();
                order.push(s);
                parent.push(number[node]);
                stack.push((s, 0));
            }
        } else {
            stack.pop();
        }
    }
    let count = order.len();
    let mut preds = vec![Vec::new(); count];
    for (b, &node) in order.iter().enumerate() {
        for &s in &succ[node] {
            preds[number[s]].push(b);
        }
    }
    let mut semi: Vec<_> = (0..count).collect();
    let mut label = semi.clone();
    let mut above = vec![NONE; count];
    let mut path = Vec::new();
    // The node with the least semidominator on the linked path to `v`.
    let mut eval = |above: &mut [usize], semi: &[usize], v: usize| {
        if above[v] == NONE {
            return v;
        }
        let mut x = v;
        while above[above[x]] != NONE {
            path.push(x);
            x = above[x];
        }
        while let Some(x) = path.pop() {
            let up = above[x];
            if semi[label[up]] < semi[label[x]] {
                label[x] = label[up];
            }
            above[x] = above[up];
        }
        label[v]
    };
    let mut idom = vec![0; count];
    let mut waiting = vec![Vec::new(); count];
    for w in (1..count).rev() {
        for &v in &preds[w] {
            let u = eval(&mut above, &semi, v);
            semi[w] = semi[w].min(semi[u]);
        }
        waiting[semi[w]].push(w);
        let up = parent[w];
        above[w] = up;
        for v in std::mem::take(&mut waiting[up]) {
            let u = eval(&mut above, &semi, v);
            idom[v] = if semi[u] < semi[v] { u } else { up };
        }
    }
    let mut result = vec![None; n];
    result[0] = Some(0);
    for w in 1..count {
        if idom[w] != semi[w] {
            idom[w] = idom[idom[w]];
        }
        result[order[w]] = Some(order[idom[w]]);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::core::{Edge, Terminator};

    fn graph(edges: &[&[usize]]) -> Vec<BasicBlock> {
        let span = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        let edge = |t: usize| Edge {
            target: BlockId(t),
            args: vec![],
        };
        edges
            .iter()
            .map(|succ| BasicBlock {
                span,
                params: vec![],
                instructions: vec![],
                unwind: None,
                terminator: Some(Terminator {
                    span,
                    kind: match succ {
                        [] => Exit::Unreachable,
                        [t] => Exit::Jump(edge(*t)),
                        [a, b] => Exit::Branch {
                            condition: ValueId(0),
                            then_: edge(*a),
                            else_: edge(*b),
                        },
                        _ => unreachable!(),
                    },
                }),
            })
            .collect()
    }

    #[test]
    fn dominator_trees() {
        // Diamond 0 -> {1, 2} -> 3, then a loop 3 <-> 4, 5 unreachable,
        // and an out-of-range target that must be ignored.
        let blocks = graph(&[&[1, 2], &[3], &[3], &[4, 9], &[3], &[3]]);
        assert_eq!(
            dominators(&blocks),
            [Some(0), Some(0), Some(0), Some(0), Some(3), None]
        );
        // Irreducible: 0 -> {1, 2}, 1 <-> 2.
        let blocks = graph(&[&[1, 2], &[2], &[1]]);
        assert_eq!(dominators(&blocks), [Some(0), Some(0), Some(0)]);
    }
}
