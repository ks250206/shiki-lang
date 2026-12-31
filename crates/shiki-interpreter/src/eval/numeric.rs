//! Compile a closed numeric loop nest once, avoiding repeated scope lookups,
//! Value construction and recursive dispatch for each scalar operation. Any
//! unsupported expression rejects the whole nest before touching the environment.
//! Control flow with observable calls, contracts, cancellation and debugging
//! stays in the ordinary evaluator.
use super::{Env, UNIT, Value};
use crate::array::{Buffer, Kind, Packed, offset};
use crate::types::Globals;
use Kind::{Bool, Float, Int};
use shiki_syntax::{
    Diagnostic, Expr, ExprKind, Fallible, Literal, LoopForm, Name, PatKind, Place, Span, Statement,
    Width,
};
use std::{collections::HashMap, sync::Arc};

#[cfg(test)]
mod constructs;
pub(crate) mod core_ir;
mod number;
mod seq;
use number::{Arith, FloatUnary};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    Scalar(Kind),
    Array(Kind),
    EmptyArray,
    /// A read-only `Array[Array[k]]` whose rows are indexed in place, so
    /// `a[i][k]` neither copies the row nor leaves the compiled loop.
    Rows(Kind),
    /// A whole value of the shape with this index: a record, an enum
    /// variant, an option, a tuple or an array of such values (ADR 0236).
    Val(u32),
    /// An integer of a fixed width up to 64 bits, by its value in a word.
    Fixed(Width),
    /// An F16, BF16 or F32, widened to the bits of an F64.
    Narrow(shiki_syntax::Dtype),
    /// A dimensionless complex number, in two consecutive words.
    Complex,
    /// A quantity, by the bits of its value: its unit is known when the
    /// loop is compiled.
    Quantity(shiki_syntax::Dimension),
}
use Type::{Array, EmptyArray, Rows, Scalar, Val};

/// The structure of a value register (ADR 0236). Records and enums are
/// nominal: their fields and payloads have the types the program declares.
#[derive(Clone, PartialEq)]
enum Shape {
    /// The payload of `None`, whose type no value tells.
    Never,
    /// A `String` value (`Value::Lit(Literal::String(_))`, #268).
    Str,
    /// A record of a struct, by its tag.
    Record(String),
    /// A variant of an enum, by the enum's name.
    Enum(String),
    Option(Type),
    /// The payloads of `Ok` and `Err`. One is `Never` where only the other
    /// was seen.
    Result(Type, Type),
    Tuple(Vec<Type>),
    /// An array of values of a value type.
    List(Type),
    Slice(Kind),
    /// An empty map has no sample key or value. Use the checked type at
    /// its capture site, and reject generic or erased element types.
    StringMap(Type),
}

/// The shape of `None`'s payload.
const NEVER: u32 = 0;

/// A register as an operation that converts values names it: its kind
/// for a scalar or packed array, so that a value can be put into it.
#[derive(Clone, Copy)]
enum Slot {
    Word(Kind, u32),
    Packed(Kind, u32),
    Val(u32),
    Fixed(Width, u32),
    Narrow(shiki_syntax::Dtype, u32),
    Complex(u32),
}

impl Slot {
    /// The register of an unboxed number.
    fn number(self) -> Option<Reg> {
        let (ty, id) = match self {
            Self::Fixed(w, id) => (Type::Fixed(w), id),
            Self::Narrow(dt, id) => (Type::Narrow(dt), id),
            Self::Complex(id) => (Type::Complex, id),
            _ => return None,
        };
        Some(Reg {
            ty,
            id: id as usize,
        })
    }
}

/// A step of a place in a value register (ADR 0236).
#[derive(Clone, Copy)]
enum PStep {
    /// A field, by its index in the template's fields.
    Field(u32),
    /// An element, by the word register of its index.
    Index(u32, Span),
}

/// A record or variant that an operation builds.
#[derive(Clone)]
enum Make {
    Record(crate::value::RecordLayout, Vec<(Slot, bool)>),
    Variant(crate::value::Tag, Vec<(Slot, bool)>),
}

/// A field, with the slot it has in records of its struct.
#[derive(Clone)]
struct FieldRef {
    name: String,
    slot: usize,
    /// The names of the struct's records built by struct literals: a
    /// record with these names has the field at `slot`.
    names: Option<Arc<[String]>>,
}

/// A self-recursive call site inside a compiled `FnTemplate` (#268).
#[derive(Clone)]
struct CallSite {
    args: Vec<(Slot, bool)>,
    ret: Slot,
}

/// The operands of an `assert` comparison, which its message shows.
#[derive(Clone)]
struct Assertion {
    op: String,
    left: Slot,
    right: Slot,
}

/// An element of a matrix: the kind of its scalars and the places of the
/// row's index and the column's, which an index out of bounds reports.
#[derive(Clone, Copy)]
struct Cell {
    kind: Kind,
    row: Span,
    column: Span,
}

/// A checked packed range. Direct consumers of a range borrow the words
/// instead of building a temporary Array and wrapping it in Some.
#[derive(Clone, Copy)]
struct PackedRange {
    source: usize,
    bounds: Option<(usize, usize)>,
    span: Span,
    dest: RangeDest,
}

#[derive(Clone, Copy)]
enum RangeDest {
    Array(usize),
    Length(usize),
    /// String register on success, return site for an Err on failure.
    Utf8(usize, usize),
}

/// The names and places that operations on value registers refer to.
#[derive(Clone, Default)]
struct Tables {
    fields: Vec<FieldRef>,
    places: Vec<Vec<PStep>>,
    makes: Vec<Make>,
    tags: Vec<String>,
    calls: Vec<CallSite>,
    ranges: Vec<PackedRange>,
    asserts: Vec<Assertion>,
    cells: Vec<Cell>,
    /// Sequence instructions of verified Core IR (ADR 0268).
    seqs: Vec<core_ir::SeqInst>,
}

#[derive(Clone, Copy)]
struct Reg {
    ty: Type,
    id: usize,
}

#[derive(Clone, Copy)]
enum Op {
    Copy(usize, usize),
    Alias(usize, usize),
    TakeArr(usize, usize),
    Release(usize),
    Len(usize, usize),
    Load(usize, usize, usize, Span),
    /// Array register `d` = row `i` of rows register `s`.
    Row(usize, usize, usize, Span),
    RowsLen(usize, usize),
    Store(usize, usize, usize),
    Push(usize, usize),
    IncI64(usize),
    AddI64(usize, usize, usize, Span),
    SubI64(usize, usize, usize, Span),
    MulI64(usize, usize, usize, Span),
    DivI64(usize, usize, usize, Span),
    RemI64(usize, usize, usize, Span),
    AbsI64(usize, usize, Span),
    RemEuclidI64(usize, usize, usize, Span),
    DivEuclidI64(usize, usize, usize, Span),
    MinI64(usize, usize, usize),
    MaxI64(usize, usize, usize),
    /// An Int method of the receiver alone that cannot trap (#225).
    IntUn(IntUnary, usize, usize),
    /// An Int method of the receiver and one Int (#225).
    IntBin(IntBinary, usize, usize, usize, Span),
    /// `x.clamp(low, high)` of Ints: traps when `low > high`, as the `Ord`
    /// hook does (#225).
    ClampI64(u32, u32, u32, u32, Span),
    BitAnd(usize, usize, usize),
    BitOr(usize, usize, usize),
    BitXor(usize, usize, usize),
    ShlI64(usize, usize, usize, Span),
    ShrI64(usize, usize, usize, Span),
    LtI64(usize, usize, usize),
    LeI64(usize, usize, usize),
    GtI64(usize, usize, usize),
    GeI64(usize, usize, usize),
    EqU64(usize, usize, usize),
    NeU64(usize, usize, usize),
    NotBool(usize, usize),
    IntToF64(usize, usize),
    /// `x.to_int().unwrap()` on an F64: traps where `to_int` is `None`.
    F64ToInt(usize, usize, Span),
    AddF64(usize, usize, usize),
    SubF64(usize, usize, usize),
    MulF64(usize, usize, usize),
    DivF64(usize, usize, usize),
    RemF64(usize, usize, usize),
    HypotF64(usize, usize, usize),
    Atan2F64(usize, usize, usize),
    PowF64(usize, usize, usize),
    /// An F64 to an Int power.
    PowiF64(usize, usize, usize),
    MulAddF64(u32, u32, u32, u32),
    /// `x.clamp(low, high)` of F64s: traps when the bounds are out of order
    /// or NaN.
    ClampF64(u32, u32, u32, u32, Span),
    /// An F64 method of the receiver alone (#1159).
    FloatUn(FloatUnary, usize, usize),
    MinF64(usize, usize, usize),
    MaxF64(usize, usize, usize),
    LtF64(usize, usize, usize),
    LeF64(usize, usize, usize),
    GtF64(usize, usize, usize),
    GeF64(usize, usize, usize),
    EqF64(usize, usize, usize),
    NeF64(usize, usize, usize),
    NegF64(usize, usize),
    AbsF64(usize, usize),
    SqrtF64(usize, usize),
    SinF64(usize, usize),
    CosF64(usize, usize),
    ExpF64(usize, usize),
    LnF64(usize, usize),
    TanhF64(usize, usize),
    FloorF64(usize, usize),
    CeilF64(usize, usize),
    RoundF64(usize, usize),
    TruncF64(usize, usize),
    IsFiniteF64(usize, usize),
    // Numbers outside the packed kinds (#1159), see `number`.
    FixedBin(Arith, Width, u32, u32, u32, Span),
    /// `-x` when true, otherwise `~x`.
    FixedUn(bool, Width, u32, u32, Span),
    LtU64(usize, usize, usize),
    LeU64(usize, usize, usize),
    MinU64(usize, usize, usize),
    U64ToF64(usize, usize),
    /// A checked integer conversion, where no width is Int.
    Convert(Option<Width>, Option<Width>, u32, u32, Span),
    NarrowBin(Arith, shiki_syntax::Dtype, u32, u32, u32),
    /// An F64 rounded to a narrow float.
    RoundTo(shiki_syntax::Dtype, usize, usize),
    ComplexBin(Arith, u32, u32, u32),
    /// A complex number divided by an F64 when true, otherwise multiplied.
    ComplexScale(bool, u32, u32, u32),
    /// Whether an integer range is empty, and its last position otherwise:
    /// `RangeLast(empty, last, low, high, inclusive)` (`seq`).
    RangeLast(u32, u32, u32, u32, bool),
    /// The last position of a sequence after `step_by(k)`, which traps
    /// unless `k` is positive: `StepBy(last, before, k)`.
    StepBy(u32, u32, u32, Span),
    /// `TryLoad(found, d, xs, i)`: `d = xs[i]` where `xs.get(i)` is `Some`.
    TryLoad(usize, usize, usize, usize),
    /// Traps with the message of `assert`, showing both operands of a
    /// comparison.
    AssertFail(Option<u32>, Span),
    /// Traps as `enumerate` does when it runs out of indices (`seq`).
    IndexOverflow(Span),
    /// Element `w[j]` of row `w[i]` of an array of packed rows.
    LoadCell(u32, u32, u32, u32, u32),
    StoreCell(u32, u32, u32, u32, u32),
    Branch(usize, bool, usize),
    Jump(usize, Span),
    /// `return` from the function around the loop nest: the evaluator
    /// evaluates the returned expression of this site (ADR 0224).
    Return(usize),
    // Value registers (ADR 0236). A `bool` operand moves the value out of
    // a temporary register instead of copying it.
    Range(usize),
    View(u32, u32, u32, u32, Span),
    MapGet(u32, u32, u32, Span),
    MapInsert(u32, u32, bool, Slot, bool, Span),
    CopyV(u32, u32),
    TakeV(u32, u32),
    ReleaseV(u32),
    /// The length of an array value.
    LenV(u32, u32),
    /// Element `i` of an array value, bounds checked.
    LoadV(Slot, u32, u32, Span),
    /// Register `d` = field `f` of element `w[i]` of array register `s`,
    /// borrowing the element: `xs[i].f` (ADR 0236).
    LoadField(Slot, u32, u32, u32, Span),
    CheckV(u32, u32, Span),
    StoreV(u32, u32, Slot, bool, Span),
    PushV(u32, Slot, bool, Span),
    /// Whether an array can hold the value: the depth check of `PushV`, for
    /// an item pushed only after later arguments (`xs.push(a).push(b)`).
    CheckItem(u32, Span),
    /// A field: copied, moved out of a moved record (`into_field`) or
    /// taken at its last use (`take_field`, ADR 0228).
    Field(Slot, u32, u32, Access),
    /// A scalar field of a record replaced by a scalar: the record's depth
    /// stays the same.
    SetField(u32, u32, Slot),
    /// Check the indices of the first steps of a place.
    CheckPlace(u32, u32, u32),
    ReadPlace(Slot, u32, u32),
    WritePlace(u32, u32, Slot, bool, Span),
    PushPlace(u32, u32, Slot, bool, Span),
    Make(u32, u32, Span),
    /// Whether a variant has the tag with this index.
    TagIs(u32, u32, u32),
    /// Part `k` of a variant's payload.
    Payload(Slot, u32, u32),
    EqV(u32, u32, u32, bool, Span),
    /// String operations (#268).
    StrAdd(u32, u32, u32),
    StrGetUnwrap(u32, u32, u32, Span),
    CharToStr(u32, u32),
    StrLen(u32, u32, bool),
    /// `for c in s.chars()`: reads next char at byte offset `off`, jumping to `exit` at end.
    StrNextChar(u32, u32, u32, usize),
    /// A call through the running code's call-site table: self-recursive
    /// inside a compiled `FnTemplate` (#268), or any direct call between
    /// functions of verified Core IR (`core_ir`, ADR 0263).
    CallSelf(u32, Span),
    /// A sequence instruction of verified Core IR, by its index in the
    /// table (`core_ir`, ADR 0268).
    CoreSeq(u32),
    CoreXid(usize, usize, bool),
    /// Control reached code that verified Core IR marks unreachable, such
    /// as the empty default of a checked exhaustive `match` (#465).
    Unreachable(Span),
    /// An action of the running Core code's host table: a `Console` write,
    /// a contract trap or a `resume` (`core_ir`, #468). Profiled loop
    /// templates use the same host hook for loop boundaries.
    Host(u32),
}

/// The Int methods of [`Op::IntUn`]. Each gives what the evaluator gives
/// (`operations::integer_method`, `shiki_syntax::bit_method`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum IntUnary {
    Signum,
    WrappingNeg,
    CountOnes,
    CountZeros,
    LeadingZeros,
    TrailingZeros,
    SwapBytes,
    IsPowerOfTwo,
}

impl IntUnary {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "signum" => Self::Signum,
            "wrapping_neg" => Self::WrappingNeg,
            "count_ones" => Self::CountOnes,
            "count_zeros" => Self::CountZeros,
            "leading_zeros" => Self::LeadingZeros,
            "trailing_zeros" => Self::TrailingZeros,
            "swap_bytes" => Self::SwapBytes,
            "is_power_of_two" => Self::IsPowerOfTwo,
            _ => return None,
        })
    }

    fn kind(self) -> Kind {
        if self == Self::IsPowerOfTwo {
            Bool
        } else {
            Int
        }
    }

    #[inline]
    fn apply(self, x: i64) -> u64 {
        match self {
            Self::Signum => x.signum() as u64,
            Self::WrappingNeg => x.wrapping_neg() as u64,
            Self::CountOnes => u64::from(x.count_ones()),
            Self::CountZeros => u64::from(i64::BITS - x.count_ones()),
            Self::LeadingZeros => u64::from(x.leading_zeros()),
            Self::TrailingZeros => u64::from(x.trailing_zeros()),
            Self::SwapBytes => x.swap_bytes() as u64,
            Self::IsPowerOfTwo => u64::from(x > 0 && x & (x - 1) == 0),
        }
    }
}

/// The Int methods of [`Op::IntBin`], with the evaluator's traps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum IntBinary {
    Pow,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    SaturatingAdd,
    SaturatingSub,
    SaturatingMul,
    RotateLeft,
    RotateRight,
    Bit,
}

impl IntBinary {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "pow" => Self::Pow,
            "wrapping_add" => Self::WrappingAdd,
            "wrapping_sub" => Self::WrappingSub,
            "wrapping_mul" => Self::WrappingMul,
            "saturating_add" => Self::SaturatingAdd,
            "saturating_sub" => Self::SaturatingSub,
            "saturating_mul" => Self::SaturatingMul,
            "rotate_left" => Self::RotateLeft,
            "rotate_right" => Self::RotateRight,
            "bit" => Self::Bit,
            _ => return None,
        })
    }

    fn kind(self) -> Kind {
        if self == Self::Bit { Bool } else { Int }
    }

    #[inline]
    fn apply(self, x: i64, y: i64, span: Span) -> Fallible<u64> {
        Ok(match self {
            // basics::integer: a negative exponent traps before overflow.
            Self::Pow => {
                if y < 0 {
                    return Err(Diagnostic::new(
                        "SHK-R007",
                        span,
                        "negative integer exponent",
                    ));
                }
                shiki_syntax::checked_int_pow(x, y).ok_or_else(|| overflow(span))? as u64
            }
            Self::WrappingAdd => x.wrapping_add(y) as u64,
            Self::WrappingSub => x.wrapping_sub(y) as u64,
            Self::WrappingMul => x.wrapping_mul(y) as u64,
            Self::SaturatingAdd => x.saturating_add(y) as u64,
            Self::SaturatingSub => x.saturating_sub(y) as u64,
            Self::SaturatingMul => x.saturating_mul(y) as u64,
            // A rotation is modular in the width (shiki_syntax::bit_method).
            Self::RotateLeft => x.rotate_left(y.rem_euclid(64) as u32) as u64,
            Self::RotateRight => x.rotate_right(y.rem_euclid(64) as u32) as u64,
            Self::Bit => {
                if !(0..64).contains(&y) {
                    return Err(Diagnostic::new("SHK-R001", span, "bit index out of range"));
                }
                (x >> y) as u64 & 1
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Copy,
    Into,
    Take,
}

#[derive(Default)]
struct Frame {
    words: Vec<u64>,
    arrays: Vec<Option<Arc<Packed>>>,
    rows: Vec<Kind>,
    vals: Vec<Value>,
    code: Vec<Op>,
}

/// The rows of a matrix register and the kind of their elements.
type RowsReg = (Arc<Vec<Value>>, Kind);

/// Row `i` of a rows register as a packed array of `kind`. An empty row
/// may be stored unpacked.
fn row(rows: &[Value], i: i64, kind: Kind, span: Span) -> Fallible<Arc<Packed>> {
    Ok(match &rows[offset(i, rows.len(), span)?] {
        Value::Array(Buffer::Packed(xs), 1) if xs.kind == kind => Arc::clone(xs),
        Value::Array(Buffer::Values(vs), _) => {
            let mut packed = Packed::empty(kind);
            for v in vs.iter() {
                packed.push_word(Kind::scalar(v).expect("checked numeric row").1);
            }
            Arc::new(packed)
        }
        _ => unreachable!("checked numeric rows"),
    })
}

#[inline]
fn f(bits: u64) -> f64 {
    f64::from_bits(bits)
}

#[inline]
fn overflow(span: Span) -> Diagnostic {
    Diagnostic::new("SHK-R001", span, "integer overflow")
}

/// Called on every 256th backward jump of a compiled loop: inside a task
/// or under a deadline it traps once the scope is cancelled (ADR 0226).
pub(super) type Poll<'p> = Option<&'p dyn Fn(Span) -> Fallible<()>>;

/// An empty array value, as the evaluator stores one.
fn empty_array() -> Value {
    Value::Array(Buffer::Values(Arc::new(Vec::new())), 1)
}

/// The value in a register: moved out of a value or array register if `take`.
#[inline]
fn get(w: &[u64], a: &mut [Option<Arc<Packed>>], v: &mut [Value], s: Slot, take: bool) -> Value {
    match s {
        Slot::Word(k, i) => k.value(w[i as usize]),
        Slot::Packed(_, i) if take => match a[i as usize].take() {
            Some(xs) if !xs.data.is_empty() => Value::Array(Buffer::Packed(xs), 1),
            _ => empty_array(),
        },
        Slot::Packed(_, i) => match &a[i as usize] {
            Some(xs) if !xs.data.is_empty() => Value::Array(Buffer::Packed(Arc::clone(xs)), 1),
            _ => empty_array(),
        },
        Slot::Val(i) if take => std::mem::replace(&mut v[i as usize], UNIT),
        Slot::Val(i) => v[i as usize].clone(),
        Slot::Fixed(..) | Slot::Narrow(..) | Slot::Complex(_) => {
            number::number_value(s.number().unwrap(), w)
        }
    }
}

/// Put a value of the register's declared type into it.
#[inline]
fn put(w: &mut [u64], a: &mut [Option<Arc<Packed>>], v: &mut [Value], d: Slot, value: Value) {
    match d {
        Slot::Word(_, i) => w[i as usize] = Kind::scalar(&value).expect("typed scalar").1,
        Slot::Packed(k, i) => a[i as usize] = Some(packed(value, k)),
        Slot::Val(i) => v[i as usize] = value,
        Slot::Fixed(..) | Slot::Narrow(..) | Slot::Complex(_) => {
            let typed = number::load_number(&value, d.number().unwrap(), w);
            assert!(typed, "typed number");
        }
    }
}

/// An array of scalars of `kind` as a packed array.
fn packed(value: Value, kind: Kind) -> Arc<Packed> {
    match value {
        Value::Array(Buffer::Packed(xs), _) => xs,
        // An Array[Int] read from a typed field or map payload can also
        // have compact byte storage. Widen it only on entry to a word register.
        Value::Array(Buffer::Bytes(xs), _) if kind == Int => {
            let mut packed = Packed::empty(Int);
            packed
                .data
                .extend(xs.bytes().iter().copied().map(u64::from));
            Arc::new(packed)
        }
        Value::Array(Buffer::Values(vs), _) => {
            let mut packed = Packed::empty(kind);
            for v in vs.iter() {
                packed.push_word(Kind::scalar(v).expect("typed scalar").1);
            }
            Arc::new(packed)
        }
        _ => unreachable!("typed array"),
    }
}

/// Field `f` of a record, or part `f.slot` of a tuple.
#[inline]
fn field_of<'v>(value: &'v Value, f: &FieldRef) -> &'v Value {
    match value {
        Value::Record(_, fields, _) => field_of_fields(fields, f),
        Value::Variant(_, items, _) => &items[f.slot],
        _ => unreachable!("typed record"),
    }
}

/// Whether a record with these names has field `f` at `f.slot`.
#[inline]
fn at_slot(names: &Arc<[String]>, f: &FieldRef) -> bool {
    f.names.as_ref().is_some_and(|ns| Arc::ptr_eq(ns, names))
        || names.get(f.slot).is_some_and(|n| *n == f.name)
}

fn field_of_fields<'v>(fields: &'v crate::value::Fields, f: &FieldRef) -> &'v Value {
    if at_slot(fields.names(), f) {
        &fields.values().as_slice()[f.slot]
    } else {
        fields.get(&f.name).expect("typed field")
    }
}

fn field_mut<'v>(fields: &'v mut crate::value::Fields, f: &FieldRef) -> &'v mut Value {
    if at_slot(fields.names(), f) {
        &mut fields.values_mut().into_slice()[f.slot]
    } else {
        fields.get_mut(&f.name).expect("typed field")
    }
}

/// The part of `value` at `place`, checking each index as
/// `Value::check_place` does; `None` where only its walk applies (a struct
/// of arrays).
fn reach_at<'v>(
    value: &'v Value,
    place: &[PStep],
    t: &Tables,
    w: &[u64],
) -> Fallible<Option<&'v Value>> {
    let mut current = value;
    for step in place {
        current = match (*step, current) {
            (PStep::Field(f), Value::Record(..) | Value::Variant(..)) => {
                field_of(current, &t.fields[f as usize])
            }
            (PStep::Index(i, span), Value::Array(Buffer::Values(xs), _)) => {
                &xs[offset(w[i as usize] as i64, xs.len(), span)?]
            }
            _ => return Ok(None),
        };
    }
    Ok(Some(current))
}

/// `Value::write_place` with fields found by their slots: each container on
/// the way is copied only if it is shared, and keeps its depth.
fn write_at(
    value: &mut Value,
    place: &[PStep],
    t: &Tables,
    w: &[u64],
    item: Value,
    span: Span,
) -> Fallible<()> {
    let Some((first, rest)) = place.split_first() else {
        *value = item;
        return Ok(());
    };
    match (*first, value) {
        (PStep::Field(f), Value::Record(_, fields, depth)) => {
            let fields = Arc::make_mut(fields);
            write_at(
                field_mut(fields, &t.fields[f as usize]),
                rest,
                t,
                w,
                item,
                span,
            )?;
            *depth = Value::depth(fields.values(), span)?;
        }
        (PStep::Index(i, at), this @ Value::Array(..)) if rest.is_empty() => {
            this.replace_item(w[i as usize] as i64, item, at)?;
        }
        (PStep::Index(i, at), Value::Array(Buffer::Values(xs), depth)) => {
            let j = offset(w[i as usize] as i64, xs.len(), at)?;
            let xs = Arc::make_mut(xs);
            let before = xs[j].shallow_depth();
            write_at(&mut xs[j], rest, t, w, item, span)?;
            let after = xs[j].shallow_depth();
            if after >= *depth {
                *depth = after + 1;
            } else if after < before && before + 1 == *depth {
                *depth = Value::depth(xs.iter(), span)?;
            }
        }
        (_, value) => value.write_place(&steps(place, t, w)[..place.len()], item, span)?,
    }
    Ok(())
}

/// The most steps of a compiled place.
const PLACE_STEPS: usize = 4;

/// Whether evaluating `e` cannot assign a variable: it has no blocks, calls
/// or control flow.
fn pure(e: &Expr) -> bool {
    use ExprKind::*;
    match &e.kind {
        Lit(_) | Var(_) => true,
        Unary(op, x) => matches!(op.as_str(), "-" | "!") && pure(x),
        Binary(_, x, y) | Index(x, y) => pure(x) && pure(y),
        Field(x, _) => pure(x),
        _ => false,
    }
}

/// The steps of a place, with the indices in their registers now.
fn steps<'t>(place: &[PStep], t: &'t Tables, w: &[u64]) -> [crate::value::Step<'t>; PLACE_STEPS] {
    std::array::from_fn(|k| match place.get(k) {
        Some(PStep::Field(f)) => crate::value::Step::Field(&t.fields[*f as usize].name),
        Some(PStep::Index(i, span)) => crate::value::Step::Index(w[*i as usize] as i64, *span),
        None => crate::value::Step::Field(""),
    })
}

fn array_len(value: &Value) -> usize {
    match value {
        Value::Array(xs, _) => xs.len(),
        Value::Slice(xs, _) => xs.len(),
        _ => unreachable!("typed array"),
    }
}

#[inline(never)]
fn packed_range(
    range: &PackedRange,
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    v: &mut [Value],
) -> Fallible<Option<usize>> {
    let xs = a[range.source].as_ref().expect("packed array");
    let words = match range.bounds {
        None => &xs.data[..],
        Some((lo, hi)) => {
            let index = |r: usize| usize::try_from(w[r] as i64).ok();
            index(lo)
                .zip(index(hi))
                .and_then(|(lo, hi)| xs.data.get(lo..hi))
                .ok_or_else(|| {
                    Diagnostic::new("SHK-R003", range.span, "slice range out of bounds")
                })?
        }
    };
    match range.dest {
        RangeDest::Array(d) => {
            let mut copy = Packed::empty(xs.kind);
            copy.data.extend_from_slice(words);
            a[d] = Some(Arc::new(copy));
        }
        RangeDest::Length(d) => w[d] = words.len() as u64,
        RangeDest::Utf8(d, site) => match crate::standard::packed_utf8(words) {
            Ok(text) => v[d] = text,
            Err(message) => {
                v[d] = Value::wrap(
                    "Err",
                    Value::Lit(Literal::String(message.into())),
                    range.span,
                )?;
                return Ok(Some(site));
            }
        },
    }
    Ok(None)
}

/// Element `j` of row `i` of an array of rows, read without sharing the row.
#[inline]
fn cell_load(matrix: &Value, i: i64, j: i64, cell: &Cell) -> Fallible<u64> {
    if let Value::Array(Buffer::Values(rows), _) = matrix
        && let Value::Array(Buffer::Packed(xs), _) = &rows[offset(i, rows.len(), cell.row)?]
    {
        return Ok(xs.data[offset(j, xs.data.len(), cell.column)?]);
    }
    // An empty or compact row.
    let item = matrix.at(i, cell.row)?.at(j, cell.column)?;
    Ok(Kind::scalar(&item).expect("typed scalar").1)
}

/// Replace an element that `cell_load` found. The matrix and the row are
/// copied only where they are shared, and keep their depth.
#[inline]
fn cell_store(matrix: &mut Value, i: i64, j: i64, word: u64, cell: &Cell) -> Fallible<()> {
    let Value::Array(Buffer::Values(rows), _) = matrix else {
        unreachable!("typed matrix")
    };
    let i = offset(i, rows.len(), cell.row)?;
    match &mut Arc::make_mut(rows)[i] {
        Value::Array(Buffer::Packed(xs), _) => {
            let j = offset(j, xs.data.len(), cell.column)?;
            Packed::write(xs, j, word);
            Ok(())
        }
        row => row.replace_item(j, cell.kind.value(word), cell.column),
    }
}

/// The instructions on value registers, out of line so that the loop over
/// scalar instructions keeps its registers (ADR 0236).
#[inline(never)]
fn value_op(
    op: &Op,
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    v: &mut [Value],
    t: &Tables,
) -> Fallible<()> {
    use Op::*;
    match *op {
        View(d, s, lo, hi, span) => {
            let source = Value::Array(
                Buffer::Packed(Arc::clone(a[s as usize].as_ref().unwrap())),
                1,
            );
            let bounds = [Int.value(w[lo as usize]), Int.value(w[hi as usize])];
            v[d as usize] = crate::views::method(&source, "view", &bounds, span)?;
        }
        MapGet(d, s, key, span) => {
            let Value::Map(map, _) = &v[s as usize] else {
                unreachable!("typed map")
            };
            let key = crate::value::Key::from_value(&v[key as usize]);
            v[d as usize] = crate::operations::optional(map.get(&key).cloned(), span)?;
        }
        MapInsert(d, key, take_key, item, take_item, span) => {
            let key = get(w, a, v, Slot::Val(key), take_key);
            let item = get(w, a, v, item, take_item);
            v[d as usize].map_insert_in_place(key, item, span)?;
        }
        CopyV(d, s) => v[d as usize] = v[s as usize].clone(),
        TakeV(d, s) => v[d as usize] = std::mem::replace(&mut v[s as usize], UNIT),
        ReleaseV(d) => v[d as usize] = UNIT,
        LenV(d, s) => w[d as usize] = array_len(&v[s as usize]) as u64,
        LoadV(d, s, i, span) => {
            let item = v[s as usize].at(w[i as usize] as i64, span)?;
            put(w, a, v, d, item);
        }
        CheckV(s, i, span) => {
            offset(w[i as usize] as i64, array_len(&v[s as usize]), span)?;
        }
        StoreV(d, i, s, take, span) => {
            let item = get(w, a, v, s, take);
            v[d as usize].replace_item(w[i as usize] as i64, item, span)?;
        }
        PushV(d, s, take, span) => {
            let item = get(w, a, v, s, take);
            v[d as usize].grow_in_place("push", item, span)?;
        }
        CheckItem(s, span) => {
            Value::depth(std::iter::once(&v[s as usize]), span)?;
        }
        LoadField(d, s, i, f, span) => {
            let Value::Array(xs, _) = &v[s as usize] else {
                unreachable!("typed array")
            };
            let j = offset(w[i as usize] as i64, xs.len(), span)?;
            let item = match xs {
                Buffer::Values(items) => field_of(&items[j], &t.fields[f as usize]).clone(),
                Buffer::Bytes(_) | Buffer::Dense(_) | Buffer::Packed(_) | Buffer::Nullable(_) => {
                    unreachable!("typed record")
                }
            };
            put(w, a, v, d, item);
        }
        Field(d, s, f, access) => {
            let field = &t.fields[f as usize];
            // `Value::into_field` with the field found by its slot.
            let item = match access {
                Access::Copy => field_of(&v[s as usize], field).clone(),
                Access::Into => match std::mem::replace(&mut v[s as usize], UNIT) {
                    Value::Record(_, mut fields, _) => match Arc::get_mut(&mut fields) {
                        Some(fields) => std::mem::replace(field_mut(fields, field), UNIT),
                        None => field_of_fields(&fields, field).clone(),
                    },
                    tuple => field_of(&tuple, field).clone(),
                },
                // `Value::take_field`, likewise.
                Access::Take => match &mut v[s as usize] {
                    Value::Record(_, fields, _) => match Arc::get_mut(fields) {
                        Some(fields) => std::mem::replace(field_mut(fields, field), UNIT),
                        None => field_of_fields(fields, field).clone(),
                    },
                    tuple => tuple.take_field(&field.name),
                },
            };
            put(w, a, v, d, item);
        }
        SetField(root, f, s) => {
            let item = get(w, a, v, s, false);
            let Value::Record(_, fields, _) = &mut v[root as usize] else {
                unreachable!("typed record")
            };
            *field_mut(Arc::make_mut(fields), &t.fields[f as usize]) = item;
        }
        CheckPlace(root, place, n) => {
            let place = &t.places[place as usize][..n as usize];
            let root = &v[root as usize];
            let done = match place.split_last() {
                Some((&PStep::Index(i, span), prefix)) => match reach_at(root, prefix, t, w)? {
                    Some(container) => {
                        container.array_bounds(w[i as usize] as i64, span)?;
                        true
                    }
                    None => false,
                },
                _ => true,
            };
            if !done {
                root.check_place(&steps(place, t, w)[..place.len()])?;
            }
        }
        ReadPlace(d, root, place) => {
            let place = &t.places[place as usize];
            let root = &v[root as usize];
            let item = match place.split_last() {
                Some((last, prefix)) => match (last, reach_at(root, prefix, t, w)?) {
                    (
                        &PStep::Field(f),
                        Some(container @ (Value::Record(..) | Value::Variant(..))),
                    ) => Some(field_of(container, &t.fields[f as usize]).clone()),
                    (&PStep::Index(i, span), Some(container @ Value::Array(..))) => {
                        Some(container.at(w[i as usize] as i64, span)?)
                    }
                    _ => None,
                },
                None => Some(root.clone()),
            };
            let item = match item {
                Some(item) => item,
                None => root.read_place(&steps(place, t, w)[..place.len()])?,
            };
            put(w, a, v, d, item);
        }
        WritePlace(root, place, s, take, span) => {
            let item = get(w, a, v, s, take);
            let place = &t.places[place as usize];
            // `Value::assign_place`, with fields found by their slots.
            if item.shallow_depth() + place.len() > crate::value::VALUE_DEPTH_LIMIT {
                return Err(Diagnostic::new(
                    "SHK-R005",
                    span,
                    "value depth limit exceeded",
                ));
            }
            write_at(&mut v[root as usize], place, t, w, item, span)?;
        }
        PushPlace(root, place, s, take, span) => {
            let item = get(w, a, v, s, take);
            let place = &t.places[place as usize];
            let path = steps(place, t, w);
            v[root as usize].modify_place(&path[..place.len()], span, |part| {
                part.grow_in_place("push", item, span)
            })?;
        }
        Make(d, m, span) => {
            let value = match &t.makes[m as usize] {
                self::Make::Record(layout, args) => {
                    let mut values = vec![UNIT; args.len()];
                    for (&(s, take), &slot) in args.iter().zip(layout.slots.iter()) {
                        values[slot] = get(w, a, v, s, take);
                    }
                    Value::record_from(layout, values, span)?
                }
                self::Make::Variant(tag, args) => {
                    let values = args
                        .iter()
                        .map(|&(s, take)| get(w, a, v, s, take))
                        .collect();
                    Value::tagged(tag.clone(), values, span)?
                }
            };
            v[d as usize] = value;
        }
        TagIs(d, s, tag) => {
            let Value::Variant(actual, ..) = &v[s as usize] else {
                unreachable!("typed variant")
            };
            w[d as usize] = u64::from(actual.as_str() == t.tags[tag as usize]);
        }
        Payload(d, s, k) => {
            let Value::Variant(_, items, _) = &v[s as usize] else {
                unreachable!("typed variant")
            };
            let item = items[k as usize].clone();
            put(w, a, v, d, item);
        }
        EqV(d, x, y, negate, span) => {
            let equal = match (&v[x as usize], &v[y as usize]) {
                (Value::Variant(p, ps, _), Value::Variant(q, qs, _))
                    if ps.is_empty() && qs.is_empty() =>
                {
                    p == q
                }
                (Value::Lit(Literal::String(p)), Value::Lit(Literal::String(q))) => p == q,
                (left, right) => {
                    crate::standard::exact::binary(left.clone(), "==", right.clone(), span)?.truth()
                }
            };
            w[d as usize] = u64::from(equal != negate);
        }
        StrAdd(d, x, y) => {
            let Value::Lit(Literal::String(lx)) = &v[x as usize] else {
                unreachable!("typed String")
            };
            let Value::Lit(Literal::String(ry)) = &v[y as usize] else {
                unreachable!("typed String")
            };
            let mut out = String::with_capacity(lx.len() + ry.len());
            out.push_str(lx);
            out.push_str(ry);
            v[d as usize] = Value::Lit(Literal::String(out.into()));
        }
        StrGetUnwrap(d, s, i, span) => {
            let Value::Lit(Literal::String(text)) = &v[s as usize] else {
                unreachable!("typed String")
            };
            let idx = w[i as usize] as i64;
            let ch = usize::try_from(idx).ok().and_then(|i| text.char_at(i));
            let Some(ch) = ch else {
                return Err(Diagnostic::new(
                    "SHK-R003",
                    span,
                    crate::value::unwrap_failed(&"None"),
                ));
            };
            w[d as usize] = u64::from(u32::from(ch));
        }
        CharToStr(d, c) => {
            let ch = char::from_u32(w[c as usize] as u32).expect("typed char");
            v[d as usize] = Value::Lit(Literal::String(ch.into()));
        }
        StrLen(d, s, bytes_only) => {
            let Value::Lit(Literal::String(text)) = &v[s as usize] else {
                unreachable!("typed String")
            };
            w[d as usize] = if bytes_only {
                text.len() as u64
            } else {
                text.char_len() as u64
            };
        }
        CoreXid(d, s, start) => {
            let c = char::from_u32(w[s] as u32).unwrap();
            w[d] = u64::from(if start {
                shiki_syntax::is_xid_start(c)
            } else {
                shiki_syntax::is_xid_continue(c)
            });
        }
        CoreSeq(k) => core_ir::seq(&t.seqs[k as usize], w, a, v)?,
        AssertFail(comparison, span) => {
            let message = match comparison {
                None => "assertion failed".into(),
                Some(k) => {
                    let Assertion { op, left, right } = &t.asserts[k as usize];
                    let left = get(w, a, v, *left, false);
                    let right = get(w, a, v, *right, false);
                    crate::value::assertion_failed(op, &left, &right)
                }
            };
            return Err(Diagnostic::new("SHK-R003", span, message));
        }
        IndexOverflow(span) => {
            return Err(Diagnostic::new("SHK-R001", span, "enumeration overflow"));
        }
        _ => unreachable!("value instruction"),
    }
    Ok(())
}

enum StepExit {
    Done,
    Return(usize),
    CallSelf(u32, usize, Span),
    /// The host action to run.
    Host(u32),
}

/// Runs the code to its end, or to a `return`: then the index of its site.
#[allow(clippy::too_many_arguments)]
fn execute_ops(
    code: &[Op],
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    v: &mut [Value],
    t: &Tables,
    poll: Poll,
) -> Fallible<Option<usize>> {
    let mut pc = 0usize;
    match execute_ops_from(code, &mut pc, w, a, rows, v, t, poll)? {
        StepExit::Done => Ok(None),
        StepExit::Return(site) => Ok(Some(site)),
        StepExit::CallSelf(..) => unreachable!("recursive call requires execute_ops_recursive"),
        StepExit::Host(..) => unreachable!("host actions only run in Core code"),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_ops_from(
    code: &[Op],
    pc: &mut usize,
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    v: &mut [Value],
    t: &Tables,
    poll: Poll,
) -> Fallible<StepExit> {
    // Specialize the uninstrumented dispatch to the original host exit.
    // There is no recorder argument or dynamic probe check in that VM.
    execute_with_host(code, pc, w, a, rows, v, t, poll, |action, _| {
        Some(StepExit::Host(action))
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_with_host(
    code: &[Op],
    pc: &mut usize,
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    v: &mut [Value],
    t: &Tables,
    poll: Poll,
    mut host: impl FnMut(u32, &mut [u64]) -> Option<StepExit>,
) -> Fallible<StepExit> {
    use Op::*;
    let mut ticks: u8 = 0;
    while *pc < code.len() {
        // Read the fields in place: copying the whole instruction first
        // costs more than most instructions do.
        let op = &code[*pc];
        *pc += 1;
        match *op {
            Range(k) => {
                if let Some(site) = packed_range(&t.ranges[k], w, a, v)? {
                    return Ok(StepExit::Return(site));
                }
            }
            View(..) | MapGet(..) | MapInsert(..) | CopyV(..) | TakeV(..) | ReleaseV(..)
            | LenV(..) | LoadV(..) | LoadField(..) | CheckV(..) | StoreV(..) | PushV(..)
            | CheckItem(..) | Field(..) | SetField(..) | CheckPlace(..) | ReadPlace(..)
            | WritePlace(..) | PushPlace(..) | Make(..) | TagIs(..) | Payload(..) | EqV(..)
            | StrAdd(..) | StrGetUnwrap(..) | CharToStr(..) | StrLen(..) | CoreSeq(..)
            | CoreXid(..) | AssertFail(..) | IndexOverflow(..) => value_op(op, w, a, v, t)?,
            StrNextChar(c_reg, off_reg, s_reg, exit) => {
                let Value::Lit(Literal::String(ref text)) = v[s_reg as usize] else {
                    unreachable!("typed String")
                };
                let off = w[off_reg as usize] as usize;
                let bytes = text.as_bytes();
                if off >= bytes.len() {
                    *pc = exit;
                } else if bytes[off] < 0x80 {
                    w[c_reg as usize] = u64::from(bytes[off]);
                    w[off_reg as usize] = (off + 1) as u64;
                } else {
                    let ch = text[off..].chars().next().unwrap();
                    w[c_reg as usize] = u64::from(u32::from(ch));
                    w[off_reg as usize] = (off + ch.len_utf8()) as u64;
                }
            }
            CallSelf(site, span) => return Ok(StepExit::CallSelf(site, *pc, span)),
            Host(action) => {
                if let Some(exit) = host(action, w) {
                    return Ok(exit);
                }
            }
            Unreachable(span) => {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    span,
                    "unreachable Core code was reached",
                ));
            }
            Copy(d, s) => w[d] = w[s],
            Alias(d, s) => a[d] = a[s].clone(),
            TakeArr(d, s) => a[d] = a[s].take(),
            Release(d) => a[d] = None,
            Len(d, s) => w[d] = a[s].as_ref().map_or(0, |p| p.data.len()) as u64,
            Load(d, s, i, span) => {
                let xs = &a[s].as_ref().unwrap().data;
                w[d] = xs[offset(w[i] as i64, xs.len(), span)?];
            }
            Row(d, s, i, span) => {
                let (xs, kind) = rows[s].as_ref().unwrap();
                a[d] = Some(row(xs, w[i] as i64, *kind, span)?);
            }
            RowsLen(d, s) => w[d] = rows[s].as_ref().map_or(0, |(xs, _)| xs.len()) as u64,
            Store(d, i, s) => Packed::write(a[d].as_mut().unwrap(), w[i] as usize, w[s]),
            Push(d, s) => {
                let packed = Arc::make_mut(a[d].as_mut().unwrap());
                packed.push_word(w[s]);
            }
            IncI64(d) => w[d] = w[d].wrapping_add(1),
            AddI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_add(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            SubI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_sub(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            MulI64(d, x, y, span) => {
                w[d] = (w[x] as i64)
                    .checked_mul(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            DivI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_div(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            RemI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_rem(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            AbsI64(d, x, span) => {
                w[d] = (w[x] as i64).checked_abs().ok_or_else(|| overflow(span))? as u64;
            }
            // operations::integer_method: a zero divisor traps before overflow.
            RemEuclidI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_rem_euclid(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            DivEuclidI64(d, x, y, span) => {
                if w[y] == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                w[d] = (w[x] as i64)
                    .checked_div_euclid(w[y] as i64)
                    .ok_or_else(|| overflow(span))? as u64;
            }
            MinI64(d, x, y) => w[d] = (w[x] as i64).min(w[y] as i64) as u64,
            MaxI64(d, x, y) => w[d] = (w[x] as i64).max(w[y] as i64) as u64,
            IntUn(m, d, x) => w[d] = m.apply(w[x] as i64),
            IntBin(m, d, x, y, span) => w[d] = m.apply(w[x] as i64, w[y] as i64, span)?,
            ClampI64(d, x, low, high, span) => {
                let (x, low, high) = (
                    w[x as usize] as i64,
                    w[low as usize] as i64,
                    w[high as usize] as i64,
                );
                if low > high {
                    return Err(Diagnostic::new(
                        "SHK-R003",
                        span,
                        "clamp bounds out of order",
                    ));
                }
                w[d as usize] = x.clamp(low, high) as u64;
            }
            BitAnd(d, x, y) => w[d] = w[x] & w[y],
            BitOr(d, x, y) => w[d] = w[x] | w[y],
            BitXor(d, x, y) => w[d] = w[x] ^ w[y],
            // A shift by a negative amount or by 64 and more traps, as in
            // the evaluator; the bits shifted out are dropped.
            ShlI64(d, x, y, span) => {
                w[d] = u32::try_from(w[y] as i64)
                    .ok()
                    .and_then(|n| (w[x] as i64).checked_shl(n))
                    .ok_or_else(|| overflow(span))? as u64;
            }
            ShrI64(d, x, y, span) => {
                w[d] = u32::try_from(w[y] as i64)
                    .ok()
                    .and_then(|n| (w[x] as i64).checked_shr(n))
                    .ok_or_else(|| overflow(span))? as u64;
            }
            LtI64(d, x, y) => w[d] = u64::from((w[x] as i64) < (w[y] as i64)),
            LeI64(d, x, y) => w[d] = u64::from((w[x] as i64) <= (w[y] as i64)),
            GtI64(d, x, y) => w[d] = u64::from((w[x] as i64) > (w[y] as i64)),
            GeI64(d, x, y) => w[d] = u64::from((w[x] as i64) >= (w[y] as i64)),
            EqU64(d, x, y) => w[d] = u64::from(w[x] == w[y]),
            NeU64(d, x, y) => w[d] = u64::from(w[x] != w[y]),
            NotBool(d, x) => w[d] = w[x] ^ 1,
            IntToF64(d, x) => w[d] = (w[x] as i64 as f64).to_bits(),
            F64ToInt(d, x, span) => {
                let x = f(w[x]);
                if !(i64::MIN as f64..-(i64::MIN as f64)).contains(&x) {
                    return Err(Diagnostic::new(
                        "SHK-R003",
                        span,
                        crate::value::unwrap_failed(&"None"),
                    ));
                }
                w[d] = x as i64 as u64;
            }
            AddF64(d, x, y) => {
                let r = f(w[x]) + f(w[y]);
                w[d] = if r.is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    r.to_bits()
                };
            }
            SubF64(d, x, y) => {
                let r = f(w[x]) - f(w[y]);
                w[d] = if r.is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    r.to_bits()
                };
            }
            MulF64(d, x, y) => {
                let r = f(w[x]) * f(w[y]);
                w[d] = if r.is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    r.to_bits()
                };
            }
            DivF64(d, x, y) => {
                let r = f(w[x]) / f(w[y]);
                w[d] = if r.is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    r.to_bits()
                };
            }
            RemF64(d, x, y) => {
                let r = f(w[x]) % f(w[y]);
                w[d] = if r.is_nan() {
                    0x7ff8_0000_0000_0000
                } else {
                    r.to_bits()
                };
            }
            HypotF64(d, x, y) => w[d] = crate::fmath::hypot(f(w[x]), f(w[y])).to_bits(),
            Atan2F64(d, x, y) => w[d] = crate::fmath::atan2(f(w[x]), f(w[y])).to_bits(),
            PowF64(d, x, y) => w[d] = crate::fmath::pow(f(w[x]), f(w[y])).to_bits(),
            PowiF64(d, x, n) => w[d] = crate::basics::powi(f(w[x]), w[n] as i64).to_bits(),
            MulAddF64(d, x, y, z) => {
                let [x, y, z] = [x, y, z].map(|r| f(w[r as usize]));
                w[d as usize] = crate::fmath::fma(x, y, z).to_bits();
            }
            ClampF64(d, x, low, high, span) => {
                let [x, low, high] = [x, low, high].map(|r| f(w[r as usize]));
                w[d as usize] = number::clamp(x, low, high, span)?.to_bits();
            }
            FloatUn(m, d, x) => w[d] = m.apply(f(w[x])).to_bits(),
            MinF64(d, x, y) => {
                let (a, b) = (f(w[x]), f(w[y]));
                w[d] = (if a.is_nan() || b < a { b } else { a }).to_bits();
            }
            MaxF64(d, x, y) => {
                let (a, b) = (f(w[x]), f(w[y]));
                w[d] = (if a.is_nan() || b > a { b } else { a }).to_bits();
            }
            LtF64(d, x, y) => w[d] = u64::from(f(w[x]) < f(w[y])),
            LeF64(d, x, y) => w[d] = u64::from(f(w[x]) <= f(w[y])),
            GtF64(d, x, y) => w[d] = u64::from(f(w[x]) > f(w[y])),
            GeF64(d, x, y) => w[d] = u64::from(f(w[x]) >= f(w[y])),
            EqF64(d, x, y) => w[d] = u64::from(f(w[x]) == f(w[y])),
            NeF64(d, x, y) => w[d] = u64::from(f(w[x]) != f(w[y])),
            NegF64(d, x) => w[d] = w[x] ^ (1u64 << 63),
            AbsF64(d, x) => w[d] = f(w[x]).abs().to_bits(),
            SqrtF64(d, x) => w[d] = crate::bulk::canon_nan(f(w[x]).sqrt()).to_bits(),
            SinF64(d, x) => w[d] = crate::fmath::sin(f(w[x])).to_bits(),
            CosF64(d, x) => w[d] = crate::fmath::cos(f(w[x])).to_bits(),
            ExpF64(d, x) => w[d] = crate::fmath::exp(f(w[x])).to_bits(),
            LnF64(d, x) => w[d] = crate::fmath::log(f(w[x])).to_bits(),
            TanhF64(d, x) => w[d] = crate::fmath::tanh(f(w[x])).to_bits(),
            FloorF64(d, x) => w[d] = f(w[x]).floor().to_bits(),
            CeilF64(d, x) => w[d] = f(w[x]).ceil().to_bits(),
            RoundF64(d, x) => w[d] = f(w[x]).round().to_bits(),
            TruncF64(d, x) => w[d] = f(w[x]).trunc().to_bits(),
            IsFiniteF64(d, x) => w[d] = u64::from(f(w[x]).is_finite()),
            FixedBin(m, width, d, x, y, span) => {
                w[d as usize] = number::fixed_binary(m, width, w[x as usize], w[y as usize], span)?;
            }
            FixedUn(negate, width, d, x, span) => {
                w[d as usize] = number::fixed_unary(negate, width, w[x as usize], span)?;
            }
            LtU64(d, x, y) => w[d] = u64::from(w[x] < w[y]),
            LeU64(d, x, y) => w[d] = u64::from(w[x] <= w[y]),
            MinU64(d, x, y) => w[d] = w[x].min(w[y]),
            U64ToF64(d, x) => w[d] = (w[x] as f64).to_bits(),
            Convert(from, to, d, x, span) => {
                w[d as usize] = number::convert(from, to, w[x as usize], span)?;
            }
            NarrowBin(m, dt, d, x, y) => {
                w[d as usize] = number::narrow_binary(m, dt, f(w[x as usize]), f(w[y as usize]));
            }
            RoundTo(dt, d, x) => w[d] = dt.round(f(w[x])).to_bits(),
            ComplexBin(m, d, x, y) => {
                let pair = |r: u32| [w[r as usize], w[r as usize + 1]];
                let [re, im] = number::complex_binary(m, pair(x), pair(y));
                w[d as usize] = re;
                w[d as usize + 1] = im;
            }
            ComplexScale(divide, d, x, k) => {
                let k = f(w[k as usize]);
                for part in 0..2 {
                    let x = f(w[x as usize + part]);
                    let r = if divide { x / k } else { x * k };
                    w[d as usize + part] = r.to_bits();
                }
            }
            RangeLast(empty, last, low, high, inclusive) => {
                let (low, high) = (w[low as usize] as i64, w[high as usize] as i64);
                let some = low < high || inclusive && low == high;
                w[empty as usize] = u64::from(!some);
                // The distance fits a word even from Int.MIN to Int.MAX.
                w[last as usize] = if some {
                    high.wrapping_sub(low).wrapping_sub(i64::from(!inclusive)) as u64
                } else {
                    0
                };
            }
            StepBy(last, before, k, span) => {
                let step = w[k as usize] as i64;
                if step <= 0 {
                    return Err(Diagnostic::new("SHK-R007", span, "invalid step_by count"));
                }
                w[last as usize] = w[before as usize] / step as u64;
            }
            TryLoad(found, d, s, i) => {
                let xs = &a[s].as_ref().unwrap().data;
                let item = usize::try_from(w[i] as i64).ok().and_then(|i| xs.get(i));
                w[found] = u64::from(item.is_some());
                if let Some(word) = item {
                    w[d] = *word;
                }
            }
            LoadCell(d, s, i, j, k) => {
                let (i, j) = (w[i as usize] as i64, w[j as usize] as i64);
                w[d as usize] = cell_load(&v[s as usize], i, j, &t.cells[k as usize])?;
            }
            StoreCell(s, i, j, x, k) => {
                let (i, j) = (w[i as usize] as i64, w[j as usize] as i64);
                cell_store(
                    &mut v[s as usize],
                    i,
                    j,
                    w[x as usize],
                    &t.cells[k as usize],
                )?;
            }
            Branch(i, b, target) if (w[i] != 0) == b => *pc = target,
            Branch(..) => {}
            Jump(target, span) => {
                if target < *pc {
                    ticks = ticks.wrapping_add(1);
                    if ticks == 0 {
                        #[cfg(target_family = "wasm")]
                        crate::portable::check(span)?;
                        if let Some(poll) = poll {
                            poll(span)?;
                        }
                    }
                }
                *pc = target;
            }
            Return(site) => return Ok(StepExit::Return(site)),
        }
    }
    Ok(StepExit::Done)
}

/// Where a template finds a value each time it runs.
#[derive(Clone)]
enum Source {
    /// An environment binding. A writable binding is moved into its register
    /// and written back; one in an immutable captured frame is only read.
    Local(String, bool),
    /// A value captured by an inlined closure: the closure is the
    /// environment binding `path[0]`, then each further name in its captures.
    Captured(Vec<String>, String),
    /// A packed column `name.field` of a struct of arrays (ADR 0109), or a
    /// numeric field of a record (ADR 0229). A writable one is moved out of
    /// its owner and put back, like a Local.
    Column(String, bool, String),
    /// The array that a use of an array const evaluates to (ADR 0168),
    /// built once per evaluator and only read.
    Constant(Span, Value),
}

fn same(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Local(x, _), Source::Local(y, _)) => x == y,
        (Source::Captured(p, x), Source::Captured(q, y)) => p == q && x == y,
        (Source::Column(x, _, f), Source::Column(y, _, g)) => x == y && f == g,
        (Source::Constant(x, _), Source::Constant(y, _)) => x == y,
        _ => false,
    }
}

/// The binding of `name` in `env`: its scope and value.
fn binding<'v>(env: &'v Env, name: &str) -> Option<(usize, &'v Value)> {
    env.iter()
        .enumerate()
        .rev()
        .find_map(|(i, s)| s.get(name).map(|v| (i, v)))
}

/// The column `field` of the struct of arrays `value`, or the field of the
/// record `value`.
fn column<'v>(value: &'v Value, field: &str) -> Option<&'v Value> {
    match value {
        Value::Soa(soa, _) => soa.column_ref(field),
        Value::Record(_, fields, _) => fields.get(field),
        _ => None,
    }
}

fn owner_tag(owner: &Value) -> &str {
    match owner {
        Value::Record(tag, ..) => tag.as_str(),
        _ => "",
    }
}

/// What an inlined call found under its name, checked before each run.
#[derive(Clone, PartialEq)]
enum Guard {
    /// A closure value, by the address of its definition (ADR 0090).
    Closure(usize),
    /// A function value of this named function (ADR 0224).
    Named(String),
}

/// Out-of-line data for returns and optional loop boundary probes.
/// A `return` needs its locals for the evaluator (ADR 0224), while a
/// `?` already has the value to propagate in a register.
#[derive(Clone)]
enum Site {
    Expression {
        span: Span,
        locals: Vec<(String, Reg)>,
    },
    Propagate(usize),
    #[cfg_attr(target_family = "wasm", allow(dead_code))] // Native CLI probes only.
    Loop {
        span: Span,
        kind: &'static str,
        counter: usize,
    },
    EndLoop,
}

/// How a compiled loop nest ended.
pub(super) enum Outcome {
    Done,
    Propagate(Value),
    /// At the `return` with this span, with the locals in scope there.
    Return(Span, Vec<(String, Value)>),
}

/// The storage of the column or field `field` of the binding `name` in
/// `scope`, unshared first so that a snapshot keeps the old value.
fn column_slot<'v>(env: &'v mut Env, scope: usize, name: &str, field: &str) -> &'v mut Value {
    match env[scope].get_mut(name) {
        Some(Value::Soa(soa, _)) => Arc::make_mut(soa).column_slot(field).unwrap(),
        Some(Value::Record(_, fields, _)) => Arc::make_mut(fields).get_mut(field).unwrap(),
        _ => unreachable!(),
    }
}

#[derive(Clone)]
pub(super) struct Template {
    code: Vec<Op>,
    init_words: Vec<u64>,
    num_arrays: usize,
    num_rows: usize,
    captures: Vec<(Source, Reg)>,
    /// Inlined closures and function values by path (ADR 0090).
    guards: Vec<(Vec<String>, Guard)>,
    /// Named functions inlined by name: no local may shadow them.
    unbound: Vec<String>,
    sites: Vec<Site>,
    /// Nesting of inlined calls: the evaluator's depth limit still applies.
    calls: usize,
    /// The initial value registers: constants, otherwise unit.
    init_vals: Vec<Value>,
    shapes: Vec<Shape>,
    tables: Tables,
    /// The calls a profile counts: each function inlined, by its name and
    /// the word that counts its returns (#1160).
    counts: Vec<(Name, usize)>,
    /// Inlined bodies, to name the functions a trap passed through.
    inline_frames: Vec<InlineFrame>,
}

/// Whether `value` has the register type `ty`: a capture is checked on
/// each entry, a field or payload only by its declared type (ADR 0236).
fn fits(value: &Value, ty: Type, shapes: &[Shape], globals: &Globals) -> bool {
    match ty {
        Scalar(k) => Kind::scalar(value).is_some_and(|(actual, _)| actual == k),
        Array(k) => match value {
            Value::Array(Buffer::Packed(xs), 1) => xs.kind == k,
            Value::Array(Buffer::Values(vs), _) => vs.is_empty(),
            _ => false,
        },
        EmptyArray | Rows(_) => false,
        Type::Fixed(_) | Type::Narrow(_) | Type::Complex | Type::Quantity(_) => {
            number::number_type(value) == Some(ty)
        }
        Val(id) => match (&shapes[id as usize], value) {
            (Shape::Str, Value::Lit(Literal::String(_))) => true,
            (Shape::StringMap(_), Value::Map(..)) => true,
            (Shape::Record(name), Value::Record(tag, ..)) => tag.as_str() == name,
            (Shape::Enum(name), Value::Variant(tag, ..)) => {
                globals.variant_owner(tag.as_str()) == Some(name.as_str())
            }
            (Shape::Option(t), Value::Variant(tag, items, _))
                if globals.variant_owner(tag.as_str()).is_none() =>
            {
                match (tag.as_str(), &items[..]) {
                    ("None", []) => true,
                    ("Some", [item]) => fits(item, *t, shapes, globals),
                    _ => false,
                }
            }
            (Shape::Result(ok, err), Value::Variant(tag, items, _))
                if globals.variant_owner(tag.as_str()).is_none() =>
            {
                match (tag.as_str(), &items[..]) {
                    ("Ok", [item]) => fits(item, *ok, shapes, globals),
                    ("Err", [item]) => fits(item, *err, shapes, globals),
                    _ => false,
                }
            }
            (Shape::Tuple(ts), Value::Variant(tag, items, _)) => {
                tag.as_str() == shiki_syntax::TUPLE
                    && items.len() == ts.len()
                    && items
                        .iter()
                        .zip(ts)
                        .all(|(item, t)| fits(item, *t, shapes, globals))
            }
            (Shape::List(t), Value::Array(Buffer::Values(vs), _)) => {
                elements_fit(vs, *t, shapes, globals)
            }
            (Shape::List(t), Value::Array(Buffer::Dense(xs), _)) => *t == lane_type(&xs.lanes),
            (Shape::List(t), Value::Array(Buffer::Nullable(n), _)) => {
                items_fit((0..n.len()).map(|i| n.item(i)), *t, shapes, globals)
            }
            _ => false,
        },
    }
}

/// The register type of the elements of a dense array.
fn lane_type(lanes: &crate::array::Lanes) -> Type {
    match lanes {
        crate::array::Lanes::F32(_) => Type::Narrow(shiki_syntax::Dtype::F32),
        crate::array::Lanes::Complex(_) => Type::Complex,
    }
}

/// Whether the elements of an array have the register type `ty`. They
/// share one declared type, so the first element that pins it vouches for
/// the rest; the elements before it are checked one by one (ADR 0236).
fn elements_fit(vs: &[Value], ty: Type, shapes: &[Shape], globals: &Globals) -> bool {
    for x in vs {
        if !fits(x, ty, shapes, globals) {
            return false;
        }
        if pins(x, ty, shapes, globals) {
            return true;
        }
    }
    true
}

/// [`elements_fit`] for the items of a nullable buffer (ADR 0329), made
/// one at a time.
fn items_fit(
    items: impl Iterator<Item = Value>,
    ty: Type,
    shapes: &[Shape],
    globals: &Globals,
) -> bool {
    for x in items {
        if !fits(&x, ty, shapes, globals) {
            return false;
        }
        if pins(&x, ty, shapes, globals) {
            return true;
        }
    }
    true
}

/// Whether a value of the register type `ty` shows that every value of its
/// declared type has that register type. `None` says nothing of what `Some`
/// holds and an empty array nothing of its elements. A value whose type
/// implements a trait may stand in a trait object, which another value of
/// the trait of another type may stand in too (ADR 0080, ADR 0236).
fn pins(value: &Value, ty: Type, shapes: &[Shape], globals: &Globals) -> bool {
    match ty {
        Scalar(k) => !scalar_object(k, globals),
        Array(k) => {
            matches!(value, Value::Array(Buffer::Packed(_), _))
                && !globals.may_be_object("Array")
                && !scalar_object(k, globals)
        }
        EmptyArray | Rows(_) | Type::Complex | Type::Quantity(_) => false,
        Type::Fixed(_) => !scalar_object(Int, globals),
        Type::Narrow(_) => !shiki_syntax::Dtype::ALL
            .iter()
            .any(|dt| globals.may_be_object(&format!("{dt:?}"))),
        Val(id) => match (&shapes[id as usize], value) {
            (Shape::Str, _) => !globals.may_be_object("String"),
            (Shape::Record(name) | Shape::Enum(name), _) => !globals.may_be_object(name),
            (Shape::Option(t), Value::Variant(_, items, _)) => {
                !globals.may_be_object("Option")
                    && items.first().is_some_and(|x| pins(x, *t, shapes, globals))
            }
            (Shape::Tuple(ts), Value::Variant(_, items, _)) => {
                !globals.may_be_object(&format!("{}{}", shiki_syntax::TUPLE, ts.len()))
                    && items
                        .iter()
                        .zip(ts)
                        .all(|(x, t)| pins(x, *t, shapes, globals))
            }
            (Shape::List(t), Value::Array(Buffer::Values(vs), _)) => {
                !globals.may_be_object("Array")
                    && vs.first().is_some_and(|x| pins(x, *t, shapes, globals))
            }
            (Shape::List(t), Value::Array(Buffer::Nullable(n), _)) => {
                !globals.may_be_object("Array")
                    && !n.is_empty()
                    && pins(&n.item(0), *t, shapes, globals)
            }
            _ => false,
        },
    }
}

/// Whether a value of the scalar kind `k` may stand in a trait object. The
/// evaluator keeps integers of every width as one kind.
fn scalar_object(k: Kind, globals: &Globals) -> bool {
    let objects = globals.scalar_objects.get_or_init(|| {
        [
            globals.may_be_object("Int")
                || Width::ALL.iter().any(|w| globals.may_be_object(w.name())),
            globals.may_be_object("F64"),
            globals.may_be_object("Bool"),
            globals.may_be_object("Char"),
        ]
    });
    match k {
        Int => objects[0],
        Float => objects[1],
        Bool => objects[2],
        Kind::Char => objects[3],
    }
}

pub(super) enum CacheEntry {
    Reject,
    /// The templates, and the attempts to compile another one that failed:
    /// after a few only the templates run, as with `Uninlined`.
    Compiled(Vec<Template>, u8),
    /// Attempts that failed only because a called closure could not be
    /// inlined. The same closure usually comes back, so give up after a few.
    Uninlined(u8),
    /// Attempts rejected because of the values the loop saw, such as an
    /// array of records or an empty array (ADR 0224). Other values may come
    /// later, so it is tried again, but after each failure it waits twice
    /// as many entries: a loop in a function called a million times is
    /// compiled about twenty times, not a million.
    Backoff {
        failures: u8,
        wait: u32,
    },
}

// Compile attempts for a loop whose closure calls keep failing to inline.
const INLINE_RETRIES: u8 = 8;

/// The evaluator's call depth limit (SHK-R005).
const MAX_DEPTH: usize = crate::CALL_DEPTH_LIMIT;

#[derive(Default)]
pub(super) struct Cache {
    loops: HashMap<(usize, Span), CacheEntry, crate::types::SpanState>,
    fns: FnCache,
    scratch: FnScratch,
}

struct LoopCtx {
    label: Option<String>,
    local_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

/// The result of an inlined function that `?` or `unwrap_or` takes apart at
/// once, so that no option or result is built where the function succeeds.
#[derive(Clone, Copy)]
struct Parts {
    /// Whether the result is `Some` or `Ok`.
    success: Reg,
    /// The value in it.
    payload: Reg,
    /// The `None` or `Err` otherwise.
    failure: Reg,
}

/// What the arms of a `match` leave.
enum Yield<'r> {
    Nothing,
    /// Their value, in a register of the type of the first.
    Value(&'r mut Option<Reg>),
    Parts(Parts),
}

/// What the call of an inlined function yields.
enum Inlined {
    Value(Reg),
    Parts(Parts),
}

impl Inlined {
    fn value(self) -> Reg {
        match self {
            Self::Value(r) => r,
            Self::Parts(_) => unreachable!("a result asked for whole"),
        }
    }
}

/// An inlined body: its parameters and lets are the locals from `barrier`.
/// In a closure every other name is one of its captures; a named function
/// has none (ADR 0224).
struct Inline<'e> {
    path: Vec<String>,
    captures: Option<&'e super::Scope>,
    barrier: usize,
    /// The first local after the parameters.
    body: usize,
    /// The register a `return` in the body writes, and its jumps.
    result: Option<Reg>,
    returns: Vec<usize>,
    /// The loop snapshots live when the body started.
    snapshots: usize,
    /// The address of the named function, to refuse recursion.
    function: Option<usize>,
    /// Where the body leaves its result taken apart, instead of `result`.
    parts: Option<Parts>,
}

/// The body that a call inlines.
enum Callee<'e> {
    Closure(Vec<String>, &'e shiki_syntax::Closure, &'e super::Scope),
    /// A named function or method, and the path of the function value
    /// that named it.
    Function(Option<Vec<String>>, &'e crate::types::Signature<'e>),
}

// Calls inlined within one another: deeper calls use the evaluator.
const INLINE_DEPTH: usize = 8;

/// An inlined call range inside a compiled `FnTemplate`, used only on the cold
/// error path to reconstruct exact stack backtrace frames (#268).
#[derive(Clone)]
struct InlineFrame {
    start: usize,
    end: usize,
    name: String,
    call_span: Span,
}

struct Compiler<'e> {
    env: &'e Env,
    globals: &'e Globals<'e>,
    // Fixed-width literals (`let b: U8 = 200`) stay in the evaluator.
    literals: &'e crate::types::SpanMap<Width>,
    types: Option<&'e crate::types::SpanMap<crate::Ty>>,
    /// The uses of array consts, and the arrays built for them so far.
    constant_arrays: &'e std::collections::HashSet<Span>,
    constants: &'e mut crate::types::SpanMap<Value>,
    /// Whether calls of named functions may be inlined: not while a
    /// notebook replaces functions.
    functions: bool,
    /// Whether a profile counts the calls of inlined functions (#1160).
    count_calls: bool,
    counts: Vec<(Name, usize)>,
    profile_loops: bool,
    locals: Vec<(&'e str, Reg)>,
    captures: Vec<(Source, Reg)>,
    guards: Vec<(Vec<String>, Guard)>,
    unbound: Vec<String>,
    sites: Vec<Site>,
    /// The array and value registers of `for x in xs` snapshots in scope.
    snapshots: Vec<Reg>,
    inlines: Vec<Inline<'e>>,
    calls: usize,
    // Array and value registers that only alias immutable values and are
    // never written, by whether they are value registers and their index.
    borrowed: Vec<(bool, usize)>,
    loops: Vec<LoopCtx>,
    frame: Frame,
    dynamic_reject: bool,
    // Set when inlining a closure call failed (ADR 0090).
    uninlined: bool,
    /// The shapes of value registers, `Never` first (ADR 0236).
    shapes: Vec<Shape>,
    tables: Tables,
    /// Array and value registers that hold the result of an expression and
    /// nothing else, so that it can be moved instead of copied, keyed by
    /// `(is_val, id)`.
    temps: Vec<(bool, usize)>,
    /// Records captured whole rather than by their fields, and matrices
    /// captured as values because the loop writes their elements.
    whole: Vec<String>,
    /// When compiling a top-level function as a `FnTemplate`, its pointer,
    /// parameter types, and return type so self-recursive calls emit `Op::CallSelf` (#268).
    self_fn: Option<(usize, Vec<Type>, Type)>,
    /// PC ranges of inlined callees for exact backtrace reconstruction on traps.
    inline_frames: Vec<InlineFrame>,
    /// Records found read both ways: compiled again, captured whole.
    conflicts: Vec<String>,
    /// Array and value registers of variables read as operands that an
    /// operation reads only after the later operands: a later last use of
    /// the variable copies it instead of moving it out from under them.
    pending: Vec<(bool, usize)>,
}

fn closure<'v>(env: &'v Env, path: &[String]) -> Option<&'v Value> {
    let (first, rest) = path.split_first()?;
    let mut value = env.iter().rev().find_map(|s| s.get(first))?;
    for name in rest {
        let Value::Closure(_, captures, _) = value else {
            return None;
        };
        value = captures.get(name)?;
    }
    Some(value)
}

/// The register type of a value, or None outside the numeric subset.
fn kind_of(value: &Value) -> Option<Type> {
    match value {
        Value::Array(Buffer::Packed(xs), 1) => Some(Array(xs.kind)),
        Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => Some(EmptyArray),
        // Differentiated rows keep their tape entries in the evaluator.
        Value::Array(Buffer::Values(vs), 2) if !crate::autodiff::active() => vs
            .iter()
            .find_map(|row| match row {
                Value::Array(Buffer::Packed(xs), 1) => Some(Rows(xs.kind)),
                Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => None,
                _ => Some(EmptyArray),
            })
            .filter(|ty| matches!(ty, Rows(_))),
        _ => Kind::scalar(value).map(|(k, _)| Scalar(k)),
    }
}

/// Whether a record field that does not compile now may compile when it
/// holds another value of its type: an empty or unpacked array, rows that
/// are not packed yet, or a differentiated scalar.
fn may_compile(value: &Value) -> bool {
    match value {
        Value::Array(Buffer::Values(_), 1) | Value::Tracked(..) => true,
        Value::Array(Buffer::Values(rows), 2) => {
            rows.iter().all(|row| matches!(row, Value::Array(..)))
        }
        _ => false,
    }
}

/// Only templates compiled with --loops contain host instructions. They
/// share the regular VM dispatch and its cancellation polling cadence.
fn execute_loop(
    tmpl: &Template,
    words: &mut [u64],
    arrays: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    vals: &mut [Value],
    pc: &mut usize,
    options: &mut Options,
) -> Fallible<Option<usize>> {
    #[cfg(not(target_family = "wasm"))]
    if let Some(loops) = options.loops.as_deref_mut() {
        let base = loops.depth();
        let observe = |action: u32, words: &mut [u64]| {
            match tmpl.sites[action as usize] {
                Site::Loop {
                    span,
                    kind,
                    counter,
                } => {
                    words[counter] = 0;
                    loops.enter_packed(span, kind, counter);
                }
                Site::EndLoop => loops.exit_packed(words),
                _ => unreachable!("loop probe"),
            }
            None
        };
        let result = execute_with_host(
            &tmpl.code,
            pc,
            words,
            arrays,
            rows,
            vals,
            &tmpl.tables,
            options.poll,
            observe,
        );
        // Returns, propagation and traps bypass the normal end instructions.
        while loops.depth() > base {
            loops.exit_packed(words);
        }
        return match result? {
            StepExit::Done => Ok(None),
            StepExit::Return(site) => Ok(Some(site)),
            _ => unreachable!("loop template"),
        };
    }
    match execute_ops_from(
        &tmpl.code,
        pc,
        words,
        arrays,
        rows,
        vals,
        &tmpl.tables,
        options.poll,
    )? {
        StepExit::Done => Ok(None),
        StepExit::Return(site) => Ok(Some(site)),
        _ => unreachable!("loop template"),
    }
}

fn execute_template(
    tmpl: &Template,
    env: &mut Env,
    globals: &Globals,
    depth: usize,
    options: &mut Options,
) -> Option<Fallible<Outcome>> {
    // A call at the evaluator's depth limit must trap as it would there.
    if depth + tmpl.calls > MAX_DEPTH {
        return None;
    }
    // Differentiated scalars in records keep their tape in the evaluator.
    if !tmpl.init_vals.is_empty() && crate::autodiff::active() {
        return None;
    }
    for (path, guard) in &tmpl.guards {
        match (closure(env, path)?, guard) {
            (Value::Closure(c, ..), Guard::Closure(id)) if Arc::as_ptr(c) as usize == *id => {}
            (Value::NamedFn(f), Guard::Named(name)) if f == name => {}
            _ => return None,
        }
    }
    if tmpl
        .unbound
        .iter()
        .any(|name| env.iter().any(|s| s.get(name).is_some()))
    {
        return None;
    }
    // Resolve every capture in `env` and verify its runtime type matches the template.
    let mut words = tmpl.init_words.clone();
    let mut arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
    let mut rows: Vec<Option<RowsReg>> = vec![None; tmpl.num_rows];
    let mut vals = tmpl.init_vals.clone();
    let mut moved: Vec<(usize, &str, Reg)> = Vec::with_capacity(tmpl.captures.len());
    // Writable columns and record fields, with a scalar's value on entry.
    let mut columns: Vec<(usize, &str, &str, Reg, [u64; 2])> = vec![];
    for (source, reg) in &tmpl.captures {
        let (value, writable) = match source {
            Source::Column(name, shared, field) => {
                let (scope, owner) = binding(env, name)?;
                if matches!(env[scope], super::ScopeFrame::Shared(_)) != *shared {
                    return None;
                }
                let value = column(owner, field)?;
                // Only packed columns: an element store keeps the length.
                // A record field may also be a scalar, a value or rows
                // only read.
                let record = matches!(owner, Value::Record(..));
                if !matches!(value, Value::Array(Buffer::Packed(_), 1))
                    && !(record && (reg.ty.is_word() || matches!(reg.ty, Rows(_) | Val(_))))
                {
                    return None;
                }
                if !*shared && !matches!(reg.ty, Rows(_)) {
                    let words = match Kind::scalar(value) {
                        Some((_, w)) => [w, 0],
                        None => number::number_words(value, reg.ty).unwrap_or_default(),
                    };
                    columns.push((scope, name.as_str(), field.as_str(), *reg, words));
                }
                (value, !*shared)
            }
            Source::Local(name, shared) => {
                let (scope, value) = env
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, s)| s.get(name.as_str()).map(|v| (i, v)))?;
                if matches!(env[scope], super::ScopeFrame::Shared(_)) != *shared {
                    return None;
                }
                // Rows are only read, so they are shared, never moved.
                if !*shared && !matches!(reg.ty, Rows(_)) {
                    moved.push((scope, name.as_str(), *reg));
                }
                (value, !*shared)
            }
            Source::Captured(path, name) => {
                let Value::Closure(_, captures, _) = closure(env, path)? else {
                    return None;
                };
                (captures.get(name)?, false)
            }
            Source::Constant(_, value) => (value, false),
        };
        if let Val(_) = reg.ty {
            if !fits(value, reg.ty, &tmpl.shapes, globals) {
                return None;
            }
            // A writable value is moved in below, an immutable one shared.
            if !writable {
                vals[reg.id] = value.clone();
            }
            continue;
        }
        if reg.ty.is_number() {
            if !number::load_number(value, *reg, &mut words) {
                return None;
            }
            continue;
        }
        let ty = kind_of(value)?;
        match (reg.ty, ty) {
            (Array(k), Array(actual)) if k == actual => {
                if !writable {
                    let Value::Array(Buffer::Packed(xs), 1) = value else {
                        unreachable!()
                    };
                    arrays[reg.id] = Some(Arc::clone(xs));
                }
            }
            (Array(_), EmptyArray) if writable => {}
            (EmptyArray, EmptyArray) => {}
            (Rows(k), Rows(actual)) if k == actual => {
                let Value::Array(Buffer::Values(xs), 2) = value else {
                    unreachable!()
                };
                rows[reg.id] = Some((Arc::clone(xs), k));
            }
            (Scalar(k), Scalar(actual)) if k == actual => {
                words[reg.id] = Kind::scalar(value)?.1;
            }
            _ => return None,
        }
    }
    // Move (don't clone) writable arrays into registers: a uniquely held
    // array must stay unique. Restore every binding on errors too, for outer defers.
    for &(scope, name, reg) in &moved {
        match reg.ty {
            Array(k) => {
                let value = env[scope].get_mut(name).unwrap();
                let packed = match std::mem::replace(value, UNIT) {
                    Value::Array(Buffer::Packed(xs), 1) => xs,
                    Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => {
                        Arc::new(Packed::empty(k))
                    }
                    _ => unreachable!(),
                };
                arrays[reg.id] = Some(packed);
            }
            Val(_) => {
                vals[reg.id] = std::mem::replace(env[scope].get_mut(name).unwrap(), UNIT);
            }
            _ => {}
        }
    }
    // A writable column leaves its Soa or record for the loop. The owner is
    // unshared first, so a snapshot of it keeps the old column.
    for &(scope, name, field, reg, _) in &columns {
        match reg.ty {
            Array(_) => {
                let slot = column_slot(env, scope, name, field);
                let Value::Array(Buffer::Packed(xs), 1) = std::mem::replace(slot, UNIT) else {
                    unreachable!()
                };
                arrays[reg.id] = Some(xs);
            }
            Val(_) => {
                vals[reg.id] = std::mem::replace(column_slot(env, scope, name, field), UNIT);
            }
            _ => {}
        }
    }
    let mut pc = 0;
    let result = execute_loop(
        tmpl,
        &mut words,
        &mut arrays,
        &rows,
        &mut vals,
        &mut pc,
        options,
    );
    if result.is_err() {
        push_inline_frames(&tmpl.inline_frames, pc.saturating_sub(1), options.frames);
    }
    if let Some(counted) = &mut options.counted {
        for (name, word) in &tmpl.counts {
            if words[*word] != 0 {
                counted.push((name.clone(), words[*word]));
            }
        }
    }
    // The locals a `return` sees, before the arrays go back to their bindings.
    let result = result.map(|exit| match exit {
        None => Outcome::Done,
        Some(site) => {
            let (span, locals) = match &tmpl.sites[site] {
                Site::Propagate(r) => {
                    return Outcome::Propagate(std::mem::replace(&mut vals[*r], UNIT));
                }
                Site::Expression { span, locals } => (*span, locals),
                Site::Loop { .. } | Site::EndLoop => unreachable!("return site"),
            };
            let locals = locals
                .iter()
                .map(|(name, reg)| {
                    let value = match reg.ty {
                        Scalar(k) => k.value(words[reg.id]),
                        Array(_) => match &arrays[reg.id] {
                            Some(xs) if !xs.data.is_empty() => {
                                Value::Array(Buffer::Packed(Arc::clone(xs)), 1)
                            }
                            _ => Value::Array(Buffer::Values(Arc::new(Vec::new())), 1),
                        },
                        Val(_) => vals[reg.id].clone(),
                        EmptyArray | Rows(_) => unreachable!("checked local register"),
                        _ => number::number_value(*reg, &words),
                    };
                    (name.clone(), value)
                })
                .collect();
            Outcome::Return(span, locals)
        }
    });
    for (scope, name, field, reg, before) in columns {
        match reg.ty {
            Array(_) => {
                *column_slot(env, scope, name, field) = match arrays[reg.id].take() {
                    Some(packed) => Value::Array(Buffer::Packed(packed), 1),
                    None => UNIT,
                };
            }
            Val(_) => {
                *column_slot(env, scope, name, field) = std::mem::replace(&mut vals[reg.id], UNIT);
            }
            // A field the loop did not change keeps its record unshared.
            Scalar(k) if words[reg.id] != before[0] => {
                *column_slot(env, scope, name, field) = k.value(words[reg.id]);
            }
            ty if ty.is_number()
                && (words[reg.id] != before[0]
                    || ty == Type::Complex && words[reg.id + 1] != before[1]) =>
            {
                *column_slot(env, scope, name, field) = number::number_value(reg, &words);
            }
            _ => {}
        }
    }
    for (scope, name, reg) in moved {
        if let Some(slot) = env[scope].get_mut(name) {
            match reg.ty {
                Array(_) => {
                    *slot = match arrays[reg.id].take() {
                        Some(packed) if !packed.data.is_empty() => {
                            Value::Array(Buffer::Packed(packed), 1)
                        }
                        Some(_) => Value::Array(Buffer::Values(Arc::new(Vec::new())), 1),
                        None => UNIT,
                    };
                }
                EmptyArray | Rows(_) => {}
                Scalar(k) => *slot = k.value(words[reg.id]),
                Val(_) => *slot = std::mem::replace(&mut vals[reg.id], UNIT),
                _ => *slot = number::number_value(reg, &words),
            }
        }
    }
    Some(result)
}

/// What the evaluator lets a compiled loop nest do.
pub(super) struct Options<'p> {
    /// Inline calls of named functions (ADR 0224).
    pub functions: bool,
    #[cfg(not(target_family = "wasm"))]
    pub loops: Option<&'p mut super::loop_profile::Recorder>,
    pub poll: Poll<'p>,
    pub types: &'p crate::types::SpanMap<crate::Ty>,
    /// Under a profile, the calls that inlined functions returned from.
    pub counted: Option<&'p mut Vec<(Name, u64)>>,
    /// The inlined calls a trap happened in, outermost first.
    pub frames: &'p mut Vec<(String, Span)>,
}

/// How many captures may turn out to need another form: each is found by
/// a compilation of its own.
const WHOLE_RETRIES: usize = 8;

pub(super) fn run(
    expr: &Expr,
    env: &mut Env,
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
    mut options: Options,
) -> Option<Fallible<Outcome>> {
    let key = (expr as *const Expr as usize, expr.span);
    if let Some(entry) = cache.loops.get_mut(&key) {
        match entry {
            CacheEntry::Reject => return None,
            CacheEntry::Compiled(tmpls, failures) => {
                for tmpl in tmpls.iter() {
                    if let Some(res) = execute_template(tmpl, env, globals, depth, &mut options) {
                        return Some(res);
                    }
                }
                // Near the call depth limit no template runs; recompiling
                // would only add another that does not either.
                if *failures >= INLINE_RETRIES || tmpls.iter().all(|t| depth + t.calls > MAX_DEPTH)
                {
                    return None;
                }
            }
            CacheEntry::Backoff { wait, .. } if *wait > 0 => {
                *wait -= 1;
                return None;
            }
            CacheEntry::Uninlined(_) | CacheEntry::Backoff { .. } => {}
        }
    }
    #[cfg(test)]
    tests::COMPILES.with(|c| c.set(c.get() + 1));
    let mut attempt = compile(expr, env, globals, constants, &options, vec![]);
    // A record read whole and also by its fields is captured whole, and so
    // is a matrix whose elements are written.
    let mut whole = vec![];
    while let Err(failure) = &mut attempt
        && !failure.conflicts.is_empty()
        && whole.len() < WHOLE_RETRIES
    {
        whole.append(&mut failure.conflicts);
        attempt = compile(expr, env, globals, constants, &options, whole.clone());
    }
    let tmpl = match attempt {
        Ok(tmpl) => tmpl,
        Err(failure) => {
            let (tries, failures) = match cache.loops.get_mut(&key) {
                Some(CacheEntry::Compiled(_, failures)) => {
                    *failures = failures.saturating_add(1);
                    return None;
                }
                Some(CacheEntry::Reject) => return None,
                Some(CacheEntry::Uninlined(n)) => (*n + 1, 0),
                Some(CacheEntry::Backoff { failures, .. }) => (1, *failures),
                None => (1, 0),
            };
            if !failure.dynamic || (failure.uninlined && tries >= INLINE_RETRIES) {
                cache.loops.insert(key, CacheEntry::Reject);
            } else if failure.uninlined {
                cache.loops.insert(key, CacheEntry::Uninlined(tries));
            } else {
                // The first retry is at the next entry, then after 1, 3, 7, ...
                let failures = failures.saturating_add(1);
                let wait = (1u32 << (failures - 1).min(24)) - 1;
                cache
                    .loops
                    .insert(key, CacheEntry::Backoff { failures, wait });
            }
            return None;
        }
    };
    #[cfg(test)]
    tests::TEMPLATES.with(|c| c.set(c.get() + 1));
    // A fresh template fails only at the call depth limit. Keep the first
    // one for shallower calls, but never evict a working one for it.
    let result = execute_template(&tmpl, env, globals, depth, &mut options);
    match cache.loops.get_mut(&key) {
        Some(CacheEntry::Compiled(tmpls, _)) => {
            if result.is_some() {
                if tmpls.len() >= 4 {
                    tmpls.remove(0);
                }
                tmpls.push(tmpl);
            }
        }
        _ => {
            cache.loops.insert(key, CacheEntry::Compiled(vec![tmpl], 0));
        }
    }
    result
}

/// Why a loop nest did not compile.
struct Failure {
    dynamic: bool,
    uninlined: bool,
    conflicts: Vec<String>,
}

fn compile(
    expr: &Expr,
    env: &Env,
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    options: &Options,
    whole: Vec<String>,
) -> Result<Template, Failure> {
    let mut compiler = Compiler {
        env,
        globals,
        literals: &globals.literals,
        constant_arrays: &globals.constant_arrays,
        constants,
        functions: options.functions,
        count_calls: options.counted.is_some(),
        counts: vec![],
        #[cfg(not(target_family = "wasm"))]
        profile_loops: options.loops.is_some(),
        #[cfg(target_family = "wasm")]
        profile_loops: false,
        types: Some(options.types),
        locals: vec![],
        captures: vec![],
        guards: vec![],
        unbound: vec![],
        sites: vec![],
        snapshots: vec![],
        inlines: vec![],
        calls: 0,
        borrowed: vec![],
        loops: vec![],
        frame: Frame::default(),
        dynamic_reject: false,
        uninlined: false,
        shapes: vec![Shape::Never],
        tables: Tables::default(),
        temps: vec![],
        whole,
        self_fn: None,
        inline_frames: vec![],
        conflicts: vec![],
        pending: vec![],
    };
    if compiler.statement_expr(expr).is_none() {
        return Err(Failure {
            dynamic: compiler.dynamic_reject,
            uninlined: compiler.uninlined,
            conflicts: compiler.conflicts,
        });
    }
    let Compiler {
        captures,
        guards,
        unbound,
        sites,
        calls,
        frame,
        shapes,
        tables,
        counts,
        inline_frames,
        ..
    } = compiler;
    Ok(Template {
        code: frame.code,
        init_words: frame.words,
        num_arrays: frame.arrays.len(),
        num_rows: frame.rows.len(),
        captures,
        guards,
        unbound,
        sites,
        calls,
        init_vals: frame.vals,
        shapes,
        tables,
        counts,
        inline_frames,
    })
}

impl<'e> Compiler<'e> {
    fn emit(&mut self, op: Op) {
        self.frame.code.push(op);
    }
    fn pc(&self) -> usize {
        self.frame.code.len()
    }
    /// `xs[i].f` where `r` holds `xs[i]` just loaded: read the field of the
    /// element in place instead.
    fn load_field(&mut self, r: Reg, field: &str) -> Option<Option<Reg>> {
        if !self.temp(r) {
            return None;
        }
        let n = self.pc();
        let at = match self.frame.code.as_slice() {
            [.., Op::LoadV(Slot::Val(t), ..)] if *t as usize == r.id => n - 1,
            [.., Op::LoadV(Slot::Val(t), s, ..), Op::ReleaseV(x)]
                if *t as usize == r.id && x == s =>
            {
                n - 2
            }
            _ => return None,
        };
        if (at + 1..=n).any(|k| self.targeted(k)) {
            return None;
        }
        let Op::LoadV(_, s, i, span) = self.frame.code[at] else {
            unreachable!("matched load")
        };
        Some((|| {
            let (ty, f) = self.field_step(r.ty, field)?;
            let d = self.fresh(ty);
            let slot = self.slot(d)?;
            self.frame.code[at] = Op::LoadField(slot, s, i, f, span);
            Some(d)
        })())
    }
    /// Whether a branch or jump goes to `at`.
    fn targeted(&self, at: usize) -> bool {
        self.frame.code.iter().any(|op| match *op {
            Op::Branch(_, _, target) | Op::Jump(target, _) | Op::StrNextChar(_, _, _, target) => {
                target == at
            }
            _ => false,
        })
    }
    fn patch(&mut self, at: usize) {
        let end = self.pc();
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) | Op::StrNextChar(_, _, _, target) => {
                *target = end
            }
            _ => unreachable!(),
        }
    }
    fn patch_to(&mut self, at: usize, target_pc: usize) {
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) | Op::StrNextChar(_, _, _, target) => {
                *target = target_pc
            }
            _ => unreachable!(),
        }
    }
    fn reg(&mut self, ty: Type) -> Reg {
        let id = match ty {
            Array(_) | EmptyArray => {
                self.frame.arrays.push(None);
                self.frame.arrays.len() - 1
            }
            Scalar(_) | Type::Fixed(_) | Type::Narrow(_) | Type::Quantity(_) => {
                self.frame.words.push(0);
                self.frame.words.len() - 1
            }
            Type::Complex => {
                self.frame.words.extend([0, 0]);
                self.frame.words.len() - 2
            }
            Rows(k) => {
                self.frame.rows.push(k);
                self.frame.rows.len() - 1
            }
            Val(_) => {
                self.frame.vals.push(UNIT);
                self.frame.vals.len() - 1
            }
        };
        Reg { ty, id }
    }
    fn constant(&mut self, k: Kind, word: u64) -> Reg {
        let r = self.reg(Scalar(k));
        self.frame.words[r.id] = word;
        r
    }
    /// The value type of a shape (ADR 0236).
    fn shape(&mut self, shape: Shape) -> Type {
        let id = match self.shapes.iter().position(|s| *s == shape) {
            Some(id) => id,
            None => {
                self.shapes.push(shape);
                self.shapes.len() - 1
            }
        };
        Val(id as u32)
    }
    fn is_option(&self, ty: Type) -> bool {
        matches!(ty, Val(id) if matches!(self.shapes[id as usize], Shape::Option(_)))
    }
    /// The type that holds values of both types: `None` is an option of
    /// any payload.
    fn join(&mut self, a: Type, b: Type) -> Option<Type> {
        if a != b
            && let (Val(x), Val(y)) = (a, b)
            && let (&Shape::Result(ok, err), &Shape::Result(other_ok, other_err)) =
                (&self.shapes[x as usize], &self.shapes[y as usize])
        {
            // Each side may have seen only one of the payloads.
            let part = |s: Type, t: Type| match (s, t) {
                (s, t) if s == t => Some(s),
                (s, Val(NEVER)) => Some(s),
                (Val(NEVER), t) => Some(t),
                _ => None,
            };
            let joined = Shape::Result(part(ok, other_ok)?, part(err, other_err)?);
            return Some(self.shape(joined));
        }
        let none =
            |t: Type| matches!(t, Val(id) if self.shapes[id as usize] == Shape::Option(Val(NEVER)));
        if a == b || (none(b) && self.is_option(a)) {
            Some(a)
        } else if none(a) && self.is_option(b) {
            Some(b)
        } else {
            None
        }
    }
    fn slot(&mut self, r: Reg) -> Option<Slot> {
        Some(match r.ty {
            Scalar(k) => Slot::Word(k, r.id as u32),
            Array(k) => Slot::Packed(k, r.id as u32),
            Val(_) => Slot::Val(r.id as u32),
            Type::Fixed(w) => Slot::Fixed(w, r.id as u32),
            Type::Narrow(dt) => Slot::Narrow(dt, r.id as u32),
            Type::Complex => Slot::Complex(r.id as u32),
            // Its unit does not fit an instruction.
            Type::Quantity(_) => return None,
            EmptyArray | Rows(_) => return self.type_reject(),
        })
    }
    /// Whether an array or value register holds only the result of an
    /// expression, which can be moved instead of copied.
    fn temp(&self, r: Reg) -> bool {
        matches!(r.ty, Val(_) | Array(_)) && self.temps.contains(&(matches!(r.ty, Val(_)), r.id))
    }
    /// A register for the result of an operation.
    fn fresh(&mut self, ty: Type) -> Reg {
        let r = self.reg(ty);
        if matches!(ty, Val(_) | Array(_)) {
            self.temps.push((matches!(ty, Val(_)), r.id));
        }
        r
    }
    fn bind_local(&mut self, (name, r): (&'e str, Reg)) {
        if matches!(r.ty, Val(_) | Array(_)) {
            let key = (matches!(r.ty, Val(_)), r.id);
            self.temps.retain(|&t| t != key);
        }
        self.locals.push((name, r));
    }
    /// Note an operand read before later ones (see `pending`).
    fn hold(&mut self, r: Reg) {
        if matches!(r.ty, Val(_) | Array(_)) && !self.temp(r) {
            self.pending.push((matches!(r.ty, Val(_)), r.id));
        }
    }
    fn is_pending(&self, r: Reg) -> bool {
        matches!(r.ty, Val(_) | Array(_)) && self.pending.contains(&(matches!(r.ty, Val(_)), r.id))
    }
    /// Drop a temporary value or array once read, so that what it shared is
    /// unique again, as when the evaluator drops it.
    fn done(&mut self, r: Reg) {
        if self.temp(r) {
            self.release(r);
        }
    }
    /// End a local or snapshot.
    fn release(&mut self, r: Reg) {
        match r.ty {
            Array(_) => self.emit(Op::Release(r.id)),
            Val(_) => self.emit(Op::ReleaseV(r.id as u32)),
            _ => {}
        }
    }
    fn borrow(&mut self, r: Reg) {
        self.borrowed.push((matches!(r.ty, Val(_)), r.id));
    }
    fn is_borrowed(&self, r: Reg) -> bool {
        self.borrowed.contains(&(matches!(r.ty, Val(_)), r.id))
    }
    fn moves(&self, n: &Name) -> bool {
        let moves = &self.globals.moves;
        !moves.is_empty() && moves.contains(&n.span)
    }
    fn field_moves(&self, n: &Name) -> bool {
        let moves = &self.globals.field_moves;
        !moves.is_empty() && moves.contains(&n.span)
    }
    /// The register type of a declared type (ADR 0236).
    fn ty_type(&mut self, ty: &crate::types::Ty) -> Option<Type> {
        use crate::types::Ty;
        let globals = self.globals;
        Some(match ty {
            Ty::Int => Scalar(Int),
            Ty::F64 => Scalar(Float),
            Ty::Bool => Scalar(Bool),
            Ty::Char => Scalar(Kind::Char),
            Ty::String => self.shape(Shape::Str),
            Ty::Fixed(w) => number::fixed_type(*w)?,
            Ty::Narrow(dt) => Type::Narrow(*dt),
            Ty::Numeric(spec) => number::numeric_type(spec)?,
            Ty::Array(inner) => match self.ty_type(inner)? {
                Scalar(k) => Array(k),
                Type::Quantity(_) | EmptyArray | Rows(_) => return None,
                t => self.shape(Shape::List(t)),
            },
            Ty::Result(ok, err) => {
                let ok = self.ty_type(ok)?;
                let err = self.ty_type(err)?;
                self.shape(Shape::Result(ok, err))
            }
            Ty::Option(inner) => {
                let t = self.ty_type(inner)?;
                self.shape(Shape::Option(t))
            }
            Ty::Named(n, items) if n == shiki_syntax::TUPLE => {
                let ts = items
                    .iter()
                    .map(|t| self.ty_type(t))
                    .collect::<Option<Vec<_>>>()?;
                self.shape(Shape::Tuple(ts))
            }
            Ty::Named(n, args) if args.is_empty() && globals.records.contains_key(n) => {
                self.shape(Shape::Record(n.clone()))
            }
            Ty::Named(n, args) if args.is_empty() && globals.enums.contains_key(n) => {
                self.shape(Shape::Enum(n.clone()))
            }
            _ => return None,
        })
    }
    /// The register type of a value the loop finds in the environment.
    fn type_of(&mut self, value: &Value) -> Option<Type> {
        if let Some(ty) = kind_of(value).or_else(|| number::number_type(value)) {
            return Some(ty);
        }
        let globals = self.globals;
        Some(match value {
            Value::Array(Buffer::Dense(xs), _) => self.shape(Shape::List(lane_type(&xs.lanes))),
            Value::Lit(Literal::String(_)) => self.shape(Shape::Str),
            Value::Record(tag, ..) if globals.records.contains_key(tag.as_str()) => {
                self.shape(Shape::Record(tag.as_str().to_owned()))
            }
            Value::Variant(tag, items, _) => {
                if let Some(owner) = globals.variant_owner(tag.as_str()) {
                    self.shape(Shape::Enum(owner.to_owned()))
                } else if tag.as_str() == shiki_syntax::TUPLE {
                    let ts = items
                        .iter()
                        .map(|x| self.part_type(x))
                        .collect::<Option<Vec<_>>>()?;
                    self.shape(Shape::Tuple(ts))
                } else if tag.as_str() == "Some" && items.len() == 1 {
                    let t = self.part_type(&items[0])?;
                    self.shape(Shape::Option(t))
                } else if matches!(tag.as_str(), "Ok" | "Err") && items.len() == 1 {
                    let t = self.part_type(&items[0])?;
                    self.shape(if tag.as_str() == "Ok" {
                        Shape::Result(t, Val(NEVER))
                    } else {
                        Shape::Result(Val(NEVER), t)
                    })
                } else {
                    return None;
                }
            }
            Value::Array(Buffer::Values(vs), _) => match self.part_type(vs.first()?)? {
                t if (matches!(t, Val(_)) || t.is_number())
                    && elements_fit(vs, t, &self.shapes, globals) =>
                {
                    self.shape(Shape::List(t))
                }
                _ => return None,
            },
            Value::Array(Buffer::Nullable(n), _) if !n.is_empty() => {
                match self.part_type(&n.item(0))? {
                    t @ Val(_)
                        if items_fit((0..n.len()).map(|i| n.item(i)), t, &self.shapes, globals) =>
                    {
                        self.shape(Shape::List(t))
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
    fn part_type(&mut self, value: &Value) -> Option<Type> {
        match self.type_of(value)? {
            // A quantity in a value has no slot (`slot`).
            EmptyArray | Rows(_) | Type::Quantity(_) => None,
            t => Some(t),
        }
    }
    /// The type of field `field` of records of the struct `record`.
    fn field_type(&mut self, record: &str, field: &str) -> Option<Type> {
        let ty = self.globals.records.get(record)?.get(field)?;
        self.ty_type(ty)
    }
    /// A unit variant named where no binding has its name: a constant.
    fn unit_variant(&mut self, name: &'e Name) -> Option<Reg> {
        if self.globals.variant_ctor_values.contains(&name.span) {
            return None;
        }
        let tag = self.globals.constructors.get(&name.span)?;
        let ty = match self.globals.variant_owner(tag.as_str()) {
            Some(owner) => self.shape(Shape::Enum(owner.to_owned())),
            None if tag.as_str() == "None" => self.shape(Shape::Option(Val(NEVER))),
            None => return None,
        };
        let value = Value::Variant(tag.clone(), crate::value::no_fields(), 1);
        self.unbind(&name.text);
        let r = self.reg(ty);
        self.frame.vals[r.id] = value;
        self.borrow(r);
        Some(r)
    }
    /// A name that must stay unbound in the environment for the template
    /// to run, as it means a program item here.
    fn unbind(&mut self, text: &str) {
        if self.inlines.is_empty() && !self.unbound.iter().any(|n| n == text) {
            self.unbound.push(text.to_owned());
        }
    }
    /// Whether a name is bound where it is used: a local, a capture of an
    /// inlined closure, or a binding of the environment.
    fn bound(&self, text: &str) -> bool {
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        if self.locals[barrier..].iter().any(|(n, _)| *n == text) {
            return true;
        }
        match self.inlines.last() {
            Some(inline) => inline.captures.is_some_and(|c| c.get(text).is_some()),
            None => binding(self.env, text).is_some(),
        }
    }
    /// Whether `base.f` reads a column or field of a binding of the
    /// environment in place (ADR 0109, ADR 0229).
    fn columnar(&self, name: &str) -> bool {
        self.inlines.is_empty()
            && !self.locals.iter().any(|(n, _)| *n == name)
            && !self.whole.iter().any(|n| n == name)
            && !self
                .captures
                .iter()
                .any(|(s, _)| matches!(s, Source::Local(x, _) if x == name))
            && matches!(
                binding(self.env, name),
                Some((_, Value::Soa(..) | Value::Record(..)))
            )
    }
    fn lookup(&mut self, name: &'e Name) -> Option<Reg> {
        let text = name.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        if let Some((_, r)) = self.locals[barrier..]
            .iter()
            .rev()
            .find(|(n, _)| *n == text)
        {
            return Some(*r);
        }
        // Inside an inlined closure every other name is one of its
        // captures; a named function has only its locals.
        let found = match self.inlines.last() {
            Some(inline) => inline.captures.and_then(|c| c.get(text)).map(|value| {
                let source = Source::Captured(inline.path.clone(), text.to_owned());
                (source, value, true)
            }),
            None => binding(self.env, text).map(|(scope, value)| {
                let shared = matches!(self.env[scope], super::ScopeFrame::Shared(_));
                (Source::Local(text.to_owned(), shared), value, shared)
            }),
        };
        let Some((source, value, shared)) = found else {
            return self.unit_variant(name);
        };
        if let Some((_, r)) = self.captures.iter().find(|(s, _)| same(s, &source)) {
            return Some(*r);
        }
        // A record read whole is not also read by its fields in place.
        if matches!(value, Value::Record(..))
            && self
                .captures
                .iter()
                .any(|(s, _)| matches!(s, Source::Column(x, ..) if x == text))
        {
            self.conflicts.push(text.to_owned());
            return None;
        }
        let ty = if matches!(value, Value::Map(..)) {
            let crate::Ty::Map(k, v) = self.types?.get(&name.span)? else {
                return None;
            };
            if **k != crate::Ty::String {
                return None;
            }
            let item = self.ty_type(v)?;
            self.shape(Shape::StringMap(item))
        } else if let Some(ty) = self.declared(value, name) {
            ty
        } else if let Some(ty) = self.type_of(value) {
            match ty {
                Rows(k) if self.whole.iter().any(|n| n == text) => {
                    let ty = self.shape(Shape::List(Array(k)));
                    if !fits(value, ty, &self.shapes, self.globals) {
                        return self.type_reject();
                    }
                    ty
                }
                ty => ty,
            }
        } else {
            return self.type_reject();
        };
        let reg = match ty {
            Scalar(k) => self.constant(k, Kind::scalar(value)?.1),
            _ => self.reg(ty),
        };
        // An immutable array or value is shared and must never be written.
        if shared && !ty.is_word() {
            self.borrow(reg);
        }
        self.captures.push((source, reg));
        Some(reg)
    }
    /// The type of the variable `name` where its value, an option or a
    /// result, shows only a part of it: `None` no payload, and `Ok` and
    /// `Err` not that of the other.
    fn declared(&mut self, value: &Value, name: &Name) -> Option<Type> {
        let Value::Variant(tag, ..) = value else {
            return None;
        };
        if !matches!(tag.as_str(), "None" | "Ok" | "Err") {
            return None;
        }
        let ty = self.types?.get(&name.span)?;
        if !matches!(ty, crate::Ty::Option(_) | crate::Ty::Result(..)) {
            return None;
        }
        let ty = self.ty_type(ty)?;
        fits(value, ty, &self.shapes, self.globals).then_some(ty)
    }
    /// The read-only register of a use of an array const (ADR 0168). The
    /// array is built here on first use, as the evaluator would build it,
    /// and shared with the evaluator afterwards.
    fn constant_array(&mut self, e: &'e Expr) -> Option<Reg> {
        let source = Source::Constant(e.span, UNIT);
        if let Some((_, r)) = self.captures.iter().find(|(s, _)| same(s, &source)) {
            return Some(*r);
        }
        let value = match self.constants.get(&e.span) {
            Some(value) => value.clone(),
            None => {
                let value = self.constant_value(e)?;
                self.constants.insert(e.span, value.clone());
                value
            }
        };
        let ty = kind_of(&value)?;
        if matches!(ty, Scalar(_)) {
            return None;
        }
        let reg = self.reg(ty);
        self.borrow(reg);
        self.captures.push((Source::Constant(e.span, value), reg));
        Some(reg)
    }
    /// The value of the literal elements of a use of an array const. A
    /// literal that its context reads at a fixed width stays with the
    /// evaluator.
    fn constant_value(&self, e: &Expr) -> Option<Value> {
        match &e.kind {
            ExprKind::Lit(l) if !self.literals.contains_key(&e.span) => Some(Value::Lit(l.clone())),
            ExprKind::Array(items) => {
                let items = items
                    .iter()
                    .map(|item| self.constant_value(item))
                    .collect::<Option<Vec<_>>>()?;
                Value::array(items, e.span).ok()
            }
            _ => None,
        }
    }
    /// The register of the packed column `base.field` of a struct of
    /// arrays bound in the environment (ADR 0109), or of the numeric field
    /// `base.field` of a record (ADR 0229).
    fn column(&mut self, base: &'e Name, field: &'e Name) -> Option<Reg> {
        let name = base.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        // Fields of numeric locals and captures never compile, so those
        // loops are rejected for good; only the storage of a Soa column or
        // record field varies between runs.
        if !self.inlines.is_empty() || self.locals[barrier..].iter().any(|(n, _)| *n == name) {
            return None;
        }
        let (scope, owner @ (Value::Soa(..) | Value::Record(..))) = binding(self.env, name)? else {
            return None;
        };
        let shared = matches!(self.env[scope], super::ScopeFrame::Shared(_));
        let source = Source::Column(name.to_owned(), shared, field.text.clone());
        if let Some((_, r)) = self.captures.iter().find(|(s, _)| same(s, &source)) {
            return Some(*r);
        }
        let record = matches!(owner, Value::Record(..));
        let ty = match column(owner, &field.text) {
            Some(value @ Value::Array(Buffer::Packed(_), 1)) => kind_of(value)?,
            Some(value) if record => match kind_of(value) {
                Some(ty @ (Scalar(_) | Rows(_))) => ty,
                // A record, variant or array of them (ADR 0236).
                _ => match self.field_type(owner_tag(owner), &field.text) {
                    Some(ty)
                        if (matches!(ty, Val(_)) || ty.is_number())
                            && fits(value, ty, &self.shapes, self.globals) =>
                    {
                        ty
                    }
                    Some(Val(_)) => return self.type_reject(),
                    _ if may_compile(value) => return self.type_reject(),
                    // A field of another type never compiles.
                    _ => return None,
                },
            },
            _ => return self.type_reject(),
        };
        let reg = self.reg(ty);
        if shared && !ty.is_word() {
            self.borrow(reg);
        }
        self.captures.push((source, reg));
        Some(reg)
    }
    /// The register of the scalar field `base.field` of a record, for an
    /// assignment to the field (ADR 0229).
    fn scalar_field(&mut self, base: &'e Name, field: &'e Name) -> Option<Reg> {
        let (scope, Value::Record(..)) = binding(self.env, &base.text)? else {
            return None;
        };
        // A captured record is immutable.
        if matches!(self.env[scope], super::ScopeFrame::Shared(_)) {
            return None;
        }
        let r = self.column(base, field)?;
        r.ty.is_word().then_some(r)
    }
    fn writable(&mut self, r: Reg) -> Option<()> {
        if matches!(r.ty, Rows(_)) {
            return None;
        }
        if !r.ty.is_word() && self.is_borrowed(r) {
            return self.type_reject();
        }
        Some(())
    }
    /// The closure or named function a call names, if it can be inlined.
    fn callee(&mut self, name: &'e Name) -> Option<Callee<'e>> {
        let text = name.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        // A numeric local is never a function.
        if self.locals[barrier..].iter().any(|(n, _)| *n == text) {
            return None;
        }
        let found = match self.inlines.last() {
            Some(inline) => inline.captures.and_then(|c| c.get(text)).map(|value| {
                let mut path = inline.path.clone();
                path.push(text.to_owned());
                (path, value)
            }),
            None => self
                .env
                .iter()
                .rev()
                .find_map(|s| s.get(text))
                .map(|value| (vec![text.to_owned()], value)),
        };
        // Too deep a nesting is usually there again next time: count it as
        // an inlining failure, so the loop is given up on.
        if self.inlines.len() >= INLINE_DEPTH {
            self.uninlined = true;
            return self.type_reject();
        }
        let Some((path, value)) = found else {
            // No binding: the call names a program function, as in
            // `Vm::call`, which runs it unless another meaning comes first.
            let globals = self.globals;
            let base = text.rsplit_once("::").map_or(text, |(_, tail)| tail);
            if base.contains('.')
                || base.starts_with('@')
                || globals.operations.contains_key(text)
                || globals.codecs.contains_key(&name.span)
            {
                return None;
            }
            let f = self.function(text)?;
            if self.inlines.is_empty() && !self.unbound.iter().any(|n| n == text) {
                self.unbound.push(text.to_owned());
            }
            return Some(Callee::Function(None, f));
        };
        match value {
            Value::Closure(c, captures, _) => {
                Some(Callee::Closure(path, c.as_ref(), captures.as_ref()))
            }
            Value::NamedFn(f) if !self.globals.operations.contains_key(f) => {
                let Some(function) = self.function(f) else {
                    self.uninlined = true;
                    return self.type_reject();
                };
                Some(Callee::Function(Some(path), function))
            }
            _ => {
                self.uninlined = true;
                self.type_reject()
            }
        }
    }
    /// A named function whose call can run inlined: a plain synchronous
    /// body without contracts that run (ADR 0224).
    fn function(&self, name: &str) -> Option<&'e crate::types::Signature<'e>> {
        let globals = self.globals;
        let sig = globals.functions.get(name)?;
        self.inlinable(sig.function).then_some(sig)
    }
    fn inlinable(&self, f: &shiki_syntax::Function) -> bool {
        let globals = self.globals;
        let ghost = |e: &Expr| globals.ghost_clause(e);
        self.functions
            // A kernel of std.data runs on the host (ADR 0329).
            && !crate::columnar::is_kernel(&f.name.text)
            && !f.asynchronous
            && !f.extern_c
            && !f.generator
            && !f.ghost
            && f.requires.iter().all(ghost)
            && f.ensures.iter().all(ghost)
            && f.decreases.as_ref().is_none_or(ghost)
    }
    /// The source method `op` of values of `owner`, as `Vm::user_method`
    /// finds it, if its call can run inlined (ADR 0236).
    fn method_sig(&self, owner: &str, op: &str) -> Option<&'e crate::types::Signature<'e>> {
        let methods = &self.globals.methods;
        let sig = methods
            .get(owner)
            .and_then(|m| m.get(op))
            .or_else(|| methods.get("*").and_then(|m| m.get(op)))?;
        self.inlinable(sig.function).then_some(sig)
    }
    /// Inline a call. Arguments are evaluated in order in the caller's
    /// scope; the body sees only its parameters and a closure's captures.
    fn inline(
        &mut self,
        name: &'e Name,
        args: &'e [Expr],
        call: Span,
        apart: bool,
    ) -> Option<Inlined> {
        let callee = self.callee(name)?;
        // Plain variable arguments are read after the others where the
        // analysis assumed so and one of them moves, as the evaluator reads
        // them (ADR 0240).
        let late = args.len() > 1
            && self.globals.late_calls.contains(&call)
            && args
                .iter()
                .any(|a| matches!(&a.kind, ExprKind::Var(v) if self.moves(v)));
        let order: Vec<usize> = if late {
            crate::uniqueness::argument_order(args).collect()
        } else {
            (0..args.len()).collect()
        };
        let mark = self.pending.len();
        let mut regs = vec![None; args.len()];
        for i in order {
            let r = self.expr(&args[i])?;
            self.hold(r);
            regs[i] = Some(r);
        }
        self.pending.truncate(mark);
        let regs = regs.into_iter().collect::<Option<Vec<_>>>()?;
        // Self-recursive call inside a compiled `FnTemplate`: emit `Op::CallSelf`
        // instead of rejecting recursion (#268).
        if let Callee::Function(_, sig) = &callee
            && let Some((self_id, param_tys, ret_ty)) = self.self_fn.clone()
            && std::ptr::from_ref(sig.function) as usize == self_id
            && regs.len() == param_tys.len()
        {
            let mut call_args = Vec::with_capacity(regs.len());
            for (&r, &expected) in regs.iter().zip(&param_tys) {
                if self.join(expected, r.ty) != Some(expected) {
                    return self.type_reject();
                }
                let take = self.temp(r);
                call_args.push((self.slot(r)?, take));
            }
            let ret = self.fresh(ret_ty);
            let ret_slot = self.slot(ret)?;
            let idx = self.tables.calls.len() as u32;
            self.tables.calls.push(CallSite {
                args: call_args,
                ret: ret_slot,
            });
            self.emit(Op::CallSelf(idx, call));
            return Some(Inlined::Value(ret));
        }
        let frame_info = match &callee {
            Callee::Closure(..) => ("<closure>".to_owned(), call),
            Callee::Function(_, sig) => (crate::types::display_name(&sig.function.name.text), call),
        };
        self.inline_body(callee, regs, Some(frame_info), apart)
    }
    /// Count a return from an inlined function for a profile (#1160).
    fn count_call(&mut self, name: &Name) {
        if !self.count_calls {
            return;
        }
        let counter = match self.counts.iter().find(|(n, _)| n.span == name.span) {
            Some((_, word)) => *word,
            None => {
                let word = self.reg(Scalar(Int)).id;
                self.counts.push((name.clone(), word));
                word
            }
        };
        self.emit(Op::IncI64(counter));
    }
    fn inline_body(
        &mut self,
        callee: Callee<'e>,
        regs: Vec<Reg>,
        call_frame: Option<(String, Span)>,
        apart: bool,
    ) -> Option<Inlined> {
        let (params, body, sig): (Vec<&'e str>, &'e Expr, _) = match &callee {
            Callee::Closure(_, c, _) => (
                c.params.iter().map(|(p, _)| p.text.as_str()).collect(),
                &c.body,
                None,
            ),
            Callee::Function(_, sig) => (
                sig.function
                    .params
                    .iter()
                    .map(|(p, _)| p.text.as_str())
                    .collect(),
                &sig.function.body,
                Some(*sig),
            ),
        };
        if params.len() != regs.len() {
            return None;
        }
        // A recursive call would be inlined forever.
        let function = sig.map(|s| std::ptr::from_ref(s.function) as usize);
        if function.is_some() && self.inlines.iter().any(|i| i.function == function) {
            return None;
        }
        let (path, captures, closure) = match callee {
            Callee::Closure(path, c, captures) => {
                let id = c as *const shiki_syntax::Closure as usize;
                let guard = (path.clone(), Guard::Closure(id));
                if !self.guards.contains(&guard) {
                    self.guards.push(guard);
                }
                (path, Some(captures), true)
            }
            Callee::Function(path, sig) => {
                if let Some(path) = &path {
                    let guard = (path.clone(), Guard::Named(sig.function.name.text.clone()));
                    if !self.guards.contains(&guard) {
                        self.guards.push(guard);
                    }
                }
                (path.unwrap_or_default(), None, false)
            }
        };
        // Parameters are immutable (a `mut` one is rebound in the body), so
        // scalars share the argument registers. A value parameter owns its
        // value, as the body may move it: a copy unless the argument is a
        // temporary (ADR 0236).
        let barrier = self.locals.len();
        let mut owned = vec![];
        for (p, r) in params.into_iter().zip(regs) {
            let r = if matches!(r.ty, Val(_)) && !self.temp(r) {
                let d = self.reg(r.ty);
                self.emit(Op::CopyV(d.id as u32, r.id as u32));
                d
            } else if matches!(r.ty, Array(_)) && !self.temp(r) {
                let d = self.reg(r.ty);
                self.emit(Op::Alias(d.id, r.id));
                d
            } else {
                r
            };
            if matches!(r.ty, Val(_) | Array(_)) {
                owned.push(r);
            }
            self.bind_local((p, r));
        }
        // A declared value result has its register from the start, so that
        // a `return None` has the type of the option.
        let declared = sig.and_then(|s| self.ty_type(&s.result));
        let parts = declared.filter(|_| apart).and_then(|ty| self.parts(ty));
        let result = match declared {
            Some(ty @ Val(_)) if parts.is_none() => Some(self.fresh(ty)),
            _ => None,
        };
        self.inlines.push(Inline {
            path,
            captures,
            barrier,
            body: self.locals.len(),
            result,
            returns: vec![],
            snapshots: self.snapshots.len(),
            function,
            parts,
        });
        let frame_start = self.pc();
        self.calls = self.calls.max(self.inlines.len());
        let loops = std::mem::take(&mut self.loops);
        let value = match parts {
            // Any register stands for the parts, which are separate ones.
            Some(parts) => self.result_into(body, parts).map(|()| parts.success),
            None => self.value(body),
        };
        self.loops = loops;
        let inline = self.inlines.pop().unwrap();
        // A `return` in the body writes the result register and jumps to
        // the end, where the tail's value joins it.
        let result = match (value, inline.result) {
            (Some(r), Some(d)) => self.assign_move(d, r).map(|()| d),
            (value, None) => value,
            (None, Some(_)) => None,
        };
        for j in inline.returns {
            self.patch(j);
        }
        if let Some(sig) = sig {
            self.count_call(&sig.function.name);
        }
        let frame_end = self.pc();
        if let Some((name, call_span)) = call_frame
            && result.is_some()
            && frame_start < frame_end
        {
            self.inline_frames.push(InlineFrame {
                start: frame_start,
                end: frame_end,
                name,
                call_span,
            });
        }
        // Another closure may be bound to the same name next time.
        if result.is_none() && closure {
            self.dynamic_reject = true;
            self.uninlined = true;
        }
        self.locals.truncate(barrier);
        let result = result?;
        for r in owned {
            let same_reg = r.id == result.id
                && matches!(r.ty, Val(_)) == matches!(result.ty, Val(_))
                && matches!(r.ty, Array(_)) == matches!(result.ty, Array(_));
            if !same_reg {
                self.release(r);
            }
        }
        Some(match parts {
            Some(parts) => Inlined::Parts(parts),
            None => Inlined::Value(result),
        })
    }
    /// Registers for the parts of an option or result of type `ty`.
    fn parts(&mut self, ty: Type) -> Option<Parts> {
        let Val(id) = ty else { return None };
        let (Shape::Option(payload) | Shape::Result(payload, _)) = self.shapes[id as usize] else {
            return None;
        };
        if payload == Val(NEVER) || matches!(payload, Type::Quantity(_)) {
            return None;
        }
        Some(Parts {
            success: self.reg(Scalar(Bool)),
            payload: self.fresh(payload),
            failure: self.fresh(ty),
        })
    }
    /// The result of an inlined body into its parts. This is where the body
    /// ends, so its statements may assign its locals as in `value`.
    fn result_into(&mut self, e: &'e Expr, to: Parts) -> Option<()> {
        use ExprKind::*;
        if self.rewritten(e) {
            return None;
        }
        match &e.kind {
            Block(stmts, Some(tail)) => {
                let depth = self.locals.len();
                for s in stmts {
                    self.statement(s)?;
                }
                stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.result_into(tail, to))?;
                while self.locals.len() > depth {
                    let (_, r) = self.locals.pop().unwrap();
                    self.release(r);
                }
                return Some(());
            }
            If(c, yes, Some(no)) => {
                let branch = self.condition(c)?;
                self.result_into(yes, to)?;
                let end = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.patch(branch);
                self.result_into(no, to)?;
                self.patch(end);
                return Some(());
            }
            Match(value, arms) => {
                let scrutinee = self.expr(value)?;
                return self.arms(scrutinee, arms, Yield::Parts(to));
            }
            Return(Some(_)) => return self.control(e),
            Call(n, args)
                if let [x] = &args[..]
                    && matches!(n.text.as_str(), "Some" | "Ok")
                    && self.globals.variant_owner(&n.text).is_none()
                    && self.constructor(n).is_some() =>
            {
                let r = self.expr(x)?;
                self.assign_move(to.payload, r)?;
                return self.succeed(to, true);
            }
            _ => {}
        }
        let r = self.expr(e)?;
        let (tag, payload, _) = self.payload(r)?;
        if self.join(to.failure.ty, r.ty) != Some(to.failure.ty) {
            return self.type_reject();
        }
        if payload == Val(NEVER) {
            self.assign_move(to.failure, r)?;
            return self.succeed(to, false);
        }
        let test = self.tag_is(r, tag);
        self.emit(Op::Copy(to.success.id, test.id));
        let failed = self.pc();
        self.emit(Op::Branch(test.id, false, 0));
        let slot = self.slot(to.payload)?;
        self.emit(Op::Payload(slot, r.id as u32, 0));
        self.done(r);
        let end = self.pc();
        self.emit(Op::Jump(0, e.span));
        self.patch(failed);
        self.assign_move(to.failure, r)?;
        self.patch(end);
        Some(())
    }
    fn succeed(&mut self, to: Parts, success: bool) -> Option<()> {
        let word = self.constant(Bool, success.into());
        self.emit(Op::Copy(to.success.id, word.id));
        Some(())
    }
    /// An option or result that is taken apart at once: the parts of a call
    /// that is inlined.
    fn apart(&mut self, e: &'e Expr) -> Option<Inlined> {
        if let ExprKind::Call(n, args) = &e.kind
            && !self.rewritten(e)
            && !self.globals.constructors.contains_key(&n.span)
            && !self.globals.complex_constructor(&n.text)
        {
            return stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || {
                self.inline(n, args, e.span, true)
            });
        }
        self.expr(e).map(Inlined::Value)
    }
    /// The body of an inlined closure. Its statements may assign only the
    /// closure's own locals, so they run in order like a function body.
    fn value(&mut self, e: &'e Expr) -> Option<Reg> {
        let ExprKind::Block(stmts, Some(tail)) = &e.kind else {
            return self.expr(e);
        };
        self.block(stmts, tail, false)
    }
    /// A block that yields a value: its lets are released at the end, so the
    /// result is first copied to a fresh register. In expression position
    /// (`pure`) the enclosing expression may already have read a register,
    /// so only `let` is allowed and nested blocks are checked again.
    fn block(&mut self, stmts: &'e [Statement], tail: &'e Expr, pure: bool) -> Option<Reg> {
        let depth = self.locals.len();
        for s in stmts {
            if pure && !matches!(s, Statement::Let { .. }) {
                return None;
            }
            self.statement(s)?;
        }
        let r = if pure {
            self.expr(tail)?
        } else {
            self.value(tail)?
        };
        let d = self.fresh(r.ty);
        self.assign_move(d, r)?;
        while self.locals.len() > depth {
            let (_, r) = self.locals.pop().unwrap();
            self.release(r);
        }
        Some(d)
    }
    fn type_reject<T>(&mut self) -> Option<T> {
        self.dynamic_reject = true;
        None
    }
    fn assign(&mut self, d: Reg, s: Reg) -> Option<()> {
        self.copy(d, s, false)
    }
    /// An assignment that moves a temporary value instead of copying it.
    fn assign_move(&mut self, d: Reg, s: Reg) -> Option<()> {
        self.copy(d, s, true)
    }
    fn copy(&mut self, d: Reg, s: Reg, moves: bool) -> Option<()> {
        if d.ty == EmptyArray || self.join(d.ty, s.ty) != Some(d.ty) {
            return self.type_reject();
        }
        if d.ty.is_number() {
            self.copy_number(d, s);
            return Some(());
        }
        self.emit(match d.ty {
            Scalar(_) => Op::Copy(d.id, s.id),
            Array(_) if d.id == s.id => return Some(()),
            Array(_) if moves && self.temp(s) => Op::TakeArr(d.id, s.id),
            Array(_) => Op::Alias(d.id, s.id),
            Val(_) if d.id == s.id => return Some(()),
            Val(_) if moves && self.temp(s) => Op::TakeV(d.id as u32, s.id as u32),
            Val(_) => Op::CopyV(d.id as u32, s.id as u32),
            // Rows are read in place through their binding only.
            Rows(_) => return None,
            _ => unreachable!(),
        });
        Some(())
    }
    fn snapshot(&mut self, e: &'e Expr) -> Option<Reg> {
        let s = self.expr(e)?;
        // A temporary value is owned already.
        if self.temp(s) {
            return Some(s);
        }
        let d = self.reg(s.ty);
        self.assign(d, s)?;
        Some(d)
    }
    fn load(&mut self, a: Reg, i: Reg, span: Span) -> Option<Reg> {
        if i.ty != Scalar(Int) {
            return self.type_reject();
        }
        if let Val(id) = a.ty {
            let t = match self.shapes[id as usize] {
                Shape::List(t) => t,
                Shape::Slice(k) => Scalar(k),
                _ => return self.type_reject(),
            };
            let d = self.fresh(t);
            let slot = self.slot(d)?;
            self.emit(Op::LoadV(slot, a.id as u32, i.id as u32, span));
            return Some(d);
        }
        if let Rows(k) = a.ty {
            let d = self.reg(Array(k));
            self.emit(Op::Row(d.id, a.id, i.id, span));
            return Some(d);
        }
        let Array(k) = a.ty else {
            return self.type_reject();
        };
        let d = self.reg(Scalar(k));
        self.emit(Op::Load(d.id, a.id, i.id, span));
        Some(d)
    }
    /// The compiled loop a `break` or `continue` leaves (ADR 0099 labels).
    fn loop_index(&self, label: Option<&Name>) -> Option<usize> {
        match label {
            None => self.loops.len().checked_sub(1),
            Some(l) => self
                .loops
                .iter()
                .rposition(|c| c.label.as_deref() == Some(l.text.as_str())),
        }
    }

    fn release_since(&mut self, depth: usize) {
        for i in (depth..self.locals.len()).rev() {
            let r = self.locals[i].1;
            self.release(r);
        }
    }
    /// Evaluate `value` for a binding of `name`. When the parser generated a
    /// `mut` parameter/pattern rebind (`let mut x = x` with identical spans in
    /// the same block), move the shadowed binding so its `Arc` stays unique.
    fn bind_value(&mut self, name: &Name, value: &'e Expr) -> Option<Reg> {
        if value.span == name.span
            && let ExprKind::Var(v) = &value.kind
            && v.text == name.text
        {
            let s = self.lookup(v)?;
            if matches!(s.ty, Val(_) | Array(_)) && !self.is_borrowed(s) && !self.is_pending(s) {
                let d = self.reg(s.ty);
                self.emit(match s.ty {
                    Val(_) => Op::TakeV(d.id as u32, s.id as u32),
                    Array(_) => Op::TakeArr(d.id, s.id),
                    _ => unreachable!(),
                });
                return Some(d);
            }
        }
        self.snapshot(value)
    }
    fn statement(&mut self, stmt: &'e Statement) -> Option<()> {
        match stmt {
            Statement::Let { name, value, .. } => {
                // A trace binding needs the evaluator's stderr writer.
                if name.text.starts_with("__shiki_dbg_v") {
                    return None;
                }
                if name.text == "_" {
                    let r = self.expr(value)?;
                    self.done(r);
                } else {
                    let r = self.bind_value(name, value)?;
                    self.bind_local((&name.text, r));
                }
            }
            // A plain pattern, such as the binding of a `mut` parameter.
            Statement::Bind(pattern, _, value) => match &pattern.kind {
                PatKind::Bind(name) => {
                    let r = self.bind_value(name, value)?;
                    self.bind_local((&name.text, r));
                }
                PatKind::Wild => {
                    let r = self.expr(value)?;
                    self.done(r);
                }
                // A tuple or record taken apart: its parts are copied, then
                // the whole is dropped (ADR 0225, ADR 0236).
                _ => {
                    let r = self.expr(value)?;
                    if !matches!(r.ty, Val(_)) {
                        return self.type_reject();
                    }
                    let mut next = vec![];
                    self.val_pattern(pattern, r, &mut next)?;
                    if !next.is_empty() {
                        return None;
                    }
                    self.done(r);
                }
            },
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let ExprKind::Method(base, method, args) = &rhs.kind
                    && method.text == "insert"
                    && args.iter().all(super::cannot_assign)
                    && !self.rewritten(rhs)
                    && let [key, item] = &args[..]
                    && let ExprKind::Var(v) = &base.kind
                    && v.text == n.text =>
            {
                let map = self.lookup(v)?;
                self.writable(map)?;
                let Val(id) = map.ty else { return None };
                let Shape::StringMap(t) = self.shapes[id as usize] else {
                    return None;
                };
                let mark = self.pending.len();
                self.hold(map);
                let key = self.expr(key)?;
                self.hold(key);
                let item = self.expr(item)?;
                self.pending.truncate(mark);
                if !matches!(key.ty, Val(k) if self.shapes[k as usize] == Shape::Str)
                    || self.join(t, item.ty) != Some(t)
                {
                    return self.type_reject();
                }
                let slot = self.slot(item)?;
                self.emit(Op::MapInsert(
                    map.id as u32,
                    key.id as u32,
                    self.temp(key),
                    slot,
                    self.temp(item),
                    rhs.span,
                ));
            }
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let ExprKind::Method(base, method, args) = &rhs.kind
                    && method.text == "push"
                    && args.len() == 1
                    && matches!(&base.kind, ExprKind::Var(v) if v.text == n.text) =>
            {
                let d = self.lookup(n)?;
                self.writable(d)?;
                let item = self.expr(&args[0])?;
                self.push_item(n, item, rhs.span)?;
            }
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && path.is_empty()
                    && let Some(items) = self.push_chain(n, rhs) =>
            {
                self.push_items(n, &items)?;
            }
            Statement::Assign(n, path, op, rhs) => {
                if let Some((root, rest)) = self.place_root(n, path)? {
                    return self.assign_value(root, rest, n, op, rhs);
                }
                // Nested places use the ordinary evaluator, except an
                // element of a Soa column (ADR 0109) and a numeric field of
                // a record or an element of its array field (ADR 0229).
                // Rows are read in place through their binding: a loop that
                // writes their elements is compiled again with the matrix, or
                // the record that holds it, as a value of its own.
                let matrix = match path.as_slice() {
                    [Place::Index(_)] | [Place::Index(_), Place::Index(_)] => Some(self.lookup(n)?),
                    [Place::Field(f), Place::Index(_)]
                    | [Place::Field(f), Place::Index(_), Place::Index(_)]
                        if self.columnar(&n.text) =>
                    {
                        Some(self.column(n, f)?)
                    }
                    _ => None,
                };
                if let Some(r) = matrix
                    && matches!(r.ty, Rows(_))
                {
                    if self.inlines.is_empty() && !self.is_borrowed(r) {
                        self.conflicts.push(n.text.clone());
                    }
                    return None;
                }
                let (d, index) = match path.as_slice() {
                    [] => (self.lookup(n)?, None),
                    [Place::Index(e)] => (self.lookup(n)?, Some(e)),
                    [Place::Field(f), Place::Index(e)] => (self.column(n, f)?, Some(e)),
                    [Place::Field(f)] => (self.scalar_field(n, f)?, None),
                    _ => return None,
                };
                self.writable(d)?;
                let (old, index) = if let Some(e) = index {
                    let i = self.expr(e)?;
                    (self.load(d, i, e.span)?, Some(i))
                } else {
                    (d, None)
                };
                let r = self.expr(rhs)?;
                let value = if op == "=" {
                    r
                } else {
                    self.binary(&op[..1], old, r, n.span)?
                };
                if let Some(i) = index {
                    if value.ty != old.ty {
                        return self.type_reject();
                    }
                    self.emit(Op::Store(d.id, i.id, value.id));
                } else {
                    self.assign_move(d, value)?;
                }
            }
            Statement::Discard(e) => self.statement_expr(e)?,
            Statement::Assert(test) => self.assertion(test)?,
        }
        Some(())
    }
    /// `assert test`, as `Vm::assertion` runs it: a comparison keeps both
    /// operands to show them.
    fn assertion(&mut self, test: &'e Expr) -> Option<()> {
        if self.globals.ghost_clause(test) {
            return Some(());
        }
        let ExprKind::Binary(op, l, r) = &test.kind else {
            return self.assert_true(test);
        };
        if !crate::value::is_comparison(op) || self.rewritten(test) {
            return self.assert_true(test);
        }
        let mark = self.pending.len();
        let left = self.expr(l)?;
        self.hold(left);
        let right = self.expr(r)?;
        self.pending.truncate(mark);
        // The comparison would drop temporary operands: keep them.
        let temps = [left, right].map(|r| self.temp(r));
        for r in [left, right] {
            let key = (matches!(r.ty, Val(_)), r.id);
            self.temps
                .retain(|&t| t != key || !matches!(r.ty, Val(_) | Array(_)));
        }
        let holds = self.binary(op, left, right, test.span)?;
        let assertion = Assertion {
            op: op.clone(),
            left: self.slot(left)?,
            right: self.slot(right)?,
        };
        let pass = self.pc();
        self.emit(Op::Branch(holds.id, true, 0));
        self.emit(Op::AssertFail(
            Some(self.tables.asserts.len() as u32),
            test.span,
        ));
        self.tables.asserts.push(assertion);
        self.patch(pass);
        for (r, temp) in [left, right].into_iter().zip(temps) {
            if temp {
                self.release(r);
            }
        }
        Some(())
    }
    fn assert_true(&mut self, test: &'e Expr) -> Option<()> {
        let r = self.expr(test)?;
        if r.ty != Scalar(Bool) {
            return self.type_reject();
        }
        let pass = self.pc();
        self.emit(Op::Branch(r.id, true, 0));
        self.emit(Op::AssertFail(None, test.span));
        self.patch(pass);
        Some(())
    }
    /// The pushed items of `n.push(a).push(b)..`, each with its call, when
    /// there are two or more and none of them can assign a local (#689).
    fn push_chain(&self, n: &Name, rhs: &'e Expr) -> Option<Vec<(&'e Expr, &'e Expr)>> {
        let mut items = vec![];
        let mut call = rhs;
        while let ExprKind::Method(base, method, args) = &call.kind {
            let [item] = &args[..] else { return None };
            if method.text != "push" || !super::cannot_assign(item) || self.rewritten(call) {
                return None;
            }
            items.push((item, call));
            call = base;
        }
        if items.len() < 2 || !matches!(&call.kind, ExprKind::Var(v) if v.text == n.text) {
            return None;
        }
        items.reverse();
        Some(items)
    }
    /// `n = n.push(a).push(b)..`: every item is evaluated and checked in
    /// source order while `n` keeps its old value, which later items can
    /// read; then all are appended to its own storage. No push can trap, so
    /// a trap in an item leaves `n` unchanged (#689).
    fn push_items(&mut self, n: &'e Name, items: &[(&'e Expr, &'e Expr)]) -> Option<()> {
        let d = self.lookup(n)?;
        self.writable(d)?;
        let mark = self.pending.len();
        // The move analysis sees the last read of the old value in the
        // items: keep that value, and the items already evaluated.
        self.hold(d);
        let mut regs = Vec::with_capacity(items.len());
        for (item, call) in items {
            let r = self.expr(item)?;
            if matches!(r.ty, Val(_)) {
                self.emit(Op::CheckItem(r.id as u32, call.span));
            }
            self.hold(r);
            regs.push((r, call.span));
        }
        self.pending.truncate(mark);
        for (r, span) in regs {
            self.push_item(n, r, span)?;
        }
        Some(())
    }
    /// Append register `item` to the array variable `n`.
    fn push_item(&mut self, n: &'e Name, item: Reg, span: Span) -> Option<()> {
        let d = self.lookup(n)?;
        if let Val(id) = d.ty {
            let Shape::List(t) = self.shapes[id as usize] else {
                return self.type_reject();
            };
            if self.join(t, item.ty) != Some(t) {
                return self.type_reject();
            }
            let slot = self.slot(item)?;
            let take = self.temp(item);
            self.emit(Op::PushV(d.id as u32, slot, take, span));
            return Some(());
        }
        let Scalar(item_k) = item.ty else {
            return self.type_reject();
        };
        match d.ty {
            Array(k) if k == item_k => {}
            EmptyArray => {
                let new_ty = Array(item_k);
                if let Some((_, reg)) = self
                    .captures
                    .iter_mut()
                    .find(|(_, r)| r.id == d.id && r.ty == EmptyArray)
                {
                    reg.ty = new_ty;
                }
                for (_, r) in &mut self.locals {
                    if r.id == d.id && r.ty == EmptyArray {
                        r.ty = new_ty;
                    }
                }
            }
            _ => return self.type_reject(),
        }
        self.emit(Op::Push(d.id, item.id));
        Some(())
    }
    /// The value register an assignment to `n` with `path` writes, and
    /// the rest of the path in it, when `n` or the field it starts with
    /// holds a value (ADR 0236).
    #[allow(clippy::type_complexity)]
    fn place_root(&mut self, n: &'e Name, path: &'e [Place]) -> Option<Option<(Reg, &'e [Place])>> {
        let text = n.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        if let Some((_, r)) = self.locals[barrier..]
            .iter()
            .rev()
            .find(|(x, _)| *x == text)
        {
            return Some(matches!(r.ty, Val(_)).then_some((*r, path)));
        }
        if self.columnar(text) {
            let (Some((_, owner @ Value::Record(..))), [Place::Field(f), rest @ ..]) =
                (binding(self.env, text), path)
            else {
                return Some(None);
            };
            if !matches!(self.field_type(owner_tag(owner), &f.text), Some(Val(_))) {
                return Some(None);
            }
            let c = self.column(n, f)?;
            return Some(matches!(c.ty, Val(_)).then_some((c, rest)));
        }
        let r = self.lookup(n)?;
        Some(matches!(r.ty, Val(_)).then_some((r, path)))
    }
    /// The type of field `field` of values of type `ty` and the index of
    /// its name in the table.
    fn field_step(&mut self, ty: Type, field: &str) -> Option<(Type, u32)> {
        let Val(id) = ty else {
            return self.type_reject();
        };
        let (ty, slot, names) = match self.shapes[id as usize].clone() {
            Shape::Record(record) => {
                let fields = self.globals.records.get(&record)?;
                let slot = fields.keys().filter(|k| k.as_str() < field).count();
                let names = self
                    .globals
                    .record_layouts
                    .values()
                    .find(|l| l.name.as_str() == record)
                    .map(|l| Arc::clone(&l.names));
                (self.field_type(&record, field)?, slot, names)
            }
            Shape::Tuple(ts) => {
                let k: usize = field.parse().ok()?;
                (*ts.get(k)?, k, None)
            }
            _ => return None,
        };
        let fields = &mut self.tables.fields;
        let same = |f: &FieldRef| {
            f.name == field
                && f.slot == slot
                && match (&f.names, &names) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (a, b) => a.is_none() && b.is_none(),
                }
        };
        let index = match fields.iter().position(same) {
            Some(index) => index,
            None => {
                fields.push(FieldRef {
                    name: field.to_owned(),
                    slot,
                    names,
                });
                fields.len() - 1
            }
        };
        Some((ty, index as u32))
    }
    fn field(&mut self, base: Reg, field: &str, access: Access) -> Option<Reg> {
        let (ty, f) = self.field_step(base.ty, field)?;
        let d = self.fresh(ty);
        let slot = self.slot(d)?;
        self.emit(Op::Field(slot, base.id as u32, f, access));
        Some(d)
    }
    /// An assignment to a value register or a place in it, in the
    /// evaluator's order: each index is checked once evaluated, then the
    /// old value is read, then the right-hand side runs (ADR 0236).
    fn assign_value(
        &mut self,
        root: Reg,
        path: &'e [Place],
        n: &'e Name,
        op: &str,
        rhs: &'e Expr,
    ) -> Option<()> {
        self.writable(root)?;
        let op = self.globals.assignment_op(n, op);
        if let [Place::Index(row), Place::Index(column)] = path
            && let Val(id) = root.ty
            && let Shape::List(Array(kind)) = self.shapes[id as usize]
            && !(op == "=" && super::place_mutate(n, path, rhs).is_some())
        {
            return self.assign_cell(root, kind, [row, column], n, op, rhs);
        }
        if path.is_empty() {
            if op != "=" {
                return None;
            }
            let r = self.expr(rhs)?;
            return self.assign_move(root, r);
        }
        if path.len() > PLACE_STEPS {
            return None;
        }
        // `x.f = x.f.push(v)` updates the array in place (ADR 0105).
        let update = if op == "=" {
            super::place_mutate(n, path, rhs)
        } else {
            None
        };
        if let [Place::Index(e)] = path
            && op == "="
            && update.is_none()
        {
            let Val(id) = root.ty else {
                return self.type_reject();
            };
            let Shape::List(t) = self.shapes[id as usize] else {
                return self.type_reject();
            };
            let i = self.expr(e)?;
            if i.ty != Scalar(Int) {
                return self.type_reject();
            }
            self.emit(Op::CheckV(root.id as u32, i.id as u32, e.span));
            let r = self.expr(rhs)?;
            if self.join(t, r.ty) != Some(t) {
                return self.type_reject();
            }
            let slot = self.slot(r)?;
            let take = self.temp(r);
            self.emit(Op::StoreV(root.id as u32, i.id as u32, slot, take, e.span));
            return Some(());
        }
        // A scalar field of a record: read and written in place.
        if let [Place::Field(f)] = path
            && update.is_none()
            && let Val(id) = root.ty
            && let Shape::Record(_) = self.shapes[id as usize]
        {
            let (ty, f) = self.field_step(root.ty, &f.text)?;
            if ty.is_word() {
                let old = if op == "=" {
                    None
                } else {
                    let d = self.reg(ty);
                    let slot = self.slot(d)?;
                    self.emit(Op::Field(slot, root.id as u32, f, Access::Copy));
                    Some(d)
                };
                let r = self.expr(rhs)?;
                let value = match old {
                    Some(old) => self.binary(&op[..1], old, r, n.span)?,
                    None => r,
                };
                if value.ty != ty {
                    return self.type_reject();
                }
                let slot = self.slot(value)?;
                self.emit(Op::SetField(root.id as u32, f, slot));
                return Some(());
            }
        }
        let place = self.tables.places.len();
        self.tables.places.push(vec![]);
        let mut ty = root.ty;
        for step in path {
            match step {
                Place::Field(f) => {
                    let (t, f) = self.field_step(ty, &f.text)?;
                    self.tables.places[place].push(PStep::Field(f));
                    ty = t;
                }
                Place::Index(e) => {
                    let element = match ty {
                        Array(k) => Scalar(k),
                        Val(id) => match self.shapes[id as usize] {
                            Shape::List(t) => t,
                            _ => return self.type_reject(),
                        },
                        _ => return self.type_reject(),
                    };
                    let i = self.expr(e)?;
                    if i.ty != Scalar(Int) {
                        return self.type_reject();
                    }
                    let steps = &mut self.tables.places[place];
                    steps.push(PStep::Index(i.id as u32, e.span));
                    let len = steps.len() as u32;
                    self.emit(Op::CheckPlace(root.id as u32, place as u32, len));
                    ty = element;
                }
            }
        }
        let place = place as u32;
        if let Some((update, args)) = update {
            let ("push", [arg]) = (update, args) else {
                return None;
            };
            let item = self.expr(arg)?;
            let fits = match ty {
                Array(k) => item.ty == Scalar(k),
                Val(id) => match self.shapes[id as usize] {
                    Shape::List(t) => self.join(t, item.ty) == Some(t),
                    _ => false,
                },
                _ => false,
            };
            if !fits {
                return self.type_reject();
            }
            let slot = self.slot(item)?;
            let take = self.temp(item);
            self.emit(Op::PushPlace(root.id as u32, place, slot, take, rhs.span));
            return Some(());
        }
        let old = if op == "=" {
            None
        } else {
            if !ty.is_word() {
                return self.type_reject();
            }
            let d = self.reg(ty);
            let slot = self.slot(d)?;
            self.emit(Op::ReadPlace(slot, root.id as u32, place));
            Some(d)
        };
        let r = self.expr(rhs)?;
        let value = match old {
            Some(old) => self.binary(&op[..1], old, r, n.span)?,
            None => r,
        };
        if self.join(ty, value.ty) != Some(ty) {
            return self.type_reject();
        }
        let slot = self.slot(value)?;
        let take = self.temp(value);
        self.emit(Op::WritePlace(root.id as u32, place, slot, take, n.span));
        Some(())
    }
    /// The registers of the indices of `m[row][column]` for `cell_load`,
    /// which checks the row and then the column. A column whose evaluation
    /// can trap runs only after the row is checked, as in the evaluator.
    fn cell(&mut self, matrix: Reg, kind: Kind, [row, column]: [&'e Expr; 2]) -> Option<[u32; 3]> {
        let i = self.expr(row)?;
        if i.ty != Scalar(Int) {
            return self.type_reject();
        }
        if !matches!(column.kind, ExprKind::Var(_) | ExprKind::Lit(_)) {
            self.emit(Op::CheckV(matrix.id as u32, i.id as u32, row.span));
        }
        let j = self.expr(column)?;
        if j.ty != Scalar(Int) {
            return self.type_reject();
        }
        let k = self.tables.cells.len() as u32;
        self.tables.cells.push(Cell {
            kind,
            row: row.span,
            column: column.span,
        });
        Some([i.id as u32, j.id as u32, k])
    }
    /// `m[i][j]` of a matrix captured as a value because the loop writes
    /// it. `None` where the element is read as any other.
    fn cell_read(&mut self, e: &'e Expr) -> Option<Option<Reg>> {
        let ExprKind::Index(row, j) = &e.kind else {
            return None;
        };
        let ExprKind::Index(matrix, i) = &row.kind else {
            return None;
        };
        let ExprKind::Var(n) = &matrix.kind else {
            return None;
        };
        if [&**row, &**matrix].iter().any(|e| self.rewritten(e))
            || !pure(i)
            || !pure(j)
            || self.columnar(&n.text)
            || self.moves(n)
        {
            return None;
        }
        let m = self.lookup(n)?;
        let Val(id) = m.ty else { return None };
        let Shape::List(Array(kind)) = self.shapes[id as usize] else {
            return None;
        };
        Some(self.cell(m, kind, [i, j]).map(|[i, j, k]| {
            let d = self.reg(Scalar(kind));
            self.emit(Op::LoadCell(d.id as u32, m.id as u32, i, j, k));
            d
        }))
    }
    /// `m[i][j] = v` or `m[i][j] += v` on an array of packed rows. The old
    /// element is read first even for `=`: the read checks both indices
    /// before the right-hand side runs.
    fn assign_cell(
        &mut self,
        matrix: Reg,
        kind: Kind,
        index: [&'e Expr; 2],
        n: &'e Name,
        op: &str,
        rhs: &'e Expr,
    ) -> Option<()> {
        let [i, j, k] = self.cell(matrix, kind, index)?;
        let old = self.reg(Scalar(kind));
        let m = matrix.id as u32;
        self.emit(Op::LoadCell(old.id as u32, m, i, j, k));
        let r = self.expr(rhs)?;
        let value = if op == "=" {
            r
        } else {
            self.binary(&op[..1], old, r, n.span)?
        };
        if value.ty != old.ty {
            return self.type_reject();
        }
        self.emit(Op::StoreCell(m, i, j, value.id as u32, k));
        Some(())
    }
    /// The tests and bindings of a pattern on a register: each test that
    /// fails jumps to one of `next`, to be patched to the next arm. Parts
    /// of a value are copied into registers as `matches_pattern` copies
    /// them (ADR 0236).
    fn val_pattern(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        r: Reg,
        next: &mut Vec<usize>,
    ) -> Option<()> {
        let Val(id) = r.ty else {
            if let PatKind::Wild = p.kind {
                return Some(());
            }
            if let (PatKind::Bind(n), Array(_)) = (&p.kind, r.ty) {
                let d = self.reg(r.ty);
                self.assign(d, r)?;
                self.bind_local((&n.text, d));
                return Some(());
            }
            if let PatKind::Bind(n) = &p.kind
                && r.ty.is_number()
            {
                if n.text != "_" {
                    let d = self.reg(r.ty);
                    self.assign(d, r)?;
                    self.bind_local((&n.text, d));
                }
                return Some(());
            }
            let Scalar(kind) = r.ty else {
                return self.type_reject();
            };
            if let Some(test) = self.pattern(p, r, kind)? {
                next.push(self.pc());
                self.emit(Op::Branch(test.id, false, 0));
            }
            return Some(());
        };
        let p = self.globals.pattern_rewrite(p).unwrap_or(p);
        match &p.kind {
            PatKind::Wild => {}
            PatKind::Bind(n) => {
                if n.text != "_" {
                    let d = self.reg(r.ty);
                    self.assign(d, r)?;
                    self.bind_local((&n.text, d));
                }
            }
            PatKind::At(n, inner) => {
                self.val_pattern(inner, r, next)?;
                let d = self.reg(r.ty);
                self.assign(d, r)?;
                self.bind_local((&n.text, d));
            }
            PatKind::Variant(name, parts) => {
                let tag = crate::types::tag(&name.text);
                let globals = self.globals;
                let types: Vec<Option<&crate::types::Ty>> = match self.shapes[id as usize].clone() {
                    Shape::Tuple(ts) => {
                        if tag != shiki_syntax::TUPLE || parts.len() != ts.len() {
                            return None;
                        }
                        for (k, (part, t)) in parts.iter().zip(ts).enumerate() {
                            self.part(part, t, r, k, next)?;
                        }
                        return Some(());
                    }
                    Shape::Enum(owner) => {
                        let (actual, payload) = globals.variants.get(tag)?;
                        if *actual != owner || payload.len() != parts.len() {
                            return None;
                        }
                        payload.iter().map(Some).collect()
                    }
                    Shape::Option(t) => {
                        if globals.variant_owner(tag).is_some() {
                            return None;
                        }
                        match (tag, parts.len()) {
                            ("Some", 1) => {
                                self.test_tag(r, tag, next);
                                return self.part(&parts[0], t, r, 0, next);
                            }
                            ("None", 0) => vec![],
                            _ => return None,
                        }
                    }
                    Shape::Result(ok, err) => {
                        if globals.variant_owner(tag).is_some() || parts.len() != 1 {
                            return None;
                        }
                        let t = match tag {
                            "Ok" => ok,
                            "Err" => err,
                            _ => return None,
                        };
                        self.test_tag(r, tag, next);
                        return self.part(&parts[0], t, r, 0, next);
                    }
                    _ => return None,
                };
                self.test_tag(r, tag, next);
                for (k, (part, ty)) in parts.iter().zip(types).enumerate() {
                    if matches!(&part.kind, PatKind::Wild) {
                        continue;
                    }
                    let t = self.ty_type(ty?)?;
                    self.part(part, t, r, k, next)?;
                }
            }
            PatKind::Struct(_, fields, _) => {
                for (name, part) in fields {
                    match &part.kind {
                        PatKind::Wild => continue,
                        PatKind::Bind(n) if n.text == "_" => continue,
                        PatKind::Bind(n) => {
                            let d = self.field(r, &name.text, Access::Copy)?;
                            self.bind_local((&n.text, d));
                        }
                        _ => {
                            let d = self.field(r, &name.text, Access::Copy)?;
                            let key = (matches!(d.ty, Val(_)), d.id);
                            self.temps.retain(|&t| t != key);
                            self.val_pattern(part, d, next)?;
                            self.release(d);
                        }
                    }
                }
            }
            // Alternatives that bind nothing: the first that matches.
            PatKind::Or(alternatives) => {
                if alternatives.iter().any(|a| !a.bindings().is_empty()) {
                    return None;
                }
                let mut matched = vec![];
                let (last, rest) = alternatives.split_last()?;
                for alternative in rest {
                    let mut fail = vec![];
                    self.val_pattern(alternative, r, &mut fail)?;
                    matched.push(self.pc());
                    self.emit(Op::Jump(0, p.span));
                    for at in fail {
                        self.patch(at);
                    }
                }
                self.val_pattern(last, r, next)?;
                for at in matched {
                    self.patch(at);
                }
            }
            _ => return None,
        }
        Some(())
    }
    fn test_tag(&mut self, r: Reg, tag: &str, next: &mut Vec<usize>) {
        let test = self.tag_is(r, tag);
        next.push(self.pc());
        self.emit(Op::Branch(test.id, false, 0));
    }
    fn tag_is(&mut self, r: Reg, tag: &str) -> Reg {
        let tags = &mut self.tables.tags;
        let index = match tags.iter().position(|t| t == tag) {
            Some(index) => index,
            None => {
                tags.push(tag.to_owned());
                tags.len() - 1
            }
        };
        let test = self.reg(Scalar(Bool));
        self.emit(Op::TagIs(test.id as u32, r.id as u32, index as u32));
        test
    }
    /// Part `k` of a variant or tuple in `r`, of type `ty`, matched by `p`.
    fn part(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        ty: Type,
        r: Reg,
        k: usize,
        next: &mut Vec<usize>,
    ) -> Option<()> {
        match &p.kind {
            PatKind::Wild => Some(()),
            PatKind::Bind(n) if n.text == "_" => Some(()),
            PatKind::Bind(n) => {
                let d = self.reg(ty);
                let slot = self.slot(d)?;
                self.emit(Op::Payload(slot, r.id as u32, k as u32));
                self.bind_local((&n.text, d));
                Some(())
            }
            _ => {
                let d = self.reg(ty);
                let slot = self.slot(d)?;
                self.emit(Op::Payload(slot, r.id as u32, k as u32));
                self.val_pattern(p, d, next)
            }
        }
    }
    fn statement_expr(&mut self, e: &'e Expr) -> Option<()> {
        if self.rewritten(e) {
            return None;
        }
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.control(e))
    }
    /// `p.f[i].g`: a chain of fields and elements of a local value, read
    /// without copying the values on the way (ADR 0236). Each index is
    /// evaluated, then checked, in the evaluator's order. `None` where the
    /// chain does not qualify: the root is moved, not a value, or an index
    /// could change it.
    fn path_read(&mut self, e: &'e Expr) -> Option<Option<Reg>> {
        use ExprKind::*;
        enum Link<'e> {
            Field(&'e str),
            Index(&'e Expr),
        }
        let mut links = vec![];
        let mut at = e;
        let name = loop {
            if self.rewritten(at) {
                return None;
            }
            match &at.kind {
                Field(base, f) => {
                    links.push(Link::Field(&f.text));
                    at = base;
                }
                Index(xs, i) if pure(i) => {
                    links.push(Link::Index(i));
                    at = xs;
                }
                Var(n) => break n,
                _ => return None,
            }
        };
        if links.len() < 2
            || links.len() > PLACE_STEPS
            || self.columnar(&name.text)
            || self.moves(name)
            || self.field_moves(name)
        {
            return None;
        }
        links.reverse();
        let root = self.lookup(name)?;
        // The types first: nothing is emitted for a chain that does not
        // qualify.
        let mut ty = root.ty;
        let mut fields = vec![];
        for link in &links {
            let Val(id) = ty else {
                return None;
            };
            ty = match link {
                Link::Field(f) => {
                    let (t, f) = self.field_step(ty, f)?;
                    fields.push(f);
                    t
                }
                Link::Index(_) => match self.shapes[id as usize] {
                    Shape::List(t) => t,
                    _ => return None,
                },
            };
        }
        let mark = self.pending.len();
        self.hold(root);
        let place = self.tables.places.len();
        self.tables.places.push(vec![]);
        let mut fields = fields.into_iter();
        for (k, link) in links.iter().enumerate() {
            let step = match link {
                Link::Field(_) => PStep::Field(fields.next()?),
                Link::Index(e) => {
                    let Some(i) = self.expr(e) else {
                        return Some(None);
                    };
                    if i.ty != Scalar(Int) {
                        return Some(self.type_reject());
                    }
                    PStep::Index(i.id as u32, e.span)
                }
            };
            let steps = &mut self.tables.places[place];
            steps.push(step);
            let len = steps.len() as u32;
            // An index is checked before the next one is evaluated, unless
            // evaluating those cannot trap.
            if matches!(step, PStep::Index(..))
                && links[k + 1..]
                    .iter()
                    .any(|l| matches!(l, Link::Index(e) if !matches!(e.kind, Var(_) | Lit(_))))
            {
                self.emit(Op::CheckPlace(root.id as u32, place as u32, len));
            }
        }
        self.pending.truncate(mark);
        let d = self.fresh(ty);
        let Some(slot) = self.slot(d) else {
            return Some(None);
        };
        self.emit(Op::ReadPlace(slot, root.id as u32, place as u32));
        Some(Some(d))
    }
    /// The checker replaced this expression (ADR 0104): only the
    /// evaluator runs the replacement.
    fn rewritten(&self, e: &Expr) -> bool {
        let rewrites = &self.globals.rewrites;
        !rewrites.is_empty() && rewrites.contains_key(&(std::ptr::from_ref(e) as usize))
    }
    // Count body entries in a word register, so even the instrumented
    // inner loop needs no clock, allocation sample or host call per item.
    fn loop_start(&mut self, span: Span, kind: &'static str) -> Option<usize> {
        if !self.profile_loops {
            return None;
        }
        let counter = self.reg(Scalar(Int)).id;
        self.emit(Op::Host(self.sites.len() as u32));
        self.sites.push(Site::Loop {
            span,
            kind,
            counter,
        });
        Some(counter)
    }

    fn loop_body(&mut self, counter: Option<usize>, body: &'e Expr) -> Option<()> {
        if let Some(counter) = counter {
            self.emit(Op::IncI64(counter));
        }
        self.statement_expr(body)
    }

    fn end_loops(&mut self, count: usize) {
        if self.profile_loops {
            for _ in 0..count {
                self.emit(Op::Host(self.sites.len() as u32));
                self.sites.push(Site::EndLoop);
            }
        }
    }

    fn control(&mut self, e: &'e Expr) -> Option<()> {
        use ExprKind::*;
        let depth = self.locals.len();
        match &e.kind {
            Block(stmts, tail) => {
                for s in stmts {
                    self.statement(s)?;
                }
                if let Some(e) = tail {
                    self.statement_expr(e)?;
                }
            }
            If(c, yes, no) => {
                let branch = self.condition(c)?;
                self.statement_expr(yes)?;
                if let Some(no) = no {
                    let j = self.pc();
                    self.emit(Op::Jump(0, e.span));
                    self.patch(branch);
                    self.statement_expr(no)?;
                    self.patch(j);
                } else {
                    self.patch(branch);
                }
            }
            // A labeled exit to a loop outside this compiled region keeps
            // the general evaluator.
            Break(label, None) | Continue(label) => {
                let target = self.loop_index(label.as_ref())?;
                // A labeled jump skips the ends of inner loops. The
                // target's own end is reached only on break.
                self.end_loops(self.loops.len() - target - 1);
                self.release_since(self.loops[target].local_depth);
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                if matches!(e.kind, Continue(_)) {
                    self.loops[target].continues.push(j);
                } else {
                    self.loops[target].breaks.push(j);
                }
            }
            For(p, items, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let Binary(op, lo, hi) = &items.kind else {
                    return self.each(p, items, s.label.as_ref(), body, e.span);
                };
                if op != "..<" && op != "..=" {
                    return None;
                }
                let probe = self.loop_start(e.span, "for");
                let inclusive = op == "..=";
                let counter = self.snapshot(lo)?;
                let limit = self.snapshot(hi)?;
                if counter.ty != Scalar(Int) || limit.ty != Scalar(Int) {
                    return self.type_reject();
                }
                match &p.kind {
                    PatKind::Bind(n) => self.locals.push((&n.text, counter)),
                    PatKind::Wild => {}
                    _ => return None,
                }
                let loop_local_depth = self.locals.len();
                self.loops.push(LoopCtx {
                    label: s.label.as_ref().map(|l| l.text.clone()),
                    local_depth: loop_local_depth,
                    breaks: vec![],
                    continues: vec![],
                });
                let start = self.pc();
                let test = self.binary(
                    if inclusive { "<=" } else { "<" },
                    counter,
                    limit,
                    items.span,
                )?;
                let branch = self.pc();
                self.emit(Op::Branch(test.id, false, 0));
                self.loop_body(probe, body)?;
                let cont_target = self.pc();
                if inclusive {
                    // Stop before incrementing when counter == limit (prevents i64::MAX wrap).
                    let at_end = self.binary("==", counter, limit, items.span)?;
                    let done_branch = self.pc();
                    self.emit(Op::Branch(at_end.id, true, 0));
                    self.emit(Op::IncI64(counter.id));
                    self.emit(Op::Jump(start, e.span));
                    self.patch(done_branch);
                } else {
                    self.emit(Op::IncI64(counter.id));
                    self.emit(Op::Jump(start, e.span));
                }
                self.patch(branch);
                let ctx = self.loops.pop().unwrap();
                let end_pc = self.pc();
                for b in ctx.breaks {
                    self.patch_to(b, end_pc);
                }
                for c in ctx.continues {
                    self.patch_to(c, cont_target);
                }
                self.end_loops(1);
            }
            // `loop` in statement position is `while true` (ADR 0236).
            While(c, s, body)
                if matches!(s.form, LoopForm::Ordinary | LoopForm::Loop)
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let probe = self.loop_start(e.span, "while");
                let loop_local_depth = self.locals.len();
                self.loops.push(LoopCtx {
                    label: s.label.as_ref().map(|l| l.text.clone()),
                    local_depth: loop_local_depth,
                    breaks: vec![],
                    continues: vec![],
                });
                let start = self.pc();
                let branch = self.condition(c)?;
                self.loop_body(probe, body)?;
                self.emit(Op::Jump(start, e.span));
                self.patch(branch);
                let ctx = self.loops.pop().unwrap();
                let end_pc = self.pc();
                for b in ctx.breaks {
                    self.patch_to(b, end_pc);
                }
                for c_pc in ctx.continues {
                    self.patch_to(c_pc, start);
                }
                self.end_loops(1);
            }
            Match(value, arms) => {
                let scrutinee = self.expr(value)?;
                self.arms(scrutinee, arms, Yield::Nothing)?;
            }
            // In an inlined body: the result, then the end of the body.
            Return(Some(v)) if !self.inlines.is_empty() => {
                match self.inlines.last().unwrap().parts {
                    Some(parts) => self.result_into(v, parts)?,
                    None => {
                        let r = self.expr(v)?;
                        self.assign_result(r)?;
                    }
                }
                self.return_inlined(e.span);
            }
            // From the function around the nest: the evaluator evaluates
            // the result with the locals of this point (ADR 0224).
            Return(_) if self.inlines.is_empty() => {
                let locals = self
                    .locals
                    .iter()
                    .map(|(name, reg)| (name.to_string(), *reg))
                    .collect();
                self.emit(Op::Return(self.sites.len()));
                self.sites.push(Site::Expression {
                    span: e.span,
                    locals,
                });
            }
            Lit(Literal::Unit) => {}
            _ => {
                self.expr(e)?;
            }
        }
        // End shared references at the lexical block boundary. Otherwise
        // an expired snapshot could force an unnecessary copy next time.
        while self.locals.len() > depth {
            let (_, r) = self.locals.pop().unwrap();
            self.release(r);
        }
        Some(())
    }
    /// The value an array has now, held for a loop over it, and its length.
    /// The caller ends the snapshot, which rows do not need.
    fn array_snapshot(&mut self, items: &'e Expr) -> Option<(Reg, Reg)> {
        let xs = self.expr(items)?;
        Some(match xs.ty {
            Array(_) => {
                let d = if self.temp(xs) {
                    let key = (false, xs.id);
                    self.temps.retain(|&t| t != key);
                    xs
                } else {
                    let d = self.reg(xs.ty);
                    self.emit(Op::Alias(d.id, xs.id));
                    d
                };
                self.snapshots.push(d);
                let len = self.reg(Scalar(Int));
                self.emit(Op::Len(len.id, d.id));
                (d, len)
            }
            Rows(_) => {
                let len = self.reg(Scalar(Int));
                self.emit(Op::RowsLen(len.id, xs.id));
                (xs, len)
            }
            // The array value as the loop started (ADR 0236).
            Val(id) if matches!(self.shapes[id as usize], Shape::List(_)) => {
                let d = if self.temp(xs) {
                    let key = (true, xs.id);
                    self.temps.retain(|&t| t != key);
                    xs
                } else {
                    let d = self.reg(xs.ty);
                    self.assign(d, xs)?;
                    d
                };
                self.snapshots.push(d);
                let len = self.reg(Scalar(Int));
                self.emit(Op::LenV(len.id as u32, d.id as u32));
                (d, len)
            }
            _ => return self.type_reject(),
        })
    }
    /// `for x in xs` over a numeric array (or the rows of a matrix): an
    /// index loop over a snapshot of `xs`, as the evaluator iterates the
    /// value `xs` had when the loop started.
    fn each(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        items: &'e Expr,
        label: Option<&Name>,
        body: &'e Expr,
        span: Span,
    ) -> Option<()> {
        let probe = self.loop_start(span, "for");
        // `for c in s.chars()` walks a String's UTF-8 directly in registers (#268).
        if let ExprKind::Method(s_expr, m, m_args) = &items.kind
            && m.text == "chars"
            && m_args.is_empty()
            && !self.rewritten(items)
            && !self.globals.identities.contains_key(&m.span)
            && !self
                .globals
                .methods
                .values()
                .any(|ms| ms.contains_key("chars"))
            && matches!(&p.kind, PatKind::Bind(_) | PatKind::Wild)
        {
            let s_reg = self.expr(s_expr)?;
            if let Val(id) = s_reg.ty
                && self.shapes[id as usize] == Shape::Str
            {
                let snap = if self.temp(s_reg) {
                    let key = (matches!(s_reg.ty, Val(_)), s_reg.id);
                    self.temps.retain(|&t| t != key);
                    s_reg
                } else {
                    let d = self.reg(s_reg.ty);
                    self.assign(d, s_reg)?;
                    d
                };
                self.snapshots.push(snap);
                let zero = self.constant(Int, 0);
                let off = self.reg(Scalar(Int));
                self.emit(Op::Copy(off.id, zero.id));
                let ch = self.reg(Scalar(Kind::Char));
                let start = self.pc();
                let next_op = self.pc();
                self.emit(Op::StrNextChar(
                    ch.id as u32,
                    off.id as u32,
                    snap.id as u32,
                    0,
                ));
                let depth = self.locals.len();
                if let PatKind::Bind(n) = &p.kind {
                    self.bind_local((&n.text, ch));
                }
                self.loops.push(LoopCtx {
                    label: label.map(|l| l.text.clone()),
                    local_depth: self.locals.len(),
                    breaks: vec![],
                    continues: vec![],
                });
                self.loop_body(probe, body)?;
                while self.locals.len() > depth {
                    let (_, r) = self.locals.pop().unwrap();
                    self.release(r);
                }
                self.emit(Op::Jump(start, span));
                let ctx = self.loops.pop().unwrap();
                let end_pc = self.pc();
                self.patch_to(next_op, end_pc);
                for b in ctx.breaks {
                    self.patch_to(b, end_pc);
                }
                for c_pc in ctx.continues {
                    self.patch_to(c_pc, start);
                }
                self.end_loops(1);
                self.snapshots.pop();
                self.release(snap);
                return Some(());
            }
            return self.type_reject();
        }
        if self.is_sequence(items) {
            return self.sequence_loop(p, items, label, body, span, probe);
        }
        let (snapshot, len) = self.array_snapshot(items)?;
        let zero = self.constant(Int, 0);
        let counter = self.reg(Scalar(Int));
        self.emit(Op::Copy(counter.id, zero.id));
        let start = self.pc();
        let test = self.binary("<", counter, len, items.span)?;
        let branch = self.pc();
        self.emit(Op::Branch(test.id, false, 0));
        let item = self.load(snapshot, counter, items.span)?;
        let depth = self.locals.len();
        match &p.kind {
            PatKind::Bind(n) => self.bind_local((&n.text, item)),
            PatKind::Wild => {}
            // A tuple or record taken apart (ADR 0236).
            _ => {
                let mut next = vec![];
                self.val_pattern(p, item, &mut next)?;
                if !next.is_empty() {
                    return None;
                }
            }
        }
        self.loops.push(LoopCtx {
            label: label.map(|l| l.text.clone()),
            local_depth: self.locals.len(),
            breaks: vec![],
            continues: vec![],
        });
        self.loop_body(probe, body)?;
        let ctx = self.loops.pop().unwrap();
        let next = self.pc();
        self.emit(Op::IncI64(counter.id));
        self.emit(Op::Jump(start, span));
        self.patch(branch);
        let end = self.pc();
        for b in ctx.breaks {
            self.patch_to(b, end);
        }
        for c in ctx.continues {
            self.patch_to(c, next);
        }
        self.end_loops(1);
        // The loop variable and the snapshot end with the loop.
        self.locals.truncate(depth);
        self.release(item);
        if matches!(snapshot.ty, Array(_) | Val(_)) {
            self.snapshots.pop();
            self.release(snapshot);
        }
        Some(())
    }
    /// The arms of a `match` on a scalar. Each arm tests its pattern and
    /// guard in order; the first that holds runs its body, which yields
    /// the value of the match into `result` in expression position.
    fn arms(
        &mut self,
        scrutinee: Reg,
        arms: &'e [shiki_syntax::Arm],
        mut result: Yield,
    ) -> Option<()> {
        if !matches!(scrutinee.ty, Scalar(_) | Val(_)) {
            return self.type_reject();
        }
        let mut ends = vec![];
        for arm in arms {
            let depth = self.locals.len();
            let mut next = vec![];
            self.val_pattern(&arm.pattern, scrutinee, &mut next)?;
            if let Some(guard) = &arm.guard {
                next.push(self.condition(guard)?);
            }
            match &mut result {
                Yield::Nothing => self.statement_expr(&arm.body)?,
                Yield::Parts(to) => self.result_into(&arm.body, *to)?,
                Yield::Value(slot) => {
                    let r = self.expr(&arm.body)?;
                    let d = match slot {
                        Some(d) => {
                            // `None` in an earlier arm takes the type of a
                            // later option.
                            d.ty = self.join(d.ty, r.ty).unwrap_or(d.ty);
                            *d
                        }
                        None => *slot.insert(self.fresh(r.ty)),
                    };
                    self.assign_move(d, r)?;
                }
            }
            while self.locals.len() > depth {
                let (_, r) = self.locals.pop().unwrap();
                self.release(r);
            }
            ends.push(self.pc());
            self.emit(Op::Jump(0, arm.body.span));
            for at in next {
                self.patch(at);
            }
        }
        for at in ends {
            self.patch(at);
        }
        self.done(scrutinee);
        Some(())
    }
    /// The test of a pattern on a scalar of `kind`: `None` when it always
    /// matches. A binding copies the scrutinee, which the arm may assign.
    fn pattern(
        &mut self,
        p: &'e shiki_syntax::Pattern,
        scrutinee: Reg,
        kind: Kind,
    ) -> Option<Option<Reg>> {
        let literal = |l: &Literal| match (kind, l) {
            (Int, Literal::Int(n)) => Some(*n as u64),
            (Kind::Char, Literal::Char(c)) => Some(u64::from(*c as u32)),
            (Bool, Literal::Bool(b)) => Some(u64::from(*b)),
            _ => None,
        };
        Some(match &p.kind {
            PatKind::Wild => None,
            PatKind::Bind(n) => {
                if n.text != "_" {
                    let d = self.reg(scrutinee.ty);
                    self.assign(d, scrutinee)?;
                    self.locals.push((&n.text, d));
                }
                None
            }
            PatKind::At(n, inner) => {
                let test = self.pattern(inner, scrutinee, kind)?;
                let d = self.reg(scrutinee.ty);
                self.assign(d, scrutinee)?;
                self.locals.push((&n.text, d));
                test
            }
            PatKind::Lit(l) => {
                if self.literals.contains_key(&p.span) {
                    return None;
                }
                let c = self.constant(kind, literal(l)?);
                Some(self.binary("==", scrutinee, c, p.span)?)
            }
            PatKind::Range(..) => {
                let (lo, hi, inclusive) = p.kind.range()?;
                if kind == Bool {
                    return None;
                }
                let lo = self.constant(kind, literal(lo)?);
                let hi = self.constant(kind, literal(hi)?);
                let above = self.integer_compare(">=", scrutinee, lo);
                let below = self.integer_compare(if inclusive { "<=" } else { "<" }, scrutinee, hi);
                let d = self.reg(Scalar(Bool));
                self.emit(Op::BitAnd(d.id, above.id, below.id));
                Some(d)
            }
            // Alternatives that bind nothing: any of their tests.
            PatKind::Or(alternatives) => {
                let mut test: Option<Reg> = None;
                for alternative in alternatives {
                    if !alternative.bindings().is_empty() {
                        return None;
                    }
                    let Some(t) = self.pattern(alternative, scrutinee, kind)? else {
                        return Some(None);
                    };
                    test = Some(match test {
                        None => t,
                        Some(previous) => {
                            let d = self.reg(Scalar(Bool));
                            self.emit(Op::BitOr(d.id, previous.id, t.id));
                            d
                        }
                    });
                }
                test
            }
            _ => return None,
        })
    }
    /// An order comparison of Int or Char words, which compare as Int.
    fn integer_compare(&mut self, op: &str, x: Reg, y: Reg) -> Reg {
        let d = self.reg(Scalar(Bool));
        self.emit(match op {
            "<" => Op::LtI64(d.id, x.id, y.id),
            "<=" => Op::LeI64(d.id, x.id, y.id),
            ">" => Op::GtI64(d.id, x.id, y.id),
            _ => Op::GeI64(d.id, x.id, y.id),
        });
        d
    }
    fn condition(&mut self, c: &'e Expr) -> Option<usize> {
        let r = self.expr(c)?;
        if r.ty != Scalar(Bool) {
            return self.type_reject();
        }
        let pc = self.pc();
        self.emit(Op::Branch(r.id, false, 0));
        Some(pc)
    }
    // Expression operands are pure; no assignments, blocks or callbacks.
    fn expr(&mut self, e: &'e Expr) -> Option<Reg> {
        if self.rewritten(e) {
            return self.ord_clamp(e);
        }
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    /// `x.clamp(low, high)` of Ints, which the checker elaborates to the
    /// hook of `Ord` (ADR 0104): the built-in hook, unless the program
    /// has a method of that name for Int or for every type (#225).
    fn ord_clamp(&mut self, e: &'e Expr) -> Option<Reg> {
        let globals = self.globals;
        let replacement = globals.rewrites.get(&(std::ptr::from_ref(e) as usize))?;
        let ExprKind::Method(x, n, args) = &replacement.kind else {
            return None;
        };
        if n.text != "@clamp"
            || args.len() != 2
            || self.rewritten(replacement)
            || globals.identities.contains_key(&n.span)
            || ["Int", "*"].into_iter().any(|owner| {
                globals
                    .methods
                    .get(owner)
                    .is_some_and(|methods| methods.contains_key("@clamp"))
            })
        {
            return None;
        }
        self.method(replacement, x, n, args)
    }
    /// The parser lowers range indexing to slice(lo, hi).expect(message).
    /// Only fuse the literal message emitted by the parser.
    fn range_parts(&self, e: &'e Expr) -> Option<(&'e Expr, &'e [Expr])> {
        use ExprKind::*;
        if let Method(inner, expect, args) = &e.kind
            && expect.text == "expect"
            && let [msg] = &args[..]
            && matches!(&msg.kind, Lit(Literal::String(s)) if s.as_str() == "slice range out of bounds")
            && let Method(base, slice, bounds) = &inner.kind
            && slice.text == "slice"
            && bounds.len() == 2
            && !self.rewritten(e)
            && !self.rewritten(inner)
        {
            Some((base, bounds))
        } else {
            None
        }
    }

    fn packed_input(&mut self, e: &'e Expr) -> Option<(Reg, Option<(usize, usize)>)> {
        let Some((base, bounds)) = self.range_parts(e) else {
            return Some((self.expr(e)?, None));
        };
        // A bound can read the receiver before its last use moves it.
        let regs = self.method_operands(base, bounds)?;
        let &[xs, lo, hi] = regs.as_slice() else {
            return None;
        };
        if lo.ty != Scalar(Int) || hi.ty != Scalar(Int) {
            return self.type_reject();
        }
        Some((xs, Some((lo.id, hi.id))))
    }

    fn range_op(&mut self, e: &'e Expr, length_only: bool) -> Option<Reg> {
        let (xs, bounds) = self.packed_input(e)?;
        let Array(_) = xs.ty else {
            return self.type_reject();
        };
        let d = self.fresh(if length_only { Scalar(Int) } else { xs.ty });
        let dest = if length_only {
            RangeDest::Length(d.id)
        } else {
            RangeDest::Array(d.id)
        };
        self.emit_range(xs, bounds, e.span, dest);
        Some(d)
    }

    fn emit_range(&mut self, xs: Reg, bounds: Option<(usize, usize)>, span: Span, dest: RangeDest) {
        self.emit(Op::Range(self.tables.ranges.len()));
        self.tables.ranges.push(PackedRange {
            source: xs.id,
            bounds,
            span,
            dest,
        });
        self.done(xs);
    }

    /// `e?`: the payload of `Some` or `Ok`, or a return of the `None` or
    /// `Err` from the function around it: the loop's, or the inlined one.
    fn try_value(&mut self, e: &'e Expr) -> Option<Reg> {
        if self.inlines.is_empty()
            && let ExprKind::Call(name, args) = &e.kind
            && matches!(
                name.text.as_str(),
                "Bytes.from_utf8" | "std::bytes::from_utf8"
            )
            && args.len() == 1
            && !self.rewritten(e)
            && !self.bound(&name.text)
        {
            return self.try_utf8(e);
        }
        match self.apart(e)? {
            Inlined::Parts(parts) => {
                let success = self.pc();
                self.emit(Op::Branch(parts.success.id, true, 0));
                self.fail(parts.failure, e.span)?;
                self.patch(success);
                Some(parts.payload)
            }
            Inlined::Value(r) => {
                let (tag, payload, _) = self.payload(r)?;
                let test = self.tag_is(r, tag);
                let success = self.pc();
                self.emit(Op::Branch(test.id, true, 0));
                self.fail(r, e.span)?;
                self.patch(success);
                // Only a failure was seen: the type of the payload is not
                // known.
                if payload == Val(NEVER) {
                    return self.type_reject();
                }
                let d = self.fresh(payload);
                let slot = self.slot(d)?;
                self.emit(Op::Payload(slot, r.id as u32, 0));
                self.done(r);
                Some(d)
            }
        }
    }

    /// Return the `None` or `Err` in `r` from the function around a `?`.
    fn fail(&mut self, r: Reg, span: Span) -> Option<()> {
        if self.inlines.is_empty() {
            let site = if self.temp(r) {
                r
            } else {
                let d = self.reg(r.ty);
                self.emit(Op::CopyV(d.id as u32, r.id as u32));
                d
            };
            self.emit(Op::Return(self.sites.len()));
            self.sites.push(Site::Propagate(site.id));
            return Some(());
        }
        // It has no payload of the success's type, so it is also a value of
        // the result of the function.
        let (_, _, failure) = self.payload(r)?;
        let failed = Reg {
            ty: self.shape(failure),
            id: r.id,
        };
        match self.inlines.last().unwrap().parts {
            Some(parts) => {
                self.assign_move(parts.failure, failed)?;
                self.succeed(parts, false)?;
            }
            None => self.assign_result(failed)?,
        }
        self.return_inlined(span);
        Some(())
    }

    /// The tag of an option's or result's success, the type of its payload
    /// and the shape of its failure alone.
    fn payload(&mut self, r: Reg) -> Option<(&'static str, Type, Shape)> {
        let Val(id) = r.ty else {
            return self.type_reject();
        };
        match self.shapes[id as usize] {
            Shape::Option(t) => Some(("Some", t, Shape::Option(Val(NEVER)))),
            Shape::Result(t, err) => Some(("Ok", t, Shape::Result(Val(NEVER), err))),
            _ => self.type_reject(),
        }
    }

    /// The result of an inlined body that keeps it whole.
    fn assign_result(&mut self, r: Reg) -> Option<()> {
        let d = match self.inlines.last().unwrap().result {
            Some(d) => d,
            None => {
                let d = self.fresh(r.ty);
                self.inlines.last_mut().unwrap().result = Some(d);
                d
            }
        };
        self.assign_move(d, r)
    }

    /// Leave an inlined body whose result is assigned.
    fn return_inlined(&mut self, span: Span) {
        let inline = self.inlines.last().unwrap();
        let snapshots = inline.snapshots;
        self.release_since(inline.body);
        for i in snapshots..self.snapshots.len() {
            let r = self.snapshots[i];
            self.release(r);
        }
        self.end_loops(self.loops.len());
        let j = self.pc();
        self.emit(Op::Jump(0, span));
        self.inlines.last_mut().unwrap().returns.push(j);
    }

    /// `o.unwrap_or(d)` of an option or result. The default is evaluated
    /// whether it is used or not.
    fn unwrap_or(&mut self, r: Reg, default: Reg) -> Option<Reg> {
        let (tag, payload, _) = self.payload(r)?;
        let ty = match payload {
            // Only `None` was seen where the type is not known.
            Val(NEVER) => default.ty,
            t if self.join(t, default.ty) == Some(t) => t,
            _ => return self.type_reject(),
        };
        let d = self.fresh(ty);
        self.assign_move(d, default)?;
        if payload != Val(NEVER) {
            let test = self.tag_is(r, tag);
            let other = self.pc();
            self.emit(Op::Branch(test.id, false, 0));
            let slot = self.slot(d)?;
            self.emit(Op::Payload(slot, r.id as u32, 0));
            self.patch(other);
        }
        self.done(r);
        Some(d)
    }

    /// `f(x).unwrap_or(d)` of a call that is inlined.
    fn call_or(&mut self, call: &'e Expr, default: &'e Expr) -> Option<Reg> {
        match self.apart(call)? {
            Inlined::Value(r) => {
                let mark = self.pending.len();
                self.hold(r);
                let default = self.expr(default)?;
                self.pending.truncate(mark);
                self.unwrap_or(r, default)
            }
            Inlined::Parts(parts) => {
                let default = self.expr(default)?;
                let d = self.fresh(parts.payload.ty);
                self.assign_move(d, default)?;
                let other = self.pc();
                self.emit(Op::Branch(parts.success.id, false, 0));
                self.assign_move(d, parts.payload)?;
                self.patch(other);
                // An `Err` would share its value until the next call.
                self.done(parts.failure);
                Some(d)
            }
        }
    }

    /// `xs.get(i).unwrap_or(d)` of a packed array, without the option.
    fn get_or(&mut self, xs: &'e Expr, i: &'e Expr, default: &'e Expr, span: Span) -> Option<Reg> {
        let regs = self.method_operands(xs, std::slice::from_ref(i))?;
        let (xs, i) = (regs[0], regs[1]);
        let Array(kind) = xs.ty else {
            let option = self.get(xs, i, span)?;
            let default = self.expr(default)?;
            return self.unwrap_or(option, default);
        };
        if i.ty != Scalar(Int) {
            return self.type_reject();
        }
        let [found, item] = [self.reg(Scalar(Bool)), self.reg(Scalar(kind))];
        self.emit(Op::TryLoad(found.id, item.id, xs.id, i.id));
        self.done(xs);
        let default = self.expr(default)?;
        if default.ty != item.ty {
            return self.type_reject();
        }
        let d = self.reg(item.ty);
        self.emit(Op::Copy(d.id, default.id));
        let other = self.pc();
        self.emit(Op::Branch(found.id, false, 0));
        self.emit(Op::Copy(d.id, item.id));
        self.patch(other);
        Some(d)
    }

    /// `xs.get(i)` of an array, or `m.get(key)` of a map.
    fn get(&mut self, xs: Reg, i: Reg, span: Span) -> Option<Reg> {
        if let Val(id) = xs.ty
            && let Shape::StringMap(t) = self.shapes[id as usize]
        {
            if !matches!(i.ty, Val(k) if self.shapes[k as usize] == Shape::Str) {
                return self.type_reject();
            }
            let ty = self.shape(Shape::Option(t));
            let d = self.fresh(ty);
            self.emit(Op::MapGet(d.id as u32, xs.id as u32, i.id as u32, span));
            self.done(xs);
            self.done(i);
            return Some(d);
        }
        let Array(kind) = xs.ty else {
            return self.type_reject();
        };
        if i.ty != Scalar(Int) {
            return self.type_reject();
        }
        let [found, item] = [self.reg(Scalar(Bool)), self.reg(Scalar(kind))];
        self.emit(Op::TryLoad(found.id, item.id, xs.id, i.id));
        self.done(xs);
        let ty = self.shape(Shape::Option(item.ty));
        let none = self.reg(ty);
        self.frame.vals[none.id] = Value::variant("None", vec![], span).ok()?;
        self.borrow(none);
        let slot = self.slot(item)?;
        let missing = self.pc();
        self.emit(Op::Branch(found.id, false, 0));
        let tag = crate::value::Tag::from_static("Some");
        let d = self.make(ty, Make::Variant(tag, vec![(slot, false)]), span)?;
        let end = self.pc();
        self.emit(Op::Jump(0, span));
        self.patch(missing);
        self.emit(Op::CopyV(d.id as u32, none.id as u32));
        self.patch(end);
        Some(d)
    }

    /// A `from_utf8` whose error exits the function around the loop.
    fn try_utf8(&mut self, call: &'e Expr) -> Option<Reg> {
        use ExprKind::*;
        let Call(name, args) = &call.kind else {
            return None;
        };
        let [arg] = &args[..] else { return None };
        match name.text.as_str() {
            "Bytes.from_utf8" => self.unbind(&name.text),
            "std::bytes::from_utf8" => {
                let Callee::Function(None, sig) = self.callee(name)? else {
                    return None;
                };
                let f = sig.function;
                let Block(stmts, Some(body)) = &f.body.kind else {
                    return None;
                };
                let Call(builtin, args) = &body.kind else {
                    return None;
                };
                if !stmts.is_empty()
                    || f.params.len() != 1
                    || builtin.text != "Bytes.from_utf8"
                    || !matches!(&args[..], [Expr {kind: Var(v), ..}] if v.text == f.params[0].0.text)
                    || self.rewritten(body)
                {
                    return None;
                }
                self.calls = self.calls.max(1);
                self.count_call(&f.name);
            }
            _ => return None,
        }
        let (xs, bounds) = self.packed_input(arg)?;
        if xs.ty != Type::Array(Int) {
            return self.type_reject();
        }
        let ty = self.shape(Shape::Str);
        let d = self.fresh(ty);
        let site = self.sites.len();
        self.sites.push(Site::Propagate(d.id));
        self.emit_range(xs, bounds, arg.span, RangeDest::Utf8(d.id, site));
        Some(d)
    }

    fn expression(&mut self, e: &'e Expr) -> Option<Reg> {
        use ExprKind::*;
        match &e.kind {
            Lit(l) => {
                if let Some(&width) = self.literals.get(&e.span) {
                    // An integer literal of a fixed width.
                    let value = Value::Lit(l.clone());
                    return self.width_constant(&value, width);
                }
                if let Literal::Fixed(_) | Literal::Narrow(..) = l {
                    return self.number_constant(&Value::Lit(l.clone()));
                }
                if let Literal::String(text) = l {
                    let ty = self.shape(Shape::Str);
                    let r = self.reg(ty);
                    self.frame.vals[r.id] = Value::Lit(Literal::String(text.clone()));
                    self.borrow(r);
                    return Some(r);
                }
                let (k, w) = Kind::scalar(&Value::Lit(l.clone()))?;
                Some(self.constant(k, w))
            }
            Var(n) => {
                let r = self.lookup(n)?;
                // The last use of a local moves its value (ADR 0105).
                if matches!(r.ty, Val(_) | Type::Array(_))
                    && self.moves(n)
                    && !self.is_borrowed(r)
                    && !self.is_pending(r)
                {
                    let d = self.fresh(r.ty);
                    self.emit(match r.ty {
                        Val(_) => Op::TakeV(d.id as u32, r.id as u32),
                        Type::Array(_) => Op::TakeArr(d.id, r.id),
                        _ => unreachable!(),
                    });
                    return Some(d);
                }
                Some(r)
            }
            Array(_) if self.constant_arrays.contains(&e.span) => self.constant_array(e),
            Field(base, field) => {
                if let Some(r) = self.path_read(e) {
                    return r;
                }
                if let Var(n) = &base.kind
                    && self.columnar(&n.text)
                {
                    return self.column(n, field);
                }
                // As the evaluator reads `p.f`: moving the record at its
                // last use, or the field at the field's (ADR 0228).
                let (b, access) = match &base.kind {
                    Var(n) => {
                        let r = self.lookup(n)?;
                        let access =
                            if !matches!(r.ty, Val(_)) || self.is_borrowed(r) || self.is_pending(r)
                            {
                                Access::Copy
                            } else if self.moves(n) {
                                Access::Into
                            } else if self.field_moves(n) {
                                Access::Take
                            } else {
                                Access::Copy
                            };
                        (r, access)
                    }
                    _ => {
                        let r = self.expr(base)?;
                        // `xs[i].f` reads the field of the element in place.
                        if let Some(d) = self.load_field(r, &field.text) {
                            return d;
                        }
                        (
                            r,
                            if self.temp(r) {
                                Access::Into
                            } else {
                                Access::Copy
                            },
                        )
                    }
                };
                self.field(b, &field.text, access)
            }
            Call(n, args) => match self.constructor(n) {
                Some(tag) => self.make_variant(tag, args, e.span),
                None if args.len() == 2
                    && self.globals.complex_constructor(&n.text)
                    && !self.bound(&n.text) =>
                {
                    self.unbind(&n.text);
                    self.complex(args)
                }
                None => self.inline(n, args, e.span, false).map(Inlined::value),
            },
            Struct(name, fields) => self.make_record(name, fields, e.span),
            Construct(spec, x, false) => self.quantity(spec, x),
            Block(stmts, Some(tail)) => self.block(stmts, tail, true),
            Index(xs, index) => {
                if let Some(r) = self.cell_read(e) {
                    return r;
                }
                if let Some(r) = self.path_read(e) {
                    return r;
                }
                // The move analysis reads a variable after its index when
                // the index cannot rebind it, as in xs[xs.len() - 1].
                let (a, i) = if crate::uniqueness::late_base(xs, index) {
                    let i = self.expr(index)?;
                    (self.expr(xs)?, i)
                } else {
                    let mark = self.pending.len();
                    let a = self.expr(xs)?;
                    self.hold(a);
                    let i = self.expr(index)?;
                    self.pending.truncate(mark);
                    (a, i)
                };
                let d = self.load(a, i, index.span)?;
                self.done(a);
                Some(d)
            }
            If(c, yes, Some(no)) => {
                let is_ret = |ex: &Expr| match &ex.kind {
                    Return(_) => true,
                    Block(stmts, Some(tail)) if stmts.is_empty() => matches!(tail.kind, Return(_)),
                    _ => false,
                };
                let branch = self.condition(c)?;
                if is_ret(no) {
                    let a = self.expr(yes)?;
                    let d = self.fresh(a.ty);
                    self.assign_move(d, a)?;
                    let j = self.pc();
                    self.emit(Op::Jump(0, e.span));
                    self.patch(branch);
                    self.control(no)?;
                    self.patch(j);
                    return Some(d);
                }
                if is_ret(yes) {
                    self.control(yes)?;
                    let j = self.pc();
                    self.emit(Op::Jump(0, e.span));
                    self.patch(branch);
                    let b = self.expr(no)?;
                    let d = self.fresh(b.ty);
                    self.assign_move(d, b)?;
                    self.patch(j);
                    return Some(d);
                }
                let a = self.expr(yes)?;
                let mut d = self.fresh(a.ty);
                self.assign_move(d, a)?;
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.patch(branch);
                let b = self.expr(no)?;
                // `None` in one branch takes the type of the other's option.
                d.ty = self.join(d.ty, b.ty).unwrap_or(d.ty);
                self.assign_move(d, b)?;
                self.patch(j);
                Some(d)
            }
            Binary(op, x, y) if matches!(op.as_str(), "&&" | "||") => {
                let d = self.snapshot(x)?;
                if d.ty != Scalar(Bool) {
                    return self.type_reject();
                }
                let pc = self.pc();
                self.emit(Op::Branch(d.id, op == "||", 0));
                let s = self.expr(y)?;
                self.assign(d, s)?;
                self.patch(pc);
                Some(d)
            }
            Binary(op, x, y) => {
                let mark = self.pending.len();
                let l = self.expr(x)?;
                self.hold(l);
                let r = self.expr(y)?;
                self.pending.truncate(mark);
                self.binary(op, l, r, e.span)
            }
            Match(value, arms) => {
                let scrutinee = self.expr(value)?;
                let mut result = None;
                self.arms(scrutinee, arms, Yield::Value(&mut result))?;
                result
            }
            Try(call) => self.try_value(call),
            Method(x, n, args)
                if n.text == "len" && args.is_empty() && self.range_parts(x).is_some() =>
            {
                self.range_op(x, true)
            }
            Method(..) if self.range_parts(e).is_some() => self.range_op(e, false),
            // `String.get(i).unwrap()` returns a Char directly (#268).
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "unwrap"
                    && let Method(y, m, inner) = &x.kind
                    && m.text == "get"
                    && inner.len() == 1
                    && !self.rewritten(x)
                    && !self.globals.identities.contains_key(&n.span)
                    && !self.globals.identities.contains_key(&m.span) =>
            {
                let mark = self.pending.len();
                let s = self.expr(y)?;
                if !matches!(s.ty, Val(id) if self.shapes[id as usize] == Shape::Str) {
                    self.pending.truncate(mark);
                    return self.type_reject();
                }
                self.hold(s);
                let idx = self.expr(&inner[0])?;
                self.pending.truncate(mark);
                if idx.ty != Scalar(Int) {
                    return self.type_reject();
                }
                let d = self.reg(Scalar(Kind::Char));
                self.emit(Op::StrGetUnwrap(
                    d.id as u32,
                    s.id as u32,
                    idx.id as u32,
                    e.span,
                ));
                self.done(s);
                Some(d)
            }
            // `F64.to_int()` is `None` out of the range of Int, where
            // `unwrap` traps, and so are the conversions of integers.
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "unwrap"
                    && let Method(y, m, inner) = &x.kind
                    && inner.is_empty()
                    && let Some(to) = number::conversion(&m.text)
                    && self.built_in(n)
                    && self.built_in(m)
                    && !self.rewritten(x) =>
            {
                let y = self.expr(y)?;
                self.conversion(y, to, e.span)
            }
            Method(x, n, args)
                if let [default] = &args[..]
                    && n.text == "unwrap_or"
                    && let Method(xs, m, inner) = &x.kind
                    && m.text == "get"
                    && let [i] = &inner[..]
                    && self.built_in(n)
                    && self.built_in(m)
                    && !self.rewritten(x) =>
            {
                self.get_or(xs, i, default, x.span)
            }
            Method(x, n, args)
                if let [default] = &args[..]
                    && n.text == "unwrap_or"
                    && matches!(x.kind, Call(..))
                    && self.built_in(n) =>
            {
                self.call_or(x, default)
            }
            Method(x, n, args) => self.method(e, x, n, args),
            Unary(op, x) => {
                let x = self.expr(x)?;
                match (x.ty, op.as_str()) {
                    (Scalar(Float), "-") => self.un_f64(x, Op::NegF64),
                    (Scalar(Bool), "!") => {
                        let d = self.reg(Scalar(Bool));
                        self.emit(Op::NotBool(d.id, x.id));
                        Some(d)
                    }
                    (Scalar(Int), "-") => {
                        let zero = self.constant(Int, 0);
                        self.binary("-", zero, x, e.span)
                    }
                    (Scalar(Int), "~") => {
                        let ones = self.constant(Int, u64::MAX);
                        self.binary("^", x, ones, e.span)
                    }
                    (ty, op) if ty.is_number() => self.number_unary(op, x, e.span),
                    _ => self.type_reject(),
                }
            }
            _ => None,
        }
    }
    /// Whether a method call is not one of the program's for every type.
    fn built_in(&self, n: &Name) -> bool {
        !self.globals.identities.contains_key(&n.span)
            && !self
                .globals
                .methods
                .get("*")
                .is_some_and(|methods| methods.contains_key(&n.text))
    }
    /// The receiver is evaluated first, except at its last use when
    /// the arguments come first, as in the evaluator (ADR 0105).
    fn method_operands(&mut self, x: &'e Expr, args: &'e [Expr]) -> Option<Vec<Reg>> {
        let late = matches!(&x.kind, ExprKind::Var(v) if self.moves(v))
            && crate::uniqueness::late_receiver(x, args);
        let mark = self.pending.len();
        let mut regs = Vec::with_capacity(args.len() + 1);
        if !late {
            let r = self.expr(x)?;
            self.hold(r);
            regs.push(r);
        }
        for arg in args {
            let r = self.expr(arg)?;
            self.hold(r);
            regs.push(r);
        }
        if late {
            regs.insert(0, self.expr(x)?);
        }
        self.pending.truncate(mark);
        Some(regs)
    }

    /// A source method inlined with the receiver as `self` (ADR 0236),
    /// or a built-in method.
    fn method(&mut self, e: &'e Expr, x: &'e Expr, n: &'e Name, args: &'e [Expr]) -> Option<Reg> {
        let regs = self.method_operands(x, args)?;
        let receiver = regs[0];
        if let Val(id) = receiver.ty {
            if n.text.starts_with('@') || crate::hooks::qualified(&n.text) {
                return None;
            }
            match self.shapes[id as usize].clone() {
                Shape::Record(owner) | Shape::Enum(owner) => {
                    let sig = self.method_sig(&owner, &n.text)?;
                    if self.inlines.len() >= INLINE_DEPTH {
                        self.uninlined = true;
                        return self.type_reject();
                    }
                    let frame_name = format!(
                        "{}.{}",
                        crate::types::display_name(&owner),
                        crate::types::display_name(&sig.function.name.text)
                    );
                    return self
                        .inline_body(
                            Callee::Function(None, sig),
                            regs,
                            Some((frame_name, e.span)),
                            false,
                        )
                        .map(Inlined::value);
                }
                Shape::Str if args.is_empty() && matches!(n.text.as_str(), "len" | "byte_len") => {
                    let len = self.reg(Scalar(Int));
                    self.emit(Op::StrLen(
                        len.id as u32,
                        receiver.id as u32,
                        n.text == "byte_len",
                    ));
                    self.done(receiver);
                    return Some(len);
                }
                Shape::StringMap(_) if n.text == "get" && args.len() == 1 => {
                    return self.get(receiver, regs[1], e.span);
                }
                Shape::Option(_) | Shape::Result(..)
                    if n.text == "unwrap_or" && args.len() == 1 && self.built_in(n) =>
                {
                    return self.unwrap_or(receiver, regs[1]);
                }
                Shape::List(_) | Shape::Slice(_)
                    if args.is_empty() && matches!(n.text.as_str(), "len" | "is_empty") =>
                {
                    let len = self.reg(Scalar(Int));
                    self.emit(Op::LenV(len.id as u32, receiver.id as u32));
                    self.done(receiver);
                    if n.text == "len" {
                        return Some(len);
                    }
                    let zero = self.constant(Int, 0);
                    return self.binary("==", len, zero, e.span);
                }
                _ => {
                    if !self.captures.is_empty() {
                        self.dynamic_reject = true;
                    }
                    return None;
                }
            }
        }
        if receiver.ty.is_number() {
            return match self.number_method(&regs, &n.text, e.span) {
                Some(r) => Some(r),
                None => self.type_reject(),
            };
        }
        match regs[..] {
            [x] => self.unary_method(e, x, n),
            [x, i] if matches!(x.ty, Array(_)) && n.text == "get" && self.built_in(n) => {
                self.get(x, i, e.span)
            }
            [x, y] => self.binary_method(e, x, y, n),
            [x, low, high]
                if n.text == "view"
                    && let Array(k) = x.ty
                    && low.ty == Scalar(Int)
                    && high.ty == Scalar(Int) =>
            {
                let ty = self.shape(Shape::Slice(k));
                let d = self.fresh(ty);
                self.emit(Op::View(
                    d.id as u32,
                    x.id as u32,
                    low.id as u32,
                    high.id as u32,
                    e.span,
                ));
                self.done(x);
                Some(d)
            }
            [x, low, high]
                if (x.ty, low.ty, high.ty) == (Scalar(Int), Scalar(Int), Scalar(Int))
                    && n.text == "@clamp" =>
            {
                let d = self.reg(Scalar(Int));
                self.emit(Op::ClampI64(
                    d.id as u32,
                    x.id as u32,
                    low.id as u32,
                    high.id as u32,
                    e.span,
                ));
                Some(d)
            }
            [x, y, z]
                if [x, y, z].iter().all(|r| r.ty == Scalar(Float))
                    && matches!(n.text.as_str(), "mul_add" | "clamp") =>
            {
                let d = self.reg(Scalar(Float));
                let [to, x, y, z] = [d, x, y, z].map(|r| r.id as u32);
                self.emit(if n.text == "clamp" {
                    Op::ClampF64(to, x, y, z, e.span)
                } else {
                    Op::MulAddF64(to, x, y, z)
                });
                Some(d)
            }
            _ => {
                if !self.captures.is_empty() {
                    self.dynamic_reject = true;
                }
                None
            }
        }
    }
    fn unary_method(&mut self, e: &'e Expr, x: Reg, n: &'e Name) -> Option<Reg> {
        match (x.ty, n.text.as_str()) {
            (Type::Array(_) | Type::EmptyArray, "len") => {
                let d = self.reg(Scalar(Int));
                self.emit(Op::Len(d.id, x.id));
                self.done(x);
                Some(d)
            }
            (Rows(_), "len") => {
                let d = self.reg(Scalar(Int));
                self.emit(Op::RowsLen(d.id, x.id));
                Some(d)
            }
            (Scalar(Int), "to_f64") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::IntToF64(d.id, x.id));
                Some(d)
            }
            // A Char's word is its code point.
            (Scalar(Kind::Char), "to_int") => {
                let d = self.reg(Scalar(Int));
                self.emit(Op::Copy(d.id, x.id));
                Some(d)
            }
            (Scalar(Kind::Char), "to_string") => {
                let ty = self.shape(Shape::Str);
                let d = self.fresh(ty);
                self.emit(Op::CharToStr(d.id as u32, x.id as u32));
                Some(d)
            }
            (Scalar(Int), "abs") => {
                let d = self.reg(Scalar(Int));
                self.emit(Op::AbsI64(d.id, x.id, e.span));
                Some(d)
            }
            (Scalar(Int), name) if let Some(m) = IntUnary::of(name) => {
                let d = self.reg(Scalar(m.kind()));
                self.emit(Op::IntUn(m, d.id, x.id));
                Some(d)
            }
            (Scalar(Float), "abs") => self.un_f64(x, Op::AbsF64),
            (Scalar(Float), "sqrt") => self.un_f64(x, Op::SqrtF64),
            (Scalar(Float), "sin") => self.un_f64(x, Op::SinF64),
            (Scalar(Float), "cos") => self.un_f64(x, Op::CosF64),
            (Scalar(Float), "exp") => self.un_f64(x, Op::ExpF64),
            (Scalar(Float), "ln") => self.un_f64(x, Op::LnF64),
            (Scalar(Float), "tanh") => self.un_f64(x, Op::TanhF64),
            (Scalar(Float), "floor") => self.un_f64(x, Op::FloorF64),
            (Scalar(Float), "ceil") => self.un_f64(x, Op::CeilF64),
            (Scalar(Float), "round") => self.un_f64(x, Op::RoundF64),
            (Scalar(Float), "trunc") => self.un_f64(x, Op::TruncF64),
            (Scalar(Float), "is_finite") => {
                let d = self.reg(Scalar(Bool));
                self.emit(Op::IsFiniteF64(d.id, x.id));
                Some(d)
            }
            (Scalar(Float), name) if let Some(m) = FloatUnary::of(name) => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::FloatUn(m, d.id, x.id));
                Some(d)
            }
            (Scalar(Float), name) if let Some(dt) = shiki_syntax::Dtype::conversion(name) => {
                let d = self.reg(Type::Narrow(dt));
                self.emit(Op::RoundTo(dt, d.id, x.id));
                Some(d)
            }
            _ => {
                if !self.captures.is_empty() {
                    self.dynamic_reject = true;
                }
                None
            }
        }
    }
    fn binary_method(&mut self, e: &'e Expr, x: Reg, y: Reg, n: &'e Name) -> Option<Reg> {
        match (x.ty, y.ty, n.text.as_str()) {
            (Scalar(Float), Scalar(Float), "hypot") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::HypotF64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Float), Scalar(Float), "atan2") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::Atan2F64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Float), Scalar(Float), "pow") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::PowF64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Float), Scalar(Int), "powi") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::PowiF64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Float), Scalar(Float), "min") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::MinF64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Float), Scalar(Float), "max") => {
                let d = self.reg(Scalar(Float));
                self.emit(Op::MaxF64(d.id, x.id, y.id));
                Some(d)
            }
            (Scalar(Int), Scalar(Int), "rem_euclid" | "div_euclid" | "min" | "max") => {
                let d = self.reg(Scalar(Int));
                self.emit(match n.text.as_str() {
                    "rem_euclid" => Op::RemEuclidI64(d.id, x.id, y.id, e.span),
                    "div_euclid" => Op::DivEuclidI64(d.id, x.id, y.id, e.span),
                    "min" => Op::MinI64(d.id, x.id, y.id),
                    _ => Op::MaxI64(d.id, x.id, y.id),
                });
                Some(d)
            }
            (Scalar(Int), Scalar(Int), name) if let Some(m) = IntBinary::of(name) => {
                let d = self.reg(Scalar(m.kind()));
                self.emit(Op::IntBin(m, d.id, x.id, y.id, e.span));
                Some(d)
            }
            _ => {
                if !self.captures.is_empty() {
                    self.dynamic_reject = true;
                }
                None
            }
        }
    }
    /// The tag a call constructs, unless a binding of its name comes first.
    fn constructor(&mut self, n: &'e Name) -> Option<crate::value::Tag> {
        if n.text == shiki_syntax::TUPLE {
            return Some(crate::value::Tag::from_static(shiki_syntax::TUPLE));
        }
        if self.bound(&n.text) {
            return None;
        }
        let tag = self.globals.constructors.get(&n.span)?.clone();
        self.unbind(&n.text);
        Some(tag)
    }
    fn make_variant(
        &mut self,
        tag: crate::value::Tag,
        args: &'e [Expr],
        span: Span,
    ) -> Option<Reg> {
        let mark = self.pending.len();
        let mut regs = Vec::with_capacity(args.len());
        for arg in args {
            let r = self.expr(arg)?;
            self.hold(r);
            regs.push(r);
        }
        self.pending.truncate(mark);
        let ty = if let Some(owner) = self.globals.variant_owner(tag.as_str()) {
            self.shape(Shape::Enum(owner.to_owned()))
        } else if tag.as_str() == shiki_syntax::TUPLE {
            self.shape(Shape::Tuple(regs.iter().map(|r| r.ty).collect()))
        } else if let ("Some", [r]) = (tag.as_str(), &regs[..]) {
            self.shape(Shape::Option(r.ty))
        } else if let ("Ok", [r]) = (tag.as_str(), &regs[..]) {
            self.shape(Shape::Result(r.ty, Val(NEVER)))
        } else if let ("Err", [r]) = (tag.as_str(), &regs[..]) {
            self.shape(Shape::Result(Val(NEVER), r.ty))
        } else {
            return None;
        };
        let mut parts = Vec::with_capacity(regs.len());
        for r in regs {
            let take = self.temp(r);
            parts.push((self.slot(r)?, take));
        }
        self.make(ty, Make::Variant(tag, parts), span)
    }
    /// A struct literal with a field layout (ADR 0229) whose struct has no
    /// invariant to check.
    fn make_record(
        &mut self,
        name: &'e shiki_syntax::Callee,
        fields: &'e [(Name, Expr)],
        span: Span,
    ) -> Option<Reg> {
        let globals = self.globals;
        if globals.enum_map_slots.contains_key(&name.span) || globals.guarded(&name.text) {
            return None;
        }
        let layout = globals.record_layouts.get(&name.span)?;
        if layout.slots.len() != fields.len() || !globals.records.contains_key(layout.name.as_str())
        {
            return None;
        }
        let mark = self.pending.len();
        let mut parts = Vec::with_capacity(fields.len());
        for (_, e) in fields {
            let r = self.expr(e)?;
            self.hold(r);
            let take = self.temp(r);
            parts.push((self.slot(r)?, take));
        }
        self.pending.truncate(mark);
        let ty = self.shape(Shape::Record(layout.name.as_str().to_owned()));
        self.make(ty, Make::Record(layout.clone(), parts), span)
    }
    fn make(&mut self, ty: Type, make: Make, span: Span) -> Option<Reg> {
        let d = self.fresh(ty);
        self.tables.makes.push(make);
        let m = self.tables.makes.len() - 1;
        self.emit(Op::Make(d.id as u32, m as u32, span));
        Some(d)
    }
    fn un_f64(&mut self, x: Reg, ctor: fn(usize, usize) -> Op) -> Option<Reg> {
        let d = self.reg(Scalar(Float));
        self.emit(ctor(d.id, x.id));
        Some(d)
    }
    fn binary(&mut self, op: &str, x: Reg, y: Reg, span: Span) -> Option<Reg> {
        // String concatenation (`s + t`) (#268).
        if let (Val(lx), Val(ry), "+") = (x.ty, y.ty, op)
            && self.shapes[lx as usize] == Shape::Str
            && self.shapes[ry as usize] == Shape::Str
        {
            let d = self.fresh(x.ty);
            self.emit(Op::StrAdd(d.id as u32, x.id as u32, y.id as u32));
            self.done(x);
            self.done(y);
            return Some(d);
        }
        // Values compare as in the evaluator (ADR 0236).
        if let (Val(_), Val(_), "==" | "!=") = (x.ty, y.ty, op)
            && self.join(x.ty, y.ty).is_some()
        {
            let d = self.reg(Scalar(Bool));
            self.emit(Op::EqV(
                d.id as u32,
                x.id as u32,
                y.id as u32,
                op == "!=",
                span,
            ));
            self.done(x);
            self.done(y);
            return Some(d);
        }
        if let Some(r) = self.number_binary(op, x, y, span) {
            return r;
        }
        if x.ty != y.ty {
            return self.type_reject();
        }
        let Scalar(k) = x.ty else {
            return self.type_reject();
        };
        let (out_k, inst) = match (k, op) {
            (Int, "+") => (Int, Op::AddI64(0, x.id, y.id, span)),
            (Int, "-") => (Int, Op::SubI64(0, x.id, y.id, span)),
            (Int, "*") => (Int, Op::MulI64(0, x.id, y.id, span)),
            (Int, "/") => (Int, Op::DivI64(0, x.id, y.id, span)),
            (Int, "%") => (Int, Op::RemI64(0, x.id, y.id, span)),
            (Int, "&") => (Int, Op::BitAnd(0, x.id, y.id)),
            (Int, "|") => (Int, Op::BitOr(0, x.id, y.id)),
            (Int, "^") => (Int, Op::BitXor(0, x.id, y.id)),
            (Int, "<<") => (Int, Op::ShlI64(0, x.id, y.id, span)),
            (Int, ">>") => (Int, Op::ShrI64(0, x.id, y.id, span)),
            (Int, "<") => (Bool, Op::LtI64(0, x.id, y.id)),
            (Int, "<=") => (Bool, Op::LeI64(0, x.id, y.id)),
            (Int, ">") => (Bool, Op::GtI64(0, x.id, y.id)),
            (Int, ">=") => (Bool, Op::GeI64(0, x.id, y.id)),
            (Float, "+") => (Float, Op::AddF64(0, x.id, y.id)),
            (Float, "-") => (Float, Op::SubF64(0, x.id, y.id)),
            (Float, "*") => (Float, Op::MulF64(0, x.id, y.id)),
            (Float, "/") => (Float, Op::DivF64(0, x.id, y.id)),
            (Float, "%") => (Float, Op::RemF64(0, x.id, y.id)),
            (Float, "<") => (Bool, Op::LtF64(0, x.id, y.id)),
            (Float, "<=") => (Bool, Op::LeF64(0, x.id, y.id)),
            (Float, ">") => (Bool, Op::GtF64(0, x.id, y.id)),
            (Float, ">=") => (Bool, Op::GeF64(0, x.id, y.id)),
            (Float, "==") => (Bool, Op::EqF64(0, x.id, y.id)),
            (Float, "!=") => (Bool, Op::NeF64(0, x.id, y.id)),
            (_, "==") => (Bool, Op::EqU64(0, x.id, y.id)),
            (_, "!=") => (Bool, Op::NeU64(0, x.id, y.id)),
            _ => return self.type_reject(),
        };
        let d = self.reg(Scalar(out_k));
        let inst = match inst {
            Op::AddI64(_, a, b, s) => Op::AddI64(d.id, a, b, s),
            Op::SubI64(_, a, b, s) => Op::SubI64(d.id, a, b, s),
            Op::MulI64(_, a, b, s) => Op::MulI64(d.id, a, b, s),
            Op::DivI64(_, a, b, s) => Op::DivI64(d.id, a, b, s),
            Op::RemI64(_, a, b, s) => Op::RemI64(d.id, a, b, s),
            Op::BitAnd(_, a, b) => Op::BitAnd(d.id, a, b),
            Op::BitOr(_, a, b) => Op::BitOr(d.id, a, b),
            Op::BitXor(_, a, b) => Op::BitXor(d.id, a, b),
            Op::ShlI64(_, a, b, s) => Op::ShlI64(d.id, a, b, s),
            Op::ShrI64(_, a, b, s) => Op::ShrI64(d.id, a, b, s),
            Op::LtI64(_, a, b) => Op::LtI64(d.id, a, b),
            Op::LeI64(_, a, b) => Op::LeI64(d.id, a, b),
            Op::GtI64(_, a, b) => Op::GtI64(d.id, a, b),
            Op::GeI64(_, a, b) => Op::GeI64(d.id, a, b),
            Op::AddF64(_, a, b) => Op::AddF64(d.id, a, b),
            Op::SubF64(_, a, b) => Op::SubF64(d.id, a, b),
            Op::MulF64(_, a, b) => Op::MulF64(d.id, a, b),
            Op::DivF64(_, a, b) => Op::DivF64(d.id, a, b),
            Op::RemF64(_, a, b) => Op::RemF64(d.id, a, b),
            Op::LtF64(_, a, b) => Op::LtF64(d.id, a, b),
            Op::LeF64(_, a, b) => Op::LeF64(d.id, a, b),
            Op::GtF64(_, a, b) => Op::GtF64(d.id, a, b),
            Op::GeF64(_, a, b) => Op::GeF64(d.id, a, b),
            Op::EqF64(_, a, b) => Op::EqF64(d.id, a, b),
            Op::NeF64(_, a, b) => Op::NeF64(d.id, a, b),
            Op::EqU64(_, a, b) => Op::EqU64(d.id, a, b),
            Op::NeU64(_, a, b) => Op::NeU64(d.id, a, b),
            _ => unreachable!(),
        };
        self.emit(inst);
        Some(d)
    }
}

#[derive(Clone)]
pub(super) struct FnTemplate {
    code: Vec<Op>,
    init_words: Vec<u64>,
    num_arrays: usize,
    num_rows: usize,
    init_vals: Vec<Value>,
    captures: Vec<(Source, Reg)>,
    guards: Vec<(Vec<String>, Guard)>,
    params: Vec<Reg>,
    param_slots: Vec<Slot>,
    ret: Reg,
    ret_slot: Slot,
    calls: usize,
    recursive: bool,
    shapes: Vec<Shape>,
    tables: Tables,
    mutates_arrays: bool,
    mutates_vals: bool,
    inline_frames: Vec<InlineFrame>,
}

pub(super) enum FnCacheEntry {
    Reject,
    Compiled(Vec<FnTemplate>, u8),
}

pub(super) type FnCache = HashMap<(usize, u8), FnCacheEntry, crate::types::SpanState>;

/// Reusable register buffers for fast compiled callable invocations (#270).
#[derive(Default)]
pub(super) struct FnScratch {
    words: Vec<u64>,
    arrays: Vec<Option<Arc<Packed>>>,
    rows: Vec<Option<RowsReg>>,
    vals: Vec<Value>,
}

fn callee_key(fun: &Value, globals: &Globals, arity: usize) -> Option<(usize, u8)> {
    let arity = u8::try_from(arity).ok()?;
    match fun {
        Value::Closure(c, ..) if !c.effects.async_callback && c.params.len() == arity as usize => {
            Some((Arc::as_ptr(c) as usize, arity))
        }
        Value::NamedFn(name) if !globals.operations.contains_key(name) => {
            let sig = globals.functions.get(name)?;
            let f = sig.function;
            if f.asynchronous
                || f.generator
                || f.extern_c
                || f.ghost
                || !f.requires.is_empty()
                || !f.ensures.is_empty()
                || f.decreases.is_some()
                || f.params.len() != arity as usize
            {
                return None;
            }
            Some((std::ptr::from_ref(f) as usize, arity))
        }
        _ => None,
    }
}

fn lookup_fn_capture<'a>(
    root: Option<&'a HashMap<String, Value>>,
    path: &[String],
    name: &str,
) -> Option<&'a Value> {
    let mut caps = root?;
    for step in path {
        let Value::Closure(_, next, _) = caps.get(step)? else {
            return None;
        };
        caps = next;
    }
    caps.get(name)
}

fn check_fn_guards(root: Option<&HashMap<String, Value>>, guards: &[(Vec<String>, Guard)]) -> bool {
    for (path, guard) in guards {
        if path.is_empty() {
            continue;
        }
        let Some(first) = path.first() else {
            return false;
        };
        let Some(mut cur) = root.and_then(|c| c.get(first)) else {
            return false;
        };
        for step in &path[1..] {
            let Value::Closure(_, next, _) = cur else {
                return false;
            };
            let Some(v) = next.get(step) else {
                return false;
            };
            cur = v;
        }
        match (cur, guard) {
            (Value::Closure(c, ..), Guard::Closure(id)) if Arc::as_ptr(c) as usize == *id => {}
            (Value::NamedFn(f), Guard::Named(name)) if f == name => {}
            _ => return false,
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn store_fn_value(
    value: &Value,
    reg: Reg,
    shapes: &[Shape],
    globals: &Globals,
    words: &mut [u64],
    arrays: &mut [Option<Arc<Packed>>],
    rows: &mut [Option<RowsReg>],
    vals: &mut [Value],
) -> bool {
    match reg.ty {
        Val(_) => {
            if !fits(value, reg.ty, shapes, globals) {
                return false;
            }
            vals[reg.id] = value.clone();
            true
        }
        Scalar(k) => match Kind::scalar(value) {
            Some((actual, w)) if actual == k => {
                words[reg.id] = w;
                true
            }
            _ => false,
        },
        Array(k) => match value {
            Value::Array(Buffer::Packed(xs), 1) if xs.kind == k => {
                arrays[reg.id] = Some(Arc::clone(xs));
                true
            }
            Value::Array(Buffer::Values(vs), _) if vs.is_empty() => {
                arrays[reg.id] = Some(Arc::new(Packed::empty(k)));
                true
            }
            _ => false,
        },
        EmptyArray => matches!(value, Value::Array(Buffer::Values(vs), _) if vs.is_empty()),
        Rows(k) => match value {
            Value::Array(Buffer::Values(xs), 2) if matches!(kind_of(value), Some(Rows(ak)) if ak == k) =>
            {
                rows[reg.id] = Some((Arc::clone(xs), k));
                true
            }
            _ => false,
        },
        _ => number::load_number(value, reg, words),
    }
}

fn load_fn_captures(
    tmpl: &FnTemplate,
    root: Option<&HashMap<String, Value>>,
    globals: &Globals,
    words: &mut [u64],
    arrays: &mut [Option<Arc<Packed>>],
    rows: &mut [Option<RowsReg>],
    vals: &mut [Value],
) -> bool {
    if !check_fn_guards(root, &tmpl.guards) {
        return false;
    }
    for (source, reg) in &tmpl.captures {
        let value = match source {
            Source::Captured(path, name) => match lookup_fn_capture(root, path, name) {
                Some(v) => v,
                None => return false,
            },
            Source::Constant(_, value) => value,
            Source::Local(..) | Source::Column(..) => return false,
        };
        if !store_fn_value(
            value,
            *reg,
            &tmpl.shapes,
            globals,
            words,
            arrays,
            rows,
            vals,
        ) {
            return false;
        }
    }
    true
}

fn read_fn_result(
    reg: Reg,
    words: &[u64],
    arrays: &[Option<Arc<Packed>>],
    vals: &[Value],
) -> Value {
    match reg.ty {
        Scalar(k) => k.value(words[reg.id]),
        Array(_) => match &arrays[reg.id] {
            Some(xs) if !xs.data.is_empty() => Value::Array(Buffer::Packed(Arc::clone(xs)), 1),
            _ => Value::Array(Buffer::Values(Arc::new(Vec::new())), 1),
        },
        EmptyArray => Value::Array(Buffer::Values(Arc::new(Vec::new())), 1),
        Val(_) => vals[reg.id].clone(),
        Rows(_) => unreachable!("checked callable result"),
        _ => number::number_value(reg, words),
    }
}

fn compile_callable(
    fun: &Value,
    sample_args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
) -> Result<FnTemplate, bool> {
    stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || {
        compile_callable_inner(fun, sample_args, globals, constants)
    })
}

fn compile_callable_inner(
    fun: &Value,
    sample_args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
) -> Result<FnTemplate, bool> {
    if crate::autodiff::active() {
        return Err(true);
    }
    let (callee, sig_opt) = match fun {
        Value::Closure(c, caps, _)
            if !c.effects.async_callback && c.params.len() == sample_args.len() =>
        {
            (Callee::Closure(vec![], c, caps), None)
        }
        Value::NamedFn(name) if !globals.operations.contains_key(name) => {
            let Some(sig) = globals.functions.get(name) else {
                return Err(false);
            };
            let f = sig.function;
            if f.asynchronous
                || f.generator
                || f.extern_c
                || f.ghost
                || !f.requires.is_empty()
                || !f.ensures.is_empty()
                || f.decreases.is_some()
                || f.params.len() != sample_args.len()
            {
                return Err(false);
            }
            (Callee::Function(None, sig), Some(sig))
        }
        _ => return Err(false),
    };
    let empty_env: Env = Vec::new();
    let mut compiler = Compiler {
        env: &empty_env,
        globals,
        literals: &globals.literals,
        constant_arrays: &globals.constant_arrays,
        constants,
        functions: true,
        count_calls: false,
        counts: vec![],
        profile_loops: false,
        types: None,
        locals: vec![],
        captures: vec![],
        guards: vec![],
        unbound: vec![],
        sites: vec![],
        snapshots: vec![],
        inlines: vec![],
        calls: 0,
        borrowed: vec![],
        loops: vec![],
        frame: Frame::default(),
        dynamic_reject: false,
        uninlined: false,
        shapes: vec![Shape::Never],
        tables: Tables::default(),
        temps: vec![],
        whole: vec![],
        self_fn: None,
        inline_frames: vec![],
        conflicts: vec![],
        pending: vec![],
    };
    let mut params = Vec::with_capacity(sample_args.len());
    for (idx, arg) in sample_args.iter().enumerate() {
        let declared = sig_opt
            .and_then(|s| s.params.get(idx))
            .and_then(|t| compiler.ty_type(t));
        let ty = match declared {
            Some(ty) if fits(arg, ty, &compiler.shapes, globals) => ty,
            _ => match compiler.type_of(arg) {
                Some(ty) => ty,
                None => return Err(true),
            },
        };
        if matches!(ty, EmptyArray | Rows(_)) {
            return Err(true);
        }
        params.push(compiler.fresh(ty));
    }
    if let Some(sig) = sig_opt
        && let Some(ret_ty) = compiler.ty_type(&sig.result)
        && !matches!(ret_ty, EmptyArray | Rows(_))
    {
        let param_tys: Vec<Type> = params.iter().map(|r| r.ty).collect();
        compiler.self_fn = Some((std::ptr::from_ref(sig.function) as usize, param_tys, ret_ty));
    }
    let Some(ret) = compiler.inline_body(callee, params.clone(), None, false) else {
        return Err(compiler.dynamic_reject);
    };
    let ret = ret.value();
    if !compiler.sites.is_empty()
        || !compiler.unbound.is_empty()
        || matches!(ret.ty, Rows(_))
        || compiler
            .captures
            .iter()
            .any(|(s, _)| !matches!(s, Source::Captured(..) | Source::Constant(..)))
    {
        return Err(false);
    }
    let Some(param_slots) = params
        .iter()
        .map(|&r| compiler.slot(r))
        .collect::<Option<Vec<_>>>()
    else {
        return Err(false);
    };
    let Some(ret_slot) = compiler.slot(ret) else {
        return Err(false);
    };
    let recursive = !compiler.tables.calls.is_empty();
    let mutates_arrays = recursive
        || compiler.frame.code.iter().any(|op| {
            matches!(
                op,
                Op::Range(..)
                    | Op::Store(..)
                    | Op::Push(..)
                    | Op::Alias(..)
                    | Op::LoadV(Slot::Packed(..), ..)
                    | Op::Payload(Slot::Packed(..), ..)
                    | Op::TakeArr(..)
                    | Op::Release(..)
                    | Op::Row(..)
            )
        });
    let mutates_vals = recursive
        || compiler.frame.code.iter().any(|op| {
            matches!(
                op,
                Op::View(..)
                    | Op::MapGet(..)
                    | Op::MapInsert(..)
                    | Op::CopyV(..)
                    | Op::TakeV(..)
                    | Op::ReleaseV(..)
                    | Op::LoadV(Slot::Val(_), ..)
                    | Op::LoadField(Slot::Val(_), ..)
                    | Op::StoreV(..)
                    | Op::PushV(..)
                    | Op::Field(Slot::Val(_), ..)
                    | Op::SetField(..)
                    | Op::ReadPlace(Slot::Val(_), ..)
                    | Op::WritePlace(..)
                    | Op::PushPlace(..)
                    | Op::Make(..)
                    | Op::Payload(Slot::Val(_), ..)
                    | Op::StrAdd(..)
                    | Op::CharToStr(..)
                    | Op::StoreCell(..)
            )
        });
    Ok(FnTemplate {
        code: compiler.frame.code,
        init_words: compiler.frame.words,
        num_arrays: compiler.frame.arrays.len(),
        num_rows: compiler.frame.rows.len(),
        init_vals: compiler.frame.vals,
        captures: compiler.captures,
        guards: compiler.guards,
        params,
        param_slots,
        ret,
        ret_slot,
        calls: compiler.calls,
        recursive,
        shapes: compiler.shapes,
        tables: compiler.tables,
        mutates_arrays,
        mutates_vals,
        inline_frames: compiler.inline_frames,
    })
}

fn find_or_compile_fn<'c>(
    fun: &Value,
    sample_args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &'c mut FnCache,
    depth: usize,
) -> Option<&'c FnTemplate> {
    let key = callee_key(fun, globals, sample_args.len())?;
    let root_caps = match fun {
        Value::Closure(_, caps, _) => Some(caps.as_ref()),
        _ => None,
    };
    let matches_tmpl = |tmpl: &FnTemplate| -> bool {
        if depth + 1 + tmpl.calls > MAX_DEPTH {
            return false;
        }
        if !tmpl.init_vals.is_empty() && crate::autodiff::active() {
            return false;
        }
        if !check_fn_guards(root_caps, &tmpl.guards) {
            return false;
        }
        tmpl.params
            .iter()
            .zip(sample_args)
            .all(|(reg, arg)| fits(arg, reg.ty, &tmpl.shapes, globals))
    };
    if let Some(entry) = cache.get(&key) {
        match entry {
            FnCacheEntry::Reject => return None,
            FnCacheEntry::Compiled(tmpls, failures) => {
                if let Some(pos) = tmpls.iter().position(matches_tmpl) {
                    return match cache.get(&key) {
                        Some(FnCacheEntry::Compiled(tmpls, _)) => Some(&tmpls[pos]),
                        _ => unreachable!(),
                    };
                }
                if *failures >= 4
                    || tmpls.len() >= 4
                    || tmpls.iter().all(|t| depth + 1 + t.calls > MAX_DEPTH)
                {
                    return None;
                }
            }
        }
    }
    match compile_callable(fun, sample_args, globals, constants) {
        Ok(tmpl) => {
            let ok = matches_tmpl(&tmpl);
            let entry = cache
                .entry(key)
                .or_insert_with(|| FnCacheEntry::Compiled(Vec::new(), 0));
            let FnCacheEntry::Compiled(tmpls, _) = entry else {
                return None;
            };
            if ok {
                tmpls.push(tmpl);
                tmpls.last()
            } else {
                None
            }
        }
        Err(dynamic) => {
            match cache.get_mut(&key) {
                Some(FnCacheEntry::Compiled(_, failures)) => {
                    *failures = failures.saturating_add(1);
                }
                _ if !dynamic => {
                    cache.insert(key, FnCacheEntry::Reject);
                }
                _ => {
                    cache.insert(key, FnCacheEntry::Compiled(Vec::new(), 1));
                }
            }
            None
        }
    }
}

/// Fast compiled `Array.sort_by` in the interpreter (#270): compiles the
/// comparator once into register ops and runs directly on packed words or
/// borrowed array values without `Env` or `Vec<Value>` allocation per compare.
#[allow(clippy::too_many_arguments)]
pub(super) fn sort_by_compiled(
    xs: &Buffer,
    cmp: &Value,
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
    poll: Poll,
    span: Span,
) -> Option<Fallible<Value>> {
    if crate::autodiff::active() || xs.len() <= 1 {
        return None;
    }
    let cache = &mut cache.fns;
    let root_caps = match cmp {
        Value::Closure(_, caps, _) => Some(caps.as_ref()),
        _ => None,
    };
    match xs {
        // Rare enough to leave to the evaluator's comparisons.
        Buffer::Bytes(_) | Buffer::Dense(_) | Buffer::Nullable(_) => None,
        Buffer::Packed(p) => {
            let sample = p.kind.value(p.data[0]);
            let sample_args = [sample.clone(), sample];
            let tmpl = find_or_compile_fn(cmp, &sample_args, globals, constants, cache, depth)?;
            if tmpl.recursive
                || tmpl.params.len() != 2
                || tmpl.params[0].ty != Scalar(p.kind)
                || tmpl.params[1].ty != Scalar(p.kind)
                || tmpl.ret.ty != Scalar(Int)
            {
                return None;
            }
            let mut base_words = tmpl.init_words.clone();
            let mut base_arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
            let mut rows: Vec<Option<RowsReg>> = vec![None; tmpl.num_rows];
            let mut base_vals = tmpl.init_vals.clone();
            if !load_fn_captures(
                tmpl,
                root_caps,
                globals,
                &mut base_words,
                &mut base_arrays,
                &mut rows,
                &mut base_vals,
            ) {
                return None;
            }
            let mut words = base_words.clone();
            let mut arrays = base_arrays.clone();
            let mut vals = base_vals.clone();
            let p0 = tmpl.params[0].id;
            let p1 = tmpl.params[1].id;
            let ret_id = tmpl.ret.id;
            let slice = &p.data;
            let order = match crate::operations::sort_indices(slice.len(), |a, b| {
                words.copy_from_slice(&base_words);
                words[p0] = slice[a];
                words[p1] = slice[b];
                if tmpl.mutates_arrays {
                    arrays.clone_from(&base_arrays);
                }
                if tmpl.mutates_vals {
                    vals.clone_from(&base_vals);
                }
                execute_ops(
                    &tmpl.code,
                    &mut words,
                    &mut arrays,
                    &rows,
                    &mut vals,
                    &tmpl.tables,
                    poll,
                )?;
                Ok(words[ret_id] as i64)
            }) {
                Ok(order) => order,
                Err(_) if tmpl.calls > 1 => return None,
                Err(err) => return Some(Err(err)),
            };
            let mut out = Vec::with_capacity(order.len());
            for i in order {
                out.push(slice[i]);
            }
            Some(Ok(Value::Array(Buffer::packed(p.kind, out), 1)))
        }
        Buffer::Values(vs) => {
            let sample_args = [vs[0].clone(), vs[0].clone()];
            let tmpl = find_or_compile_fn(cmp, &sample_args, globals, constants, cache, depth)?;
            if tmpl.recursive
                || tmpl.params.len() != 2
                || tmpl.params[0].ty != tmpl.params[1].ty
                || tmpl.ret.ty != Scalar(Int)
                || !elements_fit(vs, tmpl.params[0].ty, &tmpl.shapes, globals)
            {
                return None;
            }
            let mut base_words = tmpl.init_words.clone();
            let mut base_arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
            let mut rows: Vec<Option<RowsReg>> = vec![None; tmpl.num_rows];
            let mut base_vals = tmpl.init_vals.clone();
            if !load_fn_captures(
                tmpl,
                root_caps,
                globals,
                &mut base_words,
                &mut base_arrays,
                &mut rows,
                &mut base_vals,
            ) {
                return None;
            }
            let mut words = base_words.clone();
            let mut arrays = base_arrays.clone();
            let mut vals = base_vals.clone();
            let p0 = tmpl.params[0];
            let p1 = tmpl.params[1];
            let ret_id = tmpl.ret.id;
            let order = match crate::operations::sort_indices(vs.len(), |a, b| {
                words.copy_from_slice(&base_words);
                if tmpl.mutates_arrays {
                    arrays.clone_from(&base_arrays);
                }
                if tmpl.mutates_vals {
                    vals.clone_from(&base_vals);
                }
                let ok0 = store_fn_value(
                    &vs[a],
                    p0,
                    &tmpl.shapes,
                    globals,
                    &mut words,
                    &mut arrays,
                    &mut rows,
                    &mut vals,
                );
                let ok1 = store_fn_value(
                    &vs[b],
                    p1,
                    &tmpl.shapes,
                    globals,
                    &mut words,
                    &mut arrays,
                    &mut rows,
                    &mut vals,
                );
                debug_assert!(ok0 && ok1);
                execute_ops(
                    &tmpl.code,
                    &mut words,
                    &mut arrays,
                    &rows,
                    &mut vals,
                    &tmpl.tables,
                    poll,
                )?;
                Ok(words[ret_id] as i64)
            }) {
                Ok(order) => order,
                Err(_) if tmpl.calls > 1 => return None,
                Err(err) => return Some(Err(err)),
            };
            let out: Vec<Value> = order.into_iter().map(|i| vs[i].clone()).collect();
            Some(Value::array(out, span))
        }
    }
}

/// Append inlined callee frames enclosing `fault_pc` (outermost to innermost)
/// onto `extra_frames` for exact stack backtraces on traps (#268).
fn push_inline_frames(
    inlined: &[InlineFrame],
    fault_pc: usize,
    extra_frames: &mut Vec<(String, Span)>,
) {
    // Inner calls finish first and are pushed earlier, so reverse iteration
    // yields outermost-to-innermost order matching `Vm::call_stack`.
    for frame in inlined.iter().rev() {
        if frame.start <= fault_pc && fault_pc < frame.end {
            extra_frames.push((frame.name.clone(), frame.call_span));
        }
    }
}

/// Execute a self-recursive compiled `FnTemplate` using an explicit pooled
/// register-frame stack (`Op::CallSelf`), avoiding Rust stack growth, `Env`
/// allocation, and AST tree-walking (#268).
#[allow(clippy::too_many_arguments)]
fn execute_ops_recursive(
    tmpl: &FnTemplate,
    base_words: &[u64],
    base_arrays: &[Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    base_vals: &[Value],
    mut words: Vec<u64>,
    mut arrays: Vec<Option<Arc<Packed>>>,
    mut vals: Vec<Value>,
    depth: usize,
    fn_name: &str,
    fn_span: Span,
    poll: Poll,
    extra_frames: &mut Vec<(String, Span)>,
) -> Fallible<Value> {
    struct SavedFrame {
        pc: usize,
        ret: Slot,
        call_pc: usize,
        call_span: Span,
        words: Vec<u64>,
        arrays: Vec<Option<Arc<Packed>>>,
        vals: Vec<Value>,
    }
    type FrameBuffers = (Vec<u64>, Vec<Option<Arc<Packed>>>, Vec<Value>);
    let mut stack: Vec<SavedFrame> = Vec::with_capacity(32);
    let mut pool: Vec<FrameBuffers> = Vec::with_capacity(32);
    let mut arg_buf: Vec<Value> = Vec::with_capacity(tmpl.param_slots.len());
    let mut pc = 0usize;
    let mut cur_depth = depth + 1;
    let mut call_polls = 0u8;
    let push_stack_frames = |stack: &[SavedFrame], out: &mut Vec<(String, Span)>| {
        for saved in stack {
            push_inline_frames(&tmpl.inline_frames, saved.call_pc, out);
            out.push((fn_name.to_owned(), saved.call_span));
        }
    };
    loop {
        let step = match execute_ops_from(
            &tmpl.code,
            &mut pc,
            &mut words,
            &mut arrays,
            rows,
            &mut vals,
            &tmpl.tables,
            poll,
        ) {
            Ok(step) => step,
            Err(err) => {
                push_stack_frames(&stack, extra_frames);
                push_inline_frames(&tmpl.inline_frames, pc.saturating_sub(1), extra_frames);
                return Err(err);
            }
        };
        match step {
            StepExit::Host(..) => unreachable!("host actions only run in Core code"),
            StepExit::Done => {
                let result = get(&words, &mut arrays, &mut vals, tmpl.ret_slot, true);
                let Some(caller) = stack.pop() else {
                    return Ok(result);
                };
                arrays.clear();
                vals.clear();
                if pool.len() < 64 {
                    pool.push((words, arrays, vals));
                }
                words = caller.words;
                arrays = caller.arrays;
                vals = caller.vals;
                put(&mut words, &mut arrays, &mut vals, caller.ret, result);
                pc = caller.pc;
                cur_depth -= 1;
            }
            StepExit::CallSelf(site_idx, resume_pc, span) => {
                let call_pc = resume_pc.saturating_sub(1);
                call_polls = call_polls.wrapping_add(1);
                if call_polls == 0
                    && let Some(check) = poll
                    && let Err(err) = check(span)
                {
                    push_stack_frames(&stack, extra_frames);
                    push_inline_frames(&tmpl.inline_frames, call_pc, extra_frames);
                    return Err(err);
                }
                if cur_depth + tmpl.calls.saturating_sub(1) >= MAX_DEPTH {
                    push_stack_frames(&stack, extra_frames);
                    push_inline_frames(&tmpl.inline_frames, call_pc, extra_frames);
                    extra_frames.push((fn_name.to_owned(), span));
                    return Err(Diagnostic::new(
                        "SHK-R005",
                        fn_span,
                        "call depth limit exceeded",
                    ));
                }
                let site = &tmpl.tables.calls[site_idx as usize];
                arg_buf.clear();
                for &(slot, take) in &site.args {
                    arg_buf.push(get(&words, &mut arrays, &mut vals, slot, take));
                }
                let (mut next_w, mut next_a, mut next_v) = pool.pop().unwrap_or_else(|| {
                    (
                        Vec::with_capacity(base_words.len()),
                        Vec::with_capacity(base_arrays.len()),
                        Vec::with_capacity(base_vals.len()),
                    )
                });
                next_w.clear();
                next_w.extend_from_slice(base_words);
                next_a.clear();
                next_a.extend(base_arrays.iter().cloned());
                next_v.clear();
                next_v.extend(base_vals.iter().cloned());
                for (val, &dst) in arg_buf.drain(..).zip(&tmpl.param_slots) {
                    put(&mut next_w, &mut next_a, &mut next_v, dst, val);
                }
                stack.push(SavedFrame {
                    pc: resume_pc,
                    ret: site.ret,
                    call_pc,
                    call_span: span,
                    words,
                    arrays,
                    vals,
                });
                words = next_w;
                arrays = next_a;
                vals = next_v;
                pc = 0;
                cur_depth += 1;
            }
            StepExit::Return(_) => unreachable!("FnTemplate lowers returns to jumps"),
        }
    }
}

/// The compiled code of `f` for these arguments, compiled when needed.
fn template_of<'c>(
    f: &shiki_syntax::Function,
    args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    fns: &'c mut FnCache,
    depth: usize,
) -> Option<&'c FnTemplate> {
    if crate::autodiff::active()
        || f.asynchronous
        || f.generator
        || f.extern_c
        || f.ghost
        || !f.requires.is_empty()
        || !f.ensures.is_empty()
        || f.decreases.is_some()
        || f.name.text == "main"
        || f.name.text.ends_with("::main")
        || f.params.len() != args.len()
    {
        return None;
    }
    let key = (
        std::ptr::from_ref(f) as usize,
        u8::try_from(args.len()).ok()?,
    );
    // Whether the numeric path runs `f` is known after its first calls:
    // decide it before naming `f`, which costs a hash of the name and a
    // copy of it on every call of a function it rejects (#225).
    match fns.get(&key) {
        Some(FnCacheEntry::Reject) => return None,
        // `find_or_compile_fn` never compiles again for an entry without a
        // template.
        Some(FnCacheEntry::Compiled(tmpls, _)) if tmpls.is_empty() => return None,
        // Only `f` itself keys an entry: `callee_key` keys by the function
        // that the name selects.
        Some(_) => {}
        // The template compiles the function that `f`'s name selects, which
        // for a method can be another function of the same name (#225).
        None => {
            if !globals
                .functions
                .get(&f.name.text)
                .is_some_and(|sig| std::ptr::eq(sig.function, f))
            {
                fns.insert(key, FnCacheEntry::Reject);
                return None;
            }
        }
    }
    let fun = Value::NamedFn(f.name.text.clone());
    find_or_compile_fn(&fun, args, globals, constants, fns, depth)
}

/// Whether a plain run executes this call of `f` as compiled code, and with
/// it every loop inside (#1160).
#[cfg(not(target_family = "wasm"))]
pub(super) fn is_compiled(
    f: &shiki_syntax::Function,
    args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
) -> bool {
    template_of(f, args, globals, constants, &mut cache.fns, depth).is_some()
}

/// Fast compiled invocation of a synchronous top-level function (including
/// self-recursive functions via `Op::CallSelf`) for `Vm::invoke_at` (#268).
/// Moves `args` into the compiled frame only when a template matches.
#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_compiled(
    f: &shiki_syntax::Function,
    args: &mut Vec<Value>,
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
    poll: Poll,
    extra_frames: &mut Vec<(String, Span)>,
) -> Option<Fallible<Value>> {
    let tmpl = template_of(f, args, globals, constants, &mut cache.fns, depth)?;
    if tmpl.recursive {
        let mut base_words = tmpl.init_words.clone();
        let mut base_arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
        let mut rows: Vec<Option<RowsReg>> = vec![None; tmpl.num_rows];
        let mut base_vals = tmpl.init_vals.clone();
        if !load_fn_captures(
            tmpl,
            None,
            globals,
            &mut base_words,
            &mut base_arrays,
            &mut rows,
            &mut base_vals,
        ) {
            return None;
        }
        let mut words = base_words.clone();
        let mut arrays = base_arrays.clone();
        let mut vals = base_vals.clone();
        for (arg, &dst) in args.drain(..).zip(&tmpl.param_slots) {
            put(&mut words, &mut arrays, &mut vals, dst, arg);
        }
        let display_name = crate::types::display_name(&f.name.text);
        return Some(execute_ops_recursive(
            tmpl,
            &base_words,
            &base_arrays,
            &rows,
            &base_vals,
            words,
            arrays,
            vals,
            depth,
            &display_name,
            f.name.span,
            poll,
            extra_frames,
        ));
    }
    let scratch = &mut cache.scratch;
    scratch.words.clear();
    scratch.words.extend_from_slice(&tmpl.init_words);
    scratch.arrays.clear();
    scratch.arrays.resize(tmpl.num_arrays, None);
    scratch.rows.clear();
    scratch.rows.resize(tmpl.num_rows, None);
    scratch.vals.clear();
    scratch.vals.extend_from_slice(&tmpl.init_vals);
    if !load_fn_captures(
        tmpl,
        None,
        globals,
        &mut scratch.words,
        &mut scratch.arrays,
        &mut scratch.rows,
        &mut scratch.vals,
    ) {
        return None;
    }
    for (arg, &dst) in args.drain(..).zip(&tmpl.param_slots) {
        put(
            &mut scratch.words,
            &mut scratch.arrays,
            &mut scratch.vals,
            dst,
            arg,
        );
    }
    let mut pc = 0usize;
    let res = execute_ops_from(
        &tmpl.code,
        &mut pc,
        &mut scratch.words,
        &mut scratch.arrays,
        &scratch.rows,
        &mut scratch.vals,
        &tmpl.tables,
        poll,
    );
    let out = match res {
        Ok(_) => Ok(get(
            &scratch.words,
            &mut scratch.arrays,
            &mut scratch.vals,
            tmpl.ret_slot,
            true,
        )),
        Err(err) => {
            push_inline_frames(&tmpl.inline_frames, pc.saturating_sub(1), extra_frames);
            Err(err)
        }
    };
    scratch.arrays.clear();
    scratch.rows.clear();
    scratch.vals.clear();
    Some(out)
}

/// Fast compiled invocation of a closure or pure function for `Vm::apply`
/// (speeds up `chars().map(..)`, `sort_by_key`, `filter`, `retain`, etc., #270).
pub(super) fn apply_compiled(
    fun: &Value,
    args: &[Value],
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
    poll: Poll,
) -> Option<Fallible<Value>> {
    if crate::autodiff::active() {
        return None;
    }
    let tmpl = find_or_compile_fn(fun, args, globals, constants, &mut cache.fns, depth)?;
    if tmpl.recursive {
        return None;
    }
    let scratch = &mut cache.scratch;
    let root_caps = match fun {
        Value::Closure(_, caps, _) => Some(caps.as_ref()),
        _ => None,
    };
    scratch.words.clear();
    scratch.words.extend_from_slice(&tmpl.init_words);
    scratch.arrays.clear();
    scratch.arrays.resize(tmpl.num_arrays, None);
    scratch.rows.clear();
    scratch.rows.resize(tmpl.num_rows, None);
    scratch.vals.clear();
    scratch.vals.extend_from_slice(&tmpl.init_vals);
    if !load_fn_captures(
        tmpl,
        root_caps,
        globals,
        &mut scratch.words,
        &mut scratch.arrays,
        &mut scratch.rows,
        &mut scratch.vals,
    ) {
        return None;
    }
    for (arg, &reg) in args.iter().zip(&tmpl.params) {
        if !store_fn_value(
            arg,
            reg,
            &tmpl.shapes,
            globals,
            &mut scratch.words,
            &mut scratch.arrays,
            &mut scratch.rows,
            &mut scratch.vals,
        ) {
            return None;
        }
    }
    let res = execute_ops(
        &tmpl.code,
        &mut scratch.words,
        &mut scratch.arrays,
        &scratch.rows,
        &mut scratch.vals,
        &tmpl.tables,
        poll,
    );
    if res.is_err() && tmpl.calls > 1 {
        scratch.arrays.clear();
        scratch.rows.clear();
        scratch.vals.clear();
        return None;
    }
    let out = res.map(|_| read_fn_result(tmpl.ret, &scratch.words, &scratch.arrays, &scratch.vals));
    scratch.arrays.clear();
    scratch.rows.clear();
    scratch.vals.clear();
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    thread_local! {
        /// Compile attempts on this thread, to catch cache churn.
        pub(super) static COMPILES: Cell<usize> = const { Cell::new(0) };
        /// Loop nests compiled on this thread.
        pub(super) static TEMPLATES: Cell<usize> = const { Cell::new(0) };
    }

    /// Runs `src` and returns its output, whether it trapped, and the
    /// number of compile attempts.
    fn compiles(src: &str) -> (String, bool, usize) {
        let (out, error, n) = compiles_or_traps(src);
        (out, error.is_some(), n)
    }

    fn compiles_or_traps(src: &str) -> (String, Option<shiki_syntax::Diagnostic>, usize) {
        let program = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&program).unwrap();
        let mut out = vec![];
        COMPILES.with(|c| c.set(0));
        let error = checked.run(&mut out).err();
        (
            String::from_utf8(out).unwrap(),
            error,
            COMPILES.with(Cell::get),
        )
    }

    #[test]
    fn array_elements_and_matrix_rows_compile() {
        // `for x in xs` and `a[i][k]` run in the compiled loop: one
        // template per loop nest, and the evaluator's results.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
fn main() effects { Console } {
  let mut xs = [1, 2, 3]
  let mut s = 0
  for x in xs { xs = xs.push(x * 10)
    s += x }
  let a = [[1.0, 2.0], [], [3.0]]
  let mut t = 0.0
  for i in 0..<a.len() { for k in 0..<a[i].len() { t += a[i][k] } }
  for row in a { for v in row { t += v } }
  let mut c = 0
  let (us, vs) = ([1, 2, 3, 4], [10, 20])
  'outer: for x in us {
    for y in vs {
      if x == 3 { continue 'outer }
      if x == 4 { break 'outer }
      c += x * y
    }
  }
  let mut b = [[1, 2], [3, 4]]
  for i in 0..<2 { let mut r = b[i]
    r[0] = 100
    c += r[0] + b[i][0] }
  println((s, xs, t, c, b))
  let mut d = 0
  for i in 0..<3 { d += b[i][0] }
}
"#,
        );
        assert_eq!(
            (out.as_str(), trapped),
            (
                "(6, [1, 2, 3, 10, 20, 30], 12, 294, [[1, 2], [3, 4]])\n",
                true
            )
        );
        assert_eq!((n, TEMPLATES.with(Cell::get)), (6, 6));
    }

    #[test]
    fn array_constants_compile_as_shared_reads() {
        // A use of an array const (ADR 0168) is a read-only register: the
        // loop compiles once, and a copy changed in the loop starts from
        // the constant's value on every iteration.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
const W: Array[Int] = [1, 2, 3, 4]
const F: Array[F64] = [0.5, 0.25]
fn main() effects { Console } {
  let mut acc = 0
  let mut f = 0.0
  for i in 0..<1000 {
    let mut xs = W
    xs[i % 4] = xs[i % 4] + i
    acc = acc + xs[i % 4] + W[i % 4]
    f = f + F[i % 2]
  }
  println((acc, f, W))
}
"#,
        );
        assert_eq!(
            (out.as_str(), trapped),
            ("(504500, 375, [1, 2, 3, 4])\n", false)
        );
        assert_eq!((n, TEMPLATES.with(Cell::get)), (1, 1));
    }

    #[test]
    fn struct_fields_reject_once_and_soa_columns_compile_once() {
        // A loop over a struct field is rejected for good; one over a Soa
        // column compiles once and reuses its template (ADR 0109).
        let (out, trapped, n) = compiles(
            r#"
struct P { x: F64, id: Int }
fn total(p: P, n: Int) -> F64 {
  let mut s = 0.0
  for i in 0..<n { s += p.x }
  s
}
fn bump(ps: Soa[P]) -> Soa[P] {
  let mut q = ps
  for i in 0..<2 { q.x[i] += q.x[1 - i] }
  q
}
fn main() effects { Console } {
  let mut t = 0.0
  let mut ps = Soa.from_array([P { x: 1.0, id: 1 }, P { x: 2.0, id: 2 }])
  let before = ps
  for _ in 0..<40 {
    t += total(P { x: 1.0, id: 1 }, 2)
    ps = bump(ps)
  }
  println((t, ps.x[0] > 1e10, before.x))
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("(80, true, [1, 2])\n", false));
        assert!(n <= 4 + super::INLINE_RETRIES as usize, "{n}");
    }

    #[test]
    fn leading_nones_do_not_hide_the_payload_type() {
        // A generic loop compiled for `Option[Int]` elements is not reused
        // for `[None, Some("x")]`: `None` does not say what `Some` holds, so
        // the elements are checked until one does (ADR 0236).
        let (out, trapped, _) = compiles(
            r#"
fn count[T](xs: Array[Option[T]]) -> Int {
  let mut n = 0
  for x in xs {
    match x {
      Some(v) => {
        let w = v
        n += 1
      }
      None => {}
    }
  }
  n
}
fn pairs[T](xs: Array[(Int, Option[T])]) -> Int {
  let mut n = 0
  for p in xs {
    let (k, x) = p
    match x {
      Some(v) => {
        let w = v
        n += k
      }
      None => {}
    }
  }
  n
}
fn main() effects { Console } {
  let a = count([Some(1), None])
  let b = count([None, Some("x"), Some("y")])
  let nones: Array[Option[Bool]] = [None, None]
  let c = count(nones)
  let d = pairs([(1, Some(2.5))])
  let e = pairs([(1, None), (2, Some([3]))])
  println((a, b, c, d, e))
}
"#,
        );
        assert!(!trapped);
        assert_eq!(out, "(1, 2, 0, 1, 2)\n");
    }

    #[test]
    fn built_in_trait_objects_do_not_pin_the_element_type() {
        // Scalars, options and tuples that implement a trait may stand in
        // trait objects of other types in one array, so no element pins the
        // type of the others (ADR 0080, ADR 0174, ADR 0236).
        let (out, trapped, _) = compiles(
            r#"
trait Show { fn show(self: Self) -> String }
impl Show for Int { fn show(self: Self) -> String { "i" } }
impl Show for String { fn show(self: Self) -> String { "s" } }
impl[T] Show for Option[T] { fn show(self: Self) -> String { "o" } }
impl[A, B] Show for (A, B) { fn show(self: Self) -> String { "t" } }
fn count[T](xs: Array[Option[T]]) -> Int {
  let mut n = 0
  for x in xs {
    match x {
      Some(v) => {
        let w = v
        n += 1
      }
      None => {}
    }
  }
  n
}
fn main() effects { Console } {
  let a: Array[Option[dyn Show]] = [Some(1), Some("x"), None]
  let b: Array[Option[dyn Show]] = [Some(Some(1)), Some((1, 2)), Some(Some("y"))]
  let c: Array[Option[dyn Show]] = [Some((1, 2)), Some(("z", 2))]
  println((count(a), count(b), count(c)))
}
"#,
        );
        assert!(!trapped);
        assert_eq!(out, "(2, 3, 2)\n");
    }

    #[test]
    fn value_rejections_back_off() {
        // A loop over strings is rejected because of the values it sees, so
        // it is tried again, but less often each time (ADR 0224): a thousand
        // calls compile it about log2(1000) times. Once its values become
        // numbers it compiles.
        let (out, trapped, n) = compiles(
            r#"
fn total(ps: Array[String]) -> Int {
  let mut s = 0
  for p in ps { s += p.len() }
  s
}
fn sum(xs: Array[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}
fn main() effects { Console } {
  let mut t = 0
  for k in 0..<1000 { t += total([k.to_string(), "a"]) }
  let mut u = 0
  for k in 0..<1000 { u += sum([k, 1]) }
  println((t, u))
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("(3890, 500500)\n", false));
        assert!(n <= 16, "{n}");
    }

    #[test]
    fn named_functions_in_loops_stop_recompiling() {
        // `f` holds a named function, which is inlined under a guard on the
        // value (ADR 0224); `g` holds one that cannot be inlined, so that
        // loop is given up on after a few attempts, not recompiled on every
        // call.
        let (out, trapped, n) = compiles(
            r#"
fn sq(x: F64) -> F64 { x * x }
fn checked(x: F64) -> F64 requires x >= 0.0 { x }
fn sum(f: fn(F64) -> F64, n: Int) -> F64 {
  let mut s = 0.0
  for i in 0..<n { s += f(i.to_f64()) }
  s
}
fn main() effects { Console } {
  let mut t = 0.0
  for _ in 0..<100 { t += sum(sq, 3) + sum(checked, 2) }
  println(t)
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("600\n", false));
        assert!(n <= 2 + super::INLINE_RETRIES as usize, "{n}");
    }

    #[test]
    fn named_function_calls_compile_inline() {
        // Calls of named functions run inside the compiled loop (ADR 0224):
        // their parameters are copies, an early `return` ends only the
        // call, and a recursive or contracted function stays a call.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
fn eval_a(i: Int, j: Int) -> F64 { 1.0 / (((i + j) * (i + j + 1)).to_f64() / 2.0 + i.to_f64() + 1.0) }
fn u32(x: Int) -> Int { x & 0xFFFFFFFF }
fn clamp(mut x: Int, hi: Int) -> Int {
  if x > hi { return hi }
  x += 1
  x
}
fn first(xs: Array[Int], t: Int) -> Int {
  for i in 0..<xs.len() {
    if xs[i] == t { return i }
  }
  -1
}
fn bump(mut xs: Array[Int]) -> Int {
  xs[0] = xs[0] + 1
  xs[0]
}
fn main() effects { Console } {
  let mut u = 0.0
  let mut h = 0
  let mut c = 0
  let xs = [5, 6, 7]
  for i in 0..<100 {
    u += eval_a(i, 1)
    h = u32((h << 5) + h + i)
    c += clamp(i, 50) + first(xs, i % 8) + bump(xs)
  }
  println((u, h, c, xs))
}
"#,
        );
        assert_eq!(
            (out.as_str(), trapped),
            ("(1.202613122534412, 2157194198, 4348, [5, 6, 7])\n", false)
        );
        assert_eq!((n, TEMPLATES.with(Cell::get)), (1, 1));
    }

    #[test]
    fn shadowed_function_names_do_not_reuse_templates() {
        // The template inlines `f` because no local is named `f`; a run where
        // a closure `f` is in scope would call the closure.
        let (out, trapped, _) = compiles(
            r#"
fn f(x: Int) -> Int { x + 1 }
fn main() effects { Console } {
  let mut total = 0
  for round in 0..<2 {
    let mut s = 0
    for i in 0..<3 { s += f(i) }
    total += s
    if round == 0 {
      let f = fn(x: Int) { x * 100 }
      let mut t = 0
      for i in 0..<3 { t += f(i) }
      total += t
    }
  }
  println(total)
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("312\n", false));
    }

    #[test]
    fn literal_matches_compile() {
        // A match on Int, Char or Bool literals, ranges and or-patterns
        // runs in the compiled loop, as a statement and as a value.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
fn main() effects { Console } {
  let cs: Array[Char] = "+-<>[].,x".chars().collect()
  let mut s = 0
  let mut t = 0
  let mut flags = 0
  for i in 0..<1000 {
    match cs[i % 9] {
      '+' => { s += 1 },
      '-' => { s -= 1 },
      '<' | '>' => { t += 1 },
      '[' if i % 2 == 0 => { continue },
      c @ 'a'..='z' => { t += c.to_int() },
      _ => {},
    }
    s += match i % 7 {
      0 => 10,
      1..=3 => 1,
      n if n > 5 => n * 2,
      _ => 0,
    }
    flags += match i % 3 == 0 { true => 1, false => 0 }
  }
  println((s, t, flags))
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("(3364, 13542, 334)\n", false));
        assert_eq!((n, TEMPLATES.with(Cell::get)), (1, 1));
    }

    #[test]
    fn returns_leave_the_compiled_loop() {
        // A `return` in the nest ends the function: the evaluator
        // evaluates its value with the locals of that point (ADR 0224),
        // after the arrays went back to their bindings.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
fn search(xs: Array[Int], t: Int) -> (Int, Array[Int]) {
  let mut seen = []
  for i in 0..<xs.len() {
    let doubled = xs[i] * 2
    seen = seen.push(doubled)
    if xs[i] == t { return (i + doubled, seen) }
  }
  (-1, seen)
}
fn nested(n: Int) -> Int effects { Console } {
  if false { println(0) }
  let mut k = 0
  while true {
    for j in 0..<n {
      k += j
      if k > 20 { return k * 10 }
    }
  }
  0
}
fn each() -> Int {
  let xs = [1, 2, 3]
  for x in xs { if x == 2 { return x } }
  0
}
fn main() effects { Console } {
  println((search([4, 5, 6], 5), search([1], 9), nested(4), each()))
}
"#,
        );
        assert_eq!(
            (out.as_str(), trapped),
            ("((11, [8, 10]), (-1, [2]), 210, 2)\n", false)
        );
        assert_eq!((n, TEMPLATES.with(Cell::get)), (3, 3));
    }

    #[test]
    fn shifts_and_float_conversions_trap_like_the_evaluator() {
        // `<<` and `>>` drop the bits shifted out and trap on a negative
        // amount or one of 64 and more; `to_int().unwrap()` traps out of
        // the range of Int, with the evaluator's diagnostics.
        for (body, expected) in [
            ("c = (c << 1) + (c >> 2)", Ok("29\n")),
            ("c = c << (i * 70)", Err(("SHK-R001", "integer overflow"))),
            ("c = c >> (i - 5)", Err(("SHK-R001", "integer overflow"))),
            (
                "c = (x * 1.0e30).to_int().unwrap()",
                Err(("SHK-R003", "called unwrap on None")),
            ),
        ] {
            TEMPLATES.with(|c| c.set(0));
            let (out, error, _) = compiles_or_traps(&format!(
                r#"
fn main() effects {{ Console }} {{
  let mut c = 3
  let x = 1.0e300
  for i in 0..<3 {{ {body} }}
  println(c)
}}
"#
            ));
            match expected {
                Ok(text) => assert_eq!((out.as_str(), error.is_none()), (text, true), "{body}"),
                Err((code, message)) => {
                    let error = error.expect(body);
                    assert_eq!((error.code, error.message.as_ref()), (code, message));
                }
            }
            assert_eq!(TEMPLATES.with(Cell::get), 1, "{body}");
        }
    }

    #[test]
    fn values_compile_in_loops() {
        // Records, enums, options, tuples, arrays of them and their methods
        // run in the compiled loop (ADR 0236): one template per loop nest,
        // with the evaluator's results.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, n) = compiles(
            r#"
enum Tree { Leaf(Int), Node(Int, Tree, Tree) }
enum Kind { Wall, Space, Door }
struct V { x: F64, y: F64 }
struct Cell { on: Bool, ns: Array[Int] }
struct Bits { buf: Int, n: Int, out: Array[Int] }
impl Kind {
  fn open(self: Self) -> Bool {
    match self {
      Space | Door => true,
      _ => false,
    }
  }
}
impl V {
  fn add(self: Self, o: V) -> V { V { x: self.x + o.x, y: self.y + o.y } }
  fn dot(self: Self, o: V) -> F64 { self.x * o.x + self.y * o.y }
  fn unit(self: Self) -> V {
    let m = self.dot(self).sqrt()
    if m == 0.0 { V { x: 0.0, y: 0.0 } } else { V { x: self.x / m, y: self.y / m } }
  }
}
impl Bits {
  fn put(self: Self, b: Int) -> Self {
    let mut s = self
    s.buf = s.buf * 2 + b
    s.n += 1
    if s.n == 4 {
      s.out = s.out.push(s.buf)
      s.buf = 0
      s.n = 0
    }
    s
  }
  fn take(self: Self) -> (Int, Self) {
    let mut s = self
    let b = s.buf % 2
    s.buf = s.buf / 2
    (b, s)
  }
}
fn hit(v: V) -> Option[F64] {
  if v.x > 1.0 {
    return None
  }
  Some(v.x + v.y)
}
fn main() effects { Console } {
  let root = Node(0, Node(1, Leaf(7), Leaf(8)), Leaf(9))
  let mut t = root
  let mut leaves: Array[Int] = []
  for i in 0..<12 {
    t = match t {
      Node(_, l, r) => if i % 3 == 0 { r } else { l },
      Leaf(_) => t,
    }
    match t {
      Leaf(x) => {
        leaves = leaves.push(x)
        t = root
      },
      Node(_, _, _) => {},
    }
  }
  let mut ks = Array.filled(9, Kind.Wall)
  let mut open = 0
  for i in 0..<ks.len() {
    if i % 2 == 0 { ks[i] = Kind.Door }
    if ks[i] != Kind.Wall && ks[i].open() { open += 1 }
  }
  let mut acc = V { x: 0.0, y: 0.0 }
  let mut h = 0.0
  for i in 0..<8 {
    acc = acc.add(V { x: i.to_f64(), y: 1.0 }.unit())
    match hit(V { x: i.to_f64() * 0.25, y: 0.5 }) {
      Some(d) => { h += d },
      None => {},
    }
  }
  let mut cs: Array[Cell] = []
  for i in 0..<6 { cs = cs.push(Cell { on: i % 2 == 0, ns: [(i + 1) % 6, (i + 5) % 6] }) }
  for g in 0..<2 {
    for i in 0..<cs.len() {
      let mut c = 0
      for k in cs[i].ns { if cs[k].on { c += 1 } }
      cs[i].on = c == 1
    }
  }
  let mut b = Bits { buf: 0, n: 0, out: [] }
  let mut q = 0
  for i in 0..<10 {
    b = b.put(i % 2)
    loop {
      if b.n < 2 { break }
      b = b.put(1)
    }
    let (x, rest) = b.take()
    b = rest
    q += x
  }
  println((leaves, open, acc.x, h, cs.len(), b.out, q))
}
"#,
        );
        assert_eq!(
            (out.as_str(), trapped),
            (
                "([9, 7, 9, 7, 9, 7, 9, 7], 5, 6.477283863566539, 5, 6, [7, 7, 7, 7, 7], 0)\n",
                false
            )
        );
        // The loop that builds `ns` with an array literal stays in the
        // evaluator.
        assert_eq!((n, TEMPLATES.with(Cell::get)), (6, 5));
    }

    #[test]
    fn value_places_trap_like_the_evaluator() {
        // An index out of bounds traps before the right-hand side runs, at
        // the index; an overflowing compound assignment at the variable.
        for (body, code, message, at) in [
            (
                "ps[i].y = t",
                "SHK-R007",
                "index 2 out of bounds for length 2",
                "i].y",
            ),
            (
                "ps[i] = P { x: t, y: i }",
                "SHK-R007",
                "index 2 out of bounds for length 2",
                "i] =",
            ),
            (
                "ps[i % 2].x += 4611686018427387904",
                "SHK-R001",
                "integer overflow",
                "ps[i % 2].x",
            ),
            (
                "ps[i % 2].x = ps[i % 2].x * 3000000000",
                "SHK-R001",
                "integer overflow",
                "ps[i % 2].x * 3",
            ),
        ] {
            TEMPLATES.with(|c| c.set(0));
            let src = format!(
                r#"
struct P {{ x: Int, y: Int }}
fn main() effects {{ Console }} {{
  let mut ps = [P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}]
  let mut t = 0
  for i in 0..<5 {{
    t += ps[i % 2].x
    {body}
  }}
  println(t)
}}
"#
            );
            let (_, error, _) = compiles_or_traps(&src);
            let error = error.expect(body);
            assert_eq!(
                (error.code, error.message.as_ref()),
                (code, message),
                "{body}"
            );
            assert!(src[error.span.start..].starts_with(at), "{body}");
            assert_eq!(TEMPLATES.with(Cell::get), 1, "{body}");
        }
    }

    #[test]
    fn value_paths_read_like_the_evaluator() {
        // `n.cs[n.ix[k]].w` reads in place: the results of the evaluator,
        // and each index is checked before the next one is evaluated.
        TEMPLATES.with(|c| c.set(0));
        let (out, trapped, _) = compiles(
            r#"
struct C { ns: Array[Int], w: F64 }
struct N { cs: Array[C], ix: Array[Int], q: (Int, Array[Int]) }
fn main() effects { Console } {
  let mut n = N { cs: [C { ns: [1, 2], w: 0.5 }, C { ns: [3], w: 1.5 }], ix: [1, 0, 1], q: (4, [5, 6]) }
  let mut t = 0.0
  let mut s = 0
  for k in 0..<3 {
    t += n.cs[n.ix[k]].w
    s += n.cs[n.ix[k]].ns[0] + n.cs[k % 2].ns.len() + n.q.1[k % 2]
    n.cs[k % 2].w = n.cs[k % 2].w * 2.0
  }
  println((t, s, n.cs[n.ix[2]].ns[n.ix[1]], n.cs[0].w, n.cs[1].w))
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("(5.5, 28, 3, 2, 3)\n", false));
        assert_eq!(TEMPLATES.with(Cell::get), 1);
        for (start, index, message, at) in [
            (0, "k - 1", "index -1 out of bounds for length 2", "k - 1]"),
            (
                2,
                "k * 9223372036854775807",
                "index 2 out of bounds for length 2",
                "k]",
            ),
        ] {
            let src = format!(
                r#"
struct C {{ ns: Array[Int] }}
fn main() effects {{ Console }} {{
  let cs = [C {{ ns: [1, 2] }}, C {{ ns: [3, 4] }}]
  let mut t = 0
  for k in {start}..<3 {{
    t += cs[k].ns[{index}]
  }}
  println(t)
}}
"#
            );
            let (_, error, _) = compiles_or_traps(&src);
            let error = error.expect(index);
            assert_eq!(
                (error.code, error.message.as_ref()),
                ("SHK-R007", message),
                "{index}"
            );
            assert!(src[error.span.start..].starts_with(at), "{index}");
        }
    }

    #[test]
    fn recursive_methods_are_not_inlined() {
        // A recursive call would be inlined forever: the loop stays with
        // the evaluator, and is not compiled again.
        let (out, trapped, n) = compiles(
            r#"
enum T { L, N(T) }
impl T {
  fn depth(self: Self) -> Int {
    match self {
      L => 0,
      N(c) => 1 + c.depth(),
    }
  }
}
fn main() effects { Console } {
  let t = N(N(L))
  let mut s = 0
  for i in 0..<100 { s += t.depth() }
  println(s)
}
"#,
        );
        assert_eq!((out.as_str(), trapped, n), ("200\n", false, 1));
    }

    /// A run's output, its trap (code, message and offset from the
    /// pushed expression) and the loop nests it compiled.
    type Run = (String, Option<(&'static str, String, usize)>, usize);

    /// Runs `body` in a loop over `xs` and `ys` twice: compiled, and with
    /// a statement the compiler rejects, so the evaluator runs it. Returns
    /// each output or trap, and the loop nests each run compiled.
    fn compiled_and_evaluated(xs: &str, ys: &str, body: &str) -> [Run; 2] {
        [false, true].map(|evaluated| {
            let rejected = if evaluated {
                "if out.len() < 0 { println(\"never\") }"
            } else {
                ""
            };
            let src = format!(
                r#"
fn main() effects {{ Console }} {{
  let xs = {xs}
  let ys = {ys}
  let mut out = [0]
  for x in xs {{
    for y in ys {{
      {rejected}
      out = out.push({body})
    }}
  }}
  println(out)
}}
"#
            );
            TEMPLATES.with(|c| c.set(0));
            let (out, error, _) = compiles_or_traps(&src);
            // The position from the start of the pushed expression.
            let site = src.find("out = out.push(").unwrap();
            let error = error.map(|d| (d.code, d.message.to_string(), d.span.start - site));
            (out, error, TEMPLATES.with(Cell::get))
        })
    }

    #[test]
    fn packed_ranges_and_views_compile_like_the_evaluator() {
        for (body, code) in [
            ("xs[1..<1].len()", None),
            ("xs[0..=1][1]", None),
            ("xs.view(0, 2)[1]", None),
            ("xs.view(2, 2).len()", None),
            ("xs.view(0, 3).len()", Some("SHK-R007")),
            ("xs.view(-1, 1)[0]", Some("SHK-R007")),
            ("xs.view(0, 1)[1]", Some("SHK-R007")),
            ("xs[2..<1].len()", Some("SHK-R003")),
            ("xs[-1..<1][0]", Some("SHK-R003")),
            ("xs[0..<3].len()", Some("SHK-R003")),
        ] {
            let [fast, slow] = compiled_and_evaluated("[7, 9]", "[1]", body);
            assert_eq!(fast.2, 1, "{body}");
            assert_eq!(fast.1.as_ref().map(|d| d.0), code, "{body}");
            assert_eq!((fast.0, fast.1), (slow.0, slow.1), "{body}");
        }
    }

    #[test]
    fn packed_ranges_and_views_keep_snapshots() {
        TEMPLATES.with(|c| c.set(0));
        let result = compiles(
            r#"
fn main() effects { Console } {
  let mut xs = [2, 3]
  let mut sum = 0
  for i in 0..<2 {
    let window = xs.view(0, 2)
    let mut copy = xs[0..<2]
    copy[i] += 1
    xs[i] += 10
    sum += window[i] + copy[i]
  }
  println((sum, xs))
}
"#,
        );
        assert_eq!(result, ("(12, [12, 13])\n".into(), false, 1));
        assert_eq!(TEMPLATES.with(Cell::get), 1);
    }

    #[test]
    fn packed_map_payloads_accept_dense_bytes() {
        let source = r#"
import std.bytes
fn main() -> Result[Unit, String] {
  let data = bytes.from_array([1, 2, 3])?.to_array()
  let m = Map.new().insert("a", data)
  let mut count = 0
  for i in 0..<2 {
    // evaluator
    match m.get("a") {
      Some(xs) => { count += xs[i] },
      None => {},
    }
  }
  assert count == 3
  Ok(())
}
"#;
        check_one_loop(source, "");
    }

    /// Force just the loop through the evaluator with an assertion, which
    /// the numeric compiler rejects. Both runs must pass the source's own
    /// assertions, and the template count verifies which path actually ran.
    fn check_one_loop(source: &str, expected: &str) {
        let interpreted = source.replace("// evaluator", "if false { let up = \"a\".to_upper() }");
        for (src, templates) in [(source, 1), (interpreted.as_str(), 0)] {
            let program =
                shiki_syntax::load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
            let checked = crate::check(&program).unwrap();
            TEMPLATES.with(|c| c.set(0));
            let mut out = vec![];
            checked.run(&mut out).unwrap();
            assert_eq!(TEMPLATES.with(Cell::get), templates, "{src}");
            assert_eq!(String::from_utf8(out).unwrap(), expected, "{src}");
        }
    }

    #[test]
    fn a_return_inside_a_value_leaves_the_compiled_loop() {
        check_one_loop(
            r#"
fn digits(data: Array[Int]) -> Result[Int, String] {
  let mut n = 0
  for i in 0..<data.len() {
    // evaluator
    let c = data[i]
    let d = if c < 10 { c } else if c < 20 { c - 10 } else { return Err("bad " + c.to_string() + " at " + i.to_string() + " after " + n.to_string()) }
    n = n * 10 + d
  }
  Ok(n)
}

fn main() {
  assert digits([1, 12, 3]) == Ok(123)
  assert digits([4, 15, 77, 1]) == Err("bad 77 at 2 after 45")
}
"#,
            "",
        );
    }

    #[test]
    fn packed_hypot_preserves_extremes_and_special_values() {
        check_one_loop(
            r#"
fn main() effects { Console } {
  let inf = 1.0 / 0.0
  let nan = 0.0 / 0.0
  let xs = [3.0, 1e308, 1e-308, -0.0, -0.0, inf, -inf, nan, inf, nan]
  let ys = [4.0, 1e308, 1e-308, 0.0, -0.0, 1.0, 0.0, 2.0, nan, -inf]
  let mut out: Array[F64] = []
  for i in 0..<xs.len() {
    // evaluator
    out = out.push(xs[i].hypot(ys[i]))
  }
  assert out[0] == 5.0
  assert (out[1] / 1e308 - 2.0.sqrt()).abs() < 1e-15
  assert (out[2] / 1e-308 - 2.0.sqrt()).abs() < 1e-15
  assert out[3].to_bits() == 0 && out[4].to_bits() == 0
  assert out[5] == inf && out[6] == inf && out[7].is_nan()
  assert out[8] == inf && out[9] == inf
}
"#,
            "",
        );
    }

    #[test]
    fn packed_sqrt_canonicalizes_only_nan_results() {
        check_one_loop(
            r#"
fn main() effects { Console } {
  let inputs = [-(0.0 / 0.0), -4.0, -0.0, 1.0 / 0.0, 4.0]
  let mut roots: Array[F64] = []
  for i in 0..<inputs.len() {
    // evaluator
    roots = roots.push(inputs[i].sqrt())
  }
  println(roots[0].to_bits())
  println(roots[1].to_bits())
  println(roots[2].to_bits())
  println(roots[3].to_bits())
  assert roots[4] == 2.0
}
"#,
            "9221120237041090560\n9221120237041090560\n9223372036854775808\n9218868437227405312\n",
        );
    }

    #[test]
    fn packed_last_use_reads_bounds_and_index_before_moving_the_base() {
        // A Map in scope enables move analysis. Each loop-local receiver
        // is at its last use and is also read by its own bound or index.
        for (body, expected) in [
            ("let w = xs\n    acc += w[1..<w.len()].len()", "6\n"),
            (
                "let w = xs\n    let r = w[1..<w.len()]\n    acc += r.len()",
                "6\n",
            ),
            (
                "let w = xs\n    acc += bytes.from_utf8(w[1..<w.len()])?.len()",
                "6\n",
            ),
            (
                "let field = xs[semi + 1..<end]\n    acc += field[field.len() - 1] - 48",
                "2\n",
            ),
            ("let v = xs.view(0, 4)\n    acc += v[v.len() - 1]", "132\n"),
        ] {
            let source = format!(
                r#"
import std.bytes
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let m = Map.new().insert("a", 1)
  let xs = [65, 59, 49, 66]
  let semi = 1
  let end = 3
  let mut acc = 0
  for i in 0..<2 {{
    // evaluator
    {body}
  }}
  assert m.get("a") == Some(1)
  println(acc)
  Ok(())
}}
"#
            );
            check_one_loop(&source, expected);
        }
    }

    #[test]
    fn packed_map_insert_preserves_shared_keys() {
        check_one_loop(
            r#"
fn main() {
  let key = "long key".repeat(5)
  let mut m: Map[String, String] = Map.new()
  for i in 0..<2 {
    // evaluator
    m = m.insert(key, key)
    m = m.insert(key + "!", key)
  }
  assert m.get(key) == Some(key)
  assert m.get(key + "!") == Some(key)
}
"#,
            "",
        );
    }

    #[test]
    fn packed_utf8_and_map_updates_stay_in_the_scan_loop() {
        let source = r#"
import std.bytes

struct Stats { sum: Int, count: Int }

fn scan(buf: Array[Int], mut stats: Map[String, Stats]) -> Result[(Map[String, Stats], Array[Int]), String] {
  let mut start = 0
  let mut semi = -1
  let mut i = 0
  while i < buf.len() {
    // evaluator
    if buf[i] == 59 {
      semi = i
    } else if buf[i] == 10 && semi >= start {
      let name = bytes.from_utf8(buf[start..<semi])?
      let mut end = i
      if buf[i - 1] == 13 { end -= 1 }
      let temp = buf[end - 1] - 48
      match stats.get(name) {
        Some(s) => { stats = stats.insert(name, Stats { sum: s.sum + temp, count: s.count + 1 }) },
        None => { stats = stats.insert(name, Stats { sum: temp, count: 1 }) },
      }
      start = i + 1
    }
    i += 1
  }
  Ok((stats, buf[start..<i]))
}

fn main() -> Result[Unit, String] {
  let empty: Map[String, Stats] = Map.new()
  // Split the three-byte 東 after its first byte. Supply the final LF at EOF.
  let (a, tail) = scan([65,59,49,13,10,230], empty)?
  let (b, rest) = scan(tail.extend([157,177,59,50,10,65,59,51]), a)?
  let (c, _) = scan(rest.push(10), b)?
  assert c.get("東").unwrap().sum == 2
  assert c.get("A").unwrap().count == 2
  assert c.get("A").unwrap().sum == 4
  assert b.get("A").unwrap().sum == 1
  assert empty.is_empty()
  let (d, _) = scan([59,52,10], c)?
  assert d.get("").unwrap().sum == 4
  let long = "駅".repeat(15)
  let (e, _) = scan(bytes.utf8(long + ";5\n")?, d)?
  assert e.get(long).unwrap().sum == 5
  assert scan([195,59,49,10], d).unwrap_err() == "invalid UTF-8"
  assert scan([255,256,59,49,10], d).unwrap_err() == "byte outside 0..255"
  Ok(())
}
"#;
        check_one_loop(source, "");
    }

    #[test]
    fn int_methods_compile_like_the_evaluator() {
        // The Int methods that compile to registers (#225) give the
        // evaluator's results at the edges of Int and of the bit width.
        let edges = "[-9223372036854775807 - 1, -9223372036854775807, -65, -64, -63, -2, -1, 0, 1, 2, 3, 62, 63, 64, 65, 9223372036854775807]";
        for body in [
            "x.wrapping_add(y)",
            "x.wrapping_sub(y)",
            "x.wrapping_mul(y)",
            "x.saturating_add(y)",
            "x.saturating_sub(y)",
            "x.saturating_mul(y)",
            "x.rotate_left(y)",
            "x.rotate_right(y)",
            "x.min(y).wrapping_add(x.max(y).signum())",
            "x.signum().wrapping_add(y.wrapping_neg())",
            "x.count_ones() * 1000 + x.count_zeros()",
            "x.leading_zeros() * 1000 + x.trailing_zeros()",
            "x.swap_bytes()",
            "if x.is_power_of_two() { 1 } else { 0 }",
            "if x.bit(y.rem_euclid(64)) { 1 } else { 0 }",
            "(x % 1000).pow(y.rem_euclid(5))",
            "x.clamp(y.min(0), y.max(0))",
            "x.clamp(-3, 3).rem_euclid(5) + x.saturating_sub(1).clamp(0, 9)",
        ] {
            let [compiled, evaluated] = compiled_and_evaluated(edges, edges, body);
            assert_eq!(compiled.1, None, "{body}");
            assert_eq!(compiled.0, evaluated.0, "{body}");
            assert_eq!((compiled.2, evaluated.2), (1, 0), "{body}");
        }
        // The traps: the code, message and position of the evaluator's.
        for (xs, ys, body, code) in [
            ("[2]", "[-1]", "x.pow(y)", "SHK-R007"),
            ("[0]", "[-3]", "x.pow(y)", "SHK-R007"),
            ("[2]", "[63, 64]", "x.pow(y)", "SHK-R001"),
            ("[-3037000500]", "[2]", "x.pow(y)", "SHK-R001"),
            ("[5]", "[64]", "if x.bit(y) { 1 } else { 0 }", "SHK-R001"),
            ("[5]", "[-1]", "if x.bit(y) { 1 } else { 0 }", "SHK-R001"),
            ("[5]", "[1]", "x.clamp(y, 0)", "SHK-R003"),
            (
                "[-9223372036854775807 - 1]",
                "[1]",
                "x.abs() + y",
                "SHK-R001",
            ),
        ] {
            let [compiled, evaluated] = compiled_and_evaluated(xs, ys, body);
            let error = compiled.1.as_ref().expect(body);
            assert_eq!(error.0, code, "{body}");
            assert_eq!(compiled.1, evaluated.1, "{body}");
            assert_eq!((compiled.2, evaluated.2), (1, 0), "{body}");
        }
    }

    /// The output or trap of a loop, compiled and by the evaluator.
    fn compiled_and_interpreted(before: &str, body: &str, after: &str) {
        let run = |rejected: &str| {
            TEMPLATES.with(|c| c.set(0));
            let (out, error, _) = compiles_or_traps(&format!(
                "struct P {{ n: Int, m: Int }}\nfn main() effects {{ Console }} {{\n{before}\nfor i in 0..<6 {{\n{body}\n{rejected}}}\n{after}\n}}\n"
            ));
            let error = error.map(|d| (d.code, d.message.to_string(), d.span));
            (out, error, TEMPLATES.with(Cell::get))
        };
        let compiled = run("");
        let evaluated = run("if i < 0 { println(\"never\") }");
        assert_eq!(
            (&compiled.0, &compiled.1),
            (&evaluated.0, &evaluated.1),
            "{body}"
        );
        assert_eq!((compiled.2, evaluated.2), (1, 0), "{body}");
    }

    #[test]
    fn chained_pushes_compile_like_the_evaluator() {
        let ints = "let mut xs: Array[Int] = []";
        for (before, body) in [
            (ints, "xs = xs.push(i).push(i * 10)"),
            (ints, "xs = xs.push(i).push(i + 1).push(i + 2)"),
            // Every item sees the array before the statement.
            (ints, "xs = xs.push(xs.len()).push(xs.len())"),
            (
                "let mut xs = [7]",
                "xs = xs.push(xs[xs.len() - 1] + 1).push(xs[0]).push(xs.len())",
            ),
            ("let mut xs = [1.5]", "xs = xs.push(xs[i]).push(0.5)"),
            // Another name of the array keeps its value.
            (
                "let a = [1, 2]\nlet mut xs = a",
                "xs = xs.push(a.len()).push(i)",
            ),
            // Items that are not scalars, moved and shared.
            (
                "let p = P { n: 1, m: 2 }\nlet mut xs = [p]",
                "xs = xs.push(p).push(P { n: i, m: xs.len() }).push(p)",
            ),
            (
                "let mut xs = [P { n: 0, m: 0 }]",
                "xs = xs.push(xs[i]).push(P { n: xs.len(), m: i }).push(xs[xs.len() - 1])",
            ),
            // A trap in the first, the second and the last item.
            (ints, "xs = xs.push(10 / (i - 3)).push(1)"),
            (ints, "xs = xs.push(1).push(10 / (i - 3))"),
            (
                "let mut xs = [1]",
                "xs = xs.push(1).push(2).push(xs[xs.len() + i - 4])",
            ),
            (
                "let mut xs = [1]",
                "xs = xs.push(1 / (i - 2)).push(xs[i + 5])",
            ),
        ] {
            compiled_and_interpreted(before, body, "println(xs)");
        }
        compiled_and_interpreted(
            "let a = [1, 2]\nlet mut xs = a\nlet mut n = 0",
            "xs = xs.push(i).push(i)\nlet b = xs\nxs = xs.push(b.len()).push(xs.len())\nn += b.len()",
            "println((a, xs, n))",
        );
    }
}
