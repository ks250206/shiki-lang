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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    Scalar(Kind),
    Array(Kind),
    EmptyArray,
    /// A read-only `Array[Array[k]]` whose rows are indexed in place, so
    /// `a[i][k]` neither copies the row nor leaves the compiled loop.
    Rows(Kind),
}
use Type::{Array, EmptyArray, Rows, Scalar};

#[derive(Clone, Copy)]
struct Reg {
    ty: Type,
    id: usize,
}

#[derive(Clone, Copy)]
enum Op {
    Copy(usize, usize),
    Alias(usize, usize),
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
    Branch(usize, bool, usize),
    Jump(usize, Span),
    /// `return` from the function around the loop nest: the evaluator
    /// evaluates the returned expression of this site (ADR 0214).
    Return(usize),
}

#[derive(Default)]
struct Frame {
    words: Vec<u64>,
    arrays: Vec<Option<Arc<Packed>>>,
    rows: Vec<Kind>,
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
/// or under a deadline it traps once the scope is cancelled (ADR 0216).
pub(super) type Poll<'p> = Option<&'p dyn Fn(Span) -> Fallible<()>>;

/// Runs the code to its end, or to a `return`: then the index of its site.
fn execute_ops(
    code: &[Op],
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
    poll: Poll,
) -> Fallible<Option<usize>> {
    use Op::*;
    let mut pc = 0;
    let mut ticks: u8 = 0;
    while pc < code.len() {
        let op = code[pc];
        pc += 1;
        match op {
            Copy(d, s) => w[d] = w[s],
            Alias(d, s) => a[d] = a[s].clone(),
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
            AddF64(d, x, y) => w[d] = (f(w[x]) + f(w[y])).to_bits(),
            SubF64(d, x, y) => w[d] = (f(w[x]) - f(w[y])).to_bits(),
            MulF64(d, x, y) => w[d] = (f(w[x]) * f(w[y])).to_bits(),
            DivF64(d, x, y) => w[d] = (f(w[x]) / f(w[y])).to_bits(),
            RemF64(d, x, y) => w[d] = (f(w[x]) % f(w[y])).to_bits(),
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
            NegF64(d, x) => w[d] = (-f(w[x])).to_bits(),
            AbsF64(d, x) => w[d] = f(w[x]).abs().to_bits(),
            SqrtF64(d, x) => w[d] = f(w[x]).sqrt().to_bits(),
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
            Branch(i, b, target) if (w[i] != 0) == b => pc = target,
            Branch(..) => {}
            Jump(target, span) => {
                if target < pc {
                    ticks = ticks.wrapping_add(1);
                    if ticks == 0 {
                        #[cfg(target_family = "wasm")]
                        crate::portable::check(span)?;
                        if let Some(poll) = poll {
                            poll(span)?;
                        }
                    }
                }
                pc = target;
            }
            Return(site) => return Ok(Some(site)),
        }
    }
    Ok(None)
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
    /// numeric field of a record (ADR 0219). A writable one is moved out of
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

/// What an inlined call found under its name, checked before each run.
#[derive(Clone, PartialEq)]
enum Guard {
    /// A closure value, by the address of its definition (ADR 0090).
    Closure(usize),
    /// A function value of this named function (ADR 0214).
    Named(String),
}

/// A `return` in the loop nest. The evaluator evaluates its expression with
/// the locals that are in registers at that point (ADR 0214).
#[derive(Clone)]
struct ReturnSite {
    span: Span,
    locals: Vec<(String, Reg)>,
}

/// How a compiled loop nest ended.
pub(super) enum Outcome {
    Done,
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
    returns: Vec<ReturnSite>,
    /// Nesting of inlined calls: the evaluator's depth limit still applies.
    calls: usize,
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
    /// array of records or an empty array (ADR 0214). Other values may come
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

pub(super) type Cache = HashMap<(usize, Span), CacheEntry, crate::types::SpanState>;

struct LoopCtx {
    label: Option<String>,
    local_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

/// An inlined body: its parameters and lets are the locals from `barrier`.
/// In a closure every other name is one of its captures; a named function
/// has none (ADR 0214).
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
}

/// The body that a call inlines.
enum Callee<'e> {
    Closure(Vec<String>, &'e shiki_syntax::Closure, &'e super::Scope),
    /// A named function, and the path of the function value that named it.
    Function(Option<Vec<String>>, &'e shiki_syntax::Function),
}

// Closures inlined within one another: deeper calls use the evaluator.
const INLINE_DEPTH: usize = 4;

struct Compiler<'e> {
    env: &'e Env,
    globals: &'e Globals<'e>,
    // Fixed-width literals (`let b: U8 = 200`) stay in the evaluator.
    literals: &'e crate::types::SpanMap<Width>,
    /// The uses of array consts, and the arrays built for them so far.
    constant_arrays: &'e std::collections::HashSet<Span>,
    constants: &'e mut crate::types::SpanMap<Value>,
    /// Whether calls of named functions may be inlined: not while a
    /// profile counts calls or a notebook replaces functions.
    functions: bool,
    locals: Vec<(&'e str, Reg)>,
    captures: Vec<(Source, Reg)>,
    guards: Vec<(Vec<String>, Guard)>,
    unbound: Vec<String>,
    returns: Vec<ReturnSite>,
    /// The array registers of `for x in xs` snapshots in scope.
    snapshots: Vec<usize>,
    inlines: Vec<Inline<'e>>,
    calls: usize,
    // Array registers that only alias immutable values and are never written.
    borrowed: Vec<usize>,
    loops: Vec<LoopCtx>,
    frame: Frame,
    dynamic_reject: bool,
    // Set when inlining a closure call failed (ADR 0090).
    uninlined: bool,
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

fn execute_template(
    tmpl: &Template,
    env: &mut Env,
    depth: usize,
    poll: Poll,
) -> Option<Fallible<Outcome>> {
    // A call at the evaluator's depth limit must trap as it would there.
    if depth + tmpl.calls > MAX_DEPTH {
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
    let mut moved: Vec<(usize, &str, Reg)> = Vec::with_capacity(tmpl.captures.len());
    // Writable columns and record fields, with a scalar's value on entry.
    let mut columns: Vec<(usize, &str, &str, Reg, u64)> = vec![];
    for (source, reg) in &tmpl.captures {
        let (value, writable) = match source {
            Source::Column(name, shared, field) => {
                let (scope, owner) = binding(env, name)?;
                if matches!(env[scope], super::ScopeFrame::Shared(_)) != *shared {
                    return None;
                }
                let value = column(owner, field)?;
                // Only packed columns: an element store keeps the length.
                // A record field may also be a scalar, or rows only read.
                let record = matches!(owner, Value::Record(..));
                if !matches!(value, Value::Array(Buffer::Packed(_), 1))
                    && !(record && matches!(reg.ty, Scalar(_) | Rows(_)))
                {
                    return None;
                }
                if !*shared && !matches!(reg.ty, Rows(_)) {
                    let word = Kind::scalar(value).map_or(0, |(_, w)| w);
                    columns.push((scope, name.as_str(), field.as_str(), *reg, word));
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
        if let Array(k) = reg.ty {
            let value = env[scope].get_mut(name).unwrap();
            let packed = match std::mem::replace(value, UNIT) {
                Value::Array(Buffer::Packed(xs), 1) => xs,
                Value::Array(Buffer::Values(vs), 1) if vs.is_empty() => Arc::new(Packed::empty(k)),
                _ => unreachable!(),
            };
            arrays[reg.id] = Some(packed);
        }
    }
    // A writable column leaves its Soa or record for the loop. The owner is
    // unshared first, so a snapshot of it keeps the old column.
    for &(scope, name, field, reg, _) in &columns {
        if let Array(_) = reg.ty {
            let slot = column_slot(env, scope, name, field);
            let Value::Array(Buffer::Packed(xs), 1) = std::mem::replace(slot, UNIT) else {
                unreachable!()
            };
            arrays[reg.id] = Some(xs);
        }
    }
    let result = execute_ops(&tmpl.code, &mut words, &mut arrays, &rows, poll);
    // The locals a `return` sees, before the arrays go back to their bindings.
    let result = result.map(|exit| match exit {
        None => Outcome::Done,
        Some(site) => {
            let site = &tmpl.returns[site];
            let locals = site
                .locals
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
                        EmptyArray | Rows(_) => unreachable!("checked local register"),
                    };
                    (name.clone(), value)
                })
                .collect();
            Outcome::Return(site.span, locals)
        }
    });
    for (scope, name, field, reg, word) in columns {
        match reg.ty {
            Array(_) => {
                let packed = arrays[reg.id].take().unwrap();
                *column_slot(env, scope, name, field) = Value::Array(Buffer::Packed(packed), 1);
            }
            // A field the loop did not change keeps its record unshared.
            Scalar(k) if words[reg.id] != word => {
                *column_slot(env, scope, name, field) = k.value(words[reg.id]);
            }
            _ => {}
        }
    }
    for (scope, name, reg) in moved {
        if let Some(slot) = env[scope].get_mut(name) {
            match reg.ty {
                Array(_) => {
                    let packed = arrays[reg.id].take().unwrap();
                    *slot = if packed.data.is_empty() {
                        Value::Array(Buffer::Values(Arc::new(Vec::new())), 1)
                    } else {
                        Value::Array(Buffer::Packed(packed), 1)
                    };
                }
                EmptyArray | Rows(_) => {}
                Scalar(k) => *slot = k.value(words[reg.id]),
            }
        }
    }
    Some(result)
}

/// What the evaluator lets a compiled loop nest do.
pub(super) struct Options<'p> {
    /// Inline calls of named functions (ADR 0214).
    pub functions: bool,
    pub poll: Poll<'p>,
}

pub(super) fn run(
    expr: &Expr,
    env: &mut Env,
    globals: &Globals,
    constants: &mut crate::types::SpanMap<Value>,
    cache: &mut Cache,
    depth: usize,
    options: Options,
) -> Option<Fallible<Outcome>> {
    let key = (expr as *const Expr as usize, expr.span);
    let poll = options.poll;
    if let Some(entry) = cache.get_mut(&key) {
        match entry {
            CacheEntry::Reject => return None,
            CacheEntry::Compiled(tmpls, failures) => {
                for tmpl in tmpls.iter() {
                    if let Some(res) = execute_template(tmpl, env, depth, poll) {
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
    let mut compiler = Compiler {
        env,
        globals,
        literals: &globals.literals,
        constant_arrays: &globals.constant_arrays,
        constants,
        functions: options.functions,
        locals: vec![],
        captures: vec![],
        guards: vec![],
        unbound: vec![],
        returns: vec![],
        snapshots: vec![],
        inlines: vec![],
        calls: 0,
        borrowed: vec![],
        loops: vec![],
        frame: Frame::default(),
        dynamic_reject: false,
        uninlined: false,
    };
    if compiler.statement_expr(expr).is_none() {
        let (tries, failures) = match cache.get_mut(&key) {
            Some(CacheEntry::Compiled(_, failures)) => {
                *failures = failures.saturating_add(1);
                return None;
            }
            Some(CacheEntry::Reject) => return None,
            Some(CacheEntry::Uninlined(n)) => (*n + 1, 0),
            Some(CacheEntry::Backoff { failures, .. }) => (1, *failures),
            None => (1, 0),
        };
        if !compiler.dynamic_reject || (compiler.uninlined && tries >= INLINE_RETRIES) {
            cache.insert(key, CacheEntry::Reject);
        } else if compiler.uninlined {
            cache.insert(key, CacheEntry::Uninlined(tries));
        } else {
            // The first retry is at the next entry, then after 1, 3, 7, ...
            let failures = failures.saturating_add(1);
            let wait = (1u32 << (failures - 1).min(24)) - 1;
            cache.insert(key, CacheEntry::Backoff { failures, wait });
        }
        return None;
    }
    #[cfg(test)]
    tests::TEMPLATES.with(|c| c.set(c.get() + 1));
    let Compiler {
        captures,
        guards,
        unbound,
        returns,
        calls,
        frame,
        ..
    } = compiler;
    let tmpl = Template {
        code: frame.code,
        init_words: frame.words,
        num_arrays: frame.arrays.len(),
        num_rows: frame.rows.len(),
        captures,
        guards,
        unbound,
        returns,
        calls,
    };
    // A fresh template fails only at the call depth limit. Keep the first
    // one for shallower calls, but never evict a working one for it.
    let result = execute_template(&tmpl, env, depth, poll);
    match cache.get_mut(&key) {
        Some(CacheEntry::Compiled(tmpls, _)) => {
            if result.is_some() {
                if tmpls.len() >= 4 {
                    tmpls.remove(0);
                }
                tmpls.push(tmpl);
            }
        }
        _ => {
            cache.insert(key, CacheEntry::Compiled(vec![tmpl], 0));
        }
    }
    result
}

impl<'e> Compiler<'e> {
    fn emit(&mut self, op: Op) {
        self.frame.code.push(op);
    }
    fn pc(&self) -> usize {
        self.frame.code.len()
    }
    fn patch(&mut self, at: usize) {
        let end = self.pc();
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) => *target = end,
            _ => unreachable!(),
        }
    }
    fn patch_to(&mut self, at: usize, target_pc: usize) {
        match &mut self.frame.code[at] {
            Op::Branch(_, _, target) | Op::Jump(target, _) => *target = target_pc,
            _ => unreachable!(),
        }
    }
    fn reg(&mut self, ty: Type) -> Reg {
        let id = match ty {
            Array(_) | EmptyArray => {
                self.frame.arrays.push(None);
                self.frame.arrays.len() - 1
            }
            Scalar(_) => {
                self.frame.words.push(0);
                self.frame.words.len() - 1
            }
            Rows(k) => {
                self.frame.rows.push(k);
                self.frame.rows.len() - 1
            }
        };
        Reg { ty, id }
    }
    fn constant(&mut self, k: Kind, word: u64) -> Reg {
        let r = self.reg(Scalar(k));
        self.frame.words[r.id] = word;
        r
    }
    fn lookup(&mut self, name: &'e Name) -> Option<Reg> {
        let name = name.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        if let Some((_, r)) = self.locals[barrier..]
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
        {
            return Some(*r);
        }
        // Inside an inlined closure every other name is one of its
        // captures; a named function has only its locals.
        let (source, value, shared) = if let Some(inline) = self.inlines.last() {
            let source = Source::Captured(inline.path.clone(), name.to_owned());
            (source, inline.captures?.get(name)?, true)
        } else {
            let (scope, value) = self
                .env
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, s)| s.get(name).map(|v| (i, v)))?;
            let shared = matches!(self.env[scope], super::ScopeFrame::Shared(_));
            (Source::Local(name.to_owned(), shared), value, shared)
        };
        if let Some((_, r)) = self.captures.iter().find(|(s, _)| same(s, &source)) {
            return Some(*r);
        }
        let Some(ty) = kind_of(value) else {
            return self.type_reject();
        };
        let reg = match ty {
            Scalar(k) => self.constant(k, Kind::scalar(value)?.1),
            _ => self.reg(ty),
        };
        // An immutable array is aliased and must never be written.
        if shared && !matches!(ty, Scalar(_)) {
            self.borrowed.push(reg.id);
        }
        self.captures.push((source, reg));
        Some(reg)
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
        self.borrowed.push(reg.id);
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
    /// `base.field` of a record (ADR 0219).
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
                _ if may_compile(value) => return self.type_reject(),
                // A field of another type never compiles.
                _ => return None,
            },
            _ => return self.type_reject(),
        };
        let reg = self.reg(ty);
        if shared && !matches!(ty, Scalar(_)) {
            self.borrowed.push(reg.id);
        }
        self.captures.push((source, reg));
        Some(reg)
    }
    /// The register of the scalar field `base.field` of a record, for an
    /// assignment to the field (ADR 0219).
    fn scalar_field(&mut self, base: &'e Name, field: &'e Name) -> Option<Reg> {
        let (scope, Value::Record(..)) = binding(self.env, &base.text)? else {
            return None;
        };
        // A captured record is immutable.
        if matches!(self.env[scope], super::ScopeFrame::Shared(_)) {
            return None;
        }
        let r = self.column(base, field)?;
        matches!(r.ty, Scalar(_)).then_some(r)
    }
    fn writable(&mut self, r: Reg) -> Option<()> {
        if matches!(r.ty, Rows(_)) {
            return None;
        }
        if !matches!(r.ty, Scalar(_)) && self.borrowed.contains(&r.id) {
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
            if text.contains('.')
                || text.starts_with('@')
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
    /// body without contracts that run (ADR 0214).
    fn function(&self, name: &str) -> Option<&'e shiki_syntax::Function> {
        if !self.functions {
            return None;
        }
        let globals = self.globals;
        let f = globals.functions.get(name)?.function;
        let ghost = |e: &Expr| globals.ghost_clause(e);
        (!f.asynchronous
            && !f.extern_c
            && !f.generator
            && !f.ghost
            && f.requires.iter().all(ghost)
            && f.ensures.iter().all(ghost)
            && f.decreases.as_ref().is_none_or(ghost))
        .then_some(f)
    }
    /// Inline a call. Arguments are evaluated in order in the caller's
    /// scope; the body sees only its parameters and a closure's captures.
    fn inline(&mut self, name: &'e Name, args: &'e [Expr]) -> Option<Reg> {
        let callee = self.callee(name)?;
        let (params, body): (Vec<&'e str>, &'e Expr) = match &callee {
            Callee::Closure(_, c, _) => (
                c.params.iter().map(|(p, _)| p.text.as_str()).collect(),
                &c.body,
            ),
            Callee::Function(_, f) => (
                f.params.iter().map(|(p, _)| p.text.as_str()).collect(),
                &f.body,
            ),
        };
        if params.len() != args.len() {
            return None;
        }
        let mut regs = Vec::with_capacity(args.len());
        for arg in args {
            regs.push(self.expr(arg)?);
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
            Callee::Function(path, f) => {
                if let Some(path) = &path {
                    let guard = (path.clone(), Guard::Named(f.name.text.clone()));
                    if !self.guards.contains(&guard) {
                        self.guards.push(guard);
                    }
                }
                (path.unwrap_or_default(), None, false)
            }
        };
        // Parameters are immutable (a `mut` one is rebound in the body), so
        // they share the argument registers.
        let barrier = self.locals.len();
        for (p, r) in params.into_iter().zip(regs) {
            self.locals.push((p, r));
        }
        self.inlines.push(Inline {
            path,
            captures,
            barrier,
            body: self.locals.len(),
            result: None,
            returns: vec![],
            snapshots: self.snapshots.len(),
        });
        self.calls = self.calls.max(self.inlines.len());
        let loops = std::mem::take(&mut self.loops);
        let value = self.value(body);
        self.loops = loops;
        let inline = self.inlines.pop().unwrap();
        // A `return` in the body writes the result register and jumps to
        // the end, where the tail's value joins it.
        let result = match (value, inline.result) {
            (Some(r), Some(d)) => self.assign(d, r).map(|()| d),
            (value, None) => value,
            (None, Some(_)) => None,
        };
        for j in inline.returns {
            self.patch(j);
        }
        // Another closure may be bound to the same name next time.
        if result.is_none() && closure {
            self.dynamic_reject = true;
            self.uninlined = true;
        }
        self.locals.truncate(barrier);
        result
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
        let d = self.reg(r.ty);
        self.assign(d, r)?;
        while self.locals.len() > depth {
            let (_, r) = self.locals.pop().unwrap();
            if matches!(r.ty, Type::Array(_)) {
                self.emit(Op::Release(r.id));
            }
        }
        Some(d)
    }
    fn type_reject<T>(&mut self) -> Option<T> {
        self.dynamic_reject = true;
        None
    }
    fn assign(&mut self, d: Reg, s: Reg) -> Option<()> {
        if d.ty != s.ty || d.ty == EmptyArray {
            return self.type_reject();
        }
        self.emit(match d.ty {
            Scalar(_) => Op::Copy(d.id, s.id),
            Array(_) => Op::Alias(d.id, s.id),
            // Rows are read in place through their binding only.
            Rows(_) => return None,
            EmptyArray => unreachable!(),
        });
        Some(())
    }
    fn snapshot(&mut self, e: &'e Expr) -> Option<Reg> {
        let s = self.expr(e)?;
        let d = self.reg(s.ty);
        self.assign(d, s)?;
        Some(d)
    }
    fn load(&mut self, a: Reg, i: Reg, span: Span) -> Option<Reg> {
        if i.ty != Scalar(Int) {
            return self.type_reject();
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
            if matches!(r.ty, Type::Array(_)) {
                self.frame.code.push(Op::Release(r.id));
            }
        }
    }
    fn statement(&mut self, stmt: &'e Statement) -> Option<()> {
        match stmt {
            Statement::Let { name, value, .. } => {
                if name.text == "_" {
                    self.expr(value)?;
                } else {
                    let r = self.snapshot(value)?;
                    self.locals.push((&name.text, r));
                }
            }
            // A plain pattern, such as the binding of a `mut` parameter.
            Statement::Bind(pattern, _, value) => match &pattern.kind {
                PatKind::Bind(name) => {
                    let r = self.snapshot(value)?;
                    self.locals.push((&name.text, r));
                }
                PatKind::Wild => {
                    self.expr(value)?;
                }
                _ => return None,
            },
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
            }
            Statement::Assign(n, path, op, rhs) => {
                // Nested places use the ordinary evaluator, except an
                // element of a Soa column (ADR 0109) and a numeric field of
                // a record or an element of its array field (ADR 0219).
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
                    self.assign(d, value)?;
                }
            }
            Statement::Discard(e) => self.statement_expr(e)?,
            _ => return None,
        }
        Some(())
    }
    fn statement_expr(&mut self, e: &'e Expr) -> Option<()> {
        if self.rewritten(e) {
            return None;
        }
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.control(e))
    }
    /// The checker replaced this expression (ADR 0104): only the
    /// evaluator runs the replacement.
    fn rewritten(&self, e: &Expr) -> bool {
        let rewrites = &self.globals.rewrites;
        !rewrites.is_empty() && rewrites.contains_key(&(std::ptr::from_ref(e) as usize))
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
            Break(label, None) => {
                let target = self.loop_index(label.as_ref())?;
                let loop_depth = self.loops[target].local_depth;
                self.release_since(loop_depth);
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.loops[target].breaks.push(j);
            }
            Continue(label) => {
                let target = self.loop_index(label.as_ref())?;
                let loop_depth = self.loops[target].local_depth;
                self.release_since(loop_depth);
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.loops[target].continues.push(j);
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
                self.statement_expr(body)?;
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
            }
            While(c, s, body)
                if s.form == LoopForm::Ordinary
                    && s.invariants.is_empty()
                    && s.decreases.is_none() =>
            {
                let loop_local_depth = self.locals.len();
                self.loops.push(LoopCtx {
                    label: s.label.as_ref().map(|l| l.text.clone()),
                    local_depth: loop_local_depth,
                    breaks: vec![],
                    continues: vec![],
                });
                let start = self.pc();
                let branch = self.condition(c)?;
                self.statement_expr(body)?;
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
            }
            Match(value, arms) => {
                let scrutinee = self.expr(value)?;
                self.arms(scrutinee, arms, None)?;
            }
            // In an inlined body: the result, then the end of the body.
            Return(Some(v)) if !self.inlines.is_empty() => {
                let r = self.expr(v)?;
                let inline = self.inlines.last().unwrap();
                let d = match inline.result {
                    Some(d) => d,
                    None => {
                        let d = self.reg(r.ty);
                        self.inlines.last_mut().unwrap().result = Some(d);
                        d
                    }
                };
                self.assign(d, r)?;
                let inline = self.inlines.last().unwrap();
                let snapshots = inline.snapshots;
                self.release_since(inline.body);
                for i in snapshots..self.snapshots.len() {
                    self.frame.code.push(Op::Release(self.snapshots[i]));
                }
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.inlines.last_mut().unwrap().returns.push(j);
            }
            // From the function around the nest: the evaluator evaluates
            // the result with the locals of this point (ADR 0214).
            Return(_) if self.inlines.is_empty() => {
                let locals = self
                    .locals
                    .iter()
                    .map(|(name, reg)| (name.to_string(), *reg))
                    .collect();
                self.emit(Op::Return(self.returns.len()));
                self.returns.push(ReturnSite {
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
            if matches!(r.ty, Type::Array(_)) {
                self.emit(Op::Release(r.id));
            }
        }
        Some(())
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
        let xs = self.expr(items)?;
        let (snapshot, len) = match xs.ty {
            Array(_) => {
                let d = self.reg(xs.ty);
                self.emit(Op::Alias(d.id, xs.id));
                self.snapshots.push(d.id);
                let len = self.reg(Scalar(Int));
                self.emit(Op::Len(len.id, d.id));
                (d, len)
            }
            Rows(_) => {
                let len = self.reg(Scalar(Int));
                self.emit(Op::RowsLen(len.id, xs.id));
                (xs, len)
            }
            _ => return self.type_reject(),
        };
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
            PatKind::Bind(n) => self.locals.push((&n.text, item)),
            PatKind::Wild => {}
            _ => return None,
        }
        self.loops.push(LoopCtx {
            label: label.map(|l| l.text.clone()),
            local_depth: self.locals.len(),
            breaks: vec![],
            continues: vec![],
        });
        self.statement_expr(body)?;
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
        // The loop variable and the snapshot end with the loop.
        self.locals.truncate(depth);
        if matches!(item.ty, Array(_)) {
            self.emit(Op::Release(item.id));
        }
        if matches!(snapshot.ty, Array(_)) {
            self.snapshots.pop();
            self.emit(Op::Release(snapshot.id));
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
        mut result: Option<&mut Option<Reg>>,
    ) -> Option<()> {
        let Scalar(kind) = scrutinee.ty else {
            return self.type_reject();
        };
        let mut ends = vec![];
        for arm in arms {
            let depth = self.locals.len();
            let mut next = vec![];
            if let Some(test) = self.pattern(&arm.pattern, scrutinee, kind)? {
                next.push(self.pc());
                self.emit(Op::Branch(test.id, false, 0));
            }
            if let Some(guard) = &arm.guard {
                next.push(self.condition(guard)?);
            }
            match result.as_deref_mut() {
                None => self.statement_expr(&arm.body)?,
                Some(slot) => {
                    let r = self.expr(&arm.body)?;
                    let d = *slot.get_or_insert_with(|| self.reg(r.ty));
                    self.assign(d, r)?;
                }
            }
            self.locals.truncate(depth);
            ends.push(self.pc());
            self.emit(Op::Jump(0, arm.body.span));
            for at in next {
                self.patch(at);
            }
        }
        for at in ends {
            self.patch(at);
        }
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
            return None;
        }
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.expression(e))
    }
    fn expression(&mut self, e: &'e Expr) -> Option<Reg> {
        use ExprKind::*;
        match &e.kind {
            Lit(l) => {
                if self.literals.contains_key(&e.span) {
                    return None;
                }
                let (k, w) = Kind::scalar(&Value::Lit(l.clone()))?;
                Some(self.constant(k, w))
            }
            Var(n) => self.lookup(n),
            Array(_) if self.constant_arrays.contains(&e.span) => self.constant_array(e),
            Field(base, field) if let Var(n) = &base.kind => self.column(n, field),
            Call(n, args) => self.inline(n, args),
            Block(stmts, Some(tail)) => self.block(stmts, tail, true),
            Index(xs, index) => {
                let a = self.expr(xs)?;
                let i = self.expr(index)?;
                self.load(a, i, index.span)
            }
            If(c, yes, Some(no)) => {
                let branch = self.condition(c)?;
                let a = self.expr(yes)?;
                let d = self.reg(a.ty);
                self.assign(d, a)?;
                let j = self.pc();
                self.emit(Op::Jump(0, e.span));
                self.patch(branch);
                let b = self.expr(no)?;
                self.assign(d, b)?;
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
                let l = self.expr(x)?;
                let r = self.expr(y)?;
                self.binary(op, l, r, e.span)
            }
            Match(value, arms) => {
                let scrutinee = self.expr(value)?;
                let mut result = None;
                self.arms(scrutinee, arms, Some(&mut result))?;
                result
            }
            // `F64.to_int()` is `None` out of the range of Int, where
            // `unwrap` traps.
            Method(x, n, args)
                if args.is_empty()
                    && n.text == "unwrap"
                    && let Method(y, m, inner) = &x.kind
                    && m.text == "to_int"
                    && inner.is_empty() =>
            {
                let y = self.expr(y)?;
                if y.ty != Scalar(Float) {
                    return self.type_reject();
                }
                let d = self.reg(Scalar(Int));
                self.emit(Op::F64ToInt(d.id, y.id, e.span));
                Some(d)
            }
            Method(x, n, args) if args.is_empty() => {
                let x = self.expr(x)?;
                match (x.ty, n.text.as_str()) {
                    (Type::Array(_) | Type::EmptyArray, "len") => {
                        let d = self.reg(Scalar(Int));
                        self.emit(Op::Len(d.id, x.id));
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
                    (Scalar(Int), "abs") => {
                        let d = self.reg(Scalar(Int));
                        self.emit(Op::AbsI64(d.id, x.id, e.span));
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
                    _ => {
                        if !self.captures.is_empty() {
                            self.dynamic_reject = true;
                        }
                        None
                    }
                }
            }
            Method(x, n, args) if args.len() == 1 => {
                let x = self.expr(x)?;
                let y = self.expr(&args[0])?;
                match (x.ty, y.ty, n.text.as_str()) {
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
                    _ => {
                        if !self.captures.is_empty() {
                            self.dynamic_reject = true;
                        }
                        None
                    }
                }
            }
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
                    _ => self.type_reject(),
                }
            }
            _ => None,
        }
    }
    fn un_f64(&mut self, x: Reg, ctor: fn(usize, usize) -> Op) -> Option<Reg> {
        let d = self.reg(Scalar(Float));
        self.emit(ctor(d.id, x.id));
        Some(d)
    }
    fn binary(&mut self, op: &str, x: Reg, y: Reg, span: Span) -> Option<Reg> {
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
    fn value_rejections_back_off() {
        // A loop over records is rejected because of the values it sees, so
        // it is tried again, but less often each time (ADR 0214): a thousand
        // calls compile it about log2(1000) times. Once its values become
        // numbers it compiles.
        let (out, trapped, n) = compiles(
            r#"
struct P { x: Int }
fn total(ps: Array[P]) -> Int {
  let mut s = 0
  for p in ps { s += p.x }
  s
}
fn sum(xs: Array[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}
fn main() effects { Console } {
  let mut t = 0
  for k in 0..<1000 { t += total([P { x: k }, P { x: 1 }]) }
  let mut u = 0
  for k in 0..<1000 { u += sum([k, 1]) }
  println((t, u))
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("(500500, 500500)\n", false));
        assert!(n <= 16, "{n}");
    }

    #[test]
    fn named_functions_in_loops_stop_recompiling() {
        // `f` holds a named function, which is inlined under a guard on the
        // value (ADR 0214); `g` holds one that cannot be inlined, so that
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
        // Calls of named functions run inside the compiled loop (ADR 0214):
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
        // evaluates its value with the locals of that point (ADR 0214),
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
fn nested(n: Int) -> Int {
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
}
