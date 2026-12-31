//! Structured checked bodies. Each binding has a unique function-local ID.
use super::*;

#[derive(Debug)]
pub struct Function {
    pub signature: Signature,
    pub lifted: Option<core::LiftedKind>,
    /// Locals initialized by projecting the implicit environment in order.
    pub captures: Vec<LocalId>,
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

impl Function {
    /// A body that lazy lowering could not lower: its failure is reported
    /// if monomorphization reaches it (ADR 0288).
    pub(crate) fn stub(item: Named, module: ModuleId) -> Self {
        let span = item.span;
        Self {
            signature: Signature {
                module,
                item,
                params: vec![],
                result: IrTy::Unit,
                effects: Effects::default(),
            },
            lifted: None,
            captures: vec![],
            type_params: vec![],
            row_params: vec![],
            obligations: vec![],
            scopes: vec![Scope { span, parent: None }],
            locals: Locals::default(),
            params: vec![],
            requires: vec![],
            ensures: vec![],
            body: Expr::new(span, IrTy::Unit, ExprKind::Literal(Literal::Unit)),
        }
    }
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
    /// `let mut`: reassigned by [`StatementKind::Assign`] (#468).
    pub mutable: bool,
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
    /// Scalar operators other than `+` (#465). `And`/`Or` short-circuit.
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// Int `-x` (checked) or Bool `!x` (#465).
    Unary(UnaryOp, Box<Expr>),
    /// A struct or tuple of the record ADT `ty`: fields in source order,
    /// which is evaluation order (#465).
    Record(Vec<(FieldId, Expr)>),
    /// Field of a record ADT value (#465).
    Field(Box<Expr>, FieldId),
    /// A variant of the enum ADT `ty`, payload in order (#465).
    Variant(VariantId, Vec<Expr>),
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
    Handle(EffectOpId, Box<Expr>, Box<Expr>),
    Perform(EffectOpId, Vec<Expr>),
    /// Coerce a value of a type implementing the trait to the trait object
    /// `expr.ty` (`IrTy::Dyn`). The implementation is chosen when the
    /// enclosing function is monomorphized (ADR 0265).
    Coerce(Box<Expr>),
    /// A string literal (ADR 0268).
    Text(String),
    /// `[a, b, c]`: the elements left to right.
    Array(Vec<Expr>),
    /// A sequence operation of arrays, strings and views (ADR 0268).
    Seq(super::seq::SeqOp, Vec<Expr>),
    /// A primitive of `F64`, `Char` or strings, operands left to right
    /// (ADR 0288).
    Intrinsic(super::intrinsic::Intrinsic, Vec<Expr>),
    /// `while condition { body }`, or `loop { body }` without a condition
    /// (#468). The value is Unit unless a `break` gives one.
    Loop {
        id: LoopId,
        condition: Option<Box<Expr>>,
        body: Box<Expr>,
    },
    /// `for binding in start..<end` (or `..=` when `inclusive`) over Int:
    /// both bounds are evaluated once, in order, before the first test.
    ForRange {
        id: LoopId,
        binding: Option<LocalId>,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Box<Expr>,
    },
    /// Leave the loop `id` with a value (Unit when none is written).
    Break(LoopId, Box<Expr>),
    /// Start the next iteration of the loop `id`.
    Continue(LoopId),
    /// `operand?` on an `Option` or a `Result`: the payload of `Some`/`Ok`,
    /// otherwise an early return of the `None`/`Err` value itself (#468).
    Try(Box<Expr>),
    /// A runtime trap whose text is computed: the code (`SHK-R003`), one
    /// space, then the message (ADR 0288). `unwrap`, `expect` and `panic`.
    Trap(Box<Expr>),
    StaticTrap {
        code: &'static str,
        message: String,
    },
}

/// A loop of the function, in source order of the loop keyword (#468).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Sub,
    Mul,
    Div,
    Rem,
    Compare(super::core::Compare),
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

/// The first argument of `Static` and `Dyn` is the receiver. `method`
/// indexes [`Trait::methods`] of the obligation's or object's trait.
#[derive(Debug)]
pub enum Dispatch {
    /// A sealed standard trait has no user trait declaration or vtable.
    Hook {
        receiver: IrTy,
        choices: Vec<(IrTy, FnId)>,
    },
    Direct(FnId),
    /// Resolved to `Callee::Direct` once the receiver type is concrete,
    /// or to `Callee::Dyn` when it is the trait's own object type.
    Static {
        obligation: Obligation,
        method: usize,
    },
    Dyn {
        trait_id: TraitId,
        method: usize,
    },
    Closure(Box<Expr>),
}

/// Trait declarations and implementations, by [`TraitId`] and in source
/// order, for monomorphization (ADR 0265). Impl methods and default bodies
/// are ordinary [`Function`]s of the same program.
#[derive(Debug, Default)]
pub struct Traits {
    pub traits: Vec<Trait>,
    pub impls: Vec<Impl>,
    /// Inherent methods (`impl Int { ... }`) are called directly.
    pub inherent: Vec<FnId>,
}

#[derive(Debug)]
pub struct Trait {
    pub item: Named,
    pub methods: Vec<TraitMethod>,
}

/// `signature.params[0]` is the receiver, of type `IrTy::Param(TypeParamId(0))`
/// (`Self`). A default body is a function whose only type parameter is `Self`.
#[derive(Debug)]
pub struct TraitMethod {
    pub signature: Signature,
    pub default: Option<FnId>,
}

/// `impl[P..] Trait for target`. The target may mention the impl's own
/// parameters (a blanket impl). Methods are listed per trait method; `None`
/// takes the trait's default body. Each method's type parameters are the
/// impl's, in order.
#[derive(Debug)]
pub struct Impl {
    pub trait_id: TraitId,
    pub type_params: Vec<Named>,
    pub obligations: Vec<Obligation>,
    pub target: IrTy,
    pub methods: Vec<Option<FnId>>,
}

impl Traits {
    /// Whether `f` belongs to an impl or a trait rather than being free.
    pub fn is_method(&self, f: FnId) -> bool {
        self.inherent.contains(&f)
            || self.impls.iter().any(|i| i.methods.contains(&Some(f)))
            || self
                .traits
                .iter()
                .any(|t| t.methods.iter().any(|m| m.default == Some(f)))
    }
}

#[derive(Debug)]
pub struct Statement {
    pub span: Span,
    pub kind: StatementKind,
}

#[derive(Debug)]
pub enum StatementKind {
    Let(Pattern, Expr),
    /// `x = v` of a `let mut` binding: later reads see the new value. A
    /// compound `x op= v` is lowered to `x = x op v` with the operator at
    /// the target's span (#468). An element assignment `a[i] = v` assigns
    /// `a` an updated copy ([`super::seq::SeqOp::Update`]); aliases keep
    /// the old value.
    Assign(LocalId, Expr),
    Eval(Expr),
    Defer(Expr),
    ErrDefer(Expr),
    /// `assert cond` on a Bool (ADR 0274): only under [`super::Extensions::tests`].
    Assert(Expr),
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
    Text(String),
    /// Alternatives share the first alternative's binding IDs.
    Or(Vec<Pattern>),
    Variant(VariantId, Vec<Pattern>),
    /// Fields of a record ADT (a struct or a tuple), in source order;
    /// unlisted fields are not tested (#465).
    Record(Vec<(FieldId, Pattern)>),
    Prefix(String, Box<Pattern>),
}
