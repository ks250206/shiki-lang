//! Core verifier (ADR 0258, ADR 0261). Declarations (modules, traits,
//! operations, ADTs) are checked first. Per function, one pass registers
//! every definition, a second checks uses, types, edges and exits. Dominance is required only
//! in blocks reachable from entry; every other check covers all blocks.
use super::core::{self, BasicBlock, Callee, Edge, Exit, Op};
use super::{
    Adt, AdtId, BlockId, EffectOpId, Effects, FieldId, FnId, IrTy, Literal, ModuleId, Named,
    Program, Shape, Span, TraitId, TypeParamId, ValueId, VariantId,
};
use std::collections::{BTreeMap, BTreeSet};

/// Immutable evidence consumed by the VM and code generators.
#[derive(Debug)]
pub struct Verified<'a>(&'a Program<core::Function>);

/// The field is private to this module: [`verify`] is the only constructor.
impl<'a> Verified<'a> {
    pub fn program(&self) -> &'a Program<core::Function> {
        self.0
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

/// A top-level declaration, ordered as dump_core prints them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Declaration {
    Module(ModuleId),
    Trait(TraitId),
    Operation(EffectOpId),
    Adt(AdtId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ViolationKind {
    /// Entry parameters differ from signature.params in count or type.
    EntrySignatureMismatch,
    EdgeToEntry,
    MissingTerminator,
    /// A use names a value no block parameter or instruction defines.
    UndefinedValue,
    /// The function has no blocks, so no entry.
    MissingEntry,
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
    UnknownAdt(AdtId),
    UnknownTrait(TraitId),
    UnknownEffect(EffectOpId),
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
}

/// Certify a whole Core program. Violations come back sorted by sort_key,
/// ties in check order.
pub fn verify(program: &Program<core::Function>) -> Result<Verified<'_>, Vec<Violation>> {
    let mut out = Vec::new();
    check_declarations(program, &mut out);
    for (index, function) in program.functions.iter().enumerate() {
        FunctionCheck::new(program, FnId(index), function, &mut out).run();
    }
    if out.is_empty() {
        Ok(Verified(program))
    } else {
        out.sort_by_key(Violation::sort_key);
        Err(out)
    }
}

/// Modules, traits, operations and ADTs, in that order.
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
        named(Declaration::Operation(EffectOpId(i)), e);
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
        IrTy::Unit | IrTy::Never | IrTy::Int | IrTy::Bool | IrTy::String | IrTy::StrView => {}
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
    /// Immediate dominator per block; None when unreachable from entry.
    idom: Vec<Option<usize>>,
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

    fn run(mut self) {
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
        self.closed_ty(&sig.result);
        self.closed_effects(&sig.effects);
        if f.blocks.is_empty() {
            self.report(None, ViolationKind::MissingEntry);
            return;
        }
        self.register_definitions();
        self.idom = dominators(&f.blocks);
        for (b, block) in f.blocks.iter().enumerate() {
            self.check_block(b, block);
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
        } else if self.idom[b].is_none() {
            // Unreachable users: any definition elsewhere is vacuously
            // dominating; see ADR 0261.
            true
        } else {
            self.strictly_dominates(site.block, b)
        };
        if !available {
            self.report(Some(v), ViolationKind::DominanceViolation);
        }
        Some(ty)
    }

    fn strictly_dominates(&self, d: usize, mut b: usize) -> bool {
        while let Some(parent) = self.idom[b] {
            if parent == b {
                return false; // entry
            }
            if parent == d {
                return true;
            }
            b = parent;
        }
        false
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
                };
                self.same(r, &expected, ty);
            }
            Op::CheckedAdd(x, y) | Op::CheckedDiv(x, y) => {
                self.expect(b, position, *x, &IrTy::Int);
                self.expect(b, position, *y, &IrTy::Int);
                self.same(r, &IrTy::Int, ty);
            }
            Op::Call {
                target,
                args,
                effects,
            } => self.check_call(b, position, target, args, effects, ty, result),
            Op::Perform(op, args) => {
                for &v in args {
                    self.use_value(b, position, v);
                }
                if self.effect_known(*op) {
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
            Op::Environment(f, captures) => {
                for &v in captures {
                    self.use_value(b, position, v);
                }
                if self.function_known(*f) {
                    self.same(r, &IrTy::Environment(*f), ty);
                }
            }
            Op::Capture(env, _) => {
                if let Some(found) = self.use_value(b, position, *env)
                    && !matches!(found, IrTy::Environment(_))
                {
                    self.shape(Some(*env), "environment", found);
                }
            }
            Op::Closure(f, env) => {
                let env_ty = self.use_value(b, position, *env);
                if !self.function_known(*f) {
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
            Callee::Direct(f) => self.function_known(*f).then(|| {
                let sig = &self.program.functions[f.0].signature;
                (
                    sig.params.iter().map(|p| p.ty.clone()).collect(),
                    sig.result.clone(),
                    sig.effects.clone(),
                )
            }),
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
                    Some(IrTy::Dyn(..)) | None => {}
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
            }
            Exit::Jump(edge) => self.check_edge(b, position, edge, &[]),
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
fn subst(ty: &IrTy, args: &[IrTy]) -> IrTy {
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
pub(super) fn successors(block: &BasicBlock) -> Vec<BlockId> {
    match block.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Jump(e)) => vec![e.target],
        Some(Exit::Branch { then_, else_, .. }) => vec![then_.target, else_.target],
        Some(Exit::Switch { cases, default, .. }) => cases
            .iter()
            .map(|c| c.edge.target)
            .chain(default.iter().map(|e| e.target))
            .collect(),
        _ => vec![],
    }
}

/// Cooper, Harvey and Kennedy, "A Simple, Fast Dominance Algorithm".
/// Entry is its own immediate dominator; unreachable blocks get None.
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
    // Iterative depth-first postorder from entry.
    let mut order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    let mut stack = vec![(0usize, 0usize)];
    visited[0] = true;
    while let Some(&mut (node, ref mut next)) = stack.last_mut() {
        if let Some(&s) = succ[node].get(*next) {
            *next += 1;
            if !visited[s] {
                visited[s] = true;
                stack.push((s, 0));
            }
        } else {
            order.push(node);
            stack.pop();
        }
    }
    let mut rank = vec![usize::MAX; n];
    for (i, &b) in order.iter().enumerate() {
        rank[b] = i;
    }
    let mut preds = vec![Vec::new(); n];
    for (b, ss) in succ.iter().enumerate() {
        if visited[b] {
            for &s in ss {
                preds[s].push(b);
            }
        }
    }
    let mut idom: Vec<Option<usize>> = vec![None; n];
    idom[0] = Some(0);
    let intersect = |idom: &[Option<usize>], mut a: usize, mut b: usize| {
        while a != b {
            while rank[a] < rank[b] {
                a = idom[a].expect("processed");
            }
            while rank[b] < rank[a] {
                b = idom[b].expect("processed");
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().rev().skip(1) {
            let mut new = None;
            for &p in &preds[b] {
                if idom[p].is_some() {
                    new = Some(match new {
                        None => p,
                        Some(cur) => intersect(&idom, p, cur),
                    });
                }
            }
            if new.is_some() && idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
    }
    idom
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
