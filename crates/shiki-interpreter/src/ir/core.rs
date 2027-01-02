//! Closed instances in execution order. Block zero is entry. Its parameters
//! are the function arguments. All definitions share one function-wide space.
use super::*;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiftedKind {
    Lambda,
    FunctionItem,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Function {
    pub signature: Signature,
    /// Direct call retaining lambda depth diagnostics (ADR 0284).
    #[serde(default)] // Core emitted before ADR 0284 has no direct lambdas.
    pub(crate) direct_lambda: bool,
    pub lifted: Option<core::LiftedKind>,
    /// `Some((trait, slot))` marks the bodiless declaration of that trait's
    /// `slot`-th method: the only function without blocks, the only target
    /// of `Callee::Dyn`, and one row of the table `Op::MakeDyn` supplies.
    /// Its first parameter is the trait object (ADR 0265).
    pub declaration: Option<(TraitId, usize)>,
    pub blocks: Vec<BasicBlock>,
    /// The generic template and closed type arguments this specialization
    /// came from; `None` for functions without type parameters.
    pub instance: Option<Instance>,
    /// Field types of this lifted function’s environment, in capture order.
    pub captures: Vec<IrTy>,
    /// Native emitters only (ADR 0422). Logical callees, outermost first, by
    /// block. Empty for unexpanded functions. Never accepted from a bridge.
    #[serde(skip)]
    pub(crate) inline_paths: Vec<Vec<FnId>>,
    /// Native emitters only (ADR 0281, #1266). Direct calls without effects
    /// may remain beside the tail edge. Never accepted from a bridge.
    #[serde(skip)]
    pub(crate) tail_calls: bool,
    next_value: usize,
}

/// Provenance of a monomorphized function: the HIR function (an index into
/// the HIR program, not into Core) and its type arguments in parameter order.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub source: FnId,
    pub types: Vec<IrTy>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct BasicBlock {
    pub span: Span,
    pub params: Vec<Definition>,
    pub instructions: Vec<Instruction>,
    /// None only during construction. Verification must reject open blocks.
    pub terminator: Option<Terminator>,
    /// The cleanup handler (ADR 0269, #468). A trap raised by any
    /// instruction or exit of this block, including inside a callee, enters
    /// the handler without arguments. The first trap stays in flight, and
    /// later traps are dropped, until an [`Exit::Resume`] raises it again.
    /// The handler may use only values available at entry to this block.
    pub unwind: Option<BlockId>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Definition {
    pub id: ValueId,
    pub ty: IrTy,
    pub span: Span,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Instruction {
    pub result: Definition,
    pub op: Op,
}

/// Arguments are transferred simultaneously to the destination parameters.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Edge {
    pub target: BlockId,
    pub args: Vec<ValueId>,
}

/// A match implicitly prepends all payload fields in declaration order
/// to edge.args. Only the destination parameters name those fields.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct SwitchCase {
    pub variant: VariantId,
    pub edge: Edge,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct Terminator {
    pub span: Span,
    pub kind: Exit,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub enum Exit {
    Return(ValueId),
    Jump(Edge),
    /// Logical self-call at the terminator span, reusing the physical frame (ADR 0281).
    TailJump(Edge),
    Branch {
        condition: ValueId,
        then_: Edge,
        else_: Edge,
    },
    Switch {
        value: ValueId,
        cases: Vec<SwitchCase>,
        /// No implicit arguments. May be absent only for exhaustive cases.
        default: Option<Edge>,
    },
    /// Raise a runtime trap at the terminator span, as a contract check
    /// does (`SHK-R004`, #468). It enters the block's handler, if any.
    Trap {
        code: String,
        message: String,
    },
    Unreachable,
    /// Raise the trap in flight again: enter this block's handler, or leave
    /// the function with it. Only blocks reached through a handler may
    /// resume, and they may not return (ADR 0269, #468).
    Resume,
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub enum Callee {
    Direct(FnId),
    Closure(ValueId),
    Dyn { receiver: ValueId, method: FnId },
}

/// Members are declaration indices relative to the aggregate or variant.
/// Captures use the lifted function's logical environment field order.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub enum Op {
    Literal(Literal),
    CheckedAdd(ValueId, ValueId),
    CheckedDiv(ValueId, ValueId),
    /// Int `-`, `*` and `%` with the evaluator's overflow and zero-divisor
    /// traps (#465).
    CheckedSub(ValueId, ValueId),
    CheckedMul(ValueId, ValueId),
    CheckedRem(ValueId, ValueId),
    /// Int unary `-`: traps on `Int.MIN` (#465).
    CheckedNeg(ValueId),
    /// Ordering on Int; `Eq`/`Ne` on two scalars of one type (#465).
    Compare(Compare, ValueId, ValueId),
    /// Bool `!` (#465).
    Not(ValueId),
    Call {
        target: Callee,
        args: Vec<ValueId>,
        effects: Effects,
    },
    /// Invoke body under a scoped operation binding (ADR 0280).
    Handle(EffectOpId, ValueId, ValueId),
    Perform(EffectOpId, Vec<ValueId>),
    Record(Vec<(FieldId, ValueId)>),
    Field(ValueId, FieldId),
    Variant(VariantId, Vec<ValueId>),
    IsVariant(ValueId, VariantId),
    Array(Vec<ValueId>),
    /// Elements of an array or slice, chars of a string or view.
    Length(ValueId),
    Index(ValueId, ValueId),
    /// Elements or chars `start..<end` of the source, sharing its storage.
    View {
        source: ValueId,
        start: ValueId,
        end: ValueId,
    },
    /// A string constant (ADR 0268).
    Text(String),
    /// UTF-8 bytes of a string or view.
    ByteLength(ValueId),
    /// A logically new array equal to `source` but at `index`. Values are
    /// never changed in place: an alias of `source` keeps the old elements
    /// (ADR 0268). A target reuses the storage only when it owns it alone.
    Update {
        source: ValueId,
        index: ValueId,
        value: ValueId,
    },
    /// A logically new array with `value` appended.
    Push(ValueId, ValueId),
    /// A new string, the left text followed by the right.
    Concat(ValueId, ValueId),
    /// An owned copy of a view: `to_array` of a slice, `to_string` of a
    /// string view.
    Own(ValueId),
    Environment(FnId, Vec<ValueId>),
    Capture(ValueId, FieldId),
    Closure(FnId, ValueId),
    /// Pair a value with the implementation of the result's trait for its
    /// type: `methods[i]` implements the trait's i-th declaration, in
    /// declaration (FnId) order. A logical table, not an address.
    MakeDyn {
        value: ValueId,
        methods: Vec<FnId>,
    },
    /// A primitive operation of `F64`, `Char` or strings, or a structural
    /// comparison or text of a value (ADR 0288).
    Intrinsic(super::intrinsic::Intrinsic, Vec<ValueId>),
    /// Invoke the body under one binding of a whole effect group, with one
    /// clause for each operation in declaration order (ADR 0398).
    HandleGroup(super::GroupId, ValueId, Vec<(EffectOpId, ValueId)>),
    /// Private to native lowering after Core import (ADR 0442).
    #[serde(skip)]
    NativeText(Vec<ValueId>),
    /// Keep a fused prelude call's depth and cancellation checks in place.
    #[serde(skip)]
    NativeCallCheck(FnId),
}

/// The scalar comparisons of [`Op::Compare`].
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Compare {
    /// The source operator, as `==` or `<=`.
    pub fn of(op: &str) -> Option<Self> {
        Some(match op {
            "==" => Self::Eq,
            "!=" => Self::Ne,
            "<" => Self::Lt,
            "<=" => Self::Le,
            ">" => Self::Gt,
            ">=" => Self::Ge,
            _ => return None,
        })
    }

    /// Whether only Int operands are allowed (orderings).
    pub fn ordering(self) -> bool {
        !matches!(self, Self::Eq | Self::Ne)
    }

    pub fn mnemonic(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Lt => "lt",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapClass {
    /// Preserve occurrence, order and span, including potential divergence.
    Semantic,
    /// Depth limits. May be delayed or eliminated, never speculated.
    Resource,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    Total,
    MayTrap(TrapClass),
    /// Ordered even with a dead result. May also trap, suspend or resume.
    Effectful,
}

impl Op {
    /// Conservative upper bound. Calls can diverge or hit a depth limit
    /// even with a closed empty row, so never speculate them.
    pub fn behavior(&self) -> Behavior {
        use super::intrinsic::Intrinsic as I;
        match self {
            Self::Handle(..) | Self::HandleGroup(..) | Self::Perform(..) => Behavior::Effectful,
            Self::Call { effects, .. }
                if effects.tail.is_some() || !effects.operations.is_empty() =>
            {
                Behavior::Effectful
            }
            Self::Call { .. }
            | Self::NativeCallCheck(_)
            | Self::CheckedAdd(..)
            | Self::CheckedDiv(..)
            | Self::CheckedSub(..)
            | Self::CheckedMul(..)
            | Self::CheckedRem(..)
            | Self::CheckedNeg(..)
            | Self::Index(..)
            | Self::View { .. }
            | Self::Update { .. } => Behavior::MayTrap(TrapClass::Semantic),
            Self::Record(_)
            | Self::Variant(..)
            | Self::Array(_)
            | Self::Push(..)
            | Self::Concat(..)
            | Self::NativeText(_)
            | Self::Own(_)
            | Self::Environment(..)
            | Self::Closure(..)
            | Self::MakeDyn { .. } => Behavior::MayTrap(TrapClass::Resource),
            // `trap.text` records the text of the trap that follows it: its
            // `Unit` result is never used, and it must never be deleted.
            Self::Intrinsic(i, _) if i.records() => Behavior::Effectful,
            // Over 16 MiB is SHK-R007 (ADR 0354), which an unused result must
            // still raise.
            Self::Intrinsic(I::StrUpper | I::StrLower, _) => Behavior::MayTrap(TrapClass::Semantic),
            Self::Intrinsic(i, _) if i.allocates() => Behavior::MayTrap(TrapClass::Resource),
            Self::Intrinsic(..) => Behavior::Total,
            Self::Literal(_)
            | Self::Compare(..)
            | Self::Not(_)
            | Self::Field(..)
            | Self::IsVariant(..)
            | Self::Length(_)
            | Self::ByteLength(_)
            | Self::Text(_)
            | Self::Capture(..) => Behavior::Total,
        }
    }
}

impl Function {
    /// Native lowering sees both the bridge and Rust frontend spellings.
    pub(crate) fn prelude_item(&self) -> Option<(&str, &str)> {
        let (module, item) = self.signature.item.name.rsplit_once("::")?;
        matches!(module, "<prelude>" | super::prelude::PATH).then_some((module, item))
    }

    /// The compiler-owned leaf kernels of ADR 0327 have the same slot
    /// convention: (Array, pure closure) -> Array. The upper reduction tree
    /// is an ordinary caller and must never be partitioned.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn parallel_leaf(&self) -> bool {
        let s = &self.signature;
        let Some((_, name)) = self.prelude_item() else {
            return false;
        };
        matches!(
            name,
            "array_par_map" | "array_par_filter" | "array_par_partials" | "array_par_chunks"
        ) && self.instance.is_some()
            && s.effects == Effects::default()
            && matches!(s.params.as_slice(), [xs, f]
                if matches!(xs.ty, IrTy::Array(_))
                    && matches!(&f.ty, IrTy::Function(_, _, row) if *row == Effects::default()))
            && matches!(s.result, IrTy::Array(_))
    }

    /// Whether concatenating the results of any split of the input, not only
    /// at multiples of 256, gives the result of the whole call (#614).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn parallel_elements(&self) -> bool {
        self.parallel_leaf() && !self.signature.item.name.ends_with("::array_par_partials")
    }

    /// Elide the synthetic forwarding frame for named function values. Check
    /// the complete adapter shape, since callers can also construct Core by hand.
    pub fn item_target(&self) -> Option<FnId> {
        if self.lifted != Some(LiftedKind::FunctionItem) {
            return None;
        }
        let [block] = self.blocks.as_slice() else {
            return None;
        };
        let [call] = block.instructions.as_slice() else {
            return None;
        };
        let Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } = &call.op
        else {
            return None;
        };
        let Exit::Return(v) = block.terminator.as_ref()?.kind else {
            return None;
        };
        // A trait object argument is two words, which the shortcut cannot see.
        let words = |t: &IrTy| !matches!(t, IrTy::Dyn(..));
        (v == call.result.id
            && words(&call.result.ty)
            && block.params.iter().all(|p| words(&p.ty))
            && args
                .iter()
                .copied()
                .eq(block.params.iter().skip(1).map(|p| p.id)))
        .then_some(*id)
    }

    pub fn new(signature: Signature) -> Self {
        Self {
            signature,
            blocks: Vec::new(),
            instance: None,
            declaration: None,
            next_value: 0,
            inline_paths: Vec::new(),
            tail_calls: false,
            direct_lambda: false,
            lifted: None,
            captures: vec![],
        }
    }

    pub(crate) fn inline_path(&self, block: usize) -> &[FnId] {
        self.inline_paths.get(block).map_or(&[], Vec::as_slice)
    }

    fn define(&mut self, span: Span, ty: IrTy) -> Definition {
        let id = ValueId(self.next_value);
        self.next_value += 1;
        Definition { id, ty, span }
    }

    /// Declare parameters before emitting predecessors, including back edges.
    pub fn block(&mut self, span: Span, params: impl IntoIterator<Item = (Span, IrTy)>) -> BlockId {
        let id = BlockId(self.blocks.len());
        let params = params.into_iter().map(|(s, t)| self.define(s, t)).collect();
        self.blocks.push(BasicBlock {
            span,
            params,
            instructions: Vec::new(),
            terminator: None,
            unwind: None,
        });
        id
    }

    /// Protect `block` with the cleanup handler `handler` (#468).
    pub fn set_unwind(&mut self, block: BlockId, handler: Option<BlockId>) {
        self.blocks[block.0].unwind = handler;
    }

    pub fn param(&self, block: BlockId, index: usize) -> ValueId {
        self.blocks[block.0].params[index].id
    }

    /// Builder misuse (foreign index or closed block) is a compiler bug.
    pub fn emit(&mut self, block: BlockId, span: Span, ty: IrTy, op: Op) -> ValueId {
        assert!(self.blocks[block.0].terminator.is_none(), "closed block");
        let result = self.define(span, ty);
        let id = result.id;
        self.blocks[block.0]
            .instructions
            .push(Instruction { result, op });
        id
    }

    pub fn finish(&mut self, block: BlockId, span: Span, kind: Exit) {
        let slot = &mut self.blocks[block.0].terminator;
        assert!(slot.is_none(), "closed block");
        *slot = Some(Terminator { span, kind });
    }
}

/// Check the shared JS, Rust and native subset before emitting any code.
/// Check declarations too, since an unsupported type need not have a literal.
pub fn check_portable_subset(p: &Program<Function>) -> Result<(), Unsupported> {
    check_subset::<false>(p, false)
}

/// JS has its own typed-array helpers. The small Rust emitter still
/// defers these programs to the full standalone runtime.
pub fn check_js_subset(p: &Program<Function>) -> Result<(), Unsupported> {
    check_backend::<false, true>(p, false)
}

pub(crate) fn check_subset<const NATIVE: bool>(
    p: &Program<Function>,
    bootstrap: bool,
) -> Result<(), Unsupported> {
    check_backend::<NATIVE, false>(p, bootstrap)
}

fn check_backend<const NATIVE: bool, const JS: bool>(
    p: &Program<Function>,
    bootstrap: bool,
) -> Result<(), Unsupported> {
    fn excluded<const NATIVE: bool, const JS: bool>(t: &IrTy, bootstrap: bool) -> bool {
        match t {
            IrTy::Octets => !JS && !NATIVE,
            IrTy::Tensor(dtype, _) => {
                !NATIVE || !matches!(dtype.as_str(), "F16" | "BF16" | "F32" | "F64")
            }
            IrTy::F32 => !NATIVE,
            IrTy::F64 => !NATIVE && !JS && !bootstrap,
            IrTy::Char => false,
            IrTy::Array(t) | IrTy::Slice(t) => excluded::<NATIVE, JS>(t, bootstrap),
            IrTy::Adt(_, ts) | IrTy::Dyn(_, ts) => {
                ts.iter().any(|t| excluded::<NATIVE, JS>(t, bootstrap))
            }
            IrTy::Function(ts, r, _) => {
                excluded::<NATIVE, JS>(r, bootstrap)
                    || ts.iter().any(|t| excluded::<NATIVE, JS>(t, bootstrap))
            }
            _ => false,
        }
    }
    for a in &p.adts {
        let bad = |f: &Field| excluded::<NATIVE, JS>(&f.ty, bootstrap);
        if match &a.shape {
            Shape::Record(fs) => fs.iter().any(bad),
            Shape::Enum(vs) => vs.iter().any(|(_, fs)| fs.iter().any(bad)),
        } {
            return Err(Unsupported {
                span: a.item.span,
                feature: "F64 or Char",
            });
        }
    }
    for f in &p.functions {
        let s = &f.signature;
        if excluded::<NATIVE, JS>(&s.result, bootstrap)
            || s.params
                .iter()
                .any(|v| excluded::<NATIVE, JS>(&v.ty, bootstrap))
            || f.captures
                .iter()
                .any(|t| excluded::<NATIVE, JS>(t, bootstrap))
        {
            return Err(Unsupported {
                span: s.item.span,
                feature: "F64 or Char",
            });
        }
        for b in &f.blocks {
            for i in &b.instructions {
                // f64.parses has no F64 operand or result to catch below.
                if !NATIVE
                    && !bootstrap
                    && let Op::Intrinsic(op, _) = &i.op
                    && (op.name().starts_with("f64.") || op.name() == "int.to_f64")
                {
                    return Err(Unsupported {
                        span: i.result.span,
                        feature: "bootstrap numeric intrinsic",
                    });
                }
                let disallowed_handle = match i.op {
                    Op::Handle(id, _, _) => {
                        !NATIVE
                            && !(JS
                                && p.operations
                                    .get(id.0)
                                    .is_some_and(|op| op.signature.is_some()))
                    }
                    // Clauses have closed signatures, so JavaScript runs them.
                    Op::HandleGroup(..) => !NATIVE && !JS,
                    _ => false,
                };
                if disallowed_handle
                    || (!NATIVE && matches!(i.op, Op::NativeText(_) | Op::NativeCallCheck(_)))
                    || matches!(i.op,Op::Intrinsic(op,_) if op.scientific() && !(NATIVE && op.name().starts_with("tensor.")))
                    || (!NATIVE
                        && matches!(i.op, Op::Intrinsic(op, _) if op.xid_bit().is_none() && !(JS && op.js_byte_helper())))
                {
                    return Err(Unsupported {
                        span: i.result.span,
                        feature: "handler or intrinsic",
                    });
                }
            }
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                if excluded::<NATIVE, JS>(&d.ty, bootstrap) {
                    return Err(Unsupported {
                        span: d.span,
                        feature: "F64 or Char",
                    });
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_members_and_effect_boundaries() {
        let x = ValueId(0);
        let field = FieldId(1);
        let op = EffectOpId(2);
        for total in [
            Op::Field(x, field),
            Op::Capture(x, field),
            Op::IsVariant(x, VariantId(0)),
        ] {
            assert_eq!(total.behavior(), Behavior::Total);
        }
        for checked in [
            Op::CheckedDiv(x, x),
            Op::Index(x, x),
            Op::View {
                source: x,
                start: x,
                end: x,
            },
        ] {
            assert_eq!(checked.behavior(), Behavior::MayTrap(TrapClass::Semantic));
        }
        for constructor in [
            Op::Record(vec![]),
            Op::Variant(VariantId(0), vec![x]),
            Op::Array(vec![x]),
            Op::Environment(FnId(0), vec![x]),
            Op::Closure(FnId(0), x),
        ] {
            assert_eq!(
                constructor.behavior(),
                Behavior::MayTrap(TrapClass::Resource)
            );
        }
        for effects in [
            Effects {
                operations: [op].into(),
                tail: None,
            },
            Effects {
                tail: Some(RowParamId(0)),
                ..Effects::default()
            },
        ] {
            assert_eq!(
                Op::Call {
                    target: Callee::Closure(x),
                    args: vec![],
                    effects
                }
                .behavior(),
                Behavior::Effectful
            );
        }
        assert_eq!(Op::Perform(op, vec![]).behavior(), Behavior::Effectful);
    }

    #[test]
    #[should_panic(expected = "closed block")]
    fn cannot_emit_after_return() {
        let span = Span {
            file: 0,
            start: 0,
            end: 1,
        };
        let mut f = Function::new(Signature {
            module: ModuleId(0),
            item: Named {
                name: "id".into(),
                span,
            },
            params: vec![Param {
                item: Named {
                    name: "x".into(),
                    span,
                },
                ty: IrTy::Int,
                local: false,
            }],
            result: IrTy::Int,
            effects: Effects::default(),
        });
        let entry = f.block(span, [(span, IrTy::Int)]);
        f.finish(entry, span, Exit::Return(f.param(entry, 0)));
        f.emit(entry, span, IrTy::Int, Op::Literal(Literal::Int(0)));
    }
}
