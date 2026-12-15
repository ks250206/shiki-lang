//! Compile a closed numeric loop nest once, avoiding repeated scope lookups,
//! Value construction and recursive dispatch for each scalar operation. Any
//! unsupported expression rejects the whole nest before touching the environment.
//! Control flow with observable calls, contracts, cancellation and debugging
//! stays in the ordinary evaluator.
use super::{Env, UNIT, Value};
use crate::array::{Buffer, Kind, Packed, offset};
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
    LtI64(usize, usize, usize),
    LeI64(usize, usize, usize),
    GtI64(usize, usize, usize),
    GeI64(usize, usize, usize),
    EqU64(usize, usize, usize),
    NeU64(usize, usize, usize),
    NotBool(usize, usize),
    IntToF64(usize, usize),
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

fn execute_ops(
    code: &[Op],
    w: &mut [u64],
    a: &mut [Option<Arc<Packed>>],
    rows: &[Option<RowsReg>],
) -> Fallible<()> {
    use Op::*;
    let mut pc = 0;
    #[cfg(target_family = "wasm")]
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
            LtI64(d, x, y) => w[d] = u64::from((w[x] as i64) < (w[y] as i64)),
            LeI64(d, x, y) => w[d] = u64::from((w[x] as i64) <= (w[y] as i64)),
            GtI64(d, x, y) => w[d] = u64::from((w[x] as i64) > (w[y] as i64)),
            GeI64(d, x, y) => w[d] = u64::from((w[x] as i64) >= (w[y] as i64)),
            EqU64(d, x, y) => w[d] = u64::from(w[x] == w[y]),
            NeU64(d, x, y) => w[d] = u64::from(w[x] != w[y]),
            NotBool(d, x) => w[d] = w[x] ^ 1,
            IntToF64(d, x) => w[d] = (w[x] as i64 as f64).to_bits(),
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
            Jump(target, _span) => {
                #[cfg(target_family = "wasm")]
                if target < pc {
                    ticks = ticks.wrapping_add(1);
                    if ticks == 0 {
                        crate::portable::check(_span)?;
                    }
                }
                pc = target;
            }
        }
    }
    Ok(())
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
    /// A packed column `name.field` of a struct of arrays (ADR 0109). A
    /// writable one is moved out of the Soa and put back, like a Local.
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

/// The column `field` of the struct of arrays `value`.
fn column<'v>(value: &'v Value, field: &str) -> Option<&'v Value> {
    match value {
        Value::Soa(soa, _) => soa.column_ref(field),
        _ => None,
    }
}

#[derive(Clone)]
pub(super) struct Template {
    code: Vec<Op>,
    init_words: Vec<u64>,
    num_arrays: usize,
    num_rows: usize,
    captures: Vec<(Source, Reg)>,
    /// Inlined closures by path and definition (ADR 0090).
    guards: Vec<(Vec<String>, usize)>,
    /// Nesting of inlined calls: the evaluator's depth limit still applies.
    calls: usize,
}

pub(super) enum CacheEntry {
    Reject,
    Compiled(Vec<Template>),
    /// Attempts that failed only because a called closure could not be
    /// inlined. The same closure usually comes back, so give up after a few.
    Uninlined(u8),
}

// Compile attempts for a loop whose closure calls keep failing to inline.
const INLINE_RETRIES: u8 = 8;

/// The evaluator's call depth limit (SHK-R005).
const MAX_DEPTH: usize = crate::CALL_DEPTH_LIMIT;

pub(super) type Cache = HashMap<(usize, Span), CacheEntry>;

struct LoopCtx {
    label: Option<String>,
    local_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

/// An inlined closure body: its parameters and lets are the locals from
/// `barrier`, and every other name is one of its captures.
struct Inline<'e> {
    path: Vec<String>,
    captures: &'e super::Scope,
    barrier: usize,
}

// Closures inlined within one another: deeper calls use the evaluator.
const INLINE_DEPTH: usize = 4;

struct Compiler<'e> {
    env: &'e Env,
    // Fixed-width literals (`let b: U8 = 200`) stay in the evaluator.
    literals: &'e crate::types::SpanMap<Width>,
    /// The uses of array consts, and the arrays built for them so far.
    constant_arrays: &'e std::collections::HashSet<Span>,
    constants: &'e mut HashMap<Span, Value>,
    locals: Vec<(&'e str, Reg)>,
    captures: Vec<(Source, Reg)>,
    guards: Vec<(Vec<String>, usize)>,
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

fn execute_template(tmpl: &Template, env: &mut Env, depth: usize) -> Option<Fallible<()>> {
    // A call at the evaluator's depth limit must trap as it would there.
    if depth + tmpl.calls > MAX_DEPTH {
        return None;
    }
    for (path, id) in &tmpl.guards {
        match closure(env, path)? {
            Value::Closure(c, ..) if Arc::as_ptr(c) as usize == *id => {}
            _ => return None,
        }
    }
    // Resolve every capture in `env` and verify its runtime type matches the template.
    let mut words = tmpl.init_words.clone();
    let mut arrays: Vec<Option<Arc<Packed>>> = vec![None; tmpl.num_arrays];
    let mut rows: Vec<Option<RowsReg>> = vec![None; tmpl.num_rows];
    let mut moved: Vec<(usize, &str, Reg)> = Vec::with_capacity(tmpl.captures.len());
    let mut columns: Vec<(usize, &str, &str, Reg)> = vec![];
    for (source, reg) in &tmpl.captures {
        let (value, writable) = match source {
            Source::Column(name, shared, field) => {
                let (scope, soa) = binding(env, name)?;
                if matches!(env[scope], super::ScopeFrame::Shared(_)) != *shared {
                    return None;
                }
                let value = column(soa, field)?;
                // Only packed columns: an element store keeps the length.
                if !matches!(value, Value::Array(Buffer::Packed(_), 1)) {
                    return None;
                }
                if !*shared {
                    columns.push((scope, name.as_str(), field.as_str(), *reg));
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
    // A writable column leaves its Soa for the loop. The Soa is unshared
    // first, so a snapshot of it keeps the old column.
    for &(scope, name, field, reg) in &columns {
        let Some(Value::Soa(soa, _)) = env[scope].get_mut(name) else {
            unreachable!()
        };
        let slot = Arc::make_mut(soa).column_slot(field).unwrap();
        let Value::Array(Buffer::Packed(xs), 1) = std::mem::replace(slot, UNIT) else {
            unreachable!()
        };
        arrays[reg.id] = Some(xs);
    }
    let result = execute_ops(&tmpl.code, &mut words, &mut arrays, &rows);
    for (scope, name, field, reg) in columns {
        let Some(Value::Soa(soa, _)) = env[scope].get_mut(name) else {
            unreachable!()
        };
        let packed = arrays[reg.id].take().unwrap();
        *Arc::make_mut(soa).column_slot(field).unwrap() = Value::Array(Buffer::Packed(packed), 1);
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

pub(super) fn run(
    expr: &Expr,
    env: &mut Env,
    literals: &crate::types::SpanMap<Width>,
    (constant_arrays, constants): (&std::collections::HashSet<Span>, &mut HashMap<Span, Value>),
    cache: &mut Cache,
    depth: usize,
) -> Option<Fallible<()>> {
    let key = (expr as *const Expr as usize, expr.span);
    if let Some(entry) = cache.get(&key) {
        match entry {
            CacheEntry::Reject => return None,
            CacheEntry::Compiled(tmpls) => {
                for tmpl in tmpls {
                    if let Some(res) = execute_template(tmpl, env, depth) {
                        return Some(res);
                    }
                }
                // Near the call depth limit no template runs; recompiling
                // would only add another that does not either.
                if tmpls.iter().all(|t| depth + t.calls > MAX_DEPTH) {
                    return None;
                }
            }
            CacheEntry::Uninlined(_) => {}
        }
    }
    #[cfg(test)]
    tests::COMPILES.with(|c| c.set(c.get() + 1));
    let mut compiler = Compiler {
        env,
        literals,
        constant_arrays,
        constants,
        locals: vec![],
        captures: vec![],
        guards: vec![],
        inlines: vec![],
        calls: 0,
        borrowed: vec![],
        loops: vec![],
        frame: Frame::default(),
        dynamic_reject: false,
        uninlined: false,
    };
    if compiler.statement_expr(expr).is_none() {
        let tries = match cache.get(&key) {
            Some(CacheEntry::Compiled(_) | CacheEntry::Reject) => return None,
            Some(CacheEntry::Uninlined(n)) => *n + 1,
            None => 1,
        };
        if !compiler.dynamic_reject || (compiler.uninlined && tries >= INLINE_RETRIES) {
            cache.insert(key, CacheEntry::Reject);
        } else if compiler.uninlined {
            cache.insert(key, CacheEntry::Uninlined(tries));
        }
        return None;
    }
    #[cfg(test)]
    tests::TEMPLATES.with(|c| c.set(c.get() + 1));
    let Compiler {
        captures,
        guards,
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
        calls,
    };
    // A fresh template fails only at the call depth limit. Keep the first
    // one for shallower calls, but never evict a working one for it.
    let result = execute_template(&tmpl, env, depth);
    match cache.get_mut(&key) {
        Some(CacheEntry::Compiled(tmpls)) => {
            if result.is_some() {
                if tmpls.len() >= 4 {
                    tmpls.remove(0);
                }
                tmpls.push(tmpl);
            }
        }
        _ => {
            cache.insert(key, CacheEntry::Compiled(vec![tmpl]));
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
        // Inside an inlined closure every other name is one of its captures.
        let (source, value, shared) = if let Some(inline) = self.inlines.last() {
            let source = Source::Captured(inline.path.clone(), name.to_owned());
            (source, inline.captures.get(name)?, true)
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
    /// arrays bound in the environment (ADR 0109).
    fn column(&mut self, base: &'e Name, field: &'e Name) -> Option<Reg> {
        let name = base.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        // Fields of numeric locals, captures and structs never compile, so
        // those loops are rejected for good; only a Soa column's storage
        // varies between runs.
        if !self.inlines.is_empty() || self.locals[barrier..].iter().any(|(n, _)| *n == name) {
            return None;
        }
        let (scope, soa @ Value::Soa(..)) = binding(self.env, name)? else {
            return None;
        };
        let shared = matches!(self.env[scope], super::ScopeFrame::Shared(_));
        let source = Source::Column(name.to_owned(), shared, field.text.clone());
        if let Some((_, r)) = self.captures.iter().find(|(s, _)| same(s, &source)) {
            return Some(*r);
        }
        let Some(value @ Value::Array(Buffer::Packed(_), 1)) = column(soa, &field.text) else {
            return self.type_reject();
        };
        let ty = kind_of(value)?;
        let reg = self.reg(ty);
        if shared {
            self.borrowed.push(reg.id);
        }
        self.captures.push((source, reg));
        Some(reg)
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
    /// The closure a call names, if it can be inlined: its runtime path, AST
    /// and captured values.
    fn callee(
        &mut self,
        name: &'e Name,
    ) -> Option<(Vec<String>, &'e shiki_syntax::Closure, &'e super::Scope)> {
        let text = name.text.as_str();
        let barrier = self.inlines.last().map_or(0, |i| i.barrier);
        // A numeric local is never a function.
        if self.locals[barrier..].iter().any(|(n, _)| *n == text) {
            return None;
        }
        let (path, value) = if let Some(inline) = self.inlines.last() {
            let mut path = inline.path.clone();
            path.push(text.to_owned());
            (path, inline.captures.get(text)?)
        } else {
            let value = self.env.iter().rev().find_map(|s| s.get(text))?;
            (vec![text.to_owned()], value)
        };
        // A named function or a too-deep nesting is usually there again next
        // time: count it as an inlining failure, so the loop is given up on.
        let Value::Closure(c, captures, _) = value else {
            self.uninlined = true;
            return self.type_reject();
        };
        if self.inlines.len() >= INLINE_DEPTH {
            self.uninlined = true;
            return self.type_reject();
        }
        Some((path, c.as_ref(), captures.as_ref()))
    }
    /// Inline a call to a closure value. Arguments are evaluated in order in
    /// the caller's scope; the body sees only its parameters and captures.
    fn inline(&mut self, name: &'e Name, args: &'e [Expr]) -> Option<Reg> {
        let (path, c, captures) = self.callee(name)?;
        if c.params.len() != args.len() {
            return None;
        }
        let mut regs = Vec::with_capacity(args.len());
        for arg in args {
            regs.push(self.expr(arg)?);
        }
        let id = c as *const shiki_syntax::Closure as usize;
        if !self.guards.iter().any(|(p, g)| *g == id && *p == path) {
            self.guards.push((path.clone(), id));
        }
        // Parameters are immutable, so they share the argument registers.
        let barrier = self.locals.len();
        for ((p, _), r) in c.params.iter().zip(regs) {
            self.locals.push((p.text.as_str(), r));
        }
        self.inlines.push(Inline {
            path,
            captures,
            barrier,
        });
        self.calls = self.calls.max(self.inlines.len());
        let loops = std::mem::take(&mut self.loops);
        let result = self.value(&c.body);
        self.loops = loops;
        // Another closure may be bound to the same name next time.
        if result.is_none() {
            self.dynamic_reject = true;
            self.uninlined = true;
        }
        self.inlines.pop();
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
                // Struct fields and nested elements use the ordinary
                // evaluator, except an element of a Soa column (ADR 0109).
                let (d, index) = match path.as_slice() {
                    [] => (self.lookup(n)?, None),
                    [Place::Index(e)] => (self.lookup(n)?, Some(e)),
                    [Place::Field(f), Place::Index(e)] => (self.column(n, f)?, Some(e)),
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
        stacker::maybe_grow(512 * 1024, 2 * 1024 * 1024, || self.control(e))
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
            self.emit(Op::Release(snapshot.id));
        }
        Some(())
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
        let program = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&program).unwrap();
        let mut out = vec![];
        COMPILES.with(|c| c.set(0));
        let trapped = checked.run(&mut out).is_err();
        (
            String::from_utf8(out).unwrap(),
            trapped,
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
    fn named_functions_in_loops_stop_recompiling() {
        // `f` holds a named function, which is never inlined: the loop must
        // be given up on after a few attempts, not recompiled on every call.
        let (out, trapped, n) = compiles(
            r#"
fn sq(x: F64) -> F64 { x * x }
fn sum(f: fn(F64) -> F64, n: Int) -> F64 {
  let mut s = 0.0
  for i in 0..<n { s += f(i.to_f64()) }
  s
}
fn main() effects { Console } {
  let mut t = 0.0
  for _ in 0..<100 { t += sum(sq, 3) }
  println(t)
}
"#,
        );
        assert_eq!((out.as_str(), trapped), ("500\n", false));
        assert!(n <= 2 + super::INLINE_RETRIES as usize, "{n}");
    }

    #[test]
    fn calls_at_the_depth_limit_do_not_churn_the_cache() {
        // Near the limit the template is refused (its call could exceed the
        // depth) though the call is never made: compile it once, then leave
        // the loop to the evaluator instead of recompiling on every call.
        let mut refused = 0;
        for depth in super::MAX_DEPTH - 7..=super::MAX_DEPTH {
            let (out, trapped, n) = compiles(&format!(
                r#"
fn deep(n: Int, xs: Array[F64]) -> F64 {{
  if n == 0 {{
    let w = 2.0
    let f = fn(i: Int) {{ xs[i] * w }}
    let mut s = 0.0
    for i in 0..<xs.len() {{ if i < 0 {{ s += f(i) }} else {{ s += xs[i] }} }}
    s
  }} else {{
    deep(n - 1, xs)
  }}
}}
fn main() effects {{ Console }} {{
  let mut t = 0.0
  for _ in 0..<10 {{ t += deep({depth}, [1.0, 2.0]) }}
  println(t)
}}
"#
            ));
            if trapped {
                continue;
            }
            assert_eq!(out, "30\n");
            assert!(n <= 3, "{depth}: {n}");
            refused += 1;
        }
        assert!(refused > 0);
    }
}
