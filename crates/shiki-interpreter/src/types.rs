use shiki_syntax::*;
mod extensions;
mod serde;
mod traits;
mod transfer;
use extensions::Projection;
pub(crate) use extensions::TypeScope;
pub(crate) use serde::{CustomFieldSpec, default_fallback};
use std::{
    collections::{HashMap, HashSet},
    fmt,
};
pub(crate) use traits::{
    ARGUMENT, Arity, OPERATOR_TRAITS, STANDARD, builtin_conversion, builtin_target, descriptor,
    hook, indistinct, trait_arity, trait_owner, unsatisfied,
};

/// A hasher for the source spans and declared names the evaluator looks up
/// on every read of a local or literal and every call (#225). Both come from
/// the program being run, not from untrusted input, so the keyed SipHash of
/// `std` buys nothing.
#[derive(Default, Clone, Copy)]
pub struct SpanHasher(u64);

impl std::hash::Hasher for SpanHasher {
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.write_u64(u64::from_le_bytes(*chunk));
        }
        let mut tail = [0u8; 8];
        tail[..rest.len()].copy_from_slice(rest);
        self.write_u64(u64::from_le_bytes(tail) ^ (rest.len() as u64) << 56);
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // The table picks buckets with the low bits: fold the high ones in.
        self.0 ^ (self.0 >> 29)
    }
}

pub type SpanState = std::hash::BuildHasherDefault<SpanHasher>;
pub type SpanMap<V> = HashMap<Span, V, SpanState>;
pub type SpanSet = HashSet<Span, SpanState>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Nat(usize),
    ConstParam(String),
    Shape(Dtype, Vec<Ty>),
    Projection(String, String, String),
    Numeric(Numeric),
    Resource(&'static str),
    Shared(&'static str, Box<Ty>),
    Unit,
    Never,
    Int,
    Fixed(Width),
    Narrow(Dtype),
    F64,
    Bool,
    Char,
    String,
    Named(String, Vec<Ty>),
    Param(String),
    Array(Box<Ty>),
    /// `Vector[T, N]` (one dimension) or `Matrix[T, M, N]` (rows, columns)
    /// (ADR 0107). Dimensions are `Nat`, a const parameter or a variable.
    /// At run time a vector is an `Array[T]` of length N and a matrix an
    /// `Array[Array[T]]` of M rows with N elements each.
    Sized(Box<Ty>, Vec<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Set(Box<Ty>),
    EnumSet(Box<Ty>),
    EnumMap(Box<Ty>, Box<Ty>),
    Deque(Box<Ty>),
    BinaryHeap(Box<Ty>),
    /// A struct-of-arrays sequence of a struct type (ADR 0109).
    Soa(Box<Ty>),
    /// `Slice[T]`: a zero-copy view of a range of an `Array[T]` (ADR 0252).
    Slice(Box<Ty>),
    /// `StrView`: a zero-copy view of a range of a `String` (ADR 0252).
    StrView,
    Iterator(Box<Ty>),
    Function(Vec<Ty>, Box<Ty>, EffectRow),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Var(usize),
    /// A trait object (ADR 0080): the trait and the markers it promises.
    /// Erased at run time, where the concrete value keeps its nominal tag.
    Dyn(String, Markers),
}

/// The Send and Sync markers a trait object promises (ADR 0080). A value
/// enters such a slot only if its concrete type implements each of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Markers {
    pub send: bool,
    pub sync: bool,
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nat(n) => write!(f, "{n}"),
            Self::ConstParam(n) => f.write_str(n),
            Self::Projection(owner, _, item) => write!(f, "{owner}.{item}"),
            Self::Shape(dtype, dims) => {
                write!(f, "Tensor[{dtype:?}")?;
                for d in dims {
                    write!(f, ", {d}")?;
                }
                write!(f, "]")
            }
            Self::Numeric(n) => n.fmt(f),
            Self::Resource(name) => f.write_str(name),
            Self::Shared(name, t) => write!(f, "{name}[{t}]"),
            Self::Fixed(w) => write!(f, "{w:?}"),
            Self::Narrow(d) => write!(f, "{d:?}"),
            Self::Param(n) => f.write_str(&display_name(n)),
            Self::Named(n, args) => {
                if args.is_empty() {
                    return f.write_str(&display_name(n));
                }
                let tuple = n == TUPLE;
                if tuple {
                    f.write_str("(")?;
                } else {
                    write!(f, "{}[", display_name(n))?;
                }
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    arg.fmt(f)?;
                }
                f.write_str(if tuple { ")" } else { "]" })
            }
            Self::Map(k, v) => write!(f, "Map[{k}, {v}]"),
            Self::EnumSet(e) => write!(f, "EnumSet[{e}]"),
            Self::EnumMap(e, v) => write!(f, "EnumMap[{e}, {v}]"),
            Self::Deque(t) => write!(f, "Deque[{t}]"),
            Self::BinaryHeap(t) => write!(f, "BinaryHeap[{t}]"),
            Self::Soa(t) => write!(f, "Soa[{t}]"),
            Self::Slice(t) => write!(f, "Slice[{t}]"),
            Self::StrView => f.write_str("StrView"),
            Self::Set(t) => write!(f, "Set[{t}]"),
            Self::Array(t) => write!(f, "Array[{t}]"),
            Self::Sized(t, dims) => {
                f.write_str(if dims.len() == 1 {
                    "Vector["
                } else {
                    "Matrix["
                })?;
                write!(f, "{t}")?;
                for d in dims {
                    write!(f, ", {d}")?;
                }
                f.write_str("]")
            }
            Self::Iterator(t) => write!(f, "Iterator[{t}]"),
            Self::Function(params, result, row) => {
                if row.async_callback {
                    f.write_str("async ")?;
                }
                f.write_str("fn(")?;
                for (i, ty) in params.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{ty}")?;
                }
                let paren_result = matches!(
                    result.as_ref(),
                    Self::Function(_, _, inner)
                        if !inner.labels.is_empty() || inner.tail.is_some()
                );
                if paren_result {
                    write!(f, ") -> ({result}){row}")
                } else {
                    write!(f, ") -> {result}{row}")
                }
            }
            Self::Option(t) => write!(f, "Option[{t}]"),
            Self::Result(t, e) => write!(f, "Result[{t}, {e}]"),
            Self::Var(_) => f.write_str("_"),
            Self::Dyn(name, markers) => {
                write!(f, "dyn {}", display_name(name))?;
                if markers.send {
                    f.write_str(" + Send")?;
                }
                if markers.sync {
                    f.write_str(" + Sync")?;
                }
                Ok(())
            }
            _ => write!(f, "{self:?}"),
        }
    }
}

impl Ty {
    pub(crate) fn pure_fn(params: Vec<Ty>, result: Box<Ty>) -> Ty {
        Ty::Function(params, result, EffectRow::default())
    }

    pub fn of(value: &Literal) -> Self {
        match value {
            Literal::Unit => Self::Unit,
            Literal::Int(_) => Self::Int,
            Literal::Fixed(n) => Self::Fixed(n.width()),
            Literal::Narrow(d, _) => Self::Narrow(*d),
            Literal::Float(_) => Self::F64,
            Literal::Bool(_) => Self::Bool,
            Literal::Char(_) => Self::Char,
            Literal::String(_) => Self::String,
        }
    }
    pub fn check_key(&self, span: Span) -> Fallible<()> {
        // A tuple of keys is a key (ADR 0115).
        if let Self::Named(name, args) = self
            && name == shiki_syntax::TUPLE
            && !args.is_empty()
        {
            return args.iter().try_for_each(|arg| arg.check_key(span));
        }
        if matches!(
            self,
            Self::Int | Self::Fixed(_) | Self::Bool | Self::Char | Self::String
        ) {
            Ok(())
        } else {
            Err(Diagnostic::new(
                "SHK-T008",
                span,
                format!(
                    "expected an integer, Bool, Char or String as sorted collection key, found {self}"
                ),
            ))
        }
    }
    pub fn negatable(&self) -> bool {
        if let Self::Fixed(width) = self {
            return matches!(width, Width::I8 | Width::I16 | Width::I32 | Width::I128);
        }
        self.numeric()
            || matches!(
                self,
                Self::Numeric(Numeric::Complex(_) | Numeric::Quantity(_))
            )
            || matches!(self, Self::Named(name, args) if args.is_empty()
                && matches!(crate::value::exact_kind(name), Some("BigInt" | "Rational" | "Decimal")))
    }
    pub fn complex(&self, span: Span) -> Fallible<Ty> {
        Ok(Ty::Numeric(Numeric::Complex(match self {
            Ty::F64 => None,
            Ty::Numeric(Numeric::Quantity(d)) => Some(*d),
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T010",
                    span,
                    "Complex requires F64 or a quantity with F64 components",
                ));
            }
        })))
    }
    /// An ordered key (ADR 0091): a number, Char, Bool or String, a tuple of
    /// ordered keys, or `std.order.Reverse` of one. `<` stays scalar-only.
    pub(crate) fn ordered(&self) -> bool {
        match self {
            Self::Named(name, args) if name == shiki_syntax::TUPLE => {
                !args.is_empty() && args.iter().all(Self::ordered)
            }
            Self::Named(name, args) if shiki_syntax::is_reverse(name) => {
                args.len() == 1 && args[0].ordered()
            }
            // Arrays and options of ordered keys sort lexicographically
            // (ADR 0115); `<` keeps its element-wise meaning on arrays.
            Self::Array(t) | Self::Option(t) => t.ordered(),
            _ => {
                self.numeric()
                    || matches!(self, Self::Char | Self::Bool | Self::String | Self::StrView)
            }
        }
    }

    pub fn numeric(&self) -> bool {
        matches!(
            self,
            Self::Int | Self::Fixed(_) | Self::Narrow(_) | Self::F64
        )
    }
    // Rebuild a type while substituting only the selected leaves. Declared
    // parameters are rigid inside a body and freshened at each call site.
    pub(crate) fn substitute(&self, replace: &mut impl FnMut(&Ty) -> Option<Ty>) -> Ty {
        let mut sub = |t: &Ty| t.substitute(replace);
        match self {
            Self::Shape(dt, dims) => Self::tensor(*dt, dims.iter().map(sub).collect()),
            Self::Named(n, args) => Self::Named(n.clone(), args.iter().map(sub).collect()),
            Self::Map(k, v) => Self::Map(Box::new(sub(k)), Box::new(sub(v))),
            Self::EnumSet(e) => Self::EnumSet(Box::new(sub(e))),
            Self::EnumMap(e, v) => Self::EnumMap(Box::new(sub(e)), Box::new(sub(v))),
            Self::Deque(t) => Self::Deque(Box::new(sub(t))),
            Self::BinaryHeap(t) => Self::BinaryHeap(Box::new(sub(t))),
            Self::Soa(t) => Self::Soa(Box::new(sub(t))),
            Self::Slice(t) => Self::Slice(Box::new(sub(t))),
            Self::Set(t) => Self::Set(Box::new(sub(t))),
            Self::Array(t) => Self::Array(Box::new(sub(t))),
            Self::Sized(t, dims) => {
                let t = sub(t);
                Self::Sized(Box::new(t), dims.iter().map(sub).collect())
            }
            Self::Shared(name, t) => Self::Shared(name, Box::new(sub(t))),
            Self::Iterator(t) => Self::Iterator(Box::new(sub(t))),
            Self::Option(t) => Self::Option(Box::new(sub(t))),
            Self::Result(t, e) => Self::Result(Box::new(sub(t)), Box::new(sub(e))),
            Self::Function(params, r, row) => Self::Function(
                params.iter().map(&mut sub).collect(),
                Box::new(sub(r)),
                row.clone(),
            ),
            _ => replace(self).unwrap_or_else(|| self.clone()),
        }
    }
    fn any_var(&self, pred: impl Fn(usize) -> bool + Copy) -> bool {
        match self {
            Self::Shape(_, args) | Self::Named(_, args) => args.iter().any(|t| t.any_var(pred)),
            Self::Sized(t, dims) => t.any_var(pred) || dims.iter().any(|d| d.any_var(pred)),
            Self::Var(i) => pred(*i),
            Self::Deque(t)
            | Self::BinaryHeap(t)
            | Self::Soa(t)
            | Self::Slice(t)
            | Self::Set(t)
            | Self::EnumSet(t)
            | Self::Option(t)
            | Self::Array(t)
            | Self::Iterator(t)
            | Self::Shared(_, t) => t.any_var(pred),
            Self::Function(p, r, _) => p.iter().any(|t| t.any_var(pred)) || r.any_var(pred),
            Self::Result(t, e) | Self::Map(t, e) | Self::EnumMap(t, e) => {
                t.any_var(pred) || e.any_var(pred)
            }
            _ => false,
        }
    }
    pub fn ambiguous(&self) -> bool {
        self.any_var(|_| true)
    }
    /// Whether a trait object occurs anywhere in this type (ADR 0080).
    /// Only such expected types steer the checking of an expression.
    pub fn mentions_dyn(&self) -> bool {
        match self {
            Self::Dyn(..) => true,
            Self::Shape(_, args) | Self::Named(_, args) => args.iter().any(Self::mentions_dyn),
            Self::Sized(t, _) => t.mentions_dyn(),
            Self::Deque(t)
            | Self::BinaryHeap(t)
            | Self::Soa(t)
            | Self::Slice(t)
            | Self::Set(t)
            | Self::EnumSet(t)
            | Self::Option(t)
            | Self::Array(t)
            | Self::Iterator(t)
            | Self::Shared(_, t) => t.mentions_dyn(),
            Self::Function(p, r, _) => p.iter().any(Self::mentions_dyn) || r.mentions_dyn(),
            Self::Result(t, e) | Self::Map(t, e) | Self::EnumMap(t, e) => {
                t.mentions_dyn() || e.mentions_dyn()
            }
            _ => false,
        }
    }
}

#[derive(Default, Clone)]
pub struct Inference {
    pub copy_required: Vec<(Ty, Span, &'static str)>,
    variables: Vec<Option<Ty>>,
    projections: Vec<Projection>,
    pub constants: Vec<(Ty, Span)>,
    pub obligations: Vec<(Ty, String, Span)>,
    /// The associated-type equalities of the function being checked
    /// (ADR 0149): `T.Output` is `T` under `T: Add[Output = T]`.
    pub equations: Vec<(String, String, String, Ty)>,
}
impl Inference {
    /// The type `owner.item` of `interface` equals in the function being
    /// checked, if one of its bounds says so (ADR 0149).
    pub fn with_equations(equations: Vec<(String, String, String, Ty)>) -> Self {
        Self {
            equations,
            ..Self::default()
        }
    }

    pub fn equation(&self, owner: &str, interface: &str, item: &str) -> Option<Ty> {
        self.equations
            .iter()
            .find(|(p, i, n, _)| p == owner && i == interface && n == item)
            .map(|(.., ty)| ty.clone())
    }

    pub fn fresh(&mut self) -> Ty {
        self.variables.push(None);
        Ty::Var(self.variables.len() - 1)
    }

    pub fn follow<'a>(&'a self, mut t: &'a Ty) -> &'a Ty {
        while let Ty::Var(i) = t {
            match &self.variables[*i] {
                Some(v) => t = v,
                None => break,
            }
        }
        t
    }

    pub fn resolve(&self, t: &Ty) -> Ty {
        if !self.equations.is_empty() {
            // `T.Output` is `T` under `T: Add[Output = T]` (ADR 0149).
            return t.substitute(&mut |leaf| match leaf {
                Ty::Var(i) => self.variables[*i].as_ref().map(|v| self.resolve(v)),
                Ty::Projection(owner, interface, item) => self.equation(owner, interface, item),
                _ => None,
            });
        }
        if !t.any_var(|i| self.variables[i].is_some()) {
            return t.clone();
        }
        t.substitute(&mut |leaf| match leaf {
            Ty::Var(i) => self.variables[*i].as_ref().map(|v| self.resolve(v)),
            _ => None,
        })
    }

    fn occurs(&self, var: usize, t: &Ty) -> bool {
        match self.follow(t) {
            Ty::Var(i) => *i == var,
            Ty::Option(a)
            | Ty::Deque(a)
            | Ty::BinaryHeap(a)
            | Ty::Soa(a)
            | Ty::Slice(a)
            | Ty::Set(a)
            | Ty::EnumSet(a)
            | Ty::Array(a)
            | Ty::Iterator(a)
            | Ty::Shared(_, a) => self.occurs(var, a),
            Ty::Named(_, args) | Ty::Shape(_, args) => args.iter().any(|a| self.occurs(var, a)),
            Ty::Sized(t, dims) => self.occurs(var, t) || dims.iter().any(|d| self.occurs(var, d)),
            Ty::Function(params, result, _) => {
                params.iter().any(|p| self.occurs(var, p)) || self.occurs(var, result)
            }
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::EnumMap(a, b) => {
                self.occurs(var, a) || self.occurs(var, b)
            }
            _ => false,
        }
    }

    fn same(&self, a: &Ty, b: &Ty) -> bool {
        let a = self.follow(a);
        let b = self.follow(b);
        if std::ptr::eq(a, b) {
            return true;
        }
        match (a, b) {
            (Ty::Option(x), Ty::Option(y))
            | (Ty::Deque(x), Ty::Deque(y))
            | (Ty::BinaryHeap(x), Ty::BinaryHeap(y))
            | (Ty::Soa(x), Ty::Soa(y))
            | (Ty::Slice(x), Ty::Slice(y))
            | (Ty::Set(x), Ty::Set(y))
            | (Ty::EnumSet(x), Ty::EnumSet(y))
            | (Ty::Array(x), Ty::Array(y))
            | (Ty::Iterator(x), Ty::Iterator(y)) => self.same(x, y),
            (Ty::Shared(n, x), Ty::Shared(m, y)) => n == m && self.same(x, y),
            (Ty::Named(n, xs), Ty::Named(m, ys)) => {
                n == m && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.same(x, y))
            }
            (Ty::Shape(dx, xs), Ty::Shape(dy, ys)) => {
                dx == dy && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.same(x, y))
            }
            (Ty::Sized(x, xs), Ty::Sized(y, ys)) => {
                self.same(x, y)
                    && xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(a, b)| self.same(a, b))
            }
            (Ty::Function(px, rx, ex), Ty::Function(py, ry, ey)) => {
                ex == ey
                    && px.len() == py.len()
                    && px.iter().zip(py).all(|(x, y)| self.same(x, y))
                    && self.same(rx, ry)
            }
            (Ty::Result(x1, x2), Ty::Result(y1, y2))
            | (Ty::Map(x1, x2), Ty::Map(y1, y2))
            | (Ty::EnumMap(x1, x2), Ty::EnumMap(y1, y2)) => self.same(x1, y1) && self.same(x2, y2),
            (Ty::Var(i), Ty::Var(j)) => i == j,
            (Ty::Var(_), _) | (_, Ty::Var(_)) => false,
            _ => a == b,
        }
    }

    pub fn mentions_dyn_ref(&self, t: &Ty) -> bool {
        match self.follow(t) {
            Ty::Dyn(..) => true,
            Ty::Shape(_, args) | Ty::Named(_, args) => {
                args.iter().any(|a| self.mentions_dyn_ref(a))
            }
            Ty::Sized(a, _) => self.mentions_dyn_ref(a),
            Ty::Deque(a)
            | Ty::BinaryHeap(a)
            | Ty::Soa(a)
            | Ty::Slice(a)
            | Ty::Set(a)
            | Ty::EnumSet(a)
            | Ty::Option(a)
            | Ty::Array(a)
            | Ty::Iterator(a)
            | Ty::Shared(_, a) => self.mentions_dyn_ref(a),
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::EnumMap(a, b) => {
                self.mentions_dyn_ref(a) || self.mentions_dyn_ref(b)
            }
            Ty::Function(params, result, _) => {
                params.iter().any(|p| self.mentions_dyn_ref(p)) || self.mentions_dyn_ref(result)
            }
            _ => false,
        }
    }

    pub fn literal_target_ref(&self, t: &Ty) -> bool {
        match self.follow(t) {
            // An array literal checks its length against a vector or a
            // matrix it is expected to be (ADR 0107).
            Ty::Fixed(_) | Ty::Sized(..) => true,
            Ty::Array(item) => self.literal_target_ref(item),
            // `Some(3)`, `Ok(3)` and `(1, -2)` type their literals from the
            // expected payload or element types (#184).
            Ty::Option(item) => self.fixed_payload(item),
            Ty::Result(ok, err) => self.fixed_payload(ok) || self.fixed_payload(err),
            // A tuple, or a user generic type (`Tree[U8]`, `W[U8]`).
            Ty::Named(_, items) => items.iter().any(|t| self.fixed_payload(t)),
            // `Cell.new(200)` expected as `Cell[U8]` (ADR 0148).
            Ty::Shared("Cell", item) => self.fixed_payload(item),
            // `Map.new().insert(1, "a")` expected as `Map[U8, String]`: the
            // builder chain takes the widths from its start (ADR 0150).
            Ty::Map(key, value) => self.fixed_payload(key) || self.fixed_payload(value),
            Ty::Set(item) | Ty::Deque(item) | Ty::BinaryHeap(item) => self.fixed_payload(item),
            _ => false,
        }
    }

    /// Whether a payload type is or holds a fixed-width integer, so that a
    /// constructor applied to literals takes its argument types from it.
    pub fn fixed_payload(&self, t: &Ty) -> bool {
        match self.follow(t) {
            Ty::Fixed(_) => true,
            Ty::Array(item) | Ty::Option(item) | Ty::Shared("Cell", item) => {
                self.fixed_payload(item)
            }
            Ty::Result(ok, err) => self.fixed_payload(ok) || self.fixed_payload(err),
            // A tuple, or a user generic type (`Tree[U8]`, `W[U8]`).
            Ty::Named(_, items) => items.iter().any(|t| self.fixed_payload(t)),
            _ => false,
        }
    }

    pub fn unify(&mut self, expected: &Ty, actual: &Ty, span: Span) -> Fallible<()> {
        if self.same(expected, actual) {
            return Ok(());
        }
        let left_bound = matches!(expected, Ty::Var(_));
        let right_bound = matches!(actual, Ty::Var(_));
        if left_bound || right_bound {
            let left = self.follow(expected).clone();
            let right = self.follow(actual).clone();
            return self.unify_resolved(&left, &right, span);
        }
        self.unify_resolved(expected, actual, span)
    }

    fn unify_resolved(&mut self, left: &Ty, right: &Ty, span: Span) -> Fallible<()> {
        if (matches!(left, Ty::Shape(..)) || matches!(right, Ty::Shape(..)))
            && let (Some((dt, a)), Some((other, b))) = (left.shape(), right.shape())
        {
            if dt != other || a.len() != b.len() {
                let l = self.resolve(left);
                let r = self.resolve(right);
                return Err(Diagnostic::new(
                    "SHK-T009",
                    span,
                    format!("expected {l}, found {r}"),
                ));
            }
            for (x, y) in a.iter().zip(&b) {
                self.unify(x, y, span)?;
            }
            return Ok(());
        }
        match (left, right) {
            (Ty::Var(i), t) | (t, Ty::Var(i)) if !self.occurs(*i, t) => {
                self.variables[*i] = Some(self.resolve(t));
                Ok(())
            }
            (Ty::Projection(owner, interface, item), other)
            | (other, Ty::Projection(owner, interface, item))
                if let Some(equal) = self.equation(owner, interface, item) =>
            {
                self.unify(&equal, other, span)
            }
            (Ty::Option(a), Ty::Option(b))
            | (Ty::Deque(a), Ty::Deque(b))
            | (Ty::BinaryHeap(a), Ty::BinaryHeap(b))
            | (Ty::Soa(a), Ty::Soa(b))
            | (Ty::Slice(a), Ty::Slice(b))
            | (Ty::Set(a), Ty::Set(b))
            | (Ty::EnumSet(a), Ty::EnumSet(b))
            | (Ty::Array(a), Ty::Array(b))
            | (Ty::Iterator(a), Ty::Iterator(b)) => self.unify(a, b, span),
            (Ty::Shared(n, a), Ty::Shared(m, b)) if n == m => self.unify(a, b, span),
            (Ty::Sized(a, xs), Ty::Sized(b, ys)) if xs.len() == ys.len() => {
                // Known sizes that differ are a shape error, as for tensors.
                if xs
                    .iter()
                    .zip(ys)
                    .any(|(x, y)| matches!((self.follow(x), self.follow(y)), (Ty::Nat(m), Ty::Nat(n)) if m != n))
                {
                    let l = self.resolve(left);
                    let r = self.resolve(right);
                    return Err(Diagnostic::new(
                        "SHK-T009",
                        span,
                        format!("expected {l}, found {r}"),
                    ));
                }
                for (x, y) in xs.iter().zip(ys) {
                    self.unify(x, y, span)?;
                }
                self.unify(a, b, span)
            }
            (Ty::Named(n, a), Ty::Named(m, b)) if n == m && a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.unify(x, y, span)?;
                }
                Ok(())
            }
            (Ty::Function(a, r, e), Ty::Function(b, s, f)) if a.len() == b.len() => {
                // Storage and higher-order arguments are invariant. Only a
                // direct callback argument may widen its declared effects.
                if e != f {
                    let l = self.resolve(left);
                    let r = self.resolve(right);
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        span,
                        format!("expected {l}, found {r}"),
                    ));
                }
                for (x, y) in a.iter().zip(b) {
                    self.unify(x, y, span)?;
                }
                self.unify(r, s, span)
            }
            (Ty::Result(a, e), Ty::Result(b, f))
            | (Ty::Map(a, e), Ty::Map(b, f))
            | (Ty::EnumMap(a, e), Ty::EnumMap(b, f)) => {
                self.unify(a, b, span)?;
                self.unify(e, f, span)
            }
            _ => {
                let l = self.resolve(left);
                let r = self.resolve(right);
                // `a + b` of `T: Add` is a `T.Output`, which is not `T`
                // unless a bound says so (ADR 0149).
                let hint = match (&l, &r) {
                    (Ty::Projection(owner, interface, item), _)
                    | (_, Ty::Projection(owner, interface, item)) => {
                        format!(
                            "; to make {owner}.{item} a known type, write the bound as {owner}: {}[{item} = ...] (ADR 0149)",
                            display_name(interface)
                        )
                    }
                    _ => String::new(),
                };
                Err(Diagnostic::new(
                    "SHK-T001",
                    span,
                    format!("expected {l}, found {r}{hint}"),
                ))
            }
        }
    }

    /// Unify completely or leave every variable unchanged. A call or
    /// literal uses it to adopt an expected type that mentions a trait
    /// object before its arguments are checked (ADR 0080).
    pub fn try_unify(&mut self, expected: &Ty, actual: &Ty) -> bool {
        let saved = self.variables.clone();
        let unified = self.unify(expected, actual, Span::default()).is_ok();
        if !unified {
            self.variables = saved;
        }
        unified
    }
}

pub struct Signature<'a> {
    items: HashMap<String, Ty>,
    pub function: &'a Function,
    pub exported: bool,
    pub params: Vec<Ty>,
    pub result: Ty,
    /// The type parameters and bounds instantiated at a call: the
    /// function's own, or the impl's for an inherited default method.
    pub generics: &'a [TypeParam],
    pub bounds: Vec<(Name, Name)>,
    /// `T: Add[T, Output = T]` (ADR 0149): the parameter, trait, item and
    /// the type the item equals.
    pub equations: Vec<(String, String, String, Ty)>,
    /// The type parameters of an inherited trait default method (ADR 0162),
    /// as they appear in `params` and `result`: fresh at each call. One
    /// that shares its name with a parameter of the impl is renamed.
    pub own: Vec<String>,
}

/// Where an impl method of a standard trait runs (ADR 0104): the runtime
/// owner and hook name. Every such method is also a function named
/// `{owner}.{name}`; a method with a receiver is dispatched as a method too.
#[derive(Clone, Debug)]
pub struct Hook {
    pub owner: String,
    pub name: String,
    pub receiver: bool,
}

impl Hook {
    pub fn function(&self) -> String {
        format!("{}.{}", self.owner, self.name)
    }
}

impl Signature<'_> {
    /// `explicit` gives every parameter in `generics`, then, for an
    /// inherited default, those in `own`.
    pub fn instantiate(&self, inf: &mut Inference, span: Span, explicit: &[Ty]) -> Ty {
        let (declared, own) = explicit.split_at(explicit.len().min(self.generics.len()));
        let ty = self.instantiate_declared(inf, span, declared);
        // A trait default method inherited by an impl keeps the trait
        // method's own type parameters (ADR 0162), fresh at each call
        // unless given explicitly.
        let extra: HashMap<&str, Ty> = self
            .own
            .iter()
            .enumerate()
            .map(|(i, g)| {
                (
                    g.as_str(),
                    own.get(i).cloned().unwrap_or_else(|| inf.fresh()),
                )
            })
            .collect();
        if extra.is_empty() {
            return ty;
        }
        for v in extra.values() {
            inf.copy_required.push((
                v.clone(),
                span,
                "generic function arguments must be copyable",
            ));
        }
        ty.substitute(&mut |leaf| match leaf {
            Ty::Param(n) => extra.get(n.as_str()).cloned(),
            _ => None,
        })
    }

    fn instantiate_declared(&self, inf: &mut Inference, span: Span, explicit: &[Ty]) -> Ty {
        debug_assert!(explicit.is_empty() || explicit.len() == self.generics.len());
        if self.generics.is_empty() && self.bounds.is_empty() {
            return Ty::Function(
                self.params.clone(),
                Box::new(self.result.clone()),
                self.function.effects.clone(),
            );
        }
        let vars: HashMap<_, _> = self
            .generics
            .iter()
            .enumerate()
            .map(|(i, n)| {
                (
                    &n.text,
                    explicit.get(i).cloned().unwrap_or_else(|| inf.fresh()),
                )
            })
            .collect();
        for param in self.generics {
            if param.constant {
                inf.constants.push((vars[&param.text].clone(), span));
                continue;
            }
            inf.copy_required.push((
                vars[&param.text].clone(),
                span,
                "generic function arguments must be copyable",
            ));
        }
        for (param, bound) in &self.bounds {
            // An operator bound of a function that takes the parameter's
            // witness admits fixed-width integers (ADR 0163).
            let operator = shiki_syntax::OPERATOR_BOUNDS.contains(&bound.text.as_str());
            let witnessed = || {
                self.function
                    .params
                    .iter()
                    .any(|(n, _)| n.text.strip_prefix('@') == Some(param.text.as_str()))
            };
            let bound = if operator && self.function.asynchronous {
                format!("{}{}", traits::ASYNC_BOUND, bound.text)
            } else if operator && witnessed() {
                format!("{}{}", traits::WITNESSED, bound.text)
            } else {
                bound.text.clone()
            };
            inf.obligations
                .push((vars[&param.text].clone(), bound, span));
        }
        for (param, interface, item, ty) in &self.equations {
            let output = ty.substitute(&mut |leaf| match leaf {
                Ty::Param(n) | Ty::ConstParam(n) => vars.get(n).cloned(),
                _ => None,
            });
            inf.projections.push(Projection {
                owner: vars[param].clone(),
                interface: interface.clone(),
                item: item.clone(),
                output,
                span,
                required: true,
            });
        }
        let ty = Ty::Function(
            self.params.clone(),
            Box::new(self.result.clone()),
            self.function.effects.clone(),
        );
        ty.substitute(&mut |leaf| match leaf {
            // A parameter outside `vars` belongs to an inherited default
            // method (ADR 0162); `instantiate` replaces it afterwards.
            Ty::Param(n) | Ty::ConstParam(n) => vars.get(n).cloned(),
            Ty::Projection(owner, interface, item) => {
                let output = inf.fresh();
                inf.projections.push(Projection {
                    owner: vars[owner].clone(),
                    interface: interface.clone(),
                    item: item.clone(),
                    output: output.clone(),
                    span,
                    required: false,
                });
                Some(output)
            }
            _ => None,
        })
    }
}

/// Source IDs distinguish spans, even when several inputs share a module.
#[derive(Default, Clone, Copy)]
pub(crate) enum ModuleLayout {
    #[default]
    ByFile,
    Repl,
}

impl ModuleLayout {
    fn module(self, span: Span) -> usize {
        match self {
            Self::ByFile => span.file,
            Self::Repl => 0,
        }
    }
}

impl Globals<'_> {
    /// The operator of an assignment to `target`: `=` when the checker
    /// elaborated a compound assignment's right-hand side to the whole new
    /// value (`v += w` through a source `Add`, #215).
    pub fn assignment_op<'o>(&self, target: &Name, op: &'o str) -> &'o str {
        if !self.plain_assignments.is_empty() && self.plain_assignments.contains(&target.span) {
            "="
        } else {
            op
        }
    }

    /// A `requires`, `ensures`, loop `invariant` or `assert` clause that
    /// calls a ghost fn (ADR 0074), or the structural measure of a runtime
    /// function (ADR 0089). Execution and code generation skip it.
    pub fn ghost_clause(&self, clause: &Expr) -> bool {
        !self.ghost_clauses.is_empty() && self.ghost_clauses.contains(&clause.span)
    }

    /// A call of a lemma fn in a runtime body. It is a proof step: execution
    /// and code generation produce Unit without evaluating it (ADR 0089).
    pub fn erased_call(&self, call: &Expr) -> bool {
        !self.lemma_calls.is_empty() && self.lemma_calls.contains(&call.span)
    }
}

#[derive(Default)]
pub struct Globals<'a> {
    pub affine: HashSet<String>,
    pub copy_slots: HashMap<String, HashSet<usize>>,
    pub methods: HashMap<String, HashMap<String, Signature<'a>>>,
    pub traits: HashMap<String, Interface>,
    /// Spans of declarations and fields marked `pub(pkg)`.
    pub package_visible: HashSet<Span>,
    /// Package ID of each source file (0 = entry package).
    pub file_packages: HashMap<usize, usize>,
    /// Every declared trait, with the reason it cannot be a trait object
    /// (`None` when it can). Known before any type is lowered (ADR 0080).
    dyn_traits: HashMap<String, Option<String>>,
    /// The declared supertraits of each source trait (ADR 0119).
    supertraits: HashMap<String, Vec<String>>,
    implemented: HashMap<String, HashMap<String, &'a Impl>>,
    /// Whether an `Int` of any width, an `F64`, a `Bool` and a `Char` may
    /// stand in a trait object, found at the first evaluation that asks,
    /// when every implementation is known (ADR 0080).
    pub(crate) scalar_objects: std::sync::OnceLock<[bool; 4]>,
    /// Blanket trait implementations (`impl[T: Show] Banner for T`), keyed by trait name.
    pub blankets: HashMap<String, &'a Impl>,
    pub operations: HashMap<String, (Span, Ty)>,
    pub functions: HashMap<String, Signature<'a>, SpanState>,
    pub cli_commands: HashMap<Span, crate::cli::Command>,
    pub codecs: HashMap<Span, crate::codec::Shape>,
    /// Named data shapes by descriptor: recursive types and the types that
    /// generic conversions convert (ADR 0204, ADR 0205).
    pub codec_named: HashMap<String, crate::codec::ShapeRef>,
    // Keep the typed identity even when a traversal yields no elements.
    pub identities: SpanMap<Literal>,
    /// Unsuffixed integer literals typed at a fixed width by their context.
    pub literals: SpanMap<Width>,
    /// Runtime clauses that call a ghost fn (ADR 0074) and structural
    /// measures of runtime functions (ADR 0089).
    pub(crate) ghost_clauses: SpanSet,
    /// Lemma calls in runtime bodies (ADR 0089).
    pub(crate) lemma_calls: SpanSet,
    /// Reads of a local that are its last use and move the value out of
    /// the binding (ADR 0105).
    pub(crate) moves: SpanSet,
    /// Field reads `x.f` that move the field out of the local `x`, which is
    /// read again later, by the span of `x` (ADR 0228).
    pub(crate) field_moves: SpanSet,
    /// Calls of the program's functions whose plain variable arguments are
    /// read after the others when one of them moves (ADR 0240).
    pub(crate) late_calls: SpanSet,
    /// Parameter names of each runtime function by the span of its name, so
    /// a call keeps its arguments by position (#225).
    pub(crate) parameter_names: SpanMap<std::sync::Arc<[String]>>,
    /// Targets of compound assignments whose right-hand side already holds
    /// the new value (#215); see [`Globals::assignment_op`].
    pub(crate) plain_assignments: SpanSet,
    /// See `Checked::redundant_arms`.
    pub(crate) redundant_arms: Vec<Span>,
    /// Ends (file, offset) of integer literals written with `i64`.
    pub(crate) suffixed: HashSet<(usize, usize)>,
    /// The array literals that replaced uses of array consts (ADR 0168).
    pub(crate) constant_arrays: HashSet<Span>,
    /// See [`Program::shadowed`].
    pub(crate) shadowed: HashMap<Span, String>,
    /// The names of consts, which every use already replaced: an
    /// assignment to one is reported as such.
    pub(crate) consts: HashSet<String>,
    /// Evaluated module `const` values keyed by full (qualified) name,
    /// so non-negative integer consts can be used as `Nat` type dimensions (#308).
    pub(crate) const_values: HashMap<String, shiki_syntax::Constant>,
    pub records: HashMap<String, HashMap<String, Ty>>,
    /// The bounds of a struct's parameters, by position (ADR 0119).
    pub record_bounds: HashMap<String, Vec<(usize, String)>>,
    /// Declared field order for each record, used to fill omitted defaults (ADR 0111).
    pub record_order: HashMap<String, Vec<String>>,
    /// Fields that declare a default value, keyed by record name (ADR 0111).
    pub record_defaults: HashMap<String, HashSet<String>>,
    /// Unified wire form of each source record (ADR 0078, ADR 0112).
    pub json_wire: HashMap<String, crate::codec::Wire>,
    /// Unified wire form of each source enum (ADR 0112).
    pub enum_wire: HashMap<String, crate::codec::EnumWire>,
    /// Fixed target units from `@serde(unit = "...")` keyed by `(struct, field)`.
    pub field_units: HashMap<(String, String), crate::codec::UnitSpec>,
    /// Custom `with` / `serialize`+`deserialize` specs keyed by `(struct, field)`.
    pub field_custom: HashMap<(String, String), CustomFieldSpec>,
    pub enums: HashMap<String, Vec<String>>,
    /// Declaration-order variants and first payload-bearing variant (if any) per enum,
    /// populated before resolving aliases/structs so `EnumSet[E]`/`EnumMap[E, T]` can be
    /// validated anywhere in the program (ADR 0110).
    enum_info: HashMap<String, (Vec<String>, Option<String>)>,
    /// Resolved enum layouts at `EnumSet`/`EnumMap` construction spans (ADR 0110).
    pub enum_layouts: HashMap<Span, std::sync::Arc<crate::value::EnumLayout>>,
    /// Source-order variant slot indices for `EnumMap { ... }` literals (ADR 0110).
    pub enum_map_slots: HashMap<Span, Vec<usize>>,
    /// Field layouts of struct literals by the span of the struct name
    /// (ADR 0229).
    pub(crate) record_layouts: SpanMap<crate::value::RecordLayout>,
    /// The tag of each variant constructor, by the span of its name
    /// (ADR 0229).
    pub(crate) constructors: SpanMap<crate::value::Tag>,
    /// Spans of tuple-style enum variant constructors used as first-class
    /// function values (`Some`, `Ok`, `Tag.Wrap` without call args, #309).
    pub variant_ctor_values: SpanSet,
    parameters: HashMap<String, Vec<String>>,
    const_slots: HashMap<String, Vec<bool>>,
    aliases: HashMap<String, Ty>,
    associated: HashMap<(String, String), HashMap<String, Ty>>,
    pub(crate) variants: HashMap<String, (String, Vec<Ty>)>,
    names: HashSet<String>,
    layout: ModuleLayout,
    owners: HashMap<String, usize>,
    private_fields: HashMap<String, HashSet<String>>,
    /// Source declarations of record fields, for editor navigation.
    field_spans: HashMap<String, HashMap<String, Span>>,
    /// Records guarded by a `@try_from` invariant (excluding scalar newtypes).
    guarded_records: HashSet<String>,
    /// Struct and refined-newtype names mapped to their declaration span when
    /// the parser synthesized a `{name}@try_from` constructor for them.
    checked_constructors: HashMap<String, Span>,
    /// Every struct, known before any field type is lowered, so `Soa[T]`
    /// can reject non-struct rows anywhere (ADR 0109).
    struct_names: HashSet<String>,
    /// Standard-trait impl methods by the address of their declaration.
    pub hooks: HashMap<usize, Hook>,
    /// Default methods of source traits that an impl does not override:
    /// (target, method, default body), in declaration order.
    pub inherited: Vec<(String, String, &'a Function)>,
    /// Checked default bodies of source traits, by (trait, method).
    pub defaults: Vec<Signature<'a>>,
    /// Source-trait methods that share their name with another member of
    /// some implementing type (ADR 0160): (trait, method). Every
    /// implementation of such a method runs under [`qualified_method`].
    pub qualified: HashSet<(String, String)>,
    /// The instances of each generic trait (ADR 0161): their resolved type
    /// arguments and the name of the instance trait.
    pub instances: HashMap<String, Vec<(Vec<Ty>, String)>>,
    /// Expressions elaborated by the checker (ADR 0104), keyed by the
    /// address of the source expression they replace. Every backend lowers
    /// the replacement, which uses only existing expression forms.
    /// Looked up for every evaluated expression, so with the fast hasher.
    pub rewrites: HashMap<usize, Expr, SpanState>,
    /// Patterns elaborated by the checker (implicit dot enum variants, #447),
    /// keyed by the address of the source pattern they replace.
    pub pattern_rewrites: HashMap<usize, Pattern, SpanState>,
    /// The names that close-name hints search, built on the first unknown
    /// name after collection (ADR 0212).
    hints: std::sync::OnceLock<Hints>,
}

/// The candidates of close-name hints, indexed once per program so that a
/// hint costs time in the names it can offer rather than in every declared
/// name (ADR 0212). Display names are those of [`display_name`].
pub(crate) struct Hints {
    /// Display names of functions and operations without a dot, and every
    /// variant key, that a source name can spell.
    pub plain: shiki_syntax::suggest::Names,
    /// For each `owner.` prefix of the display name of a function or an
    /// operation, the rest of the name.
    pub members: HashMap<String, Vec<String>>,
    /// The keys of `Globals::methods` by display name.
    pub method_owners: HashMap<String, Vec<String>>,
    /// The key of the enum that a display name finds first.
    pub enums: HashMap<String, String>,
    /// Variant tags (after `@`) by the display name of their enum.
    pub variants: HashMap<String, Vec<String>>,
    /// Display names of the enums that declare a scoped variant, by tag.
    pub scoped: HashMap<String, Vec<String>>,
}

impl Globals<'_> {
    pub(crate) fn hints(&self) -> &Hints {
        self.hints.get_or_init(|| {
            let declared: Vec<String> = self
                .functions
                .keys()
                .chain(self.operations.keys())
                .map(|k| display_name(k))
                .collect();
            let mut members = HashMap::<String, Vec<String>>::new();
            for name in &declared {
                for (i, _) in name.match_indices('.') {
                    members
                        .entry(name[..i].to_owned())
                        .or_default()
                        .push(name[i + 1..].to_owned());
                }
            }
            let mut method_owners = HashMap::<String, Vec<String>>::new();
            for ty in self.methods.keys() {
                method_owners
                    .entry(display_name(ty))
                    .or_default()
                    .push(ty.clone());
            }
            // The first match in the map's own order, as a search finds it.
            let mut enums = HashMap::new();
            for name in self.enums.keys() {
                enums
                    .entry(display_name(name))
                    .or_insert_with(|| name.clone());
            }
            let mut variants = HashMap::<String, Vec<String>>::new();
            let mut scoped = HashMap::<String, Vec<String>>::new();
            for (key, (owner, _)) in &self.variants {
                let shown = display_name(owner);
                if let Some((scope, tag)) = key.rsplit("::").next().and_then(|k| k.split_once('@'))
                    && !scope.is_empty()
                {
                    scoped
                        .entry(tag.to_owned())
                        .or_default()
                        .push(shown.clone());
                }
                variants
                    .entry(shown)
                    .or_default()
                    .push(key.rsplit('@').next().unwrap_or(key).to_owned());
            }
            // Internal bindings are never spelled in source.
            let plain = declared
                .into_iter()
                .filter(|k| !k.contains('.'))
                .chain(self.variants.keys().cloned())
                .filter(|n| n.starts_with(|c: char| c.is_alphabetic() || c == '_'));
            Hints {
                plain: shiki_syntax::suggest::Names::new(plain),
                members,
                method_owners,
                enums,
                variants,
                scoped,
            }
        })
    }
}

// Linked symbols carry a module prefix. Diagnostics use the source spelling.
pub(crate) const PROCESS_OUTPUT: &str = "@host::ProcessOutput";
pub(crate) const FILE_METADATA: &str = "@host::FileMetadata";
pub(crate) const PLATFORM: &str = "@host::Platform";

/// The runtime name of a trait method that shares its name with another
/// member of an implementing type: `name#Trait` (ADR 0160).
pub fn qualified_method(interface: &str, method: &str) -> String {
    format!("{method}#{interface}")
}

pub fn display_name(name: &str) -> String {
    // A built-in namespace implemented in Shiki (ADR 0291) keeps its name.
    if let Some((alias, rest)) = shiki_syntax::implicit_member(name) {
        return format!("{alias}.{}", display_name(rest));
    }
    let name = name.strip_prefix("@host::").unwrap_or(name);
    let name = name.strip_prefix("@::").unwrap_or(name);
    if let Some((owner, cname)) = name.split_once("@@const#") {
        return format!("{}.{cname}", display_name(owner));
    }
    if let Some(cname) = name.strip_prefix("@const#") {
        return cname.to_owned();
    }
    if let Some((base @ ("From" | "TryFrom"), arg)) = name.split_once('#') {
        return format!("{base}[{}]", display_name(arg));
    }
    // `Light.Light@Red` names a variant scoped to its enum (#183).
    if let Some((owner, member)) = name.rsplit_once('.')
        && let Some((scope, tag)) = member.split_once('@')
        && owner.rsplit("::").next() == Some(scope.rsplit("::").next().unwrap_or(scope))
    {
        return format!("{owner}.{tag}").replace("::", ".");
    }
    // An instance of a generic trait names its type arguments inside
    // brackets (ADR 0161): `Conv[@::Q]` is written `Conv[Q]`.
    if name.contains('[') {
        return name
            .replace("@host::", "")
            .replace("@::", "")
            .replace("::", ".");
    }
    name.replace("::", ".")
}

pub fn unique(names: &mut HashSet<String>, name: &Name) -> Fallible<()> {
    if names.insert(name.text.clone()) {
        Ok(())
    } else {
        Err(Diagnostic::new(
            "SHK-N002",
            name.span,
            format!("duplicate name '{}'", display_name(&name.text)),
        ))
    }
}

pub const PRELUDE_TYPES: &[&str] = &[
    "Unit", "Never", "Int", "I64", "F64", "Bool", "String", "Char", "Option", "Result", "Array",
    "Iterator", "Map", "Set", "Tensor", "Quantity",
];
pub const PRELUDE_VALUES: &[&str] = &["Some", "None", "Ok", "Err", "println", "print"];

pub fn tag(path: &str) -> &str {
    path.rsplit('.').next().unwrap()
}

impl<'a> Globals<'a> {
    pub fn collect(program: &'a Program, layout: ModuleLayout) -> Fallible<Self> {
        if let Some(i) = program.imports.first() {
            return Err(Diagnostic::new(
                "SHK-I002",
                i.alias.span,
                "imports require a module loader",
            ));
        }
        let mut g = Self {
            layout,
            suffixed: program.suffixed.iter().map(|s| (s.file, s.end)).collect(),
            constant_arrays: program.constant_arrays.clone(),
            shadowed: program.shadowed.iter().cloned().collect(),
            consts: program
                .consts
                .iter()
                .map(|c| {
                    c.name
                        .text
                        .rsplit("::")
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                })
                .collect(),
            const_values: program
                .consts
                .iter()
                .map(|c| (c.name.text.clone(), c.value.clone()))
                .collect(),
            ..Self::default()
        };
        g.names
            .extend(PRELUDE_TYPES.iter().copied().map(String::from));
        // Check before relying on qualified keys so an unused import cannot
        // change whether a reserved declaration is accepted.
        for (name, reserved) in program
            .type_names()
            .map(|n| (n, PRELUDE_TYPES))
            .chain(program.value_names().map(|n| (n, PRELUDE_VALUES)))
        {
            let local = name.text.rsplit("::").next().unwrap();
            if reserved.contains(&local) || local == "Self" {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    name.span,
                    format!("reserved name '{local}'"),
                ));
            }
        }
        // Standard traits are available as `dyn Trait` when object-safe
        // (Display, Error) and report object-safety errors otherwise. Source
        // trait declarations of the same name overwrite these entries below.
        for &(name, reason) in &[
            ("Display", None),
            ("Error", None),
            (
                "Eq",
                Some("method 'eq' takes Self in a parameter other than self"),
            ),
            ("Hash", Some("Hash requires Eq, which is not object-safe")),
            (
                "Ord",
                Some("method 'cmp' takes Self in a parameter other than self"),
            ),
            ("Default", Some("method 'default' returns Self")),
            ("From", Some("method 'from' returns Self")),
            ("TryFrom", Some("it declares the associated type 'Error'")),
            ("Parse", Some("it declares the associated type 'Error'")),
            ("Iterator", Some("it declares the associated type 'Item'")),
            (
                "IntoIterator",
                Some("it declares the associated type 'Item'"),
            ),
            ("Add", Some("it declares the associated type 'Output'")),
            ("Sub", Some("it declares the associated type 'Output'")),
            ("Mul", Some("it declares the associated type 'Output'")),
            ("Div", Some("it declares the associated type 'Output'")),
            ("Rem", Some("it declares the associated type 'Output'")),
            ("Neg", Some("it declares the associated type 'Output'")),
            ("Index", Some("it declares the associated type 'Output'")),
        ] {
            g.dyn_traits.insert(name.into(), reason.map(str::to_owned));
        }
        // Field and alias types may name a trait object before the traits
        // themselves are collected. Object safety is purely syntactic.
        for t in &program.traits {
            g.dyn_traits.insert(t.name.text.clone(), object_safety(t));
            g.supertraits.insert(
                t.name.text.clone(),
                t.supertraits.iter().map(|n| n.text.clone()).collect(),
            );
        }
        // A trait object also answers its supertraits' methods (#215), so
        // each source supertrait must be usable as a trait object too.
        loop {
            let mut changed = false;
            for t in &program.traits {
                if g.dyn_traits[&t.name.text].is_some() {
                    continue;
                }
                let blocked = t.supertraits.iter().find_map(|parent| {
                    g.supertraits.contains_key(&parent.text).then_some(())?;
                    let reason = g.dyn_traits.get(&parent.text)?.as_ref()?;
                    Some(format!(
                        "its supertrait {} cannot: {reason}",
                        display_name(&parent.text)
                    ))
                });
                if let Some(reason) = blocked {
                    g.dyn_traits.insert(t.name.text.clone(), Some(reason));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for name in program
            .structs
            .iter()
            .map(|s| &s.name)
            .chain(program.enums.iter().map(|e| &e.name))
        {
            unique(&mut g.names, name)?;
            g.owners.insert(name.text.clone(), layout.module(name.span));
        }
        g.struct_names
            .extend(program.structs.iter().map(|s| s.name.text.clone()));
        for alias in &program.aliases {
            unique(&mut g.names, &alias.name)?;
        }
        for (name, params) in program
            .structs
            .iter()
            .map(|s| (&s.name, &s.generics))
            .chain(program.enums.iter().map(|e| (&e.name, &e.generics)))
            .chain(program.aliases.iter().map(|a| (&a.name, &a.generics)))
        {
            let mut seen = HashSet::new();
            for param in params {
                unique(&mut seen, param)?;
                if param.text == "Self"
                    || g.names.contains(&param.text)
                    || g.names.contains(&format!(
                        "{}::{}",
                        name.text.rsplit_once("::").map_or("", |(module, _)| module),
                        param.text
                    ))
                {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        param.span,
                        "invalid or shadowed type parameter",
                    ));
                }
            }
            g.const_slots.insert(
                name.text.clone(),
                params.iter().map(|p| p.constant).collect(),
            );
            g.parameters.insert(
                name.text.clone(),
                params.iter().map(|p| p.text.clone()).collect(),
            );
        }
        // Contextual result types live outside the user namespace. A local
        // type with the same spelling cannot change the host ABI.
        for (name, fields) in [
            (
                PROCESS_OUTPUT,
                vec![
                    ("code", Ty::Int),
                    ("stdout", Ty::String),
                    ("stderr", Ty::String),
                ],
            ),
            (
                FILE_METADATA,
                vec![
                    ("size", Ty::Int),
                    ("modified_ms", Ty::Int),
                    ("kind", Ty::String),
                ],
            ),
            // ADR 0081: the executing host, read through Sys.platform.
            (
                PLATFORM,
                vec![
                    ("os", Ty::String),
                    ("arch", Ty::String),
                    ("family", Ty::String),
                    ("cpu_count", Ty::Int),
                ],
            ),
        ] {
            g.parameters.insert(name.into(), vec![]);
            g.record_order.insert(
                name.into(),
                fields.iter().map(|&(key, _)| key.into()).collect(),
            );
            g.records.insert(
                name.into(),
                fields
                    .into_iter()
                    .map(|(key, ty)| (key.into(), ty))
                    .collect(),
            );
        }
        g.package_visible = program.package_visible.clone();
        g.file_packages = program.file_packages.clone();
        g.affine.extend(
            program
                .structs
                .iter()
                .filter(|s| s.affine)
                .map(|s| s.name.text.clone()),
        );
        g.affine.extend(
            program
                .enums
                .iter()
                .filter(|e| e.affine)
                .map(|e| e.name.text.clone()),
        );
        for e in &program.enums {
            let tags = e.variants.iter().map(|(v, _)| v.text.clone()).collect();
            let payload = e
                .variants
                .iter()
                .find(|(_, fields)| !fields.is_empty())
                .map(|(v, _)| v.text.clone());
            g.enum_info.insert(e.name.text.clone(), (tags, payload));
        }
        g.collect_aliases(program)?;
        g.collect_copy_slots(program)?;
        for alias in &program.aliases {
            g.storage(&g.aliases[&alias.name.text], alias.name.span)?;
        }
        let mut values = HashSet::new();
        for s in &program.structs {
            let mut fields = HashMap::new();
            let mut seen = HashSet::new();
            for (field, ty) in &s.fields {
                unique(&mut seen, field)?;
                if !field.text.starts_with('@') {
                    g.field_spans
                        .entry(s.name.text.clone())
                        .or_default()
                        .insert(field.text.clone(), field.span);
                }
                if !field.public {
                    g.private_fields
                        .entry(s.name.text.clone())
                        .or_default()
                        .insert(field.text.clone());
                }
                let ty = g.ty(ty, TypeScope::plain(&s.generics))?;
                // A newtype wraps a scalar or a built-in container such as
                // Array, Option or a tuple (#216), not another record.
                if field.text == "@inner"
                    && let Ty::Named(base, _) = &ty
                    && base != TUPLE
                {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        field.span,
                        "newtype requires a scalar or built-in base type; wrap a struct in a struct instead",
                    ));
                }
                if !s.affine {
                    g.copyable(&ty, field.span, "use an affine struct to store this field")?;
                }
                fields.insert(field.text.clone(), ty);
            }
            g.record_order.insert(
                s.name.text.clone(),
                s.fields.iter().map(|(f, _)| f.text.clone()).collect(),
            );
            if !s.defaults.is_empty() {
                g.record_defaults
                    .insert(s.name.text.clone(), s.defaults.keys().cloned().collect());
            }
            g.records.insert(s.name.text.clone(), fields);
            if !s.bounds.is_empty() {
                let bounds = s
                    .bounds
                    .iter()
                    .filter_map(|(param, bound)| {
                        let i = s.generics.iter().position(|g| g.name.text == param.text)?;
                        Some((i, bound.text.clone()))
                    })
                    .collect();
                g.record_bounds.insert(s.name.text.clone(), bounds);
            }
        }
        for e in &program.enums {
            let mut tags = vec![];
            for (v, fields) in &e.variants {
                unique(&mut values, v)?;
                if !v
                    .text
                    .rsplit("::")
                    .next()
                    .unwrap()
                    .starts_with(char::is_uppercase)
                {
                    return Err(Diagnostic::new(
                        "SHK-N003",
                        v.span,
                        "variant name must start with an uppercase letter",
                    ));
                }
                let types: Vec<Ty> = fields
                    .iter()
                    .map(|t| g.ty(t, TypeScope::plain(&e.generics)))
                    .collect::<Fallible<_>>()?;
                if !e.affine {
                    for ty in &types {
                        g.copyable(ty, v.span, "use an affine enum to store this payload")?;
                    }
                }
                g.variants
                    .insert(v.text.clone(), (e.name.text.clone(), types));
                tags.push(v.text.clone());
            }
            g.enums.insert(e.name.text.clone(), tags);
        }
        g.collect_impls(program)?;
        // `impl B for X` with `trait B: A` needs `impl A for X` (ADR 0119).
        // A standard supertrait is checked where a bound requires it.
        for t in &program.traits {
            for parent in &t.supertraits {
                if g.traits
                    .get(&parent.text)
                    .is_none_or(|i| i.standard || i.intrinsic)
                {
                    if !g.traits.contains_key(&parent.text) {
                        return Err(Diagnostic::new(
                            "SHK-N001",
                            parent.span,
                            format!("unknown trait '{}'", display_name(&parent.text)),
                        ));
                    }
                    continue;
                }
                for i in &program.impls {
                    if !i.interface.as_ref().is_some_and(|n| n.text == t.name.text) {
                        continue;
                    }
                    let target_ty = g.impl_receiver(i);
                    if !g.implements(&target_ty, &parent.text, &i.bounds) {
                        let owner = g.impl_owner(i);
                        return Err(trait_error(
                            i.interface.as_ref().unwrap(),
                            format!(
                                "implementing {} for {} requires an implementation of its supertrait {}",
                                display_name(&t.name.text),
                                traits::owner_display(&owner),
                                display_name(&parent.text)
                            ),
                        ));
                    }
                }
            }
        }
        for op in &program.operations {
            unique(&mut values, &op.name)?;
            let mut seen = HashSet::new();
            let mut params = vec![];
            for (name, ty) in &op.params {
                unique(&mut seen, name)?;
                params.push(g.ty(ty, TypeScope::plain(&[]))?);
            }
            let result = op
                .result
                .as_ref()
                .map(|ty| g.ty(ty, TypeScope::plain(&[])))
                .transpose()?
                .unwrap_or(Ty::Unit);
            let effects = EffectRow {
                async_callback: false,
                labels: Effects::from([op.name.text.clone()]),
                tail: None,
            };
            let ty = Ty::Function(params, Box::new(result), effects);
            g.operations
                .insert(op.name.text.clone(), (op.name.span, ty));
        }
        for f in &program.functions {
            if (f.test || matches!(f.name.text.as_str(), "main" | "@::main"))
                && let Some(label) = f
                    .effects
                    .labels
                    .iter()
                    .find(|s| !EFFECTS.contains(&s.as_str()))
            {
                return Err(Diagnostic::new(
                    "SHK-E001",
                    f.name.span,
                    format!("unhandled effect {} at entry point", display_name(label)),
                ));
            }
            unique(&mut values, &f.name)?;
            let mut generic_names = HashSet::new();
            for n in &f.generics {
                unique(&mut generic_names, n)?;
                if g.names.contains(&n.text)
                    || f.test
                    || matches!(f.name.text.as_str(), "main" | "@::main")
                {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        "invalid or shadowed type parameter",
                    ));
                }
            }
            let signature = g.signature(f, f.name.public, HashMap::new())?;
            // Only these results tell success from failure (ADR 0114).
            if matches!(f.name.text.as_str(), "main" | "@::main")
                && !f.generator
                && !matches!(
                    signature.result,
                    Ty::Unit | Ty::Never | Ty::Result(..) | Ty::Option(_)
                )
            {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    f.name.span,
                    format!(
                        "main must return Unit, Result[T, E] or Option[T], not {}",
                        signature.result
                    ),
                ));
            }
            g.functions.insert(f.name.text.clone(), signature);
        }
        g.checked_constructors = program
            .structs
            .iter()
            .filter_map(|s| {
                let key = format!("{}@try_from", s.name.text);
                g.functions
                    .get(&key)
                    .is_some_and(|sig| sig.function.name.span == s.name.span)
                    .then(|| (s.name.text.clone(), s.name.span))
            })
            .collect();
        g.guarded_records = g
            .checked_constructors
            .keys()
            .filter(|name| {
                g.records
                    .get(name.as_str())
                    .is_some_and(|fields| !fields.contains_key("@inner"))
            })
            .cloned()
            .collect();
        g.collect_serde(program)?;
        g.constructible(program)?;
        crate::testing::validate(&g, program)?;
        Ok(g)
    }

    /// A struct whose fields need a value of the struct itself, directly or
    /// through other structs and enums, can never be built. Indirection
    /// that may be empty (`Option[S]`, `Array[S]`, `Map`) breaks the cycle.
    fn constructible(&self, program: &Program) -> Fallible<()> {
        let mut built: HashSet<&str> = HashSet::new();
        let fields_built = |ty: &Ty, built: &HashSet<&str>| match ty {
            Ty::Named(n, _) if self.records.contains_key(n) => built.contains(n.as_str()),
            Ty::Named(n, _) if self.enums.contains_key(n) => built.contains(n.as_str()),
            // Tuples hold their items directly.
            Ty::Named(n, items) if n == TUPLE => items.iter().all(|t| match t {
                Ty::Named(m, _) if self.records.contains_key(m) || self.enums.contains_key(m) => {
                    built.contains(m.as_str())
                }
                _ => true,
            }),
            _ => true,
        };
        loop {
            let before = built.len();
            for (name, fields) in &self.records {
                if !built.contains(name.as_str())
                    && fields.values().all(|t| fields_built(t, &built))
                {
                    built.insert(name);
                }
            }
            for (name, tags) in &self.enums {
                let any = tags.is_empty()
                    || tags.iter().any(|tag| {
                        self.variants.get(tag).is_none_or(|(_, fields)| {
                            fields.iter().all(|t| fields_built(t, &built))
                        })
                    });
                if !built.contains(name.as_str()) && any {
                    built.insert(name);
                }
            }
            if built.len() == before {
                break;
            }
        }
        for record in &program.structs {
            let name = record.name.text.as_str();
            if built.contains(name) || !self.records.contains_key(name) {
                continue;
            }
            let fields = &self.records[name];
            let (field, ty) = record
                .fields
                .iter()
                .map(|(f, _)| f)
                .find_map(|f| {
                    let ty = fields.get(&f.text)?;
                    (!fields_built(ty, &built)).then_some((f, ty))
                })
                .unwrap_or((&record.name, &Ty::Unit));
            return Err(Diagnostic::new(
                "SHK-T001",
                field.span,
                format!(
                    "struct {} can never be built: field '{}' of type {ty} needs a value that contains it; use Option[{ty}] or Array[{ty}] to allow an end",
                    display_name(name),
                    field.text
                ),
            ));
        }
        Ok(())
    }

    fn signature(
        &self,
        f: &'a Function,
        exported: bool,
        items: HashMap<String, Ty>,
    ) -> Fallible<Signature<'a>> {
        let scope = TypeScope {
            params: &f.generics,
            bounds: &f.bounds,
            items: Some(&items),
        };
        let mut resolved_bounds = f.bounds.clone();
        let mut arg_slots: HashMap<usize, String> = HashMap::new();
        for e in &f.equations {
            if let Some(idx_str) = e.item.text.strip_prefix("@arg:")
                && let Ok(idx) = idx_str.parse::<usize>()
            {
                let src_ty = self.ty(&e.ty, scope)?;
                let Some(desc) = descriptor(&src_ty) else {
                    return Err(trait_error(
                        &e.item,
                        format!(
                            "cannot use {src_ty} as the source type of a {} bound",
                            e.interface.text
                        ),
                    ));
                };
                let slot = format!("{}#{desc}", e.interface.text);
                resolved_bounds[idx].1.text = slot.clone();
                arg_slots.insert(idx, slot);
            }
        }
        let mut seen_bounds = HashSet::new();
        for (param, bound) in &resolved_bounds {
            if !seen_bounds.insert((param.text.as_str(), bound.text.as_str())) {
                return Err(trait_error(bound, "duplicate trait bound"));
            }
        }
        let scope = TypeScope {
            params: &f.generics,
            bounds: &resolved_bounds,
            items: Some(&items),
        };
        let mut seen = HashSet::new();
        let mut params = vec![];
        for (n, t) in &f.params {
            unique(&mut seen, n)?;
            params.push(self.ty(t, scope)?);
        }
        let result = f
            .result
            .as_ref()
            .map(|t| self.ty(t, scope))
            .transpose()?
            .unwrap_or(Ty::Unit);
        let mut equations = vec![];
        for e in &f.equations {
            if e.item.text.starts_with("@arg:") {
                continue;
            }
            let (interface_name, item_name) = if let Some(rest) = e.item.text.strip_prefix('@')
                && let Some((idx_str, real_item)) = rest.split_once(':')
                && let Ok(idx) = idx_str.parse::<usize>()
                && let Some(slot) = arg_slots.get(&idx)
            {
                (slot.clone(), real_item.to_owned())
            } else {
                (e.interface.text.clone(), e.item.text.clone())
            };
            let base_trait = interface_name
                .split_once('#')
                .map_or(interface_name.as_str(), |(b, _)| b);
            if !self
                .traits
                .get(base_trait)
                .is_some_and(|t| t.items.contains(&item_name))
            {
                return Err(trait_error(
                    &e.item,
                    format!(
                        "{} has no associated type {item_name}",
                        display_name(base_trait),
                    ),
                ));
            }
            equations.push((
                e.param.text.clone(),
                interface_name,
                item_name,
                self.ty(&e.ty, scope)?,
            ));
        }
        Ok(Signature {
            items,
            function: f,
            exported,
            params,
            result,
            generics: &f.generics,
            bounds: resolved_bounds,
            equations,
            own: vec![],
        })
    }

    /// Why a method cannot be added to `target`: a field or another
    /// method already has the name. Methods are found by name alone, so two
    /// traits with a method of the same name cannot both be implemented
    /// for one type (ADR 0149).
    /// Marks the source-trait methods that some implementing type also
    /// has from another trait or from an inherent impl (ADR 0160). Such a
    /// method runs under a name qualified by its trait on every type, so a
    /// call through a bound or a trait object finds it however the
    /// concrete type resolves the plain name.
    fn qualify_shared_names(&mut self, program: &Program) {
        let receiver_methods = |t: &Trait| -> Vec<String> {
            t.methods
                .iter()
                .filter(|m| m.params.first().is_some_and(|(n, _)| n.text == "self"))
                .map(|m| m.name.text.clone())
                .collect()
        };
        let declared: HashMap<&str, Vec<String>> = program
            .traits
            .iter()
            .map(|t| (t.name.text.as_str(), receiver_methods(t)))
            .collect();
        // (target, member) -> the traits that provide it; `None` for an
        // inherent method.
        let mut sources: HashMap<(&str, &str), Vec<Option<&str>>> = HashMap::new();
        for i in &program.impls {
            let target = i.target.text.as_str();
            // A built-in type's own methods are not declared anywhere, so
            // every method of a source trait implemented for one runs under
            // its qualified name (ADR 0174): it never meets a built-in method
            // of the same name at run time.
            if let Some(n) = &i.interface
                && !self.standard(&n.text)
                && (is_blanket(i)
                    || (!self.owners.contains_key(target)
                        && matches!(traits::builtin_receiver(target, &i.generics), Some(Ok(_)))))
            {
                for m in declared.get(n.text.as_str()).into_iter().flatten() {
                    self.qualified.insert((n.text.clone(), m.clone()));
                }
            }
            match &i.interface {
                Some(n) if !self.standard(&n.text) => {
                    for m in declared.get(n.text.as_str()).into_iter().flatten() {
                        sources
                            .entry((target, m.as_str()))
                            .or_default()
                            .push(Some(n.text.as_str()));
                    }
                }
                Some(_) => {}
                None => {
                    for m in &i.methods {
                        sources
                            .entry((target, m.name.text.as_str()))
                            .or_default()
                            .push(None);
                    }
                }
            }
        }
        for ((_, member), owners) in sources {
            let traits = owners.iter().flatten().collect::<HashSet<_>>();
            if owners.len() < 2 || traits.is_empty() {
                continue;
            }
            for t in traits {
                self.qualified.insert(((*t).to_owned(), member.to_owned()));
            }
        }
    }

    /// The runtime name of a source-trait method: the plain name, or
    /// [`qualified_method`] when another member shares it (ADR 0160).
    pub fn trait_method_name(&self, interface: &str, method: &str) -> String {
        if self
            .qualified
            .contains(&(interface.to_owned(), method.to_owned()))
        {
            qualified_method(interface, method)
        } else {
            method.to_owned()
        }
    }

    /// The source traits that `target` implements with a receiver method
    /// `method` under a qualified name, with that name (ADR 0160).
    pub fn qualified_members(&self, target: &str, method: &str) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = self
            .implemented
            .get(target)
            .into_iter()
            .flat_map(|slots| slots.keys())
            .filter(|t| self.qualified.contains(&((*t).clone(), method.to_owned())))
            .map(|t| (t.clone(), qualified_method(t, method)))
            .collect();
        found.sort();
        found
    }

    /// Like [`Self::qualified_members`], also including blanket trait
    /// implementations (`impl[T: ...] Trait for T`) satisfied by `ty`.
    pub fn qualified_members_for(
        &self,
        ty: &Ty,
        target: &str,
        method: &str,
        available: &[(Name, Name)],
    ) -> Vec<(String, String)> {
        let mut found = self.qualified_members(target, method);
        for trait_name in self.blankets.keys() {
            if self
                .qualified
                .contains(&(trait_name.clone(), method.to_owned()))
                && self.implements(ty, trait_name, available)
                && !found.iter().any(|(t, _)| t == trait_name)
            {
                found.push((trait_name.clone(), qualified_method(trait_name, method)));
            }
        }
        found.sort();
        found
    }

    fn member_clash(&self, target: &str, name: &str) -> String {
        let shown = display_name(target);
        if self
            .records
            .get(target)
            .is_some_and(|r| r.contains_key(name))
        {
            return format!("'{name}' is already a field of {shown}");
        }
        let mut owners = self
            .implemented
            .get(target)
            .into_iter()
            .flat_map(|slots| slots.keys())
            .filter(|t| {
                self.traits
                    .get(*t)
                    .is_some_and(|t| t.methods.contains_key(name))
            })
            .map(|t| display_name(t))
            .collect::<Vec<_>>();
        owners.sort();
        if owners.len() > 1 {
            format!(
                "{shown} cannot implement both {} because each declares a method '{name}'; methods are found by name, so rename one of them (ADR 0149)",
                owners.join(" and ")
            )
        } else {
            format!("duplicate member '{name}' of {shown}")
        }
    }

    pub fn guarded(&self, record: &str) -> bool {
        // Scalar newtypes already reject literals through the inaccessible
        // @inner field. Keep their existing missing-field diagnostic.
        self.guarded_records.contains(record)
    }

    /// True if `f` is the compiler-generated `@try_from` constructor of a
    /// guarded struct or refined newtype (as opposed to a user `impl T { fn try_from }`).
    pub fn is_invariant_ctor(&self, f: &Function) -> bool {
        f.name
            .text
            .strip_suffix("@try_from")
            .is_some_and(|record| self.checked_constructors.get(record) == Some(&f.name.span))
    }

    /// True if `name` has a compiler-generated `@try_from` invariant or
    /// refinement constructor.
    pub fn has_invariant_ctor(&self, name: &str) -> bool {
        self.checked_constructors.contains_key(name)
    }
    /// A literal as checked: an unsuffixed integer that the context typed
    /// at a fixed width (`let b: U8 = 200`) becomes a value of that width.
    pub fn literal(&self, literal: &Literal, span: Span) -> Literal {
        if let Literal::Int(n) = literal
            && !self.literals.is_empty()
            && let Some(width) = self.literals.get(&span)
        {
            return Literal::Fixed(Box::new(width.from_int(*n).expect("checked literal range")));
        }
        literal.clone()
    }
    // These names are contextual. Existing user declarations keep precedence.
    pub fn fixed_limit(&self, path: &str) -> Option<Fixed> {
        let (owner, member) = path.split_once('.')?;
        if self.names.contains(owner) {
            return None;
        }
        Width::named(owner)?.limit(member)
    }
    pub fn complex_constructor(&self, name: &str) -> bool {
        name == "Complex" && !self.variants.contains_key(name) && !self.functions.contains_key(name)
    }
    pub fn variant_owner(&self, tag: &str) -> Option<&str> {
        self.variants.get(tag).map(|v| v.0.as_str())
    }

    /// Whether values of the type `name` (a struct, an enum, or a built-in
    /// owner such as `Int` or `Array`, ADR 0174) may stand in a trait object
    /// (ADR 0080), which needs an implementation of the trait: then an array
    /// may mix them with values of other types.
    pub(crate) fn may_be_object(&self, name: &str) -> bool {
        !self.blankets.is_empty() || self.implemented.get(name).is_some_and(|t| !t.is_empty())
    }

    /// `SHK-N001` for an unqualified variant name that several enums of
    /// the module declare (#183), naming the qualified spellings. Such a
    /// variant is keyed `Enum@Tag`.
    pub fn ambiguous_variant(&self, name: &Name) -> Option<Diagnostic> {
        if name.text.contains('.') {
            return None;
        }
        let local = name.text.rsplit("::").next().unwrap_or(&name.text);
        let mut owners = self.hints().scoped.get(local)?.clone();
        owners.sort();
        let spellings: Vec<String> = owners.iter().map(|o| format!("{o}.{local}")).collect();
        Some(Diagnostic::new(
            "SHK-N001",
            name.span,
            format!(
                "variant '{local}' is declared by several enums; write {}",
                spellings.join(" or ")
            ),
        ))
    }

    // A marker is the built-in Send or Sync, never a declared trait that
    // shadows it. Only markers may follow the trait of a trait object.
    fn dyn_marker(&self, name: &Name) -> bool {
        matches!(name.text.as_str(), "Send" | "Sync") && !self.dyn_traits.contains_key(&name.text)
    }

    fn trait_object(&self, bounds: &[Name]) -> Fallible<Ty> {
        let (principal, rest) = bounds.split_first().expect("parsed trait object");
        let shown = display_name(&principal.text);
        match self.dyn_traits.get(&principal.text) {
            Some(None) => {}
            Some(Some(reason)) => {
                return Err(trait_error(
                    principal,
                    format!("trait '{shown}' cannot be used as dyn {shown}: {reason}"),
                ));
            }
            None if self.dyn_marker(principal) => {
                return Err(trait_error(
                    principal,
                    "dyn requires a declared trait; Send and Sync can only follow it",
                ));
            }
            None if self.names.contains(&principal.text) => {
                return Err(trait_error(
                    principal,
                    format!("dyn requires a trait, found type '{shown}'"),
                ));
            }
            None => {
                return Err(Diagnostic::new(
                    "SHK-N001",
                    principal.span,
                    format!("unknown trait '{shown}'"),
                ));
            }
        }
        let mut markers = Markers::default();
        for bound in rest {
            let slot = match bound.text.as_str() {
                "Send" if self.dyn_marker(bound) => &mut markers.send,
                "Sync" if self.dyn_marker(bound) => &mut markers.sync,
                _ => {
                    return Err(trait_error(
                        bound,
                        "a trait object names one trait; only Send and Sync may follow it",
                    ));
                }
            };
            if std::mem::replace(slot, true) {
                return Err(trait_error(bound, "duplicate trait bound"));
            }
        }
        Ok(Ty::Dyn(principal.text.clone(), markers))
    }

    pub fn ty(&self, syntax: &Type, scope: TypeScope<'_>) -> Fallible<Ty> {
        let ty = self.lower_type(syntax, scope)?;
        if let Some(span) = syntax.span() {
            ty.check_shapes(span)?;
            self.storage(&ty, span)?;
            self.soa_rows(&ty, span)?;
        }
        Ok(ty)
    }

    /// Every `Soa[T]` in `ty` stores a struct, one column per field (ADR
    /// 0109). Enums, tuples, scalars, collections and type parameters have
    /// no fields to split. An unresolved row is checked once it is inferred.
    pub fn soa_rows(&self, ty: &Ty, span: Span) -> Fallible<()> {
        let mut pending = vec![ty];
        while let Some(t) = pending.pop() {
            match t {
                Ty::Soa(row) => {
                    match row.as_ref() {
                        Ty::Named(n, _) if self.struct_names.contains(n) => {}
                        Ty::Var(_) | Ty::Never => {}
                        other => {
                            return Err(Diagnostic::new(
                                "SHK-T001",
                                span,
                                format!(
                                    "Soa[T] stores one column per struct field, so T must be a struct, found {other}"
                                ),
                            ));
                        }
                    }
                    pending.push(row);
                }
                Ty::Named(_, args) | Ty::Shape(_, args) => pending.extend(args),
                Ty::Option(t)
                | Ty::Array(t)
                | Ty::Slice(t)
                | Ty::Iterator(t)
                | Ty::Deque(t)
                | Ty::BinaryHeap(t)
                | Ty::Set(t)
                | Ty::Shared(_, t) => pending.push(t),
                Ty::Map(a, b) | Ty::Result(a, b) => pending.extend([a.as_ref(), b.as_ref()]),
                Ty::Function(params, r, _) => {
                    pending.extend(params);
                    pending.push(r);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether the program declares a type `name`, which then takes
    /// precedence over a built-in, non-prelude type of the same name.
    pub fn declares(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    fn lower_type(&self, syntax: &Type, scope: TypeScope<'_>) -> Fallible<Ty> {
        let resolve = |t: &Type| self.ty(t, scope);
        let (ident, args) = match syntax {
            Type::Numeric(n) => return Ok(Ty::Numeric(n.clone())),
            Type::Const(_, span) => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    *span,
                    "expected a type, found Nat",
                ));
            }
            Type::Tensor(dt, dims, _) => {
                let shape = dims
                    .iter()
                    .map(|arg| self.argument(arg, true, scope))
                    .collect::<Fallible<_>>()?;
                return Ok(Ty::tensor(*dt, shape));
            }
            Type::Projection(n) => return self.projection(n, scope),
            Type::Dyn(bounds, _) => return self.trait_object(bounds),
            Type::Named(n, args) => (n, args),
            Type::Function(params, r, row) => {
                return Ok(Ty::Function(
                    params.iter().map(resolve).collect::<Fallible<_>>()?,
                    Box::new(resolve(r)?),
                    row.clone(),
                ));
            }
        };
        let name = &ident.text;
        let span = ident.span;
        if args.is_empty()
            && let Some(g) = scope.params.iter().find(|g| g.text == *name)
        {
            if g.constant {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    "const parameter is not a type",
                ));
            }
            return Ok(Ty::Param(name.clone()));
        }
        if name == TUPLE {
            return Ok(Ty::Named(
                name.clone(),
                args.iter().map(resolve).collect::<Fallible<_>>()?,
            ));
        }
        if let Some(slots) = self.const_slots.get(name)
            && slots.len() == args.len()
        {
            let arguments = args
                .iter()
                .zip(slots)
                .map(|(arg, constant)| self.argument(arg, *constant, scope))
                .collect::<Fallible<Vec<_>>>()?;
            if let Some(target) = self.aliases.get(name) {
                return self.expand_alias(ident, &arguments, target);
            }
            return Ok(Ty::Named(name.clone(), arguments));
        }
        if name == "Complex" && !self.names.contains(name) {
            let [part] = args.as_slice() else {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    "Complex expects one component type",
                ));
            };
            return resolve(part)?.complex(span);
        }
        if !self.names.contains(name) {
            // User declarations and type parameters retain precedence.
            if matches!(name.as_str(), "Vector" | "Matrix") {
                return self.sized(name, args, span, scope);
            }
            if matches!(
                name.as_str(),
                "Deque" | "BinaryHeap" | "SortedMap" | "SortedSet" | "EnumSet" | "EnumMap" | "Soa"
            ) {
                return Ok(match (name.as_str(), args.as_slice()) {
                    ("Deque", [t]) => Ty::Deque(Box::new(resolve(t)?)),
                    ("Soa", [t]) => Ty::Soa(Box::new(resolve(t)?)),
                    ("BinaryHeap", [t]) => Ty::BinaryHeap(Box::new(resolve(t)?)),
                    ("SortedSet", [k]) => {
                        let key = resolve(k)?;
                        key.check_key(span)?;
                        Ty::Set(Box::new(key))
                    }
                    ("SortedMap", [k, v]) => {
                        let key = resolve(k)?;
                        key.check_key(span)?;
                        Ty::Map(Box::new(key), Box::new(resolve(v)?))
                    }
                    ("EnumSet", [e]) => {
                        let key = resolve(e)?;
                        self.check_unit_enum(&key, "EnumSet", span)?;
                        Ty::EnumSet(Box::new(key))
                    }
                    ("EnumMap", [e, v]) => {
                        let key = resolve(e)?;
                        self.check_unit_enum(&key, "EnumMap", span)?;
                        Ty::EnumMap(Box::new(key), Box::new(resolve(v)?))
                    }
                    _ => {
                        return Err(Diagnostic::new(
                            "SHK-T002",
                            span,
                            format!("wrong number of type arguments for {name}"),
                        ));
                    }
                });
            }
            // Zero-copy views (ADR 0252). Not prelude types of Edition 2026:
            // a declaration of the same name takes precedence.
            if name == "Slice" {
                return match args.as_slice() {
                    [t] => Ok(Ty::Slice(Box::new(resolve(t)?))),
                    _ => Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        "Slice expects one element type, as in Slice[Int]",
                    )),
                };
            }
            if name == "StrView" {
                return if args.is_empty() {
                    Ok(Ty::StrView)
                } else {
                    Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        "StrView takes no type arguments",
                    ))
                };
            }
            if name == "Cell" {
                // A shared mutable cell (ADR 0148).
                return match args.as_slice() {
                    [t] => Ok(Ty::Shared("Cell", Box::new(resolve(t)?))),
                    _ => Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        "Cell expects one value type, as in Cell[Int]",
                    )),
                };
            }
            if let Some(kind) = ["Channel", "Mutex", "Atomic"]
                .into_iter()
                .find(|s| s == name)
            {
                let payload = match args.as_slice() {
                    [] if kind == "Mutex" => return Ok(Ty::Resource("Mutex")),
                    [] if kind == "Channel" => Ty::String,
                    [] => Ty::Int,
                    [t] => resolve(t)?,
                    _ => {
                        return Err(Diagnostic::new(
                            "SHK-T002",
                            span,
                            format!("{kind} expects one value type"),
                        ));
                    }
                };
                if kind == "Atomic" && !matches!(payload, Ty::Int | Ty::Bool | Ty::F64) {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        "Atomic requires Int, Bool or F64",
                    ));
                }
                return Ok(Ty::Shared(kind, Box::new(payload)));
            }
            if args.is_empty() {
                // User declarations and type parameters retain precedence.
                if let Some(record) = [PROCESS_OUTPUT, FILE_METADATA, PLATFORM]
                    .into_iter()
                    .find(|record| display_name(record) == *name)
                {
                    return Ok(Ty::Named(record.into(), vec![]));
                }
                if let Some(resource) = [
                    "Semaphore",
                    "SerialPort",
                    "TcpStream",
                    "TcpChunks",
                    "FileLines",
                    "CsvRecords",
                    "FileReader",
                    "FileWriter",
                    "Stdin",
                    "Stdout",
                    "Stderr",
                    "ByteBuffer",
                    "UdpSocket",
                    "HttpClient",
                    "HttpServer",
                    "HttpExchange",
                    "WebSocket",
                    "WebSocketMessages",
                    "GcHeap",
                    "GcRoot",
                    "GcWeak",
                    "AiStream",
                    "DbTransaction",
                ]
                .into_iter()
                .find(|r| r == name)
                {
                    return Ok(Ty::Resource(resource));
                }
                if let Some(w) = Width::named(name) {
                    return Ok(Ty::Fixed(w));
                }
                // A byte order is layout, not a value type (ADR 0108).
                if let Some((base, _)) = shiki_syntax::endian_type(name) {
                    return Ok(Width::named(base).map_or(Ty::Int, Ty::Fixed));
                }
                if let Some(d) = Dtype::named(name) {
                    return Ok(Ty::Narrow(d));
                }
            }
            return Err(Diagnostic::new(
                "SHK-N001",
                span,
                format!("unknown type '{name}'"),
            ));
        }
        Ok(match (name.as_str(), args.as_slice()) {
            ("Option", [t]) => Ty::Option(Box::new(resolve(t)?)),
            ("Result", [t, e]) => Ty::Result(Box::new(resolve(t)?), Box::new(resolve(e)?)),
            ("Map", [k, v]) => {
                let key = resolve(k)?;
                self.declared_key(&key, span)?;
                Ty::Map(Box::new(key), Box::new(resolve(v)?))
            }
            ("Set", [t]) => {
                let key = resolve(t)?;
                self.declared_key(&key, span)?;
                Ty::Set(Box::new(key))
            }
            ("Array", [t]) => Ty::Array(Box::new(resolve(t)?)),
            ("Iterator", [t]) => Ty::Iterator(Box::new(resolve(t)?)),
            (
                "Option" | "Result" | "Array" | "Iterator" | "Map" | "Set" | "Tensor" | "Quantity",
                _,
            )
            | (_, [_, ..]) => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    format!("wrong number of type arguments for {name}"),
                ));
            }
            ("Unit", []) => Ty::Unit,
            ("Never", []) => Ty::Never,
            ("Int" | "I64", []) => Ty::Int,
            ("F64", []) => Ty::F64,
            ("Bool", []) => Ty::Bool,
            ("String", []) => Ty::String,
            ("Char", []) => Ty::Char,
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    span,
                    format!("wrong number of type arguments for {name}"),
                ));
            }
        })
    }

    pub fn instantiate(&self, name: &str, inf: &mut Inference) -> Ty {
        Ty::Named(
            name.into(),
            self.parameters[name].iter().map(|_| inf.fresh()).collect(),
        )
    }

    pub fn specialize(&self, owner: &Ty, field: &Ty) -> Ty {
        let Ty::Named(name, args) = owner else {
            unreachable!()
        };
        if args.is_empty() {
            return field.clone();
        }
        let params = &self.parameters[name];
        field.substitute(&mut |ty| match ty {
            Ty::Param(p) | Ty::ConstParam(p) => {
                params.iter().position(|n| n == p).map(|i| args[i].clone())
            }
            _ => None,
        })
    }

    // Instantiate the prelude constructors afresh at each use.
    pub fn constructor(
        &self,
        name: &Name,
        inf: &mut Inference,
        arity: usize,
    ) -> Fallible<(Ty, Vec<Ty>)> {
        let variant = tag(&name.text);
        let (owner, ty, params) = match variant {
            TUPLE => {
                let types: Vec<_> = (0..arity).map(|_| inf.fresh()).collect();
                (TUPLE, Ty::Named(TUPLE.into(), types.clone()), types)
            }
            "Some" | "None" => {
                let t = inf.fresh();
                (
                    "Option",
                    Ty::Option(Box::new(t.clone())),
                    if variant == "Some" { vec![t] } else { vec![] },
                )
            }
            "Ok" | "Err" => {
                let t = inf.fresh();
                let e = inf.fresh();
                (
                    "Result",
                    Ty::Result(Box::new(t.clone()), Box::new(e.clone())),
                    vec![if variant == "Ok" { t } else { e }],
                )
            }
            _ => {
                let (owner, params) = self.variants.get(variant).ok_or_else(|| {
                    self.ambiguous_variant(name)
                        .unwrap_or_else(|| unknown(name))
                })?;
                let ty = self.instantiate(owner, inf);
                let fields = params.iter().map(|p| self.specialize(&ty, p)).collect();
                (owner.as_str(), ty, fields)
            }
        };
        if let Some((prefix, _)) = name.text.split_once('.')
            && prefix != owner
        {
            return Err(unknown(name));
        }
        Ok((ty, params))
    }
}

pub fn unknown(name: &Name) -> Diagnostic {
    Diagnostic::new(
        "SHK-N001",
        name.span,
        format!("unknown name '{}'", display_name(&name.text)),
    )
}

impl Globals<'_> {
    /// Whether two spans lie in one module.
    pub fn same_module(&self, a: Span, b: Span) -> bool {
        self.layout.module(a) == self.layout.module(b)
    }

    /// The checker's elaboration of an implicit dot pattern (#447).
    pub fn pattern_rewrite(&self, p: &Pattern) -> Option<&Pattern> {
        if self.pattern_rewrites.is_empty() {
            return None;
        }
        self.pattern_rewrites.get(&(std::ptr::from_ref(p) as usize))
    }

    /// Whether two spans belong to the same package.
    pub fn same_package(&self, a: Span, b: Span) -> bool {
        let pa = self.file_packages.get(&a.file).copied().unwrap_or(0);
        let pb = self.file_packages.get(&b.file).copied().unwrap_or(0);
        pa == pb
    }

    /// Whether an item declared at `def` (with `public`) is visible from `site`.
    pub fn item_visible(&self, public: bool, def: Span, site: Span) -> bool {
        public
            || self.same_module(def, site)
            || (self.package_visible.contains(&def) && self.same_package(def, site))
    }

    pub fn owns(&self, record: &str, site: Span) -> bool {
        self.owners.get(record) == Some(&self.layout.module(site))
    }

    /// Whether the methods of a trait may be called at `site`: the trait is
    /// public, declared in the calling module, or `pub(pkg)` in the same package.
    pub fn trait_visible(&self, name: &str, site: Span) -> bool {
        self.traits.get(name).is_some_and(|t| {
            t.public
                || t.module == self.layout.module(site)
                || (t.pkg_visible && self.same_package(t.span, site))
        })
    }

    /// A private field read or written outside its defining module (or package for `pub(pkg)`).
    pub fn private_field(&self, record: &str, field: &str, site: Span) -> bool {
        if self.owns(record, site) {
            return false;
        }
        if !self
            .private_fields
            .get(record)
            .is_some_and(|fields| fields.contains(field))
        {
            return false;
        }
        if let Some(def) = self.field_declaration(record, field)
            && self.package_visible.contains(&def)
            && self.same_package(def, site)
        {
            return false;
        }
        true
    }

    pub fn field_declarations(&self) -> impl Iterator<Item = Span> + '_ {
        self.field_spans
            .values()
            .flat_map(|fields| fields.values().copied())
    }

    pub fn field_declaration(&self, record: &str, field: &str) -> Option<Span> {
        self.field_spans
            .get(record)
            .and_then(|fields| fields.get(field))
            .copied()
    }

    pub fn field(&self, record: &str, field: &Name) -> Fallible<&Ty> {
        if self.private_field(record, &field.text, field.span) {
            return Err(Diagnostic::new(
                "SHK-N004",
                field.span,
                format!("field '{}' is private", field.text),
            ));
        }
        self.records
            .get(record)
            .and_then(|r| r.get(&field.text))
            .ok_or_else(|| unknown(field))
    }
    pub fn check_unit_enum<'s>(
        &'s self,
        ty: &Ty,
        container: &str,
        span: Span,
    ) -> Fallible<(&'s str, &'s [String])> {
        let Ty::Named(name, _) = ty else {
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!("{container} requires a unit-only enum, found {ty}"),
            ));
        };
        let Some((tags, payload)) = self.enum_info.get(name) else {
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!("{container} requires a unit-only enum, found {ty}"),
            ));
        };
        if self.affine.contains(name) {
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!(
                    "{container} requires a non-affine unit-only enum, found {}",
                    display_name(name)
                ),
            ));
        }
        if let Some(variant) = payload {
            let short = shiki_syntax::variant_name(variant);
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!(
                    "{container} requires a unit-only enum; '{}' has payload variant '{short}'",
                    display_name(name)
                ),
            ));
        }
        let stored_name = self.enum_info.get_key_value(name).unwrap().0.as_str();
        Ok((stored_name, tags.as_slice()))
    }

    pub fn has_type_name(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// Every variant of the enum declaring `variant`, in declaration
    /// order, with its payload arity.
    pub fn variant_shapes(&self, variant: &str) -> Vec<(String, usize)> {
        let Some((owner, _)) = self.variants.get(variant) else {
            return vec![];
        };
        self.enums
            .get(owner)
            .into_iter()
            .flatten()
            .map(|v| (v.clone(), self.variants.get(v).map_or(0, |(_, f)| f.len())))
            .collect()
    }

    pub fn variant_count(&self, variant: &str) -> usize {
        match variant {
            TUPLE => 1,
            "Some" | "None" | "Ok" | "Err" => 2,
            _ => self.enums[&self.variants[variant].0].len(),
        }
    }
}

impl Globals<'_> {
    /// Whether releasing a value of this type before the end of its scope
    /// is unobservable (ADR 0105): plain data, without closures, iterators,
    /// tasks or host resources, whose drop can run a cleanup, close a
    /// handle or release a collector root. A binary heap may own a key
    /// function, and a type parameter may stand for any of these.
    pub(crate) fn plain_data(&self, ty: &Ty, seen: &mut HashSet<String>) -> bool {
        self.plain_data_in(ty, seen, &HashSet::new())
    }

    /// [`Self::plain_data`] where the type parameters `params` stand only
    /// for plain data (ADR 0247).
    pub(crate) fn plain_data_in(
        &self,
        ty: &Ty,
        seen: &mut HashSet<String>,
        params: &HashSet<&str>,
    ) -> bool {
        match ty {
            // Inside a definition, a parameter is an argument checked below.
            Ty::Param(p) => !seen.is_empty() || params.contains(p.as_str()),
            Ty::Nat(_)
            | Ty::Shape(..)
            | Ty::Numeric(_)
            | Ty::Unit
            | Ty::Never
            | Ty::Int
            | Ty::Fixed(_)
            | Ty::Narrow(_)
            | Ty::F64
            | Ty::Bool
            | Ty::Char
            | Ty::String
            | Ty::StrView
            | Ty::EnumSet(_) => true,
            Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Set(t)
            | Ty::Deque(t)
            | Ty::Option(t) => self.plain_data_in(t, seen, params),
            Ty::Map(k, v) | Ty::EnumMap(k, v) | Ty::Result(k, v) => {
                self.plain_data_in(k, seen, params) && self.plain_data_in(v, seen, params)
            }
            Ty::Named(n, args) => {
                if !args.iter().all(|t| self.plain_data_in(t, seen, params)) {
                    return false;
                }
                if n == TUPLE || !seen.insert(n.clone()) {
                    return true;
                }
                let ok = if let Some(fields) = self.records.get(n) {
                    fields.values().all(|t| self.plain_data_in(t, seen, params))
                } else if let Some(tags) = self.enums.get(n) {
                    tags.iter().all(|tag| {
                        self.variants[tag]
                            .1
                            .iter()
                            .all(|t| self.plain_data_in(t, seen, params))
                    })
                } else {
                    false
                };
                seen.remove(n);
                ok
            }
            Ty::ConstParam(_)
            | Ty::Projection(..)
            | Ty::Resource(_)
            | Ty::Shared(..)
            | Ty::BinaryHeap(_)
            | Ty::Iterator(_)
            | Ty::Function(..)
            | Ty::Var(_)
            | Ty::Dyn(..) => false,
        }
    }

    /// Whether only plain data can stand for a type parameter bounded by
    /// the trait `name` (ADR 0247): a source trait without a blanket
    /// implementation, implemented only for structs and enums without
    /// parameters whose values are plain data. A parameter or a trait
    /// object that meets the bound holds one of those values.
    pub(crate) fn plain_implementations(&self, name: &str) -> bool {
        if !self.traits.contains_key(name)
            || self.standard(name)
            || self.blankets.contains_key(name)
        {
            return false;
        }
        let mut found = false;
        for (owner, table) in &self.implemented {
            let Some(imp) = table.get(name) else {
                continue;
            };
            if !imp.generics.is_empty()
                || !(self.records.contains_key(owner) || self.enums.contains_key(owner))
                || !self.plain_data(&Ty::Named(owner.clone(), vec![]), &mut HashSet::new())
            {
                return false;
            }
            found = true;
        }
        found
    }

    pub fn equatable(&self, ty: &Ty, seen: &mut HashSet<String>) -> bool {
        match ty {
            Ty::Projection(..) | Ty::Param(_) => !seen.is_empty(),
            // A trait promises no equality between its implementations.
            Ty::Resource(_)
            | Ty::Shared(..)
            | Ty::BinaryHeap(_)
            | Ty::Iterator(_)
            | Ty::Dyn(..)
            | Ty::Function(..) => false,
            Ty::Deque(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Map(_, t)
            | Ty::EnumMap(_, t)
            | Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Option(t) => self.equatable(t, seen),
            Ty::Result(t, e) => self.equatable(t, seen) && self.equatable(e, seen),
            Ty::Named(n, args) => {
                if !args.iter().all(|t| self.equatable(t, seen)) {
                    return false;
                }
                if n == TUPLE || !seen.insert(n.clone()) {
                    return true;
                }
                let ok = if let Some(fields) = self.records.get(n) {
                    fields.values().all(|t| self.equatable(t, seen))
                } else {
                    self.enums[n]
                        .iter()
                        .all(|tag| self.variants[tag].1.iter().all(|t| self.equatable(t, seen)))
                };
                seen.remove(n);
                ok
            }
            _ => true,
        }
    }
}

pub struct Interface {
    intrinsic: bool,
    /// A standard trait (ADR 0104), not shadowed by a source trait.
    pub standard: bool,
    items: HashSet<String>,
    public: bool,
    pkg_visible: bool,
    span: Span,
    /// The module that declares the trait; a private trait's methods are
    /// callable only there, also through a trait object (ADR 0080).
    module: usize,
    pub methods: HashMap<String, Requirement>,
}

pub struct Requirement {
    signature: Ty,
    /// The method's own type parameters (ADR 0162), which stay parameters
    /// when `Self` is replaced and are instantiated at each call.
    pub generics: Vec<String>,
    /// Whether the method takes `self` (else a static method, ADR 0104).
    pub receiver: bool,
    /// Whether the trait provides a default implementation.
    pub provided: bool,
}

impl Interface {
    /// A trait declared in source, not a marker, stream or standard trait.
    pub fn source(&self) -> bool {
        !self.intrinsic && !self.standard
    }
}

impl Requirement {
    pub fn for_receiver(&self, receiver: &Ty, items: Option<&HashMap<String, Ty>>) -> Ty {
        self.with_argument(receiver, items, receiver)
    }

    /// The requirement at a use with a concrete receiver: `item` supplies
    /// each associated type of the receiver (ADR 0104).
    pub fn instantiate(
        &self,
        receiver: &Ty,
        argument: &Ty,
        item: &mut impl FnMut(&str, &str) -> Ty,
    ) -> Ty {
        self.signature.substitute(&mut |t| match t {
            Ty::Param(p) if p == ARGUMENT => Some(argument.clone()),
            Ty::Param(p) if self.generics.contains(p) => None,
            Ty::Param(_) => Some(receiver.clone()),
            Ty::Projection(_, interface, name) => Some(item(interface, name)),
            _ => None,
        })
    }

    /// The requirement at a call through a bound or a trait object: `Self`
    /// is the receiver and each of the method's own type parameters is
    /// `own(name)`, in one pass so that a receiver `Param("T")` stays
    /// distinct from a method parameter also named `T` (ADR 0162).
    pub fn with_own(
        &self,
        receiver: &Ty,
        items: Option<&HashMap<String, Ty>>,
        own: &HashMap<String, Ty>,
    ) -> Ty {
        self.signature.substitute(&mut |t| match t {
            Ty::Param(p) if p == ARGUMENT => Some(receiver.clone()),
            Ty::Param(p) if self.generics.contains(p) => own.get(p).cloned(),
            Ty::Param(_) => Some(receiver.clone()),
            Ty::Projection(_, interface, item) => match receiver {
                Ty::Param(n) => Some(Ty::Projection(n.clone(), interface.clone(), item.clone())),
                _ => items.and_then(|i| i.get(item)).cloned(),
            },
            _ => None,
        })
    }

    /// The requirement for one implementation: `Self` is the receiver and
    /// the trait argument (`Add[Rhs]`) is `argument`.
    pub fn with_argument(
        &self,
        receiver: &Ty,
        items: Option<&HashMap<String, Ty>>,
        argument: &Ty,
    ) -> Ty {
        self.signature.substitute(&mut |t| match t {
            Ty::Param(p) if p == ARGUMENT => Some(argument.clone()),
            Ty::Param(p) if self.generics.contains(p) => None,
            Ty::Param(_) => Some(receiver.clone()),
            Ty::Projection(_, interface, item) => match receiver {
                Ty::Param(n) => Some(Ty::Projection(n.clone(), interface.clone(), item.clone())),
                _ => Some(items.unwrap()[item].clone()),
            },
            _ => None,
        })
    }
}

impl Signature<'_> {
    fn requirement_mismatch(&self, name: &str, expected: Ty) -> Option<String> {
        let Ty::Function(mut params, result, mut row) = expected else {
            unreachable!("method signature")
        };
        // The name of a bound tail is local to the declaration. Align it
        // before comparing the otherwise invariant method signatures.
        if row.tail.is_some() && self.function.effects.tail.is_some() {
            for param in &mut params {
                if let Ty::Function(_, _, callback) = param
                    && callback.tail == row.tail
                {
                    callback.tail.clone_from(&self.function.effects.tail);
                }
            }
            row.tail.clone_from(&self.function.effects.tail);
        }
        requirement_mismatch(
            name,
            (&self.params[1..], &params),
            (&self.result, &result),
            (&self.function.effects, &row),
        )
    }
}

/// Which part of an implementation differs from the trait's declaration of
/// the same method, as a message, or `None` when it fits.
fn requirement_mismatch(
    name: &str,
    (params, declared_params): (&[Ty], &[Ty]),
    (result, declared_result): (&Ty, &Ty),
    (effects, declared_effects): (&EffectRow, &EffectRow),
) -> Option<String> {
    // The calling convention of an async method (ADR 0200).
    if effects.async_callback != declared_effects.async_callback {
        return Some(if declared_effects.async_callback {
            format!("method '{name}' must be an async fn, as the trait declares")
        } else {
            format!("method '{name}' must not be async: the trait declares a synchronous fn")
        });
    }
    if params != declared_params {
        let list = declared_params
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Some(format!(
            "method '{name}' must take the parameters the trait declares: ({list})"
        ));
    }
    if result != declared_result {
        return Some(format!(
            "method '{name}' must return {declared_result} as the trait declares, not {result}"
        ));
    }
    if effects_within(effects, declared_effects) {
        return None;
    }
    let extra = effects
        .labels
        .iter()
        .filter(|l| !declared_effects.labels.contains(*l))
        .map(|l| l.strip_prefix("@::").unwrap_or(l).replace("::", "."))
        .collect::<Vec<_>>();
    Some(if extra.is_empty() {
        format!("method '{name}' must keep the effects of the trait declaration{declared_effects}")
    } else {
        format!(
            "method '{name}' performs effects {{ {} }} that the trait does not declare; an implementation may perform fewer effects than the trait, not more",
            extra.join(", ")
        )
    })
}

/// Whether an implementation's effects fit the trait's declaration: it may
/// perform fewer effects than declared (#215), with the same calling
/// convention and, if it has one, the same effect tail.
fn effects_within(implemented: &EffectRow, declared: &EffectRow) -> bool {
    implemented.async_callback == declared.async_callback
        && implemented.labels.is_subset(&declared.labels)
        && (implemented.tail.is_none() || implemented.tail == declared.tail)
}

fn mentions_type_param(ty: &Ty) -> bool {
    let mut found = false;
    ty.substitute(&mut |t| {
        found |= matches!(t, Ty::Param(_));
        None
    });
    found
}

fn is_blanket(i: &Impl) -> bool {
    i.interface.is_some()
        && i.generics.len() == 1
        && !i.generics[0].constant
        && i.target.text == i.generics[0].name.text
}

fn trait_error(n: &Name, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-T007", n.span, message)
}

impl<'a> Globals<'a> {
    // Impl bounds always descend into a proper argument of the receiver.
    // Deduplicate requirements at a type node when several paths imply them.
    pub fn implements(&self, ty: &Ty, bound: &str, available: &[(Name, Name)]) -> bool {
        if let Some(interface) = bound.strip_prefix(traits::WITNESSED) {
            if self.standard(interface) && traits::fixed_operator(ty, interface) {
                return true;
            }
            return self.implements(ty, interface, available);
        }
        if let Some(interface) = bound.strip_prefix(traits::ASYNC_BOUND) {
            return self.implements(ty, interface, available);
        }
        let mut pending = vec![(ty, bound)];
        let mut visited = HashSet::new();
        while let Some((ty, required)) = pending.pop() {
            if !visited.insert((std::ptr::from_ref(ty), required)) {
                continue;
            }
            // Structural: whatever Json, Toml and Yaml convert, with a
            // descriptor to name it at run time (ADR 0204).
            if required == "Codec" && self.standard("Codec") {
                let mut cx = crate::schema::Schema::new(available, false);
                if self.codec(ty, false, Span::default(), &mut cx).is_err()
                    || (traits::descriptor(ty).is_none() && !mentions_type_param(ty))
                {
                    return false;
                }
                continue;
            }
            if self.stream_bound(required) {
                if !self.stream(ty, required, available) {
                    return false;
                }
                continue;
            }
            if self.intrinsic(required) {
                if !self.transfer(ty, required, available) {
                    return false;
                }
                continue;
            }
            if let Some((interface @ ("From" | "TryFrom"), src_desc)) = required.split_once('#')
                && self.standard(interface)
            {
                if let Ty::Param(param) = ty {
                    if !available
                        .iter()
                        .any(|(p, b)| p.text == *param && b.text == required)
                    {
                        return false;
                    }
                    continue;
                }
                let fallible = interface == "TryFrom";
                if !fallible && descriptor(ty).as_deref() == Some(src_desc) {
                    continue;
                }
                if traits::builtin_conversion_from_desc(src_desc, ty, fallible) {
                    continue;
                }
                let Some(owner) = self.owner_of(ty) else {
                    return false;
                };
                let slot = if descriptor(ty).as_deref() == Some(src_desc) {
                    interface
                } else {
                    required
                };
                let Some(imp) = self
                    .implemented
                    .get(&owner)
                    .and_then(|traits| traits.get(slot))
                    .copied()
                else {
                    return false;
                };
                if let Ty::Named(name, args) = ty
                    && name != TUPLE
                {
                    for (param, needed) in &imp.bounds {
                        let i = imp
                            .generics
                            .iter()
                            .position(|p| p.text == param.text)
                            .expect("bound references a declared parameter");
                        pending.push((&args[i], &needed.text));
                    }
                }
                continue;
            }
            if let Some(decided) = self.standard_implements(ty, required, available) {
                if !decided {
                    return false;
                }
                continue;
            }
            match ty {
                Ty::Param(param) => {
                    if !available.iter().any(|(p, b)| {
                        p.text == *param && self.trait_family(&b.text).iter().any(|t| t == required)
                    }) {
                        if let Some(imp) = self.blankets.get(required) {
                            for (_, needed) in &imp.bounds {
                                pending.push((ty, &needed.text));
                            }
                            continue;
                        }
                        return false;
                    }
                }
                Ty::Named(name, args) if name != TUPLE => {
                    let Some(imp) = self
                        .implemented
                        .get(name.as_str())
                        .and_then(|traits| traits.get(required))
                        .copied()
                    else {
                        if let Some(imp) = self.blankets.get(required) {
                            for (_, needed) in &imp.bounds {
                                pending.push((ty, &needed.text));
                            }
                            continue;
                        }
                        return false;
                    };
                    for (param, needed) in &imp.bounds {
                        let i = imp
                            .generics
                            .iter()
                            .position(|p| p.text == param.text)
                            .expect("bound references a declared parameter");
                        pending.push((&args[i], &needed.text));
                    }
                }
                // A trait object implements its own trait, so it satisfies
                // a bound such as `S: Shape` (ADR 0080).
                Ty::Dyn(name, _) => {
                    if !self.trait_family(name).iter().any(|t| t == required) {
                        if let Some(imp) = self.blankets.get(required) {
                            for (_, needed) in &imp.bounds {
                                pending.push((ty, &needed.text));
                            }
                            continue;
                        }
                        return false;
                    }
                }
                // A source trait implemented for a built-in type (ADR 0174).
                _ => {
                    if let Some((owner, args)) = traits::trait_owner(ty)
                        && let Some(imp) = self
                            .implemented
                            .get(&owner)
                            .and_then(|traits| traits.get(required))
                            .copied()
                    {
                        for (param, needed) in &imp.bounds {
                            let i = imp
                                .generics
                                .iter()
                                .position(|p| p.text == param.text)
                                .expect("bound references a declared parameter");
                            pending.push((args[i], &needed.text));
                        }
                    } else if let Some(imp) = self.blankets.get(required) {
                        for (_, needed) in &imp.bounds {
                            pending.push((ty, &needed.text));
                        }
                    } else {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// The first type that meets a bound through dispatch on its value but
    /// shares its JavaScript representation with another implementer of
    /// the trait (ADR 0174), as `(type, trait, other owner)`. A call through
    /// a bound or a trait object picks the implementation from the value,
    /// which cannot tell `Int` from `U8` or `Char` from `String` there.
    pub fn indistinct(&self, ty: &Ty, bound: &str) -> Option<(Ty, String, String)> {
        let mut pending = vec![(ty, bound)];
        let mut visited = HashSet::new();
        while let Some((ty, required)) = pending.pop() {
            if !visited.insert((std::ptr::from_ref(ty), required)) {
                continue;
            }
            if let Some(imp) = self.blankets.get(required) {
                for (_, needed) in &imp.bounds {
                    pending.push((ty, &needed.text));
                }
                continue;
            }
            let (imp, args) = match ty {
                Ty::Named(name, args) if name != TUPLE => {
                    let Some(imp) = self.implemented.get(name).and_then(|t| t.get(required)) else {
                        continue;
                    };
                    (*imp, args.iter().collect())
                }
                _ => {
                    let Some((owner, args)) = traits::trait_owner(ty) else {
                        continue;
                    };
                    let Some(imp) = self.implemented.get(&owner).and_then(|t| t.get(required))
                    else {
                        continue;
                    };
                    // A trait object or a bound also calls the methods of
                    // the source supertraits.
                    if !self.standard(required)
                        && let Some(family) = traits::runtime_family(&owner)
                    {
                        for interface in self.trait_family(required) {
                            if let Some(other) = self
                                .implemented
                                .iter()
                                .filter(|(o, t)| {
                                    **o != owner
                                        && traits::runtime_family(o) == Some(family)
                                        && t.contains_key(&interface)
                                })
                                .map(|(o, _)| o.clone())
                                .min()
                            {
                                return Some((ty.clone(), interface, other));
                            }
                        }
                    }
                    (*imp, args)
                }
            };
            for (param, needed) in &imp.bounds {
                if let Some(i) = imp.generics.iter().position(|p| p.text == param.text)
                    && let Some(arg) = args.get(i)
                {
                    pending.push((arg, &needed.text));
                }
            }
        }
        None
    }

    /// A source trait followed by its transitive source supertraits.
    pub(crate) fn trait_family(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_owned()];
        let mut i = 0;
        while i < out.len() {
            for parent in self.supertraits.get(&out[i]).into_iter().flatten() {
                if self.supertraits.contains_key(parent) && !out.contains(parent) {
                    out.push(parent.clone());
                }
            }
            i += 1;
        }
        out
    }

    /// True if `name` is the standard `Display` trait or has `Display` as a
    /// direct or transitive supertrait (#293). Kept separate from
    /// [`Self::trait_family`] so non-object-safe standard supertraits (`Ord`,
    /// `Eq`, `Default`, `Hash`, `Codec`) are never treated as satisfied by
    /// `dyn Trait`.
    pub(crate) fn has_display_supertrait(&self, name: &str) -> bool {
        if !self.standard("Display") {
            return false;
        }
        if name == "Display" {
            return true;
        }
        self.trait_family(name).iter().any(|t| {
            self.supertraits
                .get(t)
                .is_some_and(|parents| parents.iter().any(|p| p == "Display"))
        })
    }

    fn collect_impls(&mut self, program: &'a Program) -> Fallible<()> {
        let mut names = self.names.clone();
        for name in transfer::MARKERS.into_iter().chain(transfer::STREAMS) {
            self.traits.insert(
                name.into(),
                Interface {
                    intrinsic: true,
                    standard: false,
                    public: true,
                    pkg_visible: false,
                    span: Span::default(),
                    module: 0,
                    items: HashSet::new(),
                    methods: HashMap::new(),
                },
            );
        }
        for name in STANDARD {
            self.traits
                .insert((*name).into(), Interface::standard(name).unwrap());
        }
        for t in &program.traits {
            unique(&mut names, &t.name)?;
            let generics = [TypeParam {
                name: Name {
                    text: "Self".into(),
                    ..t.name.clone()
                },
                constant: false,
            }];
            let mut items = HashSet::new();
            let mut placeholders = HashMap::new();
            for item in &t.associated {
                unique(&mut items, item)?;
                placeholders.insert(
                    item.text.clone(),
                    Ty::Projection("Self".into(), t.name.text.clone(), item.text.clone()),
                );
            }
            let scope = TypeScope {
                params: &generics,
                bounds: &[],
                items: Some(&placeholders),
            };
            let mut methods = HashMap::new();
            let mut seen = HashSet::new();
            for m in &t.methods {
                unique(&mut seen, &m.name)?;
                let mut args = vec![];
                let mut parameters = HashSet::new();
                // A method's own type parameters (ADR 0162).
                let own: Vec<TypeParam> = generics.iter().chain(&m.generics).cloned().collect();
                let scope = TypeScope {
                    params: &own,
                    ..scope
                };
                for (n, ty) in &m.params {
                    unique(&mut parameters, n)?;
                    args.push(self.ty(ty, scope)?);
                }
                // A method without `self` is an associated function, called
                // as `T.zero()` through a bound (#215).
                let receiver = m.params.first().is_some_and(|(n, _)| n.text == "self");
                if receiver && args.first() != Some(&Ty::Param("Self".into())) {
                    return Err(trait_error(&m.name, "first parameter must be self: Self"));
                }
                if !receiver && t.defaults.iter().any(|d| d.name.text == m.name.text) {
                    return Err(trait_error(
                        &m.name,
                        "an associated function of a trait cannot have a default body; implement it in each impl",
                    ));
                }
                let result = m
                    .result
                    .as_ref()
                    .map(|r| self.ty(r, scope))
                    .transpose()?
                    .unwrap_or(Ty::Unit);
                methods.insert(
                    m.name.text.clone(),
                    Requirement {
                        signature: Ty::Function(
                            args[usize::from(receiver)..].to_vec(),
                            Box::new(result),
                            m.effects.clone(),
                        ),
                        receiver,
                        provided: t.defaults.iter().any(|d| d.name.text == m.name.text),
                        generics: m.generics.iter().map(|g| g.name.text.clone()).collect(),
                    },
                );
            }
            for d in &t.defaults {
                let sig = self.signature(d, t.name.public, placeholders.clone())?;
                self.defaults.push(sig);
            }
            if let Some((template, args)) = &t.instance {
                let args = args
                    .iter()
                    .map(|a| self.ty(a, TypeScope::plain(&[])))
                    .collect::<Fallible<Vec<_>>>()?;
                let known = self.instances.entry(template.text.clone()).or_default();
                if let Some((_, other)) = known.iter().find(|(a, _)| *a == args) {
                    return Err(trait_error(
                        &t.name,
                        format!(
                            "{} and {} name the same instance of {}; write its type arguments one way (ADR 0161)",
                            display_name(other),
                            display_name(&t.name.text),
                            display_name(&template.text)
                        ),
                    ));
                }
                known.push((args, t.name.text.clone()));
            }
            self.traits.insert(
                t.name.text.clone(),
                Interface {
                    intrinsic: false,
                    standard: false,
                    items,
                    public: t.name.public,
                    pkg_visible: self.package_visible.contains(&t.name.span),
                    span: t.name.span,
                    module: self.layout.module(t.name.span),
                    methods,
                },
            );
        }
        self.qualify_shared_names(program);
        for f in &program.functions {
            let mut bounds = HashSet::new();
            for (idx, (parameter, bound)) in f.bounds.iter().enumerate() {
                if !self.traits.contains_key(&bound.text) {
                    return Err(unknown(bound));
                }
                let has_arg = f
                    .equations
                    .iter()
                    .any(|e| e.item.text == format!("@arg:{idx}"));
                if self.standard(&bound.text)
                    && trait_arity(&bound.text) == traits::Arity::Required
                    && !has_arg
                {
                    return Err(trait_error(
                        bound,
                        format!(
                            "a bound on {} needs a type argument, as in {}: {}[String]",
                            bound.text, parameter.text, bound.text
                        ),
                    ));
                }
                if !has_arg && !bounds.insert((&parameter.text, &bound.text)) {
                    return Err(trait_error(bound, "duplicate trait bound"));
                }
            }
        }
        for i in &program.impls {
            let mut bounds = HashSet::new();
            for (parameter, bound) in &i.bounds {
                if !self.traits.contains_key(&bound.text) {
                    return Err(unknown(bound));
                }
                if self.standard(&bound.text) && trait_arity(&bound.text) == traits::Arity::Required
                {
                    return Err(trait_error(
                        bound,
                        format!(
                            "a bound on {} needs a type argument, which impl bounds do not take yet (ADR 0104)",
                            bound.text
                        ),
                    ));
                }
                if !bounds.insert((&parameter.text, &bound.text)) {
                    return Err(trait_error(bound, "duplicate trait bound"));
                }
            }
        }

        for i in &program.impls {
            if let Some(n) = &i.interface
                && i.derived
                && !self.standard(&n.text)
            {
                return Err(trait_error(
                    n,
                    format!(
                        "cannot derive '{}': a declared trait with that name shadows the standard trait",
                        display_name(&n.text)
                    ),
                ));
            }
            if let Some(n) = &i.interface
                && self.standard(&n.text)
                && !is_blanket(i)
            {
                // A refined type already answers `T.try_from` with its
                // checked constructor (ADR 0031); a second meaning would
                // depend on the spelling of the call.
                let target = &i.target.text;
                if n.text == "TryFrom"
                    && program.structs.iter().any(|s| {
                        s.name.text == *target
                            && program.functions.iter().any(|f| {
                                f.name.text.strip_suffix("@try_from") == Some(target.as_str())
                                    && f.name.span == s.name.span
                            })
                    })
                {
                    return Err(trait_error(
                        n,
                        format!(
                            "{} has an invariant, so {}.try_from is its checked constructor; convert with a named function instead of implementing TryFrom (ADR 0104)",
                            display_name(target),
                            display_name(target)
                        ),
                    ));
                }
                self.standard_impl(i, n, &names)?;
                continue;
            }
            let target = &i.target.text;
            let blanket = is_blanket(i);
            let (owner, receiver) = if blanket {
                let n = i.interface.as_ref().expect("blanket impl has trait");
                let Some(t) = self.traits.get(&n.text) else {
                    return Err(unknown(n));
                };
                if !t.source() || t.module != self.layout.module(i.target.span) {
                    return Err(trait_error(
                        n,
                        format!(
                            "a blanket impl requires a trait declared in this module (orphan rule): {} is not declared here",
                            display_name(&n.text)
                        ),
                    ));
                }
                if t.methods.values().any(|m| !m.receiver) {
                    return Err(trait_error(
                        n,
                        format!(
                            "a blanket impl cannot implement {} because it declares an associated function or constant",
                            display_name(&n.text)
                        ),
                    ));
                }
                if self.blankets.contains_key(&n.text)
                    || self.implemented.values().any(|m| m.contains_key(&n.text))
                {
                    return Err(trait_error(
                        n,
                        format!(
                            "conflicting trait implementation of {}: a blanket impl cannot overlap with another implementation",
                            display_name(&n.text)
                        ),
                    ));
                }
                self.blankets.insert(n.text.clone(), i);
                ("*".to_owned(), Some(Ty::Param(target.clone())))
            } else {
                // The orphan rule (ADR 0174): an impl needs the type or the
                // trait to be declared in its module. A module's own trait can
                // be implemented for a built-in type or another module's type.
                let nominal = self.owners.contains_key(target);
                let builtin = if nominal {
                    None
                } else {
                    traits::builtin_receiver(target, &i.generics)
                };
                if !self.owns(target, i.target.span) {
                    self.orphan(i, nominal || builtin.is_some())?;
                }
                match builtin {
                    Some(Ok((ty, owner))) => (owner, Some(ty)),
                    Some(Err(expected)) => {
                        let shown = traits::owner_display(target);
                        return Err(trait_error(
                            &i.target,
                            if expected == 0 {
                                "a built-in type takes no impl parameters".to_owned()
                            } else if target == TUPLE {
                                format!(
                                    "a trait can be implemented for tuples of 2 to {} elements (ADR 0174)",
                                    traits::TUPLE_TARGETS
                                )
                            } else {
                                format!(
                                    "impl must bind all receiver type parameters: {shown} takes {expected}, as in impl[{}] Trait for {shown}[{}]",
                                    ["T", "U"][..expected].join(", "),
                                    ["T", "U"][..expected].join(", ")
                                )
                            },
                        ));
                    }
                    None => (target.clone(), None),
                }
            };
            let target = &owner;
            let interface = if let Some(n) = &i.interface {
                if self.stream_bound(&n.text) {
                    return Err(trait_error(
                        n,
                        "Reader and Writer are implemented only by built-in stream handles",
                    ));
                }
                if self.intrinsic(&n.text) {
                    return Err(trait_error(
                        n,
                        "Send and Sync are derived from fields and cannot be implemented explicitly",
                    ));
                }
                let t = self.traits.get(&n.text).ok_or_else(|| match n.text.as_str() {
                    // Conversions are implemented once, in the target (ADR 0104).
                    "Into" | "TryInto" => {
                        let base = if n.text == "Into" { "From" } else { "TryFrom" };
                        trait_error(
                            n,
                            format!(
                                "{} is provided for every {base} implementation; implement {base} for the target type instead",
                                n.text
                            ),
                        )
                    }
                    _ => unknown(n),
                })?;
                if !blanket && self.blankets.contains_key(&n.text) {
                    return Err(trait_error(
                        n,
                        format!(
                            "conflicting trait implementation of {}: already covered by a blanket impl",
                            display_name(&n.text)
                        ),
                    ));
                }
                if self
                    .implemented
                    .entry(target.clone())
                    .or_default()
                    .insert(n.text.clone(), i)
                    .is_some()
                {
                    return Err(trait_error(n, "duplicate trait implementation"));
                }
                Some(t)
            } else {
                None
            };
            let mut required = interface
                .into_iter()
                .flat_map(|t| t.methods.keys())
                .collect::<std::collections::BTreeSet<_>>();
            if receiver.is_none()
                && !self.const_slots[target]
                    .iter()
                    .copied()
                    .eq(i.generics.iter().map(|p| p.constant))
            {
                return Err(trait_error(
                    &i.target,
                    "impl must bind all receiver type parameters",
                ));
            }
            let mut params = HashSet::new();
            for param in &i.generics {
                unique(&mut params, param)?;
                if param.text == "Self" || names.contains(&param.text) {
                    return Err(trait_error(param, "invalid or shadowed impl parameter"));
                }
            }
            let mut items = HashMap::new();
            for (item, binding) in &i.associated {
                if !interface.is_some_and(|t| t.items.contains(&item.text)) {
                    return Err(trait_error(item, "unknown associated type"));
                }
                let ty = self.ty(binding, TypeScope::plain(&i.generics))?;
                self.copyable(&ty, item.span, "associated types must be copyable")?;
                if items.insert(item.text.clone(), ty).is_some() {
                    return Err(trait_error(item, "duplicate associated type binding"));
                }
            }
            if let Some(t) = interface
                && let Some(missing) = t.items.iter().filter(|s| !items.contains_key(*s)).min()
            {
                return Err(trait_error(
                    &i.target,
                    format!("missing associated type '{missing}'"),
                ));
            }
            if let Some(n) = &i.interface {
                self.associated
                    .insert((target.clone(), n.text.clone()), items.clone());
            }
            let builtin = receiver.is_some();
            let receiver = receiver.unwrap_or_else(|| {
                Ty::Named(
                    target.clone(),
                    i.generics
                        .iter()
                        .map(|n| {
                            if n.constant {
                                Ty::ConstParam(n.text.clone())
                            } else {
                                Ty::Param(n.text.clone())
                            }
                        })
                        .collect(),
                )
            });
            for m in &i.methods {
                let name = &m.name.text;
                if let (Some(t), Some(n)) = (interface, &i.interface)
                    && !t.methods.contains_key(name)
                {
                    let message = if let Some(cname) = name.strip_prefix("@const#") {
                        format!(
                            "trait {} does not declare associated constant '{cname}'",
                            display_name(&n.text)
                        )
                    } else {
                        format!(
                            "method '{name}' is not declared in trait {}",
                            display_name(&n.text)
                        )
                    };
                    return Err(trait_error(&m.name, message));
                }
                let pkg_trait = interface.is_some_and(|t| t.pkg_visible);
                let sig = self.signature(
                    m,
                    interface.map_or(m.name.public, |t| t.public),
                    items.clone(),
                )?;
                if pkg_trait {
                    self.package_visible.insert(m.name.span);
                }
                // An associated function of a source trait (#215) runs as
                // the function `Target.name`, like a static standard hook.
                if let Some(t) = interface
                    && let Some(req) = t.methods.get(name)
                    && !req.receiver
                {
                    if m.params.first().is_some_and(|(n, _)| n.text == "self") {
                        return Err(trait_error(
                            &m.name,
                            format!("'{name}' is an associated function of the trait; remove self"),
                        ));
                    }
                    let hidden = i.generics.iter().filter(|g| !g.constant).count();
                    let Ty::Function(params, result, row) =
                        req.for_receiver(&receiver, Some(&items))
                    else {
                        unreachable!("method signature")
                    };
                    if let Some(message) = requirement_mismatch(
                        name,
                        (&sig.params[..sig.params.len() - hidden], &params),
                        (&sig.result, &result),
                        (&m.effects, &row),
                    ) {
                        let message = if let Some(cname) = name.strip_prefix("@const#") {
                            format!(
                                "associated constant '{cname}' must have type {result}, not {}",
                                sig.result
                            )
                        } else {
                            message
                        };
                        return Err(trait_error(&m.name, message));
                    }
                    required.remove(name);
                    let hook = Hook {
                        owner: target.clone(),
                        name: name.clone(),
                        receiver: false,
                    };
                    if self.functions.insert(hook.function(), sig).is_some() {
                        let mut owners = self
                            .implemented
                            .get(target)
                            .into_iter()
                            .flat_map(|slots| slots.keys())
                            .filter(|t| {
                                self.traits.get(*t).is_some_and(|t| {
                                    t.methods.get(name).is_some_and(|r| !r.receiver)
                                })
                            })
                            .map(|t| display_name(t))
                            .collect::<Vec<_>>();
                        owners.sort();
                        let shown_member = name.strip_prefix("@const#").unwrap_or(name);
                        let kind = if name.starts_with("@const#") {
                            "associated constant"
                        } else {
                            "associated function"
                        };
                        let message = if owners.len() > 1 {
                            format!(
                                "{} cannot implement both {} because each declares the {kind} '{shown_member}'; rename one of them (ADR 0160)",
                                display_name(target),
                                owners.join(" and "),
                            )
                        } else {
                            format!("duplicate member '{shown_member}'")
                        };
                        return Err(trait_error(&m.name, message));
                    }
                    self.hooks.insert(std::ptr::from_ref(m) as usize, hook);
                    continue;
                }
                if let Some(cname) = name.strip_prefix("@const#") {
                    let trait_name = i
                        .interface
                        .as_ref()
                        .map_or_else(|| target.clone(), |n| display_name(&n.text));
                    return Err(trait_error(
                        &m.name,
                        format!(
                            "trait {trait_name} does not declare associated constant '{cname}'"
                        ),
                    ));
                }
                // `impl Point[F64]` (#215): the receiver is one concrete
                // instance of the target, and the hidden `%S` parameters
                // stand for the target's own.
                let specialized = interface.is_none()
                    && i.generics.iter().all(|g| g.text.starts_with("%S"))
                    && matches!(sig.params.first(), Some(Ty::Named(n, args))
                        if n == target && args.len() == i.generics.len());
                if !(specialized || sig.params.first() == Some(&receiver))
                    || m.params[0].0.text != "self"
                {
                    return Err(trait_error(
                        &m.name,
                        "expected self with the implementing type",
                    ));
                }
                if let Some(t) = interface {
                    let req = t.methods.get(name).ok_or_else(|| {
                        trait_error(&m.name, format!("method '{name}' is not declared in trait"))
                    })?;
                    let own = m.generics[i.generics.len().min(m.generics.len())..]
                        .iter()
                        .map(|g| g.name.text.clone())
                        .collect::<Vec<_>>();
                    if own != req.generics {
                        return Err(trait_error(
                            &m.name,
                            format!(
                                "method '{name}' must declare the type parameters the trait declares: [{}] (ADR 0162)",
                                req.generics.join(", ")
                            ),
                        ));
                    }
                    if let Some(message) =
                        sig.requirement_mismatch(name, req.for_receiver(&receiver, Some(&items)))
                    {
                        return Err(trait_error(&m.name, message));
                    }
                    required.remove(name);
                }
                // A trait method that shares its name with another member
                // runs under its qualified name (ADR 0160).
                let runtime = match &i.interface {
                    Some(n) => self.trait_method_name(&n.text, name),
                    None => name.clone(),
                };
                // A built-in type's methods are found by their owner
                // (ADR 0174), which is not the name of its target.
                if runtime != *name || builtin {
                    self.hooks.insert(
                        std::ptr::from_ref(m) as usize,
                        Hook {
                            owner: target.clone(),
                            name: runtime.clone(),
                            receiver: true,
                        },
                    );
                }
                if self
                    .records
                    .get(target)
                    .is_some_and(|r| r.contains_key(name))
                    || self
                        .methods
                        .entry(target.clone())
                        .or_default()
                        .insert(runtime, sig)
                        .is_some()
                {
                    return Err(trait_error(&m.name, self.member_clash(target, name)));
                }
            }
            if let (Some(t), Some(n)) = (interface, &i.interface) {
                let declaration = program
                    .traits
                    .iter()
                    .find(|d| d.name.text == n.text)
                    .expect("declared trait");
                for d in &declaration.defaults {
                    if !required.remove(&d.name.text) {
                        continue;
                    }
                    let req = &t.methods[&d.name.text];
                    // The method's own type parameters stay parameters,
                    // renamed apart from the impl's (`impl[T]` and
                    // `fn identity[T]` are two parameters).
                    let own: Vec<String> = req
                        .generics
                        .iter()
                        .map(|g| {
                            if i.generics.iter().any(|h| h.name.text == *g) {
                                format!("{g}'")
                            } else {
                                g.clone()
                            }
                        })
                        .collect();
                    let renamed = req
                        .generics
                        .iter()
                        .zip(&own)
                        .map(|(g, o)| (g.clone(), Ty::Param(o.clone())))
                        .collect();
                    let Ty::Function(params, result, _) =
                        req.with_own(&receiver, Some(&items), &renamed)
                    else {
                        unreachable!("method signature")
                    };
                    let pkg_trait = t.pkg_visible;
                    let sig = Signature {
                        items: items.clone(),
                        function: d,
                        exported: t.public,
                        params: std::iter::once(receiver.clone()).chain(params).collect(),
                        result: *result,
                        generics: &i.generics,
                        bounds: i.bounds.clone(),
                        equations: vec![],
                        own,
                    };
                    if pkg_trait {
                        self.package_visible.insert(d.name.span);
                    }
                    let runtime = self.trait_method_name(&n.text, &d.name.text);
                    if self
                        .methods
                        .entry(target.clone())
                        .or_default()
                        .insert(runtime.clone(), sig)
                        .is_some()
                    {
                        return Err(trait_error(
                            &d.name,
                            self.member_clash(target, &d.name.text),
                        ));
                    }
                    self.inherited.push((target.clone(), runtime, d));
                }
            }
            if let Some(name) = required.first() {
                let message = if let Some(cname) = name.strip_prefix("@const#") {
                    format!("missing associated constant '{cname}'")
                } else {
                    format!("missing method '{name}'")
                };
                return Err(trait_error(&i.target, message));
            }
        }
        // Reject cyclic blanket impl chains (`impl[T: B] A for T` + `impl[T: A] B for T`)
        // so `implements` cannot trivially satisfy a cycle via `visited`.
        for (start, imp) in &self.blankets {
            let mut stack: Vec<&str> = imp.bounds.iter().map(|(_, b)| b.text.as_str()).collect();
            let mut seen = HashSet::new();
            while let Some(cur) = stack.pop() {
                if cur == start.as_str() {
                    return Err(trait_error(
                        imp.interface.as_ref().unwrap(),
                        format!(
                            "cyclic blanket trait implementation involving {}",
                            display_name(start)
                        ),
                    ));
                }
                if seen.insert(cur)
                    && let Some(next) = self.blankets.get(cur)
                {
                    stack.extend(next.bounds.iter().map(|(_, b)| b.text.as_str()));
                }
            }
        }
        self.check_derived(program)
    }

    fn impl_receiver(&self, i: &Impl) -> Ty {
        if is_blanket(i) {
            return Ty::Param(i.target.text.clone());
        }
        if !self.owners.contains_key(&i.target.text)
            && let Some(Ok((ty, _))) = traits::builtin_receiver(&i.target.text, &i.generics)
        {
            return ty;
        }
        Ty::Named(
            i.target.text.clone(),
            i.generics
                .iter()
                .map(|n| {
                    if n.constant {
                        Ty::ConstParam(n.text.clone())
                    } else {
                        Ty::Param(n.text.clone())
                    }
                })
                .collect(),
        )
    }
}

/// Why a trait cannot be used as `dyn Trait`, or `None` when it can
/// (ADR 0080). Calls through a trait object know only the receiver, so
/// `Self` may appear solely as the receiver. Associated types would need
/// a binding syntax such as `dyn Source[Item = Int]`, which is not offered.
fn object_safety(t: &Trait) -> Option<String> {
    if let Some(item) = t.associated.first() {
        return Some(format!("it declares the associated type '{}'", item.text));
    }
    for m in &t.methods {
        if m.params.first().is_none_or(|(n, _)| n.text != "self") {
            if let Some(cname) = m.name.text.strip_prefix("@const#") {
                return Some(format!("'{cname}' is an associated constant"));
            }
            return Some(format!(
                "'{}' is an associated function without self",
                m.name.text
            ));
        }
        if m.params.iter().skip(1).any(|(_, ty)| mentions_self(ty)) {
            return Some(format!(
                "method '{}' takes Self in a parameter other than self",
                m.name.text
            ));
        }
        if m.result.as_ref().is_some_and(mentions_self) {
            return Some(format!("method '{}' returns Self", m.name.text));
        }
    }
    None
}

fn mentions_self(ty: &Type) -> bool {
    match ty {
        Type::Named(n, args) => n.text == "Self" || args.iter().any(mentions_self),
        Type::Projection(n) => n.text.split('.').next() == Some("Self"),
        Type::Function(args, result, _) => args.iter().any(mentions_self) || mentions_self(result),
        Type::Tensor(_, dims, _) => dims.iter().any(mentions_self),
        Type::Numeric(_) | Type::Const(..) | Type::Dyn(..) => false,
    }
}
