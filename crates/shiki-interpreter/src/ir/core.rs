//! Closed instances in execution order. Block zero is entry. Its parameters
//! are the function arguments. All definitions share one function-wide space.
use super::*;

#[derive(Debug)]
pub struct Function {
    pub signature: Signature,
    pub blocks: Vec<BasicBlock>,
    next_value: usize,
}

#[derive(Debug)]
pub struct BasicBlock {
    pub span: Span,
    pub params: Vec<Definition>,
    pub instructions: Vec<Instruction>,
    /// None only during construction. Verification must reject open blocks.
    pub terminator: Option<Terminator>,
}

#[derive(Debug)]
pub struct Definition {
    pub id: ValueId,
    pub ty: IrTy,
    pub span: Span,
}

#[derive(Debug)]
pub struct Instruction {
    pub result: Definition,
    pub op: Op,
}

/// Arguments are transferred simultaneously to the destination parameters.
#[derive(Debug)]
pub struct Edge {
    pub target: BlockId,
    pub args: Vec<ValueId>,
}

/// A match implicitly prepends all payload fields in declaration order
/// to edge.args. Only the destination parameters name those fields.
#[derive(Debug)]
pub struct SwitchCase {
    pub variant: VariantId,
    pub edge: Edge,
}

#[derive(Debug)]
pub struct Terminator {
    pub span: Span,
    pub kind: Exit,
}

#[derive(Debug)]
pub enum Exit {
    Return(ValueId),
    Jump(Edge),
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
    Trap {
        code: String,
        message: String,
    },
    Unreachable,
}

#[derive(Debug)]
pub enum Callee {
    Direct(FnId),
    Closure(ValueId),
    Dyn { receiver: ValueId, method: FnId },
}

/// Members are declaration indices relative to the aggregate or variant.
/// Captures use the lifted function's logical environment field order.
#[derive(Debug)]
pub enum Op {
    Literal(Literal),
    CheckedAdd(ValueId, ValueId),
    CheckedDiv(ValueId, ValueId),
    Call {
        target: Callee,
        args: Vec<ValueId>,
        effects: Effects,
    },
    Perform(EffectOpId, Vec<ValueId>),
    Record(Vec<(FieldId, ValueId)>),
    Field(ValueId, FieldId),
    Variant(VariantId, Vec<ValueId>),
    IsVariant(ValueId, VariantId),
    Array(Vec<ValueId>),
    Length(ValueId),
    Index(ValueId, ValueId),
    View {
        source: ValueId,
        start: ValueId,
        end: ValueId,
    },
    Environment(FnId, Vec<ValueId>),
    Capture(ValueId, FieldId),
    Closure(FnId, ValueId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapClass {
    /// Preserve occurrence, order and span, including potential divergence.
    Semantic,
    /// Depth limits. May be delayed or eliminated, never speculated.
    Resource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        match self {
            Self::Perform(..) => Behavior::Effectful,
            Self::Call { effects, .. }
                if effects.tail.is_some() || !effects.operations.is_empty() =>
            {
                Behavior::Effectful
            }
            Self::Call { .. }
            | Self::CheckedAdd(..)
            | Self::CheckedDiv(..)
            | Self::Index(..)
            | Self::View { .. } => Behavior::MayTrap(TrapClass::Semantic),
            Self::Record(_)
            | Self::Variant(..)
            | Self::Array(_)
            | Self::Environment(..)
            | Self::Closure(..) => Behavior::MayTrap(TrapClass::Resource),
            Self::Literal(_)
            | Self::Field(..)
            | Self::IsVariant(..)
            | Self::Length(_)
            | Self::Capture(..) => Behavior::Total,
        }
    }
}

impl Function {
    pub fn new(signature: Signature) -> Self {
        Self {
            signature,
            blocks: Vec::new(),
            next_value: 0,
        }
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
        });
        id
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
